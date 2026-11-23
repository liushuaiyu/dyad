//! Dyad WASM 后端（RFC-0005 第 2 步：结构化控制流 + 核心子集）
//!
//! 复用方案（对齐 dyad-native 三层拆解）：
//! - **语义层 100% 复用**：helpers.rs 的 Rt + helper 原样经 wasmtime host
//!   import 注册（闭包内换算 fb 指针后直调 helper）；Vm/interp 语义服务、
//!   panic 文案、FFI 语义全部零改动继承
//! - **表示层**：fb 帧缓冲放 wasm 线性内存，原样承载 Value 位布局（80B，
//!   tag@0/payload@8）——wasm 生成代码只做位拷贝/tag 检查/Int 内联，堆值
//!   payload 里的 host 指针照原值存取但**永不解引用**；helper 收到的 fb
//!   参数是线性内存偏移，闭包内换算 `mem_base + fb` 为 host 指针
//! - **装配层**：Emitter 产出模块（consts 镜像进线性内存 0 号区，主帧紧随）；
//!   本 driver 持 Engine/Store/Instance/Memory + Box<Rt>（地址稳定）
//! - **调用混合模式**：wasm 生成码跑直线/控制流；Call/CallIndirect/
//!   CallMethod 走 helper → call_buf 经 `rt.fptrs` 进入 `wasm_fn_shim`
//!   → 被调函数整体交 VM 解释执行（exec_frame_now）。被调帧由 VM 自管
//!   （递归/闭包捕获/参数 must/defer 语义零分叉），线性内存无需调用栈区
//!
//! run 期间线性内存不得 growth（growth 会搬移数据区 → Rt.fb 换算悬空）：
//! 模块内存按 buf_sizes 总和一次性预分配，run 前不清页（清主帧区即可）。
//!
//! Rust 侧状态跨 Store：wasmtime Store<T> 要求 T: Send——Rt 含 Rc/裸指针不可
//! Send，故 Store 数据只存 `(rt_addr, mem_base)` 两个 usize（Send ✓），Rt 本体
//! 归 WasmBackend 持有（Box 落位，地址稳定，闭包经 Caller 每次取地址）。

mod emitter;

pub use emitter::{emit_module, Emitted};

use std::rc::Rc;

use wasmtime::{Caller, Engine, Instance, Linker, Memory, Module, Store};

use dyad_compiler::CompiledProgram;
use dyad_interp::{unwrap_err, Flow, RunOutcome, Value};
use dyad_native::helpers::{h, helper_addrs, probe_layout, Rt};
use dyad_syntax::dyi::DyiRegistry;
use dyad_vm::Vm;

/// Store 数据：两个裸地址（usize 天然 Send；Rt 本体归 WasmBackend 持有）
struct RtState {
    rt_addr: usize,
    mem_base: usize,
}

/// helper 真实签名统一为全 i64 参数（native ABI 契约），按 wasm 侧参数个数
/// 分三档 transmute；wasm 侧参数 = 真实参数 - rt
type H2 = unsafe extern "C" fn(*mut Rt, *mut Value, i64) -> i64;
type H3 = unsafe extern "C" fn(*mut Rt, *mut Value, i64, i64) -> i64;
type H4 = unsafe extern "C" fn(*mut Rt, *mut Value, i64, i64, i64) -> i64;

/// 从 Caller 取 (rt 指针, fb host 指针)：mem_base + fb 偏移换算
fn host_parts(caller: &Caller<'_, RtState>, fb: i64) -> (*mut Rt, *mut Value) {
    let st = caller.data();
    unsafe {
        (
            st.rt_addr as *mut Rt,
            (st.mem_base as *mut u8).byte_add(fb as usize) as *mut Value,
        )
    }
}

