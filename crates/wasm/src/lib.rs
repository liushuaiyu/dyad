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
//! - **调用直调 wasm 化（Phase 3 生态两步闭环，RFC-0005 附录 D bis/D ter）**：
//!   静态已知 code object 的 Call 指令 emit 为「线性内存帧栈 bump 被调帧 +
//!   实参 memory.copy + `call $dyad_fn_{code}`」——被调函数体在 wasm 内执行，
//!   跳过 host import 往返与 VM 解释。host 侧状态 (rt.ret/rt.cur_idx) 经
//!   h_direct_pre/post 保存恢复；帧栈指针存线性内存镜像区末尾 8B 槽位（wasm
//!   与 host shim 直读写，免 wasmtime Global API），越界守卫转 Panic。
//!   CallIndirect（闭包）/CallMethod（方法分派）经 helper → call_buf →
//!   `wasm_fn_shim` **重入 wasm**（locals 整块拷进同一帧栈 → TypedFunc 调
//!   `$dyad_fn`，被调函数体全程 wasm 执行）；内建仍交 VM（混合模式残余：
//!   一次绑定/分派往返 + 内建调用）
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

use wasmtime::{Caller, Engine, Instance, Linker, Memory, Module, Store, TypedFunc};

use dyad_compiler::CompiledProgram;
use dyad_interp::{unwrap_err, Flow, RunOutcome, Value};
use dyad_native::helpers::{h, helper_addrs, probe_layout, Rt, VSZ};
use dyad_syntax::dyi::DyiRegistry;
use dyad_vm::Vm;

/// Store 数据：两个裸地址（usize 天然 Send；Rt 本体归 WasmBackend 持有）+
/// shim 重入 wasm 句柄表的泄漏指针
struct RtState {
    rt_addr: usize,
    mem_base: usize,
    wasm_rt: usize,
}

/// shim 重入 wasm 所需句柄（Box::leak 落位、指针经 RtState 传递——进程级
/// 存活，对齐 Rt「泄漏不可观察」哲学）
struct WasmRt {
    /// 每个 dyad 函数的调用句柄（下标 = code object 下标；TypedFunc 免 Val
    /// 装箱——签名统一 (i32 fb) -> i32 status）
    funcs: Vec<TypedFunc<i32, i32>>,
    /// 帧栈区末界（溢出守卫；文案与 emitter 常量池追加项同源语义）
    arena_end: u32,
    /// 帧栈指针槽位偏移（线性内存镜像区末尾）
    meta_off: u32,
}

