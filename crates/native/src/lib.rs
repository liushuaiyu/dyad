//! Dyad native 后端（RFC-0004 MVP，2026-11-12 立项）
//!
//! 架构（决策留痕，详见 docs/rfcs/RFC-0004）：
//! - 字节码 → Cranelift IR 直线 lowering：每个 code object 一个 native 函数
//!   `fn(rt: *mut Rt, fb: *mut Value) -> i32`（fb = 局部槽 + 操作数栈连续缓冲）
//! - 值表示不变：复用 interp `Value`（`#[repr(u64)]` tag 契约，启动探针校验），
//!   Int/Bool 运算走内联 tag 检查快路径，其余经 helper 复用 dyad-vm 运行时服务
//!   （错误文案单一来源，零重复）
//! - defer/musts/绿色线程/FFI 桥接：panic/exit 经 native 帧展开（本帧 defers
//!   LIFO + join_leftover）映射 status 码；spawn/join/join_timeout 复用 VM 调度器
//!   （任务体解释执行，切片语义原样——native 任务体加速不在 MVP 范围）
//! - 形态：进程内先全量编译后执行（编译延迟即验收口径③）；产物级 AOT 留后续

pub mod helpers;
pub mod lower;

use std::rc::Rc;

use dyad_compiler::CompiledProgram;
use dyad_interp::{unwrap_err, RunOutcome, Value};
use dyad_syntax::dyi::DyiRegistry;
use dyad_vm::Vm;

use helpers::Rt;

/// native 函数统一 ABI：`fn(rt, fb) -> i32`
/// fb = 本帧缓冲（`buf_sizes[idx]` 个 Value 连续区）；status：0=Ret / 1=RetErr
/// （err 侧值）/ 2=Exit（码在 rt.aux）/ 3=Panic（文案在 rt.msg）
pub type NativeFn = unsafe extern "C" fn(*mut Rt, *mut Value) -> i32;

pub struct NativeBackend {
    /// Box 落位保证地址稳定：Rt.vm 裸指针指向它，move Self 不得移动 Vm 本体
    vm: Box<Vm>,
    prog: Rc<CompiledProgram>,
    rt_box: Box<Rt>,
    #[allow(dead_code)] // JIT 代码内存的宿主：drop 即失效，必须与 fptrs 同生命周期
    jit: Box<cranelift_jit::JITModule>,
    fptrs: Vec<NativeFn>,
}

impl NativeBackend {
    /// 编译 + 运行时装配（编译延迟验收在此测量）
    pub fn new(prog: Rc<CompiledProgram>, dyi: Rc<DyiRegistry>) -> Result<Self, String> {
        helpers::probe_layout()?;
        let compiled = lower::compile_all(&prog)?;
        let fptrs = compiled
            .fptrs
            .iter()
            .map(|&p| unsafe { std::mem::transmute::<usize, NativeFn>(p) })
            .collect();
        // Vm 先 Box 落位再建 Rt：若持栈上局部地址，move 进 Self 后 rt.vm 悬空
        // （map_closure 路径经 rt.vm 执行闭包体时暴露的悬空指针 bug）
        let vm = Box::new(Vm::with_dyi(prog.clone(), dyi.clone()));
        let rt_box = Box::new(Rt::new(
            &*vm as *const Vm as *mut Vm,
            compiled.consts,
            compiled.fptrs,
            lower::buf_sizes(&prog),
            compiled.tables,
            dyi,
            prog.clone(),
        ));
        Ok(Self {
            vm,
            prog,
            rt_box,
            jit: Box::new(compiled.jit),
            fptrs,
        })
    }

    pub fn logs(&self) -> &Vec<String> {
        &self.vm.logs
    }

    /// 日志可变访问（基准测试每轮清空，避免累积拖慢计时）
    pub fn logs_mut(&mut self) -> &mut Vec<String> {
        &mut self.vm.logs
    }

    pub fn run(&mut self) -> Result<RunOutcome, String> {
        self.vm.import_py_modules()?;
        let main_idx = self.prog.main.ok_or("缺少 main() 入口函数")?;
        let code = &self.prog.code_objects[main_idx as usize];
        // 对齐 interp：call_fn_def(main, vec![]) 的实参个数校验（vm.run 同文案）
        if !code.params.is_empty() {
            return Err(format!(
                "{} 参数个数不符：期望 {}，实际 0",
                code.name,
                code.params.len()
            ));
        }
        // 主帧缓冲（局部槽 + 操作数栈），局部槽初始化 Unit。
        // 注意：生成代码按位拷贝槽位值，槽位是名义所有者、永不 drop——
        // buf 必须 forget（见 helpers.rs 头注释的引用计数安全方案）
        let size = lower::buf_sizes(&self.prog)[main_idx as usize];
        let buf = vec![Value::Unit; size];
        let buf_ptr = buf.as_ptr() as *mut Value;
        std::mem::forget(buf);
        let mut out = Value::Unit;
        let mut msg = String::new();
        {
            let rt: &mut Rt = &mut self.rt_box;
            rt.msg_ptr = &mut msg;
            rt.ret = &mut out;
            rt.cur_idx = main_idx; // 主帧 code 下标：h_ret/Question From 收敛查表用
        }
        let f = self.fptrs[main_idx as usize];
        let status = unsafe { f(&mut *self.rt_box, buf_ptr) };
        // Exit 中断：孤儿任务清扫（对齐 vm unwind_to 尾部；Done 由主帧 finish_ret 对齐）
        if status == 2 || status == 3 {
            self.vm.sweep_orphan_tasks();
        }
        match status {
            0 => {
                // 对齐 interp：main 返回 Err 侧值（Result Err / JoinError / None）
                // = 未捕获错误退出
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