/// 被调 Dyad 函数 shim：h_call/h_call_value/h_call_method → call_buf 经
/// `rt.fptrs` 进入（NativeFn ABI：`fn(*mut Rt, *mut Value) -> i32`）。
/// call_buf 已设 rt.cur_idx = 被调 code object 并把 captures+实参写入被调
/// 帧 fb（槽位永不 drop——clone 一份交 VM，槽内原值遗忘）。实参段 =
/// fb[captures.len() .. captures.len()+params.len()]（bind_call 合并序），
/// 读出后交 VM 解释执行：
/// - Ok(v)：v 写 *rt.ret（call_buf 指向 ret_val），status 0
/// - Flow::Panic(m)：文案落 rt.msg_ptr，status 3
/// - Flow::Exit(c)：Exit 码落 rt.aux，status 2
unsafe extern "C" fn wasm_fn_shim(rt: *mut Rt, fb: *mut Value) -> i32 {
    let rt = &mut *rt;
    let code = rt.prog.code_objects[rt.cur_idx as usize].clone();
    let vm = &mut *rt.vm;
    if code.name == "<defer>" {
        // defer 体（run_defers 经 fptrs 进入）：与宿主帧共享槽位布局——全量
        // locals 快照交 VM 执行后写回（对齐 native run_defers 共享 fb 直接
        // 执行的可见性；defer 内错误一律吞掉、返回值丢弃，status 恒 0）
        let mut locals: Vec<Value> = (0..code.n_locals as usize)
            .map(|i| (*fb.add(i)).clone())
            .collect();
        vm.exec_defer_frame_now(Rc::new(code), &mut locals);
        for (i, v) in locals.into_iter().enumerate() {
            *fb.add(i) = v;
        }
        return 0;
    }
    let cap = code.captures.len();
    let np = code.params.len();
    let r = if cap > 0 {
        // 闭包：call_buf 已把全量 locals（[captures..., params..., 局部槽]）写入
        // fb——直接按槽位布局压帧（参数在 captures 之后，exec_frame_now 会读错位）
        let n_locals = code.n_locals as usize;
        let locals: Vec<Value> = (0..n_locals).map(|i| (*fb.add(i)).clone()).collect();
        vm.exec_closure_frame_now(Rc::new(code), locals)
    } else {
        let args: Vec<Value> = (cap..cap + np).map(|i| (*fb.add(i)).clone()).collect();
        vm.exec_frame_now(Rc::new(code), args)
    };
    match r {
        Ok(v) => {
            *rt.ret = v;
            0
        }
        Err(Flow::Panic(m)) => {
            *rt.msg_ptr = m;
            3
        }
        Err(Flow::Exit(c)) => {
            rt.aux = c;
            2
        }
        Err(_) => {
            *rt.msg_ptr = "函数调用产生意外控制流".into();
            3
        }
    }
}

pub struct WasmBackend {
    vm: Box<Vm>,
    prog: Rc<CompiledProgram>,
    rt_box: Box<Rt>,
    // engine 不需持有：Store/Module 内部持 Arc 引用
    store: Store<RtState>,
    instance: Instance,
    memory: Memory,
    /// 主帧 fb 在线性内存中的偏移
    fb_off: u32,
}