// 当前 helper import 的 Caller 句柄（thread_local 传递：call_buf → fptrs
// 进入的 shim 拿不到参数级 Caller，而 wasmtime 重入 wasm 调用必须有宿主
// 上下文；import 闭包进入前置、退出后恢复——重入嵌套天然栈式覆盖）
thread_local! {
    static CALLER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn with_caller<T>(caller: &Caller<'_, RtState>, go: impl FnOnce() -> T) -> T {
    let prev = CALLER.with(|c| c.replace(caller as *const Caller<'_, RtState> as usize));
    let r = go();
    CALLER.with(|c| c.set(prev));
    r
}

/// Value 字节数（usize 版，shim 整块拷贝用）
const VSZ_USIZE: usize = VSZ as usize;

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

/// 被调 Dyad 函数 shim：call_buf 经 `rt.fptrs` 进入（NativeFn ABI：
/// `fn(*mut Rt, *mut Value) -> i32`）。call_buf 已设 rt.cur_idx = 被调 code
/// object 并把 bind_call 全量 locals（[captures..., params..., 局部槽]）写入
/// 宿主 arena 帧 fb（槽位永不 drop——clone 一份，槽内原值遗忘）。
/// - **defer 体**：与宿主 wasm 帧共享槽位布局——全量 locals 快照交 VM 执行后
///   写回（对齐 native run_defers 共享 fb 直接执行的可见性；defer 内错误一律
///   吞掉、返回值丢弃，status 恒 0）
/// - **其余体**：重入 wasm 执行（Phase 3 生态第二步，闭包/方法/内建 map 快
///   路径 wasm 化）——locals 整块拷进线性内存帧栈（$frame_sp 经导出的全局
///   句柄由 host bump/回收，与 wasm 侧 Call lowering 直调共用同一帧栈），经
///   Func 句柄调 $dyad_fn_{cur_idx}（协议同 main：i32 fb → i32 status）。
///   返回值语义对齐 call_buf：0/1 = *rt.ret 已写（h_ret 内联 defer 展开/ret
///   musts），2 = Exit（rt.aux），3 = Panic（*rt.msg_ptr）。
///   wasmtime 重入契约：经 Caller 上下文调用（thread_local 见 with_caller）
unsafe extern "C" fn wasm_fn_shim(rt: *mut Rt, fb: *mut Value) -> i32 {
    let rt = &mut *rt;
    let code = rt.prog.code_objects[rt.cur_idx as usize].clone();
    if code.name == "<defer>" {
        let mut locals: Vec<Value> = (0..code.n_locals as usize)
            .map(|i| (*fb.add(i)).clone())
            .collect();
        let vm = &mut *rt.vm;
        vm.exec_defer_frame_now(Rc::new(code), &mut locals);
        for (i, v) in locals.into_iter().enumerate() {
            *fb.add(i) = v;
        }
        return 0;
    }
    let caller_ptr = CALLER.with(|c| c.get());
    debug_assert_ne!(caller_ptr, 0, "shim 必须经 helper import 调用链进入");
    let caller: &mut Caller<'static, RtState> = &mut *(caller_ptr as *mut Caller<'static, RtState>);
    let (mem_base, wasm_rt) = {
        let st = caller.data();
        (st.mem_base, st.wasm_rt)
    };
    let wr = &*(wasm_rt as *const WasmRt);
    let idx = rt.cur_idx as usize;
    // 帧栈指针 = 线性内存镜像区末尾 8B 槽位（wasm 与 host 直读写，免
    // wasmtime Global API 的 store 屏障开销）
    let fsp = unsafe {
        (mem_base as *const u8)
            .byte_add(wr.meta_off as usize)
            .cast::<i32>()
            .read_unaligned()
    };
    let need = (rt.buf_sizes[idx] * VSZ_USIZE) as i32;
    if (fsp as u64) + (need as u64) > wr.arena_end as u64 {
        // 溢出守卫：文案与 emitter Call lowering 的常量池追加项同源
        *rt.msg_ptr = "调用栈溢出：wasm 直调帧区耗尽（递归过深）".into();
        return 3;
    }
    unsafe {
        (mem_base as *mut u8)
            .byte_add(wr.meta_off as usize)
            .cast::<i32>()
            .write_unaligned(fsp + need)
    };
    // locals 整块拷贝：宿主 arena 帧 → 线性内存被调帧 [fsp, fsp+n_locals*VSZ)
    // （槽位含堆值 host 指针——位拷贝共享，wasm 侧永不解引用）
    std::ptr::copy_nonoverlapping(
        fb as *const u8,
        (mem_base + fsp as usize) as *mut u8,
        code.n_locals as usize * VSZ_USIZE,
    );
    let status = wr.funcs[idx].call(&mut *caller, fsp);
    // 帧回收（status 分派前统一恢复——Panic/Exit 传播路径同样需要）
    unsafe {
        (mem_base as *mut u8)
            .byte_add(wr.meta_off as usize)
            .cast::<i32>()
            .write_unaligned(fsp)
    };
    match status {
        Ok(s) => s,
        Err(e) => {
            *rt.msg_ptr = format!("wasm 执行陷阱：{e}");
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
    /// 帧栈指针槽位偏移（镜像区末尾；run 前复位）
    meta_off: u32,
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
                wasm_rt: 0,  // instance 后回填（shim 重入句柄表）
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
                            with_caller(&caller, || unsafe { f(rt, fb, sp) })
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
                            with_caller(&caller, || unsafe { f(rt, fb, sp, a) })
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
                            with_caller(&caller, || unsafe { f(rt, fb, sp, a, b) })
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

        // shim 重入 wasm 句柄表：每个 dyad 函数的 TypedFunc 句柄 + 帧栈末界
        // （Box::leak 落位，指针经 RtState 传递——进程级存活，对齐 Rt 泄漏
        // 不可观察哲学）
        let mut funcs = Vec::with_capacity(prog.code_objects.len());
        for i in 0..prog.code_objects.len() {
            let f = instance
                .get_typed_func::<i32, i32>(&mut store, &format!("dyad_fn_{i}"))
                .map_err(|e| format!("wasm 导出函数缺失：dyad_fn_{i}（{e}）"))?;
            funcs.push(f);
        }
        let wasm_rt = Box::into_raw(Box::new(WasmRt {
            funcs,
            arena_end: emitted.arena_end,
            meta_off: emitted.meta_off,
        }));
        store.data_mut().wasm_rt = wasm_rt as usize;

        Ok(Self {
            vm,
            prog,
            rt_box,
            store,
            instance,
            memory,
            fb_off: emitted.fb_off,
            meta_off: emitted.meta_off,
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
        let vsz = std::mem::size_of::<Value>();
        let zeros = vec![0u8; size * vsz];
        self.memory
            .write(&mut self.store, self.fb_off as usize, &zeros)
            .map_err(|e| format!("主帧清零失败：{e}"))?;
        // 直调帧栈指针复位（帧栈区基址 = 主帧末尾；正常路径各层直调/shim 已
        // LIFO 恢复，此处防御异常中断后的重跑幂等）。槽位 = 线性内存镜像区
        // 末尾 8B
        let fsp_bytes = (self.fb_off + (size * vsz) as u32) as i32;
        self.memory
            .write(
                &mut self.store,
                self.meta_off as usize,
                &fsp_bytes.to_le_bytes(),
            )
            .map_err(|e| format!("帧栈指针复位失败：{e}"))?;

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
        | h::MAKE_MAP
        | h::PUSH_PY
        | h::AS_PY
        | h::SPAWN_CALL
        | h::SELECT_POLL
        | h::REGISTER_DEFER
        | h::ABORT_FRAME => 3, // (fb, sp, op/c)
        h::NEG
        | h::NOT
        | h::RET_FN
        | h::RET_ERR_FN
        | h::ITER_MAKE
        | h::OR_JUMP
        | h::ORELSE_JUMP
        | h::AND_JUMP
        | h::INDEX_GET
        | h::INDEX_SET
        | h::SPAWN_SEQ
        | h::SPAWN_NAME => 2, // (fb, sp)
        h::CALL_BUILTIN
        | h::MATCH_BARE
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
        h::DIRECT_PRE => 3,  // (fb, dst_off, code_idx)
        h::DIRECT_POST => 2, // (fb, sp)
        _ => unreachable!("未用到的 helper：{}", idx),
    }
}