impl WasmBackend {
    /// 装配 = emit + wasmtime JIT 编译（编译延迟验收③计时范围）
    pub fn new(prog: Rc<CompiledProgram>, dyi: Rc<DyiRegistry>) -> Result<Self, String> {
        probe_layout()?;
        let emitted = emitter::emit_module(&prog)?;

        let engine =
            Engine::new(&wasmtime::Config::new()).map_err(|e| format!("engine 创建失败：{e}"))?;
        let module =
            Module::new(&engine, &emitted.wasm).map_err(|e| format!("wasm 模块编译失败：{e:#}"))?;

        let vm = Box::new(Vm::with_dyi(prog.clone(), dyi.clone()));
        // Vm 先 Box 落位再建 Rt（同 native：map_closure 经 rt.vm 执行闭包体）
        let rt_box = Box::new(Rt::new(
            &*vm as *const Vm as *mut Vm,
            emitted.consts,
            // fptrs：全部指向 wasm_fn_shim——call_buf 按 code_idx 取地址调用，
            // shim 读 rt.cur_idx 定位被调函数，交 VM 解释执行（混合模式）
            vec![wasm_fn_shim as *const () as usize; prog.code_objects.len()],
            dyad_native::lower::buf_sizes(&prog),
            emitted.tables,
            dyi,
            prog.clone(),
        ));
        let mut store = Store::new(
            &engine,
            RtState {
                rt_addr: &*rt_box as *const Rt as usize,
                mem_base: 0, // instance 后回填
            },
        );

        // helper host import 注册：闭包捕获裸函数地址（usize Send），经 Caller
        // 取 (rt, fb) 后直调 native helper——语义层零改动
        let addrs = helper_addrs();
        let mut linker: Linker<RtState> = Linker::new(&engine);
        for &hidx in &emitted.used_helpers {
            let fp = addrs[hidx];
            let name = h::NAMES[hidx];
            match real_args_wasm(hidx) {
                2 => {
                    let _ = linker.func_wrap(
                        "dyad",
                        name,
                        move |caller: Caller<'_, RtState>, fb: i64, sp: i64| -> i64 {
                            let f: H2 = unsafe { std::mem::transmute(fp) };
                            let (rt, fb) = host_parts(&caller, fb);
                            unsafe { f(rt, fb, sp) }
                        },
                    );
                }
                3 => {
                    let _ = linker.func_wrap(
                        "dyad",
                        name,
                        move |caller: Caller<'_, RtState>, fb: i64, sp: i64, a: i64| -> i64 {
                            let f: H3 = unsafe { std::mem::transmute(fp) };
                            let (rt, fb) = host_parts(&caller, fb);
                            unsafe { f(rt, fb, sp, a) }
                        },
                    );
                }
                4 => {
                    let _ = linker.func_wrap(
                        "dyad",
                        name,
                        move |caller: Caller<'_, RtState>,
                              fb: i64,
                              sp: i64,
                              a: i64,
                              b: i64|
                              -> i64 {
                            let f: H4 = unsafe { std::mem::transmute(fp) };
                            let (rt, fb) = host_parts(&caller, fb);
                            unsafe { f(rt, fb, sp, a, b) }
                        },
                    );
                }
                n => unreachable!("wasm 侧 helper 参数档位 {n} 超出 2/3/4"),
            }
        }

        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| format!("wasm 实例化失败：{e}"))?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or("wasm 模块缺少 memory 导出")?;

        // 常量池镜像写入线性内存 0 号区（wasm 内联 PushConst 读镜像；
        // helper 侧 rt.consts 仍指向 host Vec——两份常量，均不可变）
        memory
            .write(&mut store, 0, &emitted.consts_mirror)
            .map_err(|e| format!("常量池镜像写入失败：{e}"))?;
        store.data_mut().mem_base = memory.data_ptr(&store) as usize;

        Ok(Self {
            vm,
            prog,
            rt_box,
            store,
            instance,
            memory,
            fb_off: emitted.fb_off,
        })
    }

    pub fn logs(&self) -> &Vec<String> {
        &self.vm.logs
    }

    /// 日志可变访问（基准测试每轮清空）
    pub fn logs_mut(&mut self) -> &mut Vec<String> {
        &mut self.vm.logs
    }

    pub fn run(&mut self) -> Result<RunOutcome, String> {
        self.vm.import_py_modules()?;
        let main_idx = self.prog.main.ok_or("缺少 main() 入口函数")?;
        let code = &self.prog.code_objects[main_idx as usize];
        // 对齐 interp/native：call_fn_def(main, vec![]) 的实参个数校验
        if !code.params.is_empty() {
            return Err(format!(
                "{} 参数个数不符：期望 {}，实际 0",
                code.name,
                code.params.len()
            ));
        }
        // 主帧缓冲清零（零字节 = Value::Unit tag/payload 全零；对齐 native
        // vec![Value::Unit; size]——线性内存重跑幂等；wasmtime 50 无 fill，
        // 用 write 写零页）
        let size = dyad_native::lower::buf_sizes(&self.prog)[main_idx as usize];
        let zeros = vec![0u8; size * 80];
        self.memory
            .write(&mut self.store, self.fb_off as usize, &zeros)
            .map_err(|e| format!("主帧清零失败：{e}"))?;

        let mut out = Value::Unit;
        let mut msg = String::new();
        {
            let rt: &mut Rt = &mut self.rt_box;
            rt.msg_ptr = &mut msg;
            rt.ret = &mut out;
            rt.cur_idx = main_idx; // 主帧 code 下标（h_ret 查表用）
        }
        let func = self
            .instance
            .get_typed_func::<i32, i32>(&mut self.store, &format!("dyad_fn_{main_idx}"))
            .map_err(|e| format!("wasm 导出函数缺失：{e}"))?;
        let status = func
            .call(&mut self.store, self.fb_off as i32)
            .map_err(|e| format!("wasm 执行失败：{e}"))?;
        // Exit/Panic 中断：孤儿任务清扫（对齐 native run）
        if status == 2 || status == 3 {
            self.vm.sweep_orphan_tasks();
        }
        match status {
            0 => {
                // 对齐 interp/native：main 返回 Err 侧值 = 未捕获错误退出
                if out.is_err_side() {
                    Ok(RunOutcome::Uncaught(unwrap_err(out)))
                } else {
                    Ok(RunOutcome::Done(out))
                }
            }
            1 => Ok(RunOutcome::Uncaught(unwrap_err(out))),
            2 => Ok(RunOutcome::Exit(self.rt_box.aux)),
            3 => Err(msg),
            _ => unreachable!("非法 status"),
        }
    }
}

/// helper wasm 侧参数个数（真实参数 - rt）；与 emitter.rs real_args 同源
fn real_args_wasm(idx: usize) -> usize {
    match idx {
        h::BINOP
        | h::PUSH_CONST
        | h::PANIC_C
        | h::JIF
        | h::QUESTION
        | h::GUARD
        | h::CHECK_INT
        | h::MAKE_RANGE
        | h::PANIC_SHOW
        | h::PUSH_FN
        | h::PUSH_BARE
        | h::GET_FIELD
        | h::SET_FIELD
        | h::MAKE_LIST
        | h::MAKE_TUPLE
        | h::PUSH_PY
        | h::AS_PY
        | h::SPAWN_CALL
        | h::REGISTER_DEFER
        | h::ABORT_FRAME => 3, // (fb, sp, op/c)
        h::NEG
        | h::RET_FN
        | h::RET_ERR_FN
        | h::ITER_MAKE
        | h::OR_JUMP
        | h::AND_JUMP
        | h::INDEX_GET
        | h::INDEX_SET
        | h::SPAWN_SEQ => 2, // (fb, sp)
        h::CALL_BUILTIN
        | h::MATCH_BARE
        | h::CALL
        | h::CALL_VALUE
        | h::CALL_METHOD
        | h::MAKE_STRUCT
        | h::MAKE_VARIANT
        | h::STR_BUILD
        | h::MATCH_VARIANT
        | h::MATCH_LITERAL
        | h::MATCH_TUPLE
        | h::ITER_NEXT
        | h::MAKE_CLOSURE
        | h::CALL_PY => 4, // (fb, sp, a, b)
        _ => unreachable!("未用到的 helper：{}", idx),
    }
}
