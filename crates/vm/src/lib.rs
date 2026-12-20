//! Dyad 字节码虚拟机（docs/字节码指令集_v0.md §2~§5）
//!
//! 语义基准：crates/interp 树遍历解释器——所有错误文案、求值顺序、控制流语义逐字对齐。
//! Flow 平移：`Ret`/`RetErr` 指令在函数边界完成 defers LIFO → ret musts → 值入调用者栈；
//! `Exit`/`Panic` 沿帧栈向上传播（VM 层 unwind，每层先执行本帧 defers）。
//! v0 调度：spawn 顺序语义（与 interp 一致），绿色线程调度器随后落地。
//!
//! 内存语义（RFC-0003 定案，2026-11-11）：值模型为 RC 引用语义（Rc 承载，计数开销由
//! Rust 隐式承担）；引用环 v0.x 会泄漏（已知限制），编译期消除并入 Cranelift 复评。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dyad_compiler::{CodeObj, CompiledProgram, Const, Instr};
use dyad_interp::{
    apply_binop, display, http_client_request, make_float32_array, math_axpy, math_dot_cosine_f32,
    num_cmp, status_code_variant, unwrap_err, value_eq, wildcard_match, ChannelState, Flow,
    HttpResponseState, HttpServerState, MapKey, MutexHolder, RunOutcome, Value, VmClosureVal,
};
use dyad_syntax::ast::{BinOp, Constraint, Expr, StrPart};
use dyad_syntax::dyi::DyiRegistry;

// ── 运行时布局 ─────────────────────────────────────────────

struct VFrame {
    code: Rc<CodeObj>,
    ip: usize,
    /// 值栈基址（帧返回时截断到此）
    base: usize,
    locals: Vec<Value>,
    /// 本帧已注册的 defer code object 下标（LIFO）
    defers: Vec<u32>,
}

/// 帧级返回：普通返回 / `?` 侧返回（main 顶层 → 未捕获）/ 步数配额耗尽（调度器让出）
enum FrameOut {
    Value(Value),
    ErrVal(Value),
    /// 配额耗尽；帧栈与 ip 现场保持，恢复后从断点继续
    Yielded,
}

/// 绿色线程任务状态
#[derive(Clone)]
enum TaskState {
    /// 尚未运行或未跑完（frames/stack 保留现场）
    Pending,
    /// 在 Channel 阻塞点停车（示例 4 / 决策 #12）：现场保留（ip 未越过当前指令），
    /// 被唤醒（通道变更 / 所 join 任务完成）后置回 Pending 重跑当前指令
    Blocked,
    /// 任务体已返回（持有返回值）
    Done(Value),
    /// 被取消（join_timeout 超时 → 取消传播）
    Cancelled,
    /// 任务体 Panic（现场已中断不可恢复；保存消息供 join 传播与泄漏检查）
    Panicked(String),
}

/// 绿色线程：独立的值栈 + 帧栈
struct GreenTask {
    stack: Vec<Value>,
    frames: Vec<VFrame>,
    state: TaskState,
    /// 停车等待本任务完成的 select 任务 id（join 臂停车登记；任务收尾时唤醒）
    waiters: Vec<usize>,
    /// 任务树观测（决策 #15）：spawn(f, name: "…") 记录的显示名；None → task#<id>
    name: Option<String>,
    /// 父任务 id（None = main 直接 spawn）
    parent: Option<usize>,
    /// 阻塞原因观测标注（"channel" / "mutex" / "select"），停车时设置
    blocked_on: Option<String>,
}

/// join_timeout 的步数时钟：1ms ≈ 1000 条指令（协作式配额，docs/字节码指令集_v0.md §6）
const STEPS_PER_MS: u64 = 1000;

enum Step {
    Continue,
    /// Ret(v, err_side)：帧尚未弹出，由执行循环统一收尾
    Ret(Value, bool),
}

pub struct Vm {
    prog: Rc<CompiledProgram>,
    stack: Vec<Value>,
    frames: Vec<VFrame>,
    /// 绿色线程任务表（TaskHandle = Task(Box(Int(id)))）
    tasks: Vec<GreenTask>,
    /// 当前执行的步数配额（None = 不限）；耗尽 → FrameOut::Yielded
    budget: Option<u64>,
    /// 当前执行上下文：None = main（不可停车）；Some(id) = 绿色线程任务
    /// （Channel 阻塞点可停车，示例 4 / 决策 #12）
    cur_task: Option<usize>,
    /// 任务命名槽位（决策 #15）：SpawnName 指令写入，下一个 spawn_task 消费
    pending_spawn_name: Option<String>,
    /// 日志副本（log.info/warn/error 三路共用，供测试断言）
    pub logs: Vec<String>,
    /// FFI：use py 导入的模块句柄（别名 → PyHandle，决策 #16）
    py_modules: HashMap<String, Value>,
    /// FFI：.dyi 注册表（as[T]() 类短名 → 全名解析，决策 #18）
    dyi: Rc<DyiRegistry>,
    /// http server 实际绑定端口（测试钩子：addr ":0" → OS 分配端口，对齐 interp）
    pub http_bound_port: std::sync::Arc<std::sync::atomic::AtomicU16>,
    /// http server 请求数上限（测试钩子：服务满 N 个请求后返回，生产 run() -> Never）
    pub http_request_limit: Option<usize>,
}

impl Vm {
    /// RFC-0007：把 enum 命名字段登记到 Display 元数据（vm/native/wasm 共用）
    fn register_display_meta(prog: &CompiledProgram) {
        for (enum_name, variants) in &prog.enums {
            for (variant, _, fields) in variants {
                if !fields.is_empty() {
                    dyad_interp::register_enum_fields(enum_name, variant, fields);
                }
            }
        }
    }

    pub fn new(prog: Rc<CompiledProgram>) -> Self {
        Self::register_display_meta(&prog);
        Vm {
            prog,
            stack: Vec::new(),
            frames: Vec::new(),
            tasks: Vec::new(),
            budget: None,
            cur_task: None,
            pending_spawn_name: None,
            logs: Vec::new(),
            py_modules: HashMap::new(),
            dyi: Rc::new(DyiRegistry::default()),
            http_bound_port: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
            http_request_limit: None,
        }
    }

    /// 带 .dyi 注册表构造（as[T]() 运行时类名解析）
    pub fn with_dyi(prog: Rc<CompiledProgram>, dyi: Rc<DyiRegistry>) -> Self {
        Self::register_display_meta(&prog);
        Vm {
            prog,
            stack: Vec::new(),
            frames: Vec::new(),
            tasks: Vec::new(),
            budget: None,
            cur_task: None,
            pending_spawn_name: None,
            logs: Vec::new(),
            py_modules: HashMap::new(),
            dyi,
            http_bound_port: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
            http_request_limit: None,
        }
    }

    // ── 顶层运行 ──

    pub fn run(&mut self) -> Result<RunOutcome, String> {
        self.import_py_modules()?;
        let main_idx = self.prog.main.ok_or("缺少 main() 入口函数")?;
        self.run_entry(main_idx)
    }

    /// 运行指定顶层函数（dyad test 入口：test_ 前缀测试函数逐个隔离调用）
    pub fn run_fn(&mut self, name: &str) -> Result<RunOutcome, String> {
        self.import_py_modules()?;
        let idx = self
            .prog
            .fns
            .get(name)
            .copied()
            .ok_or_else(|| format!("缺少函数 {name}"))?;
        self.run_entry(idx)
    }

    /// 以函数 code object 为入口运行（run/run_fn 共用尾段）
    fn run_entry(&mut self, idx: u32) -> Result<RunOutcome, String> {
        let code = Rc::new(self.prog.code_objects[idx as usize].clone());
        // 对齐 interp：call_fn_def(入口函数, vec![]) 的实参个数校验
        if !code.params.is_empty() {
            return Err(format!(
                "{} 参数个数不符：期望 {}，实际 0",
                code.name,
                code.params.len()
            ));
        }
        self.frames.push(VFrame {
            base: 0,
            ip: 0,
            locals: vec![Value::Unit; code.n_locals as usize],
            defers: Vec::new(),
            code,
        });
        match self.exec_frames(0) {
            Ok(FrameOut::Value(v)) => Ok(if v.is_err_side() {
                RunOutcome::Uncaught(unwrap_err(v))
            } else {
                RunOutcome::Done(v)
            }),
            Ok(FrameOut::ErrVal(v)) => Ok(RunOutcome::Uncaught(unwrap_err(v))),
            Ok(FrameOut::Yielded) => unreachable!("顶层运行无步数配额"),
            Err(Flow::Exit(code)) => {
                self.unwind_to(0);
                Ok(RunOutcome::Exit(code))
            }
            Err(Flow::Panic(msg)) => {
                self.unwind_to(0);
                Err(msg)
            }
            Err(_) => unreachable!("Return/Err 不会穿透函数边界"),
        }
    }

    /// FFI：use py 导入模块句柄（对齐 interp import_error → run 报错，决策 #16）。
    /// pub 桥接：native 后端启动时复用同一导入路径（错误文案单一来源）
    pub fn import_py_modules(&mut self) -> Result<(), String> {
        for (alias, module) in &self.prog.py_imports {
            match dyad_interp::py::import_module(module) {
                Ok(v) => {
                    self.py_modules.insert(alias.clone(), v);
                }
                Err(e) => {
                    return Err(format!(
                        "导入 Python 模块 {module} 失败：{}（检查 PYTHONPATH）",
                        display(&e)
                    ));
                }
            }
        }
        Ok(())
    }

    /// native 后端伪帧上下文：以 code+locals 构造临时帧执行 f（must 名称解析等
    /// 依赖 frames.last() 的运行时服务由此获得与 VM 一致的帧上下文）
    pub fn with_frame<T>(
        &mut self,
        code: Rc<CodeObj>,
        locals: Vec<Value>,
        f: impl FnOnce(&mut Vm) -> Result<T, Flow>,
    ) -> Result<T, Flow> {
        let depth = self.frames.len();
        self.frames.push(VFrame {
            base: self.stack.len(),
            ip: 0,
            locals,
            defers: Vec::new(),
            code,
        });
        let r = f(self);
        self.frames.truncate(depth);
        r
    }

    /// native 后端桥接：Py 模块句柄查找（PushPy）
    pub fn py_module(&mut self, alias: &str) -> Result<Value, Flow> {
        self.py_modules
            .get(alias)
            .cloned()
            .ok_or_else(|| Flow::Panic(format!("未知 Py 模块 {alias}")))
    }

    /// native driver 桥接：孤儿任务清扫（对齐 unwind_to 尾部：跑完即丢弃）
    pub fn sweep_orphan_tasks(&mut self) {
        for id in 0..self.tasks.len() {
            if matches!(self.tasks[id].state, TaskState::Pending) {
                let _ = self.run_task_slice(id, u64::MAX);
            }
        }
    }

    /// 运行直到帧栈回到 until 层；返回该层帧的返回值。
    /// budget 有值时每次 step 递减，耗尽返回 Yielded（现场保留）
    fn exec_frames(&mut self, until: usize) -> Result<FrameOut, Flow> {
        loop {
            if self.frames.len() <= until {
                return Ok(FrameOut::Value(Value::Unit));
            }
            if let Some(b) = &mut self.budget {
                if *b == 0 {
                    return Ok(FrameOut::Yielded);
                }
                *b -= 1;
            }
            match self.step()? {
                Step::Continue => {}
                Step::Ret(v, err_side) => {
                    self.finish_ret(v, err_side)?;
                    if self.frames.len() <= until {
                        let v = self.stack.pop().expect("VM 内部错误：返回值丢失");
                        return Ok(if err_side {
                            FrameOut::ErrVal(v)
                        } else {
                            FrameOut::Value(v)
                        });
                    }
                }
            }
        }
    }

    /// 函数边界收尾（对齐 interp call_fn_def）：defers LIFO → join-all 未 join 任务 → 弹帧截栈 → ret musts → 值入栈
    fn finish_ret(&mut self, v: Value, _err_side: bool) -> Result<(), Flow> {
        self.run_top_defers();
        let f = self.frames.pop().expect("VM 内部错误：帧栈为空");
        // 结构化并发保证 #1/#2：作用域退出前，本帧尚未 join 的任务必须跑完；
        // 任务返回 err 侧值 → 错误不丢（保证 #3）→ Panic
        self.join_leftover_tasks(&f.locals)?;
        self.stack.truncate(f.base);
        self.check_ret_musts(&f.code, &v)?;
        self.stack.push(v);
        Ok(())
    }

    /// 把 locals 中的未完成任务全部跑到完成（结构化并发 join-all）。
    /// 返回 err 侧结果的任务 → Panic（保证 #3：错误不丢）
    pub fn join_leftover_tasks(&mut self, locals: &[Value]) -> Result<(), Flow> {
        let ids: Vec<usize> = locals
            .iter()
            .filter_map(|v| match v {
                Value::Task(t) => match &**t {
                    Value::Int(i) if *i >= 0 => Some(*i as usize),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        for id in ids {
            match self.tasks.get(id).map(|t| t.state.clone()) {
                Some(TaskState::Panicked(msg)) if !msg.is_empty() => {
                    return Err(Flow::Panic(format!(
                        "spawn 的任务在作用域退出前未 join，且已 Panic：{msg}"
                    )));
                }
                Some(TaskState::Panicked(_)) => {} // Exit 中断：错误随 Exit 传播
                Some(TaskState::Pending) | Some(TaskState::Blocked) => {
                    // Blocked（示例 4 / 决策 #12）：作用域收尾跑完阻塞任务——
                    // 自旋推进（其他任务可能解除其阻塞）；无任务可跑 → 死锁 Panic
                    match self.schedule_join(id, None)? {
                        Some(v) => {
                            if v.is_err_side() {
                                return Err(Flow::Panic(format!(
                                    "spawn 的任务在作用域退出前未 join，且返回错误：{}",
                                    display(&v)
                                )));
                            }
                        }
                        None => unreachable!("budget=None 不会超时"),
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// 执行栈顶帧全部已注册 defers（LIFO；defer 内控制流/错误一律忽略，对齐 interp）
    fn run_top_defers(&mut self) {
        loop {
            let d = match self.frames.last_mut() {
                Some(f) => match f.defers.pop() {
                    Some(d) => d,
                    None => return,
                },
                None => return,
            };
            self.exec_defer(d);
        }
    }

    /// 执行单个 defer 块：临时切换栈顶帧的 code/ip（defer 与函数共享槽位布局）；
    /// defer 内调用的函数帧正常收尾；自身 Ret / Exit / Panic 视为完成（返回值丢弃）
    fn exec_defer(&mut self, d: u32) {
        let depth = self.frames.len();
        let code = Rc::new(self.prog.code_objects[d as usize].clone());
        let (saved_code, saved_ip) = {
            let f = self.frames.last_mut().expect("VM 内部错误：帧栈为空");
            let saved = (f.code.clone(), f.ip);
            f.code = code;
            f.ip = 0;
            saved
        };
        loop {
            match self.step() {
                Ok(Step::Continue) => {}
                Ok(Step::Ret(v, err_side)) => {
                    if self.frames.len() == depth {
                        break; // defer 自身完成
                    }
                    if self.finish_ret(v, err_side).is_err() {
                        break;
                    }
                }
                Err(_) => break, // Exit/Panic 吞掉（对齐 interp `let _ =`）
            }
        }
        let f = self.frames.last_mut().expect("VM 内部错误：帧栈为空");
        f.code = saved_code;
        f.ip = saved_ip;
    }

    /// Exit/Panic 传播：沿途帧的 defers 依次执行 + 未 join 任务跑完（错误丢弃），
    /// 内层先（对齐 interp 逐层 call_fn_def）
    fn unwind_to(&mut self, depth: usize) {
        while self.frames.len() > depth {
            self.run_top_defers();
            let f = self.frames.pop().expect("VM 内部错误：帧栈为空");
            let _ = self.join_leftover_tasks(&f.locals);
            self.stack.truncate(f.base);
        }
        // 主帧栈之外还可能有孤儿任务（返回值逃逸但无人 join）：跑完即丢弃
        for id in 0..self.tasks.len() {
            let pending = self
                .tasks
                .get(id)
                .map(|t| matches!(t.state, TaskState::Pending))
                .unwrap_or(false);
            if pending {
                let _ = self.run_task_slice(id, u64::MAX);
            }
        }
    }

    // ── 调用 ──

    /// 压入函数帧：实参按形参序直接绑入（含 self）；参数级 must 在绑定前、调用者帧执行
    fn push_fn_frame(&mut self, code: Rc<CodeObj>, args: Vec<Value>) -> Result<(), Flow> {
        if args.len() != code.params.len() {
            return Err(Flow::Panic(format!(
                "{} 参数个数不符：期望 {}，实际 {}",
                code.name,
                code.params.len(),
                args.len()
            )));
        }
        for (p, a) in code.params.iter().zip(&args) {
            for c in &p.musts {
                self.apply_must(&code.name, &p.name, a, c)?;
            }
        }
        let mut locals = args;
        locals.resize(code.n_locals as usize, Value::Unit);
        self.frames.push(VFrame {
            base: self.stack.len(),
            ip: 0,
            locals,
            defers: Vec::new(),
            code,
        });
        Ok(())
    }

    /// 间接调用 FnRef / VmClosure 的实参绑定（对齐 interp call_value）。
    /// pub 桥接：native 后端据此做 native 调用（压帧逻辑见 call_value_push）
    pub fn bind_call(
        &mut self,
        f: &Value,
        mut pos: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> Result<BoundCall, Flow> {
        match f {
            Value::FnRef(name) => {
                let idx = *self
                    .prog
                    .fns
                    .get(name)
                    .ok_or_else(|| Flow::Panic(format!("未知函数 {name}")))?;
                let code = Rc::new(self.prog.code_objects[idx as usize].clone());
                // 对齐 interp bind_params：命名按名对位、其余按位；未匹配命名静默丢弃
                let mut bound: Vec<Value> = Vec::new();
                for p in &code.params {
                    if code.is_method && std::ptr::eq(p, &code.params[0]) {
                        continue;
                    }
                    if let Some(i) = named.iter().position(|(n, _)| n == &p.name) {
                        bound.push(named[i].1.clone());
                    } else if !pos.is_empty() {
                        bound.push(pos.remove(0));
                    } else {
                        return Err(Flow::Panic(format!("参数 {} 缺少实参", p.name)));
                    }
                }
                if !pos.is_empty() {
                    return Err(Flow::Panic("实参个数超出参数表".into()));
                }
                Ok(BoundCall::Fn(idx, bound))
            }
            Value::VmClosure(c) => {
                if !named.is_empty() {
                    return Err(Flow::Panic("闭包调用不支持命名实参".into()));
                }
                let code = Rc::new(self.prog.code_objects[c.code_idx as usize].clone());
                if pos.len() != code.params.len() {
                    return Err(Flow::Panic(format!(
                        "闭包参数个数不符：期望 {}，实际 {}",
                        code.params.len(),
                        pos.len()
                    )));
                }
                let mut locals = c.captures.clone();
                locals.extend(pos);
                locals.resize(code.n_locals as usize, Value::Unit);
                Ok(BoundCall::Closure(c.code_idx, locals))
            }
            _ => Err(Flow::Panic(format!("不可调用：{}", display(f)))),
        }
    }

    /// 间接调用 FnRef / VmClosure：绑定实参并压帧（对齐 interp call_value）
    fn call_value_push(
        &mut self,
        f: Value,
        pos: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> Result<(), Flow> {
        match self.bind_call(&f, pos, named)? {
            BoundCall::Fn(idx, args) => {
                let code = Rc::new(self.prog.code_objects[idx as usize].clone());
                self.push_fn_frame(code, args)
            }
            BoundCall::Closure(code_idx, locals) => {
                let code = Rc::new(self.prog.code_objects[code_idx as usize].clone());
                self.frames.push(VFrame {
                    base: self.stack.len(),
                    ip: 0,
                    locals,
                    defers: Vec::new(),
                    code,
                });
                Ok(())
            }
        }
    }

    /// 立即调用并取回结果（map 回调；嵌套执行循环）
    pub fn invoke_now(
        &mut self,
        f: Value,
        pos: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> Result<Value, Flow> {
        let depth = self.frames.len();
        self.call_value_push(f, pos, named)?;
        match self.exec_frames(depth)? {
            FrameOut::Value(v) | FrameOut::ErrVal(v) => Ok(v),
            FrameOut::Yielded => unreachable!("budget=None 不会让出"),
        }
    }

    /// native 后端桥接：压帧执行一个 code object 并取回结果
    /// （对齐 VM step 中 MethodOut::Frame → push_fn_frame → exec_frames 的路径）
    pub fn exec_frame_now(&mut self, code: Rc<CodeObj>, args: Vec<Value>) -> Result<Value, Flow> {
        let depth = self.frames.len();
        self.push_fn_frame(code, args)?;
        match self.exec_frames(depth)? {
            FrameOut::Value(v) | FrameOut::ErrVal(v) => Ok(v),
            FrameOut::Yielded => unreachable!("budget=None 不会让出"),
        }
    }

    /// wasm shim 桥接（闭包版）：调用方 fb 已含全量 locals（call_buf 写入
    /// [captures..., params..., 局部槽...]，对齐 bind_call 的 Closure 路径），
    /// 直接按该 locals 压帧执行——闭包槽位布局参数在 captures 之后，
    /// 不能走 exec_frame_now（其 args 从 slot 0 起，会读错参数位）
    pub fn exec_closure_frame_now(
        &mut self,
        code: Rc<CodeObj>,
        locals: Vec<Value>,
    ) -> Result<Value, Flow> {
        let depth = self.frames.len();
        self.frames.push(VFrame {
            base: self.stack.len(),
            ip: 0,
            locals,
            defers: Vec::new(),
            code,
        });
        match self.exec_frames(depth)? {
            FrameOut::Value(v) | FrameOut::ErrVal(v) => Ok(v),
            FrameOut::Yielded => unreachable!("budget=None 不会让出"),
        }
    }

    /// wasm shim 桥接（defer 版）：defer 与宿主函数共享槽位布局，locals 传入
    /// 宿主帧全量槽位快照，完成后写回（对齐 native run_defers 在共享 fb 上
    /// 直接执行的可见性语义——defer 内对宿主局部的赋值向外可见）。执行循环
    /// 对齐 exec_frames，边界收尾对齐 finish_ret（嵌套 defers LIFO → join-all
    /// → 截栈），差异仅两点：返回值丢弃、ret musts 跳过（defer code object
    /// 无返回约束）。defer 内 Panic/Exit/嵌套边界错误一律吞掉（对齐 VM
    /// exec_defer 的 `Err(_) => break` / interp `let _ =`），残帧现场清理
    pub fn exec_defer_frame_now(&mut self, code: Rc<CodeObj>, locals: &mut [Value]) {
        let depth = self.frames.len();
        self.frames.push(VFrame {
            base: self.stack.len(),
            ip: 0,
            locals: locals.to_vec(),
            defers: Vec::new(),
            code,
        });
        loop {
            match self.step() {
                Ok(Step::Continue) => {}
                Ok(Step::Ret(v, err_side)) if self.frames.len() == depth + 1 => {
                    // defer 帧自身完成（顶帧 = defer 帧）
                    let _ = (v, err_side);
                    self.run_top_defers();
                    let f = self.frames.pop().expect("VM 内部错误：帧栈为空");
                    let _ = self.join_leftover_tasks(&f.locals);
                    self.stack.truncate(f.base);
                    locals.clone_from_slice(&f.locals);
                    return;
                }
                Ok(Step::Ret(v, err_side)) => {
                    // 嵌套调用完成：正常函数边界收尾（错误同样吞掉）
                    if self.finish_ret(v, err_side).is_err() {
                        self.cleanup_frames_to(depth);
                        return;
                    }
                }
                Err(_) => {
                    self.cleanup_frames_to(depth);
                    return;
                }
            }
        }
    }

    /// 弹掉 depth 之上的全部残帧并截栈（defer 吞错路径的现场清理）
    fn cleanup_frames_to(&mut self, depth: usize) {
        while self.frames.len() > depth {
            let f = self.frames.pop().expect("VM 内部错误：帧栈为空");
            self.stack.truncate(f.base);
        }
    }

    // ── 绿色线程调度器（docs/字节码指令集_v0.md §6）──

    /// 为任务建帧但不执行：校验 arity（spawn 点，对齐 interp 立即调用）、
    /// 执行参数级 musts（调用者帧上下文），绑定参数
    fn build_task_frame(&mut self, callee: Value, args: Vec<Value>) -> Result<VFrame, Flow> {
        match callee {
            Value::FnRef(name) => {
                let idx = *self
                    .prog
                    .fns
                    .get(&name)
                    .ok_or_else(|| Flow::Panic(format!("未知函数 {name}")))?;
                let code = Rc::new(self.prog.code_objects[idx as usize].clone());
                if args.len() != code.params.len() {
                    return Err(Flow::Panic(format!(
                        "{} 参数个数不符：期望 {}，实际 {}",
                        code.name,
                        code.params.len(),
                        args.len()
                    )));
                }
                for (p, a) in code.params.iter().zip(&args) {
                    for c in &p.musts {
                        self.apply_must(&code.name, &p.name, a, c)?;
                    }
                }
                let mut locals = args;
                locals.resize(code.n_locals as usize, Value::Unit);
                Ok(VFrame {
                    base: 0,
                    ip: 0,
                    locals,
                    defers: Vec::new(),
                    code,
                })
            }
            Value::VmClosure(c) => {
                let code = Rc::new(self.prog.code_objects[c.code_idx as usize].clone());
                if args.len() != code.params.len() {
                    return Err(Flow::Panic(format!(
                        "闭包参数个数不符：期望 {}，实际 {}",
                        code.params.len(),
                        args.len()
                    )));
                }
                let mut locals = c.captures.clone();
                locals.extend(args);
                locals.resize(code.n_locals as usize, Value::Unit);
                Ok(VFrame {
                    base: 0,
                    ip: 0,
                    locals,
                    defers: Vec::new(),
                    code,
                })
            }
            other => Err(Flow::Panic(format!("不可调用：{}", display(&other)))),
        }
    }

    /// 建任务并返回 TaskHandle（Task(Box(Int(id)))）
    pub fn spawn_task(&mut self, callee: Value, args: Vec<Value>) -> Result<Value, Flow> {
        let frame = self.build_task_frame(callee, args)?;
        let id = self.tasks.len();
        // 决策 #15：任务元数据——命名槽位消费 + 父任务记录（观测只读）
        let name = self.pending_spawn_name.take();
        let parent = self.cur_task;
        self.tasks.push(GreenTask {
            stack: Vec::new(),
            frames: vec![frame],
            state: TaskState::Pending,
            waiters: Vec::new(),
            name,
            parent,
            blocked_on: None,
        });
        Ok(Value::Task(Box::new(Value::Int(id as i64))))
    }

    /// SpawnName 指令落点（决策 #15）：栈顶 String 写入命名槽位
    pub fn set_spawn_name_value(&mut self, v: Value) -> Result<(), Flow> {
        match v {
            Value::Str(s) => {
                self.pending_spawn_name = Some(s);
                Ok(())
            }
            other => Err(Flow::Panic(format!(
                "spawn 的 name 实参须为 String，得到 {}",
                display(&other)
            ))),
        }
    }

    /// 任务状态观测（决策 #15）：task.status() → TaskStatus 内建枚举值
    fn task_status_value(&self, id: i64) -> Result<Value, Flow> {
        let t = self
            .tasks
            .get(id as usize)
            .ok_or_else(|| Flow::Panic(format!("VM 内部错误：任务不存在（id={id}）")))?;
        let variant = match t.state {
            TaskState::Pending => "Running",
            TaskState::Blocked => "Blocked",
            TaskState::Done(_) => "Done",
            TaskState::Cancelled => "Cancelled",
            TaskState::Panicked(_) => "Failed",
        };
        Ok(Value::enum_variant("TaskStatus", variant, vec![]))
    }

    /// 任务树文本渲染（决策 #15）：concurrent.dump()。
    /// main 为根；子任务按创建序缩进树形；状态含阻塞原因标注（Blocked: channel 等）。
    fn dump_tasks(&self) -> Value {
        fn status_text(t: &GreenTask) -> String {
            match &t.state {
                TaskState::Pending => "Running".into(),
                TaskState::Blocked => match &t.blocked_on {
                    Some(r) => format!("Blocked: {r}"),
                    None => "Blocked".into(),
                },
                TaskState::Done(_) => "Done".into(),
                TaskState::Cancelled => "Cancelled".into(),
                TaskState::Panicked(_) => "Failed".into(),
            }
        }
        fn display_name(t: &GreenTask, id: usize) -> String {
            match &t.name {
                Some(n) => n.clone(),
                None => format!("task#{id}"),
            }
        }
        fn render(
            tasks: &[GreenTask],
            children: &HashMap<usize, Vec<usize>>,
            id: usize,
            prefix: &str,
            out: &mut String,
        ) {
            let kids = children.get(&id).cloned().unwrap_or_default();
            for (k, &c) in kids.iter().enumerate() {
                let last = k == kids.len() - 1;
                let glyph = if last { "└─ " } else { "├─ " };
                let t = &tasks[c];
                out.push_str(&format!(
                    "{prefix}{glyph}{} ({})\n",
                    display_name(t, c),
                    status_text(t)
                ));
                let child_prefix = format!("{prefix}{}", if last { "   " } else { "│  " });
                render(tasks, children, c, &child_prefix, out);
            }
        }

        let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut roots: Vec<usize> = Vec::new();
        for (id, t) in self.tasks.iter().enumerate() {
            match t.parent {
                // main（非任务上下文）spawn 的任务 parent=None → 顶层子节点
                None => roots.push(id),
                Some(p) => children.entry(p).or_default().push(id),
            }
        }
        let mut out = String::from("main (Running)\n");
        for (k, &r) in roots.iter().enumerate() {
            let last = k == roots.len() - 1;
            let glyph = if last { "└─ " } else { "├─ " };
            let t = &self.tasks[r];
            out.push_str(&format!(
                "{glyph}{} ({})\n",
                display_name(t, r),
                status_text(t)
            ));
            let child_prefix = if last { "   " } else { "│  " };
            render(&self.tasks, &children, r, child_prefix, &mut out);
        }
        Value::Str(out)
    }

    /// 跑任务 id 至多 slice_budget 步；返回是否完成。
    /// 任务体 Panic/Exit 照常传播（对齐 interp 顺序语义：spawn 即刻求值）
    fn run_task_slice(&mut self, id: usize, slice_budget: u64) -> Result<bool, Flow> {
        let (tstack, tframes) = {
            let t = self
                .tasks
                .get_mut(id)
                .ok_or_else(|| Flow::Panic("VM 内部错误：任务不存在".into()))?;
            (std::mem::take(&mut t.stack), std::mem::take(&mut t.frames))
        };
        let s = std::mem::replace(&mut self.stack, tstack);
        let f = std::mem::replace(&mut self.frames, tframes);
        let saved_budget = self.budget;
        self.budget = Some(slice_budget);
        self.cur_task = Some(id);
        let r = self.exec_frames(0);
        self.cur_task = None;
        self.budget = saved_budget;
        let nstack = std::mem::replace(&mut self.stack, s);
        let nframes = std::mem::replace(&mut self.frames, f);
        let t = self
            .tasks
            .get_mut(id)
            .ok_or_else(|| Flow::Panic("VM 内部错误：任务不存在".into()))?;
        t.stack = nstack;
        t.frames = nframes;
        match r {
            Ok(FrameOut::Value(v)) | Ok(FrameOut::ErrVal(v)) => {
                t.state = TaskState::Done(v);
                let waiters = std::mem::take(&mut t.waiters);
                for wid in waiters {
                    if let Some(w) = self.tasks.get_mut(wid) {
                        if matches!(w.state, TaskState::Blocked) {
                            w.state = TaskState::Pending;
                        }
                    }
                }
                Ok(true)
            }
            Ok(FrameOut::Yielded) => Ok(false),
            Err(Flow::Blocked) => {
                // Channel 阻塞点停车（示例 4 / 决策 #12）：现场完整保留
                // （栈已复原、ip 未越过当前指令），等待登记方唤醒后重跑当前指令
                t.state = TaskState::Blocked;
                Ok(false)
            }
            Err(Flow::Panic(msg)) => {
                // 任务体 Panic：ip 已越过出错指令、栈失衡，现场不可恢复——
                // 清空并记录 Panicked；错误向上传播（join 点收到同一错误）
                t.state = TaskState::Panicked(msg.clone());
                t.frames.clear();
                t.stack.clear();
                let waiters = std::mem::take(&mut t.waiters);
                for wid in waiters {
                    if let Some(w) = self.tasks.get_mut(wid) {
                        if matches!(w.state, TaskState::Blocked) {
                            w.state = TaskState::Pending;
                        }
                    }
                }
                Err(Flow::Panic(msg))
            }
            Err(e) => {
                // Exit 等：终止任务现场，向上传播（Exit 将终止整个运行）
                t.state = TaskState::Panicked(String::new());
                t.frames.clear();
                t.stack.clear();
                Err(e)
            }
        }
    }

    /// 调度任务 id 到完成或配额耗尽。
    /// 返回 Ok(Some(join 结果)) 或 Ok(None) = 配额耗尽（Elapsed）。
    /// join 结果：任务体值是 Result 原样，否则包为 Ok
    pub fn schedule_join(&mut self, id: usize, budget: Option<u64>) -> Result<Option<Value>, Flow> {
        let mut remaining = budget;
        loop {
            let state = self
                .tasks
                .get(id)
                .map(|t| t.state.clone())
                .ok_or_else(|| Flow::Panic("VM 内部错误：任务不存在".into()))?;
            match state {
                TaskState::Pending => {
                    let slice = match remaining {
                        None => u64::MAX,
                        Some(0) => return Ok(None),
                        Some(r) => r,
                    };
                    self.run_task_slice(id, slice)?;
                    if let Some(r) = &mut remaining {
                        *r = r.saturating_sub(slice);
                    }
                }
                TaskState::Blocked => {
                    // 示例 4 / 决策 #12：任务停在 Channel 阻塞点——自旋运行其他任务
                    // 推进（发送方可能就在其中）；无任务可跑 → 死锁；join_timeout
                    // 的预算随自旋轮次消耗，避免永久阻塞永不 Elapsed
                    if !self.spin_run_others()? {
                        return Err(Flow::Panic(
                            "join 死锁：任务阻塞在 Channel 上且无其他可运行任务".into(),
                        ));
                    }
                    if let Some(r) = &mut remaining {
                        *r = r.saturating_sub(Self::SELECT_SLICE_STEPS);
                    }
                }
                _ => break,
            }
        }
        let t = self
            .tasks
            .get_mut(id)
            .ok_or_else(|| Flow::Panic("VM 内部错误：任务不存在".into()))?;
        match &t.state {
            TaskState::Done(v) => {
                let v = v.clone();
                if matches!(&v, Value::EnumVariant(ev) if ev.enum_name == "Result") {
                    Ok(Some(v))
                } else {
                    Ok(Some(Value::result_ok(v)))
                }
            }
            TaskState::Cancelled => Ok(Some(Value::result_err(Value::join_cancelled()))),
            TaskState::Panicked(msg) => Err(Flow::Panic(msg.clone())),
            _ => unreachable!("循环退出时任务必已收尾"),
        }
    }

    /// select 自旋切片步数（阻塞等待时每个可运行任务一次的配额）
    const SELECT_SLICE_STEPS: u64 = 10_000;

    /// select 轮询（示例 4 / 决策 #12）：slots 为各臂接收者（Channel/Task）槽位，
    /// 返回就绪臂序 k；无就绪且有 default → -1。无就绪无 default：
    /// - main 上下文：自旋运行其他任务切片后重探（main 不可停车——没有调度方会唤醒它）；
    ///   无任务可跑 → 死锁 Panic；
    /// - 任务上下文：先自旋一轮；仍无进展且所有未就绪臂均为可停车臂
    ///   （recv 臂 → 登记通道等待表；join 臂 → 登记任务等待表）→ 停车
    ///   （Err(Flow::Blocked)，ip 未越过当前指令，唤醒后重跑 SelectPoll 重探）。
    /// pub 桥接：native/wasm helper h_select_poll 复用（对齐 spawn 先例）
    pub fn select_poll(&mut self, slots: &[u16], has_default: bool) -> Result<i64, Flow> {
        let vals: Vec<Value> = slots
            .iter()
            .map(|s| {
                self.frames
                    .last()
                    .unwrap()
                    .locals
                    .get(*s as usize)
                    .cloned()
                    .unwrap_or(Value::Unit)
            })
            .collect();
        loop {
            for (k, v) in vals.iter().enumerate() {
                if self.op_ready(v)? {
                    return Ok(k as i64);
                }
            }
            if has_default {
                return Ok(-1);
            }
            if self.spin_run_others()? {
                continue;
            }
            if self.cur_task.is_none() {
                return Err(Flow::Panic(
                    "select 死锁：无就绪臂且无其他可运行任务（发送方/被 join 任务已全部退出？）"
                        .into(),
                ));
            }
            // 任务上下文停车：登记各未就绪臂的等待表，任一变更唤醒本任务重探
            // （rendezvous recv 臂同时登记 recv_waiting，发送方据此握手交付）
            let me = self.cur_task.unwrap();
            for v in vals.iter() {
                match v {
                    Value::Channel(ch) => {
                        let mut st = ch.borrow_mut();
                        if !st.recv_ready() {
                            st.waiting.push(me);
                            if st.cap == 0 {
                                st.recv_waiting += 1;
                            }
                        }
                    }
                    Value::Task(t) => {
                        let id = match &**t {
                            Value::Int(i) if *i >= 0 => *i as usize,
                            _ => continue, // 即时 Task 恒就绪，不会走到停车
                        };
                        self.tasks[id].waiters.push(me);
                    }
                    _ => {}
                }
            }
            self.park_rollback_ip();
            let me = self.cur_task.unwrap();
            self.tasks[me].blocked_on = Some("select".into());
            return Err(Flow::Blocked);
        }
    }

    /// 臂就绪性探测（不取值，正式取值在臂体重跑 op——协作式调度下刚探测过必成功）：
    /// recv = 有缓冲值或已关闭；join = 任务已收尾（Done/Cancelled/Panicked，
    /// 后两者 join 返回 Err(Cancelled)/Panic 传播）
    fn op_ready(&self, v: &Value) -> Result<bool, Flow> {
        match v {
            Value::Channel(ch) => Ok(ch.borrow().recv_ready()),
            Value::Task(t) => match &**t {
                Value::Int(i) if *i >= 0 => Ok(matches!(
                    self.tasks.get(*i as usize).map(|t| &t.state),
                    Some(TaskState::Done(_) | TaskState::Cancelled | TaskState::Panicked(_))
                )),
                _ => Ok(true), // 即时 Task（非调度器任务）：结果已静态持有
            },
            other => Err(Flow::Panic(format!(
                "select 臂接收者应为 Channel 或 Task，得到 {}",
                display(other)
            ))),
        }
    }

    /// 自旋一轮：运行所有可运行任务各一切片（阻塞等待的推进手段）。
    /// 返回是否有任务被运行。当前执行中任务的帧在 self 上（tasks[].frames 已被
    /// run_task_slice 取走），自然跳过
    fn spin_run_others(&mut self) -> Result<bool, Flow> {
        let mut ran = false;
        for id in 0..self.tasks.len() {
            let runnable = self
                .tasks
                .get(id)
                .map(|t| matches!(t.state, TaskState::Pending) && !t.frames.is_empty())
                .unwrap_or(false);
            if runnable {
                self.run_task_slice(id, Self::SELECT_SLICE_STEPS)?;
                ran = true;
            }
        }
        Ok(ran)
    }

    /// 通道变更（send 入队 / recv 出队 / close）后唤醒停车在本通道上的任务。
    /// 过度唤醒无害——被唤醒任务重探后若仍不满足会再次停车登记
    fn wake_channel(&mut self, ch: &Rc<RefCell<ChannelState>>) {
        let ids: Vec<usize> = ch.borrow_mut().waiting.drain(..).collect();
        for wid in ids {
            if let Some(w) = self.tasks.get_mut(wid) {
                if matches!(w.state, TaskState::Blocked) {
                    w.state = TaskState::Pending;
                }
            }
        }
    }

    /// 停车前回退 ip：step 取指时已 +1，停车需重跑当前指令
    /// （CallMethod / SelectPoll 均为单槽指令）
    fn park_rollback_ip(&mut self) {
        let f = self.frames.last_mut().unwrap();
        f.ip = f.ip.saturating_sub(1);
    }

    // ── 指令分派 ──

    fn step(&mut self) -> Result<Step, Flow> {
        let code = self
            .frames
            .last()
            .expect("VM 内部错误：帧栈为空")
            .code
            .clone();
        let ip = self.frames.last().unwrap().ip;
        if ip >= code.code.len() {
            return Err(Flow::Panic(format!(
                "VM 内部错误：{} 指令越界（缺 Ret）",
                code.name
            )));
        }
        let instr = code.code[ip].clone();
        self.frames.last_mut().unwrap().ip = ip + 1;

        match instr {
            Instr::PushConst(c) => {
                let v = self.const_value(c);
                self.stack.push(v);
            }
            Instr::PushLocal(s) => {
                let v = self
                    .frames
                    .last()
                    .unwrap()
                    .locals
                    .get(s as usize)
                    .cloned()
                    .unwrap_or(Value::Unit);
                self.stack.push(v);
            }
            Instr::StoreLocal(s) => {
                let v = self.stack.pop().expect("VM 内部错误：栈下溢");
                let n = self.frames.len();
                let f = self.frames.last_mut().unwrap();
                if (s as usize) >= f.locals.len() {
                    f.locals.resize(s as usize + 1, Value::Unit);
                }
                f.locals[s as usize] = v;
                let _ = n;
            }
            Instr::PushFn(c) => {
                let name = self.const_name(c);
                self.stack.push(Value::FnRef(name));
            }
            Instr::PushBare(k) => {
                self.stack.push(match k {
                    0 => Value::option_none(),
                    1 => Value::join_elapsed(),
                    _ => Value::join_cancelled(),
                });
            }
            Instr::PushUnit => self.stack.push(Value::Unit),
            Instr::Pop => {
                self.stack.pop().expect("VM 内部错误：栈下溢");
            }
            Instr::Dup => {
                let v = self.stack.last().expect("VM 内部错误：栈下溢").clone();
                self.stack.push(v);
            }

            Instr::Add | Instr::Sub | Instr::Mul | Instr::Div | Instr::Rem => {
                let op = match instr {
                    Instr::Add => BinOp::Add,
                    Instr::Sub => BinOp::Sub,
                    Instr::Mul => BinOp::Mul,
                    Instr::Div => BinOp::Div,
                    _ => BinOp::Rem,
                };
                let r = self.stack.pop().expect("VM 内部错误：栈下溢");
                let l = self.stack.pop().expect("VM 内部错误：栈下溢");
                let v = apply_binop(op, &l, &r)?;
                self.stack.push(v);
            }
            Instr::Neg => {
                let v = self.stack.pop().expect("VM 内部错误：栈下溢");
                match v {
                    Value::Int(n) => self.stack.push(Value::Int(-n)),
                    Value::Float(f) => self.stack.push(Value::Float(-f)),
                    other => return Err(Flow::Panic(format!("无法取负：{}", display(&other)))),
                }
            }
            Instr::Not => {
                // C5 批：逻辑非，非 Bool → Panic（文案与 interp 逐字一致）
                let v = self.stack.pop().expect("VM 内部错误：栈下溢");
                match v {
                    Value::Bool(b) => self.stack.push(Value::Bool(!b)),
                    other => return Err(Flow::Panic(format!("无法取非：{}", display(&other)))),
                }
            }
            Instr::Cmp(k) => {
                let op = match k {
                    0 => BinOp::Eq,
                    1 => BinOp::Ne,
                    2 => BinOp::Lt,
                    3 => BinOp::Le,
                    4 => BinOp::Gt,
                    _ => BinOp::Ge,
                };
                let r = self.stack.pop().expect("VM 内部错误：栈下溢");
                let l = self.stack.pop().expect("VM 内部错误：栈下溢");
                let v = apply_binop(op, &l, &r)?;
                self.stack.push(v);
            }

            Instr::Jump(t) => self.jump(t),
            Instr::JumpIfFalse { target, kind } => {
                let v = self.stack.pop().expect("VM 内部错误：栈下溢");
                match v {
                    Value::Bool(false) => self.jump(target),
                    Value::Bool(true) => {}
                    other => {
                        let kind_txt = match kind {
                            1 => "guard 条件应为 Bool，得到 ",
                            2 => "while 条件应为 Bool，得到 ",
                            _ => "if 条件应为 Bool，得到 ",
                        };
                        return Err(Flow::Panic(format!("{kind_txt}{}", display(&other))));
                    }
                }
            }
            Instr::OrJump(target) => {
                let matched = match self.stack.last().expect("VM 内部错误：栈下溢") {
                    // or 短路布尔（决策 #4 后仅 Bool；Option 回退走 OrElseJump）
                    Value::Bool(true) => OrOut::KeepTrue,
                    Value::Bool(false) => OrOut::Fall,
                    other => {
                        return Err(Flow::Panic(format!(
                            "or 左侧应为 Bool，得到 {}",
                            display(other)
                        )))
                    }
                };
                match matched {
                    OrOut::KeepTrue => self.jump(target),
                    OrOut::Fall => {
                        self.stack.pop();
                    }
                    OrOut::Some(_) => unreachable!("OrJump 不产生 Some 路径"),
                }
            }
            Instr::OrElseJump(target) => {
                let matched = match self.stack.last().expect("VM 内部错误：栈下溢") {
                    // orelse（决策 #4）：Some → 载荷跳转；None → 弹出继续
                    Value::EnumVariant(ev) if ev.enum_name == "Option" => {
                        if ev.variant == "Some" && ev.payload.len() == 1 {
                            OrOut::Some(ev.payload[0].clone())
                        } else {
                            OrOut::Fall
                        }
                    }
                    other => {
                        return Err(Flow::Panic(format!(
                            "orelse 左侧应为 Option，得到 {}",
                            display(other)
                        )))
                    }
                };
                match matched {
                    OrOut::Some(p) => {
                        self.stack.pop();
                        self.stack.push(p);
                        self.jump(target);
                    }
                    OrOut::Fall => {
                        self.stack.pop();
                    }
                    OrOut::KeepTrue => unreachable!("OrElseJump 不产生 Bool 路径"),
                }
            }
            Instr::AndJump(target) => {
                let v = self.stack.last().expect("VM 内部错误：栈下溢").clone();
                match v {
                    Value::Bool(false) => self.jump(target),
                    Value::Bool(true) => {
                        self.stack.pop();
                    }
                    other => {
                        return Err(Flow::Panic(format!(
                            "and 左侧应为 Bool，得到 {}",
                            display(&other)
                        )))
                    }
                }
            }
            Instr::Question { err_slot, epilogue } => {
                let v = self.stack.pop().expect("VM 内部错误：栈下溢");
                if let Some(p) = v.ok_payload() {
                    let p = p.clone();
                    self.stack.push(p);
                } else if v.is_err_side() {
                    // From 收敛（决策 #19，对齐 interp convert_err_via_from）：
                    // 载荷类型与当前函数错误类型不一致时，经 impl From[X] for E 转换后再传播
                    let code = self.frames.last().unwrap().code.clone();
                    let v = self.convert_err_via_from(v, &code)?;
                    let f = self.frames.last_mut().unwrap();
                    if (err_slot as usize) >= f.locals.len() {
                        f.locals.resize(err_slot as usize + 1, Value::Unit);
                    }
                    f.locals[err_slot as usize] = v;
                    self.jump(epilogue);
                } else {
                    return Err(Flow::Panic(format!(
                        "? 仅作用于 Result/Option，得到 {}",
                        display(&v)
                    )));
                }
            }
            Instr::GuardPayload { slot, fail } => {
                let v = self
                    .frames
                    .last()
                    .unwrap()
                    .locals
                    .get(slot as usize)
                    .cloned()
                    .expect("VM 内部错误：guard 隐藏槽缺失");
                if v.is_err_side() {
                    self.jump(fail);
                } else if let Some(p) = v.ok_payload() {
                    let p = p.clone();
                    self.stack.push(p);
                } else {
                    return Err(Flow::Panic(format!(
                        "guard let 目标应为 Result/Option，得到 {}",
                        display(&v)
                    )));
                }
            }
            Instr::Ret | Instr::RetErr => {
                let v = self.stack.pop().expect("VM 内部错误：栈下溢");
                let err_side = matches!(instr, Instr::RetErr);
                return Ok(Step::Ret(v, err_side));
            }
            Instr::Panic(c) => {
                let m = self.const_str(c);
                return Err(Flow::Panic(m));
            }
            Instr::PanicShow { slot, prefix } => {
                let v = self
                    .frames
                    .last()
                    .unwrap()
                    .locals
                    .get(slot as usize)
                    .cloned()
                    .unwrap_or(Value::Unit);
                let p = self.const_str(prefix);
                return Err(Flow::Panic(format!("{p}{}", display(&v))));
            }

            // ── FFI（决策 #16~#26）──
            Instr::PushPy(alias) => {
                let n = self.const_name(alias);
                let v = self
                    .py_modules
                    .get(&n)
                    .cloned()
                    .ok_or_else(|| Flow::Panic(format!("未知 Py 模块 {n}")))?;
                self.stack.push(v);
            }
            Instr::AsPy { class } => {
                let cls = self.const_name(class);
                let recv = self.stack.pop().expect("VM 内部错误：栈下溢");
                if let Value::PyHandle(_) = recv {
                    // FFI：isinstance 下转 → Option[T]（决策 #18，对齐 interp）
                    let full = self
                        .dyi
                        .resolve_class(&cls)
                        .ok_or_else(|| Flow::Panic(format!("as[{cls}]() 类未在 .dyi 接口声明")))?;
                    let v = dyad_interp::py::downcast(&recv, &full).map_err(Flow::Panic)?;
                    self.stack.push(v);
                } else {
                    // 非 Py 句柄接收者回落普通方法分派（对齐 interp Expr::Method 行为）
                    match self.call_method(recv, "as", Vec::new(), Vec::new())? {
                        MethodOut::Value(v) => self.stack.push(v),
                        MethodOut::Frame(idx, args) => self.push_fn_frame(
                            Rc::new(self.prog.code_objects[idx as usize].clone()),
                            args,
                        )?,
                        MethodOut::Closure(idx, locals) => {
                            // 闭包布局（captures+params+…）整块压帧；as 路径实际不可达
                            let code = Rc::new(self.prog.code_objects[idx as usize].clone());
                            self.frames.push(VFrame {
                                base: self.stack.len(),
                                ip: 0,
                                locals,
                                defers: Vec::new(),
                                code,
                            });
                        }
                    }
                }
            }

            Instr::MakeList(n) => {
                let items = self.pop_n(n as usize);
                self.stack.push(Value::List(Rc::new(RefCell::new(items))));
            }
            Instr::MakeTuple(n) => {
                let items = self.pop_n(n as usize);
                // C14：`()` 即 Unit 字面量（对齐 interp / native-wasm h_make_tuple）
                if items.is_empty() {
                    self.stack.push(Value::Unit);
                } else {
                    self.stack.push(Value::Tuple(items));
                }
            }
            Instr::MakeMap { keys } => {
                // RFC-0009：按源序配对；BTreeMap 键有序，重复键后写覆盖
                let values = self.pop_n(keys.len());
                let mut m = std::collections::BTreeMap::new();
                for (k, v) in keys.iter().zip(values) {
                    m.insert(MapKey::Str(self.const_str(*k)), v);
                }
                self.stack.push(Value::Map(Rc::new(RefCell::new(m))));
            }
            Instr::MakeRange { inclusive } => {
                let t = self.stack.pop().expect("VM 内部错误：栈下溢");
                let f = self.stack.pop().expect("VM 内部错误：栈下溢");
                let Value::Int(f) = f else {
                    return Err(Flow::Panic("range 起点应为 Int".into()));
                };
                let Value::Int(t) = t else {
                    return Err(Flow::Panic("range 终点应为 Int".into()));
                };
                self.stack.push(Value::Range(f, t, inclusive));
            }
            // 开区间 range 表达式的起点校验（对齐 interp）：
            // 非 Int → Panic 原文；Int → 压回，由后续 Pop+Panic 报「开区间不支持迭代」
            Instr::CheckInt(c) => {
                let v = self.stack.pop().expect("VM 内部错误：栈下溢");
                if matches!(v, Value::Int(_)) {
                    self.stack.push(v);
                } else {
                    return Err(Flow::Panic(self.const_str(c)));
                }
            }
            Instr::MakeStruct {
                name,
                fields,
                has_pos,
            } => {
                let values = self.pop_n(fields.len());
                let sname = self.const_name(name);
                let field_names: Vec<String> = fields.iter().map(|f| self.const_name(*f)).collect();
                let v = self.make_struct(&sname, &field_names, values, has_pos)?;
                self.stack.push(v);
            }
            Instr::MakeVariant {
                enum_,
                variant,
                argc,
            } => {
                let payload = self.pop_n(argc as usize);
                let ename = self.const_name(enum_);
                let vname = self.const_name(variant);
                let arity = self
                    .prog
                    .enums
                    .get(&ename)
                    .and_then(|vs| vs.iter().find(|(v, _, _)| v == &vname))
                    .map(|(_, a, _)| *a)
                    .unwrap_or(argc as usize);
                if payload.len() != arity {
                    return Err(Flow::Panic(format!(
                        "{vname} 参数个数不符：期望 {arity}，实际 {}",
                        payload.len()
                    )));
                }
                self.stack.push(Value::enum_variant(ename, vname, payload));
            }
            Instr::StrBuild { lits, n_interp } => {
                let parts = self.pop_n(n_interp as usize);
                let mut out = String::new();
                for (i, seg) in lits.iter().enumerate() {
                    out.push_str(&self.const_str(*seg));
                    if i < n_interp as usize {
                        out.push_str(&display(&parts[i]));
                    }
                }
                self.stack.push(Value::Str(out));
            }
            Instr::GetField(name) => {
                let recv = self.stack.pop().expect("VM 内部错误：栈下溢");
                let n = self.const_name(name);
                match &recv {
                    Value::Struct(inst) => {
                        let v = inst
                            .borrow()
                            .get_cloned(&n)
                            .ok_or_else(|| Flow::Panic(format!("无字段 {n}")))?;
                        self.stack.push(v);
                    }
                    // C8 批：元组下标字段 .0/.1/…（文案与 interp/helper 逐字一致）
                    Value::Tuple(vs) => match n.parse::<usize>() {
                        Ok(i) => {
                            let v = vs.get(i).cloned().ok_or_else(|| {
                                Flow::Panic(format!("下标越界：{i}（元组长度 {}）", vs.len()))
                            })?;
                            self.stack.push(v);
                        }
                        Err(_) => {
                            return Err(Flow::Panic(format!("元组字段须为非负整数下标：{n}")))
                        }
                    },
                    // FFI：Py 句柄 getattr（transformers.AutoTokenizer 属性链，决策 #18）
                    Value::PyHandle(_) => {
                        let v = dyad_interp::py::get_attr(&recv, &n).map_err(Flow::Panic)?;
                        self.stack.push(v);
                    }
                    // MutexGuard.v（决策 #13）：guard 直取内值（引用类型共享底层）
                    Value::MutexGuard(st) if n == "v" => {
                        let v = st.borrow().value.clone();
                        self.stack.push(v);
                    }
                    Value::MutexGuard(_) => {
                        return Err(Flow::Panic(format!(
                            "MutexGuard 无字段 {n}（仅 .v 直取内值）"
                        )))
                    }
                    other => {
                        return Err(Flow::Panic(format!(
                            "不能访问非 struct 值的字段：{}.{}",
                            display(other),
                            n
                        )))
                    }
                }
            }
            Instr::SetField(name) => {
                let recv = self.stack.pop().expect("VM 内部错误：栈下溢");
                let value = self.stack.pop().expect("VM 内部错误：栈下溢");
                let n = self.const_name(name);
                match recv {
                    Value::Struct(inst) => {
                        let sname = inst.borrow().name().to_string();
                        self.check_field_musts(&sname, &n, &value)?;
                        if !inst.borrow_mut().set(&n, value) {
                            return Err(Flow::Panic(format!("{sname} 无字段 {n}")));
                        }
                    }
                    other => {
                        return Err(Flow::Panic(format!(
                            "不能对非 struct 值赋字段：{}",
                            display(&other)
                        )))
                    }
                }
                self.stack.push(Value::Unit);
            }
            Instr::IndexGet => {
                let i = self.stack.pop().expect("VM 内部错误：栈下溢");
                let r = self.stack.pop().expect("VM 内部错误：栈下溢");
                match (&r, &i) {
                    (Value::List(l), Value::Int(n)) => {
                        let items = l.borrow();
                        let n = *n;
                        if n < 0 || n as usize >= items.len() {
                            return Err(Flow::Panic(format!(
                                "下标越界：{n}（长度 {}）",
                                items.len()
                            )));
                        }
                        let v = items[n as usize].clone();
                        self.stack.push(v);
                    }
                    (Value::Map(m), _) => {
                        let k = MapKey::from_value(&i).map_err(Flow::Panic)?;
                        let v =
                            m.borrow().get(&k).cloned().ok_or_else(|| {
                                Flow::Panic(format!("Map 无键 {}", k.display_key()))
                            })?;
                        self.stack.push(v);
                    }
                    // FFI：Py 句柄下标（决策 #18）
                    (Value::PyHandle(_), _) => {
                        let v = dyad_interp::py::get_item(&r, &i).map_err(Flow::Panic)?;
                        self.stack.push(v);
                    }
                    _ => {
                        return Err(Flow::Panic(format!(
                            "不支持下标访问：{}[{}]",
                            display(&r),
                            display(&i)
                        )))
                    }
                }
            }
            Instr::IndexSet => {
                let i = self.stack.pop().expect("VM 内部错误：栈下溢");
                let r = self.stack.pop().expect("VM 内部错误：栈下溢");
                let value = self.stack.pop().expect("VM 内部错误：栈下溢");
                match (&r, &i) {
                    (Value::List(l), Value::Int(n)) => {
                        let mut items = l.borrow_mut();
                        let n = *n;
                        if n < 0 || n as usize >= items.len() {
                            return Err(Flow::Panic(format!(
                                "下标越界：{n}（长度 {}）",
                                items.len()
                            )));
                        }
                        items[n as usize] = value;
                    }
                    (Value::Map(m), _) => {
                        let k = MapKey::from_value(&i).map_err(Flow::Panic)?;
                        m.borrow_mut().insert(k, value);
                    }
                    _ => {
                        return Err(Flow::Panic(format!(
                            "不支持下标赋值：{}[{}]",
                            display(&r),
                            display(&i)
                        )))
                    }
                }
            }

            Instr::Call { code, argc } => {
                let args = self.pop_n(argc as usize);
                let callee = Rc::new(self.prog.code_objects[code as usize].clone());
                self.push_fn_frame(callee, args)?;
            }
            Instr::CallIndirect { argc, names } => {
                let named_vals = self.pop_n(names.len());
                let pos = self.pop_n(argc as usize);
                let f = self.stack.pop().expect("VM 内部错误：栈下溢");
                let named: Vec<(String, Value)> = named_vals
                    .into_iter()
                    .zip(names.iter())
                    .map(|(v, n)| (self.const_name(*n), v))
                    .collect();
                if let Value::PyHandle(_) = &f {
                    // FFI：Py 句柄间接调用（决策 #18）——成功 → Ok 包装（checker 契约
                    // Result[Py, PyError]）；异常 → 当前函数返回 Err(PyError)
                    match dyad_interp::py::call_value(&f, &pos, &named) {
                        Ok(r) => self.stack.push(Value::result_ok(r)),
                        Err(e) => return Ok(Step::Ret(Value::result_err(e), true)),
                    }
                } else {
                    self.call_value_push(f, pos, named)?;
                }
            }
            Instr::CallMethod { name, argc, names } => {
                let named_vals = self.pop_n(names.len());
                let pos = self.pop_n(argc as usize);
                let recv = self.stack.pop().expect("VM 内部错误：栈下溢");
                let n = self.const_name(name);
                let named: Vec<(String, Value)> = named_vals
                    .into_iter()
                    .zip(names.iter())
                    .map(|(v, n)| (self.const_name(*n), v))
                    .collect();
                if let Value::PyHandle(_) = recv {
                    // FFI：Py 句柄方法调用 → getattr(name) + call（kwargs 透传，决策 #26）；
                    // throws 按 .dyi 方法池首个声明包装 Ok；异常 → 当前函数返回 Err(PyError)
                    //（对齐 interp Flow::Err 到函数边界）
                    match self.py_call_method(recv, &n, pos, named) {
                        Ok(v) => self.stack.push(v),
                        Err(Flow::Err(v)) => return Ok(Step::Ret(v, true)),
                        Err(e) => return Err(e),
                    }
                } else {
                    match self.call_method(recv, &n, pos, named)? {
                        MethodOut::Value(v) => self.stack.push(v),
                        MethodOut::Frame(idx, args) => self.push_fn_frame(
                            Rc::new(self.prog.code_objects[idx as usize].clone()),
                            args,
                        )?,
                        MethodOut::Closure(idx, locals) => {
                            // C10：fn 字段闭包按完整槽位压帧（captures+params+…）
                            let code = Rc::new(self.prog.code_objects[idx as usize].clone());
                            self.frames.push(VFrame {
                                base: self.stack.len(),
                                ip: 0,
                                locals,
                                defers: Vec::new(),
                                code,
                            });
                        }
                    }
                }
            }
            Instr::CallPy { path, argc, names } => {
                // FFI：py 模块前缀调用（决策 #16/#18/#19，对齐 interp）
                let named_vals = self.pop_n(names.len());
                let pos = self.pop_n(argc as usize);
                let p = self.const_name(path);
                let named: Vec<(String, Value)> = named_vals
                    .into_iter()
                    .zip(names.iter())
                    .map(|(v, n)| (self.const_name(*n), v))
                    .collect();
                match self.exec_call_py(&p, pos, named) {
                    Ok(v) => self.stack.push(v),
                    Err(Flow::Err(v)) => return Ok(Step::Ret(v, true)),
                    Err(e) => return Err(e),
                }
            }
            Instr::CallBuiltin { path, argc } => {
                let args = self.pop_n(argc as usize);
                let p = self.const_name(path);
                if let Some(v) = self.builtin_call(&p, args)? {
                    self.stack.push(v);
                }
            }
            Instr::MakeClosure { code, captures } => {
                let vals: Vec<Value> = captures
                    .iter()
                    .map(|s| {
                        self.frames
                            .last()
                            .unwrap()
                            .locals
                            .get(*s as usize)
                            .cloned()
                            .unwrap_or(Value::Unit)
                    })
                    .collect();
                self.stack.push(Value::VmClosure(Rc::new(VmClosureVal {
                    code_idx: code,
                    captures: vals,
                })));
            }
            Instr::SpawnSeq => {
                let v = self.stack.pop().expect("VM 内部错误：栈下溢");
                // 闭包 → 绿色线程任务（延迟执行）；其他值 → 即时 Task(join 原样返回)
                let h = if let Value::VmClosure(c) = v {
                    self.spawn_task(Value::VmClosure(c), Vec::new())?
                } else {
                    Value::Task(Box::new(v))
                };
                self.stack.push(h);
            }
            Instr::SpawnCall { argc } => {
                let args = self.pop_n(argc as usize);
                let callee = self.stack.pop().expect("VM 内部错误：栈下溢");
                // spawn 调用糖：被调 + 实参在 spawn 时求值/校验，任务体延迟执行
                let h = self.spawn_task(callee, args)?;
                self.stack.push(h);
            }
            Instr::SpawnName => {
                // 决策 #15：栈顶 String → 命名槽位（下一个 spawn_task 消费）
                let v = self.stack.pop().expect("VM 内部错误：栈下溢");
                self.set_spawn_name_value(v)?;
            }
            Instr::RegisterDefer(d) => {
                self.frames.last_mut().unwrap().defers.push(d);
            }

            Instr::SelectPoll { slots, has_default } => {
                // select 轮询（示例 4 / 决策 #12）：就绪臂序压栈，-1 = default；
                // 无就绪且无 default → 自旋运行其他任务切片（协作式阻塞等待）
                let k = self.select_poll(&slots, has_default)?;
                self.stack.push(Value::Int(k));
            }

            Instr::MatchVariant {
                slot,
                name,
                n,
                fail,
            } => {
                let v = self
                    .frames
                    .last()
                    .unwrap()
                    .locals
                    .get(slot as usize)
                    .cloned()
                    .unwrap_or(Value::Unit);
                let nme = self.const_name(name);
                match v {
                    Value::EnumVariant(ev)
                        if ev.variant == nme && ev.payload.len() == n as usize =>
                    {
                        for p in ev.payload.iter() {
                            self.stack.push(p.clone());
                        }
                    }
                    _ => self.jump(fail),
                }
            }
            Instr::MatchBare { slot, name, dst } => {
                let v = self
                    .frames
                    .last()
                    .unwrap()
                    .locals
                    .get(slot as usize)
                    .cloned()
                    .unwrap_or(Value::Unit);
                let nme = self.const_name(name);
                // 裸 Ident 匹配空载荷变体 → 不绑定；否则绑定值（对齐 interp match_pattern）
                let is_bare = matches!(
                    &v,
                    Value::EnumVariant(ev)
                        if ev.variant == nme && ev.payload.is_empty()
                );
                if !is_bare {
                    let f = self.frames.last_mut().unwrap();
                    if (dst as usize) >= f.locals.len() {
                        f.locals.resize(dst as usize + 1, Value::Unit);
                    }
                    f.locals[dst as usize] = v;
                }
            }
            Instr::MatchLiteral { slot, lit, fail } => {
                let v = self
                    .frames
                    .last()
                    .unwrap()
                    .locals
                    .get(slot as usize)
                    .cloned()
                    .unwrap_or(Value::Unit);
                let lit = self.const_value(lit);
                // 严格同类型相等（对齐 interp Pattern::Literal）
                let hit = match (&lit, &v) {
                    (Value::Int(a), Value::Int(b)) => a == b,
                    (Value::Float(a), Value::Float(b)) => a == b,
                    (Value::Str(a), Value::Str(b)) => a == b,
                    (Value::Bool(a), Value::Bool(b)) => a == b,
                    _ => false,
                };
                if !hit {
                    self.jump(fail);
                }
            }
            Instr::MatchTuple { slot, arity, fail } => {
                let v = self
                    .frames
                    .last()
                    .unwrap()
                    .locals
                    .get(slot as usize)
                    .cloned()
                    .unwrap_or(Value::Unit);
                match v {
                    Value::Tuple(items) if items.len() == arity as usize => {
                        for it in items {
                            self.stack.push(it);
                        }
                    }
                    _ => self.jump(fail),
                }
            }

            Instr::IterMake => {
                let v = self.stack.pop().expect("VM 内部错误：栈下溢");
                match v {
                    Value::List(l) => {
                        let items = l.borrow().clone();
                        self.stack.push(Value::List(Rc::new(RefCell::new(items))));
                    }
                    Value::Range(f, t, inc) => {
                        // 物化为快照 List（对齐 interp：迭代中 push 不影响遍历）
                        let end = if inc { t + 1 } else { t };
                        let items: Vec<Value> = (f..end).map(Value::Int).collect();
                        self.stack.push(Value::List(Rc::new(RefCell::new(items))));
                    }
                    other => {
                        return Err(Flow::Panic(format!(
                            "for 迭代目标应为 List 或 Range，得到 {}",
                            display(&other)
                        )))
                    }
                }
            }
            Instr::IterNext {
                iter_slot,
                idx_slot,
                item_slot,
                done,
            } => {
                let f = self.frames.last().unwrap();
                let idx = match f.locals.get(idx_slot as usize) {
                    Some(Value::Int(n)) => *n,
                    _ => 0,
                };
                let hit = match f.locals.get(iter_slot as usize) {
                    Some(Value::List(l)) => {
                        let items = l.borrow();
                        if (idx as usize) < items.len() {
                            Some(items[idx as usize].clone())
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                match hit {
                    Some(item) => {
                        let f = self.frames.last_mut().unwrap();
                        f.locals[item_slot as usize] = item;
                        f.locals[idx_slot as usize] = Value::Int(idx + 1);
                    }
                    None => self.jump(done),
                }
            }
        }
        Ok(Step::Continue)
    }

    fn jump(&mut self, target: u32) {
        self.frames.last_mut().unwrap().ip = target as usize;
    }

    fn pop_n(&mut self, n: usize) -> Vec<Value> {
        let start = self
            .stack
            .len()
            .checked_sub(n)
            .expect("VM 内部错误：栈下溢");
        self.stack.drain(start..).collect()
    }

    fn const_value(&self, c: u32) -> Value {
        match &self.prog.consts[c as usize] {
            Const::Int(n) => Value::Int(*n),
            Const::Float(f) => Value::Float(*f),
            Const::Str(s) => Value::Str(s.clone()),
            Const::Duration(us) => Value::Duration(*us),
            Const::Bool(b) => Value::Bool(*b),
            Const::Name(s) => Value::Str(s.clone()),
        }
    }

    fn const_name(&self, c: u32) -> String {
        match &self.prog.consts[c as usize] {
            Const::Name(s) => s.clone(),
            Const::Str(s) => s.clone(),
            _ => String::new(),
        }
    }

    fn const_str(&self, c: u32) -> String {
        match &self.prog.consts[c as usize] {
            Const::Str(s) => s.clone(),
            Const::Name(s) => s.clone(),
            _ => String::new(),
        }
    }

    // ── 内建 ──

    /// 内建调用：返回 Some(v) = 压返回值，None = 无返回值（Exit 直接传播）
    pub fn builtin_call(&mut self, path: &str, args: Vec<Value>) -> Result<Option<Value>, Flow> {
        let need = |n: usize, k: usize| -> Result<(), Flow> {
            if k != n {
                return Err(Flow::Panic(format!(
                    "{path} 参数个数不符：期望 {n}，实际 {k}"
                )));
            }
            Ok(())
        };
        match path {
            "__map_new" => {
                if args.len() % 2 != 0 {
                    return Err(Flow::Panic("__map_new 参数数量应为偶数".into()));
                }
                let mut m = std::collections::BTreeMap::new();
                let mut i = 0;
                while i < args.len() {
                    let k = MapKey::from_value(&args[i]).map_err(Flow::Panic)?;
                    m.insert(k, args[i + 1].clone());
                    i += 2;
                }
                Ok(Some(Value::Map(Rc::new(RefCell::new(m)))))
            }
            "__bit_and" | "__bit_or" | "__bit_xor" | "__bit_shl" | "__bit_shr" => {
                need(2, args.len())?;
                let op = match path {
                    "__bit_and" => BinOp::BitAnd,
                    "__bit_or" => BinOp::BitOr,
                    "__bit_xor" => BinOp::BitXor,
                    "__bit_shl" => BinOp::Shl,
                    _ => BinOp::Shr,
                };
                Ok(Some(apply_binop(op, &args[0], &args[1])?))
            }
            "Ok" => {
                need(1, args.len())?;
                Ok(Some(Value::result_ok(args.into_iter().next().unwrap())))
            }
            "Err" => {
                need(1, args.len())?;
                let e = args.into_iter().next().unwrap();
                Ok(Some(Value::enum_variant("Result", "Err", vec![e])))
            }
            "Some" => {
                need(1, args.len())?;
                let v = args.into_iter().next().unwrap();
                Ok(Some(Value::enum_variant("Option", "Some", vec![v])))
            }
            "None" => {
                need(0, args.len())?;
                Ok(Some(Value::option_none()))
            }
            "Failed" => {
                need(1, args.len())?;
                let e = args.into_iter().next().unwrap();
                Ok(Some(Value::join_failed(e)))
            }
            "Elapsed" | "Cancelled" => {
                need(0, args.len())?;
                Ok(Some(if path == "Elapsed" {
                    Value::join_elapsed()
                } else {
                    Value::join_cancelled()
                }))
            }
            "Semaphore" => {
                need(1, args.len())?;
                match &args[0] {
                    Value::Int(n) => Ok(Some(Value::Semaphore(*n as i32))),
                    other => Err(Flow::Panic(format!(
                        "Semaphore 参数应为 Int，得到 {}",
                        display(other)
                    ))),
                }
            }
            "Channel" => {
                // 决策 #12：Channel[T](cap) → Channel；cap=0 rendezvous / cap≥1 缓冲
                need(1, args.len())?;
                match &args[0] {
                    Value::Int(n) if *n >= 0 => Ok(Some(Value::channel(*n))),
                    Value::Int(_) => Err(Flow::Panic("Channel cap 不应为负数".into())),
                    other => Err(Flow::Panic(format!(
                        "Channel 参数 cap 应为 Int，得到 {}",
                        display(other)
                    ))),
                }
            }
            "ChannelClosed" => {
                need(0, args.len())?;
                Ok(Some(Value::channel_closed()))
            }
            "Mutex" => {
                // 决策 #13：Mutex[T](v) → Mutex（guard 模式，docs/标准库_v1.md §5.2）
                need(1, args.len())?;
                Ok(Some(Value::mutex(args[0].clone())))
            }
            "Float32Array" => {
                need(1, args.len())?;
                make_float32_array(&args[0]).map(Some).map_err(Flow::Panic)
            }
            "Bytes" => {
                need(1, args.len())?;
                dyad_interp::bytes::make_bytes(&args[0])
                    .map(|v| Some(Value::Bytes(Rc::new(RefCell::new(v)))))
                    .map_err(Flow::Panic)
            }
            "Server" => {
                // http server 构造（docs/标准库_v1.md §4.1）：编译器已将命名实参
                // 重排为位置实参 [addr, state]；vm 与 interp 同源装配
                need(2, args.len())?;
                let Value::Str(addr) = &args[0] else {
                    return Err(Flow::Panic("Server 地址参数应为 String".into()));
                };
                let state = args[1].clone();
                Ok(Some(Value::HttpServer(Rc::new(RefCell::new(
                    HttpServerState {
                        addr: addr.clone(),
                        state,
                        routes: Vec::new(),
                    },
                )))))
            }
            "range" => {
                need(1, args.len())?;
                match &args[0] {
                    v @ Value::Range(..) => Ok(Some(v.clone())),
                    other => Err(Flow::Panic(format!(
                        "range 参数应为区间表达式，得到 {}",
                        display(other)
                    ))),
                }
            }
            "zip" => {
                need(2, args.len())?;
                let (a, b) = match (&args[0], &args[1]) {
                    (Value::List(a), Value::List(b)) => (a.borrow().clone(), b.borrow().clone()),
                    _ => {
                        return Err(Flow::Panic("zip 参数应为 List".into()));
                    }
                };
                let n = a.len().min(b.len());
                let out: Vec<Value> = (0..n)
                    .map(|i| Value::Tuple(vec![a[i].clone(), b[i].clone()]))
                    .collect();
                Ok(Some(Value::List(Rc::new(RefCell::new(out)))))
            }
            "exit" => {
                need(1, args.len())?;
                match &args[0] {
                    Value::Int(n) => Err(Flow::Exit(*n as i32)),
                    other => Err(Flow::Panic(format!(
                        "exit 参数应为 Int，得到 {}",
                        display(other)
                    ))),
                }
            }
            // 测试脚手架（主张 #4 收尾）：断言失败一律 Panic（文案对齐 interp）
            "assert" => {
                need(1, args.len())?;
                match &args[0] {
                    Value::Bool(true) => Ok(Some(Value::Unit)),
                    Value::Bool(false) => Err(Flow::Panic("断言失败".into())),
                    other => Err(Flow::Panic(format!(
                        "assert 参数应为 Bool，得到 {}",
                        display(other)
                    ))),
                }
            }
            "assert_eq" => {
                need(2, args.len())?;
                if value_eq(&args[0], &args[1]) {
                    Ok(Some(Value::Unit))
                } else {
                    Err(Flow::Panic(format!(
                        "断言失败：{} != {}",
                        display(&args[0]),
                        display(&args[1])
                    )))
                }
            }
            "deep_clone" => {
                need(1, args.len())?;
                Ok(Some(dyad_interp::deep_clone_value(&args[0])))
            }
            "catch_panic" => {
                // 2026-12-19（DM3/DM4 缺口 P1）：请求级 Panic 隔离边界
                need(1, args.len())?;
                let f = args.into_iter().next().unwrap();
                let depth = self.frames.len();
                match self.invoke_now(f, Vec::new(), Vec::new()) {
                    Ok(v) => Ok(Some(Value::result_ok(v))),
                    Err(Flow::Panic(msg)) => {
                        // Panic 不会自动弹帧（顶层由 run 统一 unwind）；此处隔离必须
                        // 恢复到调用前深度，否则闭包残帧会继续执行后续指令
                        self.unwind_to(depth);
                        Ok(Some(Value::result_err(Value::Str(msg))))
                    }
                    Err(other) => {
                        self.unwind_to(depth);
                        Err(other)
                    }
                }
            }
            "print" | "println" => {
                need(1, args.len())?;
                let Value::Str(s) = &args[0] else {
                    return Err(Flow::Panic(format!(
                        "{path} 参数应为 String，得到 {}",
                        display(&args[0])
                    )));
                };
                if path == "print" {
                    print!("{s}");
                } else {
                    println!("{s}");
                }
                Ok(Some(Value::Unit))
            }
            "log.info" | "log.warn" | "log.error" => {
                need(1, args.len())?;
                let msg = display(&args[0]);
                let level = path.strip_prefix("log.").unwrap();
                self.logs.push(format!("[{level}] {msg}"));
                if level == "info" {
                    println!("[info] {msg}");
                } else {
                    eprintln!("[{level}] {msg}");
                }
                Ok(Some(Value::Unit))
            }
            "concurrent.dump" => {
                // 决策 #15：任务树文本渲染（观测只读，AI Agent 诊断入口）
                need(0, args.len())?;
                Ok(Some(self.dump_tasks()))
            }
            "process.rss_kb" => {
                need(0, args.len())?;
                Ok(Some(Value::Int(dyad_interp::process_rss_kb())))
            }
            "time.sleep" => {
                // 2026-12-19（DM3/DM4 缺口 P1）：阻塞休眠（Duration；负值按 0）
                need(1, args.len())?;
                match &args[0] {
                    Value::Duration(us) => {
                        if *us > 0 {
                            std::thread::sleep(std::time::Duration::from_micros(*us as u64));
                        }
                        Ok(Some(Value::Unit))
                    }
                    other => Err(Flow::Panic(format!(
                        "time.sleep 参数应为 Duration，得到 {}",
                        display(other)
                    ))),
                }
            }
            "time.mono_ms" | "time.unix_ms" | "time.mono_us" | "time.unix_us" => {
                // 基础内建广度 P0 + T-DM1-12 微秒版：时钟值不做 parity 等值
                // （vm 侧实现，语义对齐 interp；mono 进程内单调，unix 为 epoch）
                need(0, args.len())?;
                let us = path.ends_with("_us");
                Ok(Some(Value::Int(if path.starts_with("time.mono") {
                    static START: std::sync::OnceLock<std::time::Instant> =
                        std::sync::OnceLock::new();
                    let e = START.get_or_init(std::time::Instant::now).elapsed();
                    if us {
                        e.as_micros() as i64
                    } else {
                        e.as_millis() as i64
                    }
                } else {
                    std::time::SystemTime::UNIX_EPOCH
                        .elapsed()
                        .map(|d| {
                            if us {
                                d.as_micros() as i64
                            } else {
                                d.as_millis() as i64
                            }
                        })
                        .unwrap_or(0)
                })))
            }
            "math.dot" | "math.cosine" => {
                // 2026-12-19（DM3/DM4 缺口 P1）：Float 向量点积/余弦
                need(2, args.len())?;
                let op = path.strip_prefix("math.").unwrap();
                dyad_interp::math_dot_cosine(op, &args[0], &args[1])
                    .map(|x| Some(Value::Float(x)))
                    .map_err(Flow::Panic)
            }
            "math.f32" => {
                need(1, args.len())?;
                let Value::Float(x) = &args[0] else {
                    return Err(Flow::Panic(format!(
                        "math.f32 参数应为 Float，得到 {}",
                        display(&args[0])
                    )));
                };
                Ok(Some(Value::Float((*x as f32) as f64)))
            }
            "math.axpy" => {
                need(3, args.len())?;
                math_axpy(&args[0], &args[1], &args[2])
                    .map(Some)
                    .map_err(Flow::Panic)
            }
            "math.dot_f32" | "math.cosine_f32" => {
                need(2, args.len())?;
                let op = path.strip_prefix("math.").unwrap();
                math_dot_cosine_f32(op, &args[0], &args[1])
                    .map(|x| Some(Value::Float(x)))
                    .map_err(Flow::Panic)
            }
            "math.exp" | "math.ln" | "math.sqrt" | "math.abs" | "math.floor" | "math.ceil" => {
                // 基础内建广度 P0：Float→Float；域错误 Panic（文案与 interp 逐字一致）
                need(1, args.len())?;
                let op = path.strip_prefix("math.").unwrap();
                let Value::Float(x) = &args[0] else {
                    return Err(Flow::Panic(format!(
                        "math.{op} 参数应为 Float，得到 {}",
                        display(&args[0])
                    )));
                };
                let r = match op {
                    "exp" => x.exp(),
                    "ln" => {
                        if *x <= 0.0 {
                            return Err(Flow::Panic(format!("math.ln 定义域为 x > 0，得到 {x}")));
                        }
                        x.ln()
                    }
                    "sqrt" => {
                        if *x < 0.0 {
                            return Err(Flow::Panic(format!(
                                "math.sqrt 定义域为 x >= 0，得到 {x}"
                            )));
                        }
                        x.sqrt()
                    }
                    "abs" => x.abs(),
                    "floor" => x.floor(),
                    _ => x.ceil(),
                };
                Ok(Some(Value::Float(r)))
            }
            "math.pow" | "math.min" | "math.max" => {
                need(2, args.len())?;
                let op = path.strip_prefix("math.").unwrap();
                let Value::Float(a) = &args[0] else {
                    return Err(Flow::Panic(format!(
                        "math.{op} 参数应为 Float，得到 {}",
                        display(&args[0])
                    )));
                };
                let Value::Float(b) = &args[1] else {
                    return Err(Flow::Panic(format!(
                        "math.{op} 参数应为 Float，得到 {}",
                        display(&args[1])
                    )));
                };
                let r = match op {
                    "pow" => a.powf(*b),
                    "min" => a.min(*b),
                    _ => a.max(*b),
                };
                Ok(Some(Value::Float(r)))
            }
            "io.stdin_line" => {
                // P0：读取 stdin 一行（去尾部换行）；EOF → None。
                // 输入流进程级共享，不进 parity 等值（CLI e2e 管道测试覆盖）
                need(0, args.len())?;
                let mut line = String::new();
                let n = std::io::stdin()
                    .read_line(&mut line)
                    .map_err(|e| Flow::Panic(format!("io.stdin_line 读取失败：{e}")))?;
                if n == 0 {
                    return Ok(Some(Value::option_none()));
                }
                let line = line.strip_suffix('\n').unwrap_or(&line);
                let line = line.strip_suffix('\r').unwrap_or(line);
                Ok(Some(Value::option_some(Value::Str(line.to_string()))))
            }
            "env.required" => {
                need(1, args.len())?;
                let Value::Str(k) = &args[0] else {
                    return Err(Flow::Panic("env.required 参数应为 String".into()));
                };
                match std::env::var(k) {
                    Ok(v) => Ok(Some(Value::Str(v))),
                    Err(_) => Err(Flow::Panic(format!("环境变量 {k} 未设置"))),
                }
            }
            "env.get" => {
                need(1, args.len())?;
                let Value::Str(k) = &args[0] else {
                    return Err(Flow::Panic("env.get 参数应为 String".into()));
                };
                Ok(Some(match std::env::var(k) {
                    Ok(v) => Value::enum_variant("Option", "Some", vec![Value::Str(v)]),
                    Err(_) => Value::option_none(),
                }))
            }
            "fs.glob" => {
                need(1, args.len())?;
                let Value::Str(pat) = &args[0] else {
                    return Err(Flow::Panic("fs.glob 参数应为 String".into()));
                };
                let mut hits: Vec<String> = Vec::new();
                collect_glob(pat, &mut hits)?;
                hits.sort();
                let out = hits.into_iter().map(Value::Str).collect();
                Ok(Some(Value::List(Rc::new(RefCell::new(out)))))
            }
            "csv.read" => {
                // checker 契约 Result[List[Map[String,String]], String]：
                // IO/解析失败作为 Err 值沿 `?` 传播（复用 interp 解析器，双后端一致）
                need(1, args.len())?;
                let Value::Str(p) = &args[0] else {
                    return Err(Flow::Panic("csv.read 参数应为 String".into()));
                };
                Ok(Some(match dyad_interp::csv_read_rows(p) {
                    Ok(v) => Value::result_ok(v),
                    Err(msg) => Value::result_err(Value::Str(msg)),
                }))
            }
            "json.parse" | "json.parse_value" | "json.stringify" => {
                // 签名契约见 docs/标准库_v1.md §2（复用 interp json_parse/json_stringify）
                need(1, args.len())?;
                if path == "json.parse" || path == "json.parse_value" {
                    let Value::Str(text) = &args[0] else {
                        return Err(Flow::Panic(format!("{path} 参数应为 String")));
                    };
                    return Ok(Some(match dyad_interp::json_parse(text) {
                        Ok(v) => Value::result_ok(if path == "json.parse_value" {
                            dyad_interp::json_to_jsonvalue(&v)
                        } else {
                            v
                        }),
                        Err(msg) => Value::result_err(Value::Str(msg)),
                    }));
                }
                dyad_interp::json_stringify(&args[0])
                    .map(Some)
                    .map_err(Flow::Panic)
            }
            "json.kind" | "json.is_null" | "json.get" | "json.at" | "json.has" | "json.keys"
            | "json.size" | "json.as_str" | "json.as_int" | "json.as_float" | "json.as_bool"
            | "json.as_array" | "json.as_object" => {
                // 2026-12-19（DM3/DM4 缺口 P1）：JsonValue 动态访问/遍历 API
                let op = path.strip_prefix("json.").unwrap();
                let arity = match op {
                    "get" | "at" | "has" => 2,
                    _ => 1,
                };
                need(arity, args.len())?;
                dyad_interp::json_value_call(op, &args)
                    .map(Some)
                    .map_err(Flow::Panic)
            }
            "http.get" | "http.post" | "http.put" | "http.delete" => {
                // 签名契约 docs/标准库_v1.md §4.4（复用 interp client helper，双后端一致）：
                // 连接失败/DNS → Err(String)；非 2xx 不是错误（status() 是数据）。
                // 可选尾参 headers（待办 #21）：Map[String, String]，位置实参
                let base = if path == "http.get" || path == "http.delete" {
                    1
                } else {
                    2
                };
                if args.len() != base && args.len() != base + 1 {
                    return Err(Flow::Panic(format!(
                        "{path} 参数个数不符：期望 {base} 或 {}，实际 {}",
                        base + 1,
                        args.len()
                    )));
                }
                let Value::Str(url) = &args[0] else {
                    return Err(Flow::Panic(format!("{path} url 参数应为 String")));
                };
                let body = if base == 2 {
                    match &args[1] {
                        Value::Str(s) => Some(s.as_str()),
                        _ => return Err(Flow::Panic(format!("{path} body 参数应为 String"))),
                    }
                } else {
                    None
                };
                let headers = match args.get(base) {
                    Some(Value::Map(m)) => {
                        let mut hs = Vec::with_capacity(m.borrow().len());
                        for (k, v) in m.borrow().iter() {
                            let Some(ks) = k.as_str() else {
                                return Err(Flow::Panic(format!(
                                    "{path} headers 键应为 String：{}",
                                    k.display_key()
                                )));
                            };
                            match v {
                                Value::Str(s) => hs.push((ks.to_string(), s.clone())),
                                _ => {
                                    return Err(Flow::Panic(format!(
                                        "{path} headers 值应为 String：{ks}"
                                    )))
                                }
                            }
                        }
                        hs
                    }
                    Some(_) => {
                        return Err(Flow::Panic(format!(
                            "{path} headers 参数应为 Map[String, String]"
                        )))
                    }
                    None => Vec::new(),
                };
                let method = path.strip_prefix("http.").unwrap().to_uppercase();
                Ok(Some(
                    match http_client_request(&method, url, body, &headers) {
                        Ok((status, resp_body)) => {
                            Value::result_ok(Value::HttpResponse(Rc::new(HttpResponseState {
                                status,
                                body: resp_body,
                            })))
                        }
                        Err(msg) => Value::result_err(Value::Str(msg)),
                    },
                ))
            }
            "bytes.crc32"
            | "bytes.varint_encode"
            | "bytes.varint_decode"
            | "bytes.get_bits"
            | "bytes.set_bits" => {
                // 2026-12-19（RFC-0017）：Bytes 算法原语（interp 同源）
                let op = path.strip_prefix("bytes.").unwrap();
                let arity = match op {
                    "crc32" | "varint_encode" => 1,
                    "varint_decode" => 2,
                    "get_bits" => 3,
                    _ => 4,
                };
                need(arity, args.len())?;
                let as_bytes = |v: &Value| -> Result<Rc<RefCell<Vec<u8>>>, Flow> {
                    match v {
                        Value::Bytes(b) => Ok(b.clone()),
                        other => Err(Flow::Panic(format!(
                            "{path} 参数应为 Bytes，得到 {}",
                            display(other)
                        ))),
                    }
                };
                let as_int = |v: &Value, what: &str| -> Result<i64, Flow> {
                    match v {
                        Value::Int(n) => Ok(*n),
                        other => Err(Flow::Panic(format!(
                            "{path} {what}参数应为 Int，得到 {}",
                            display(other)
                        ))),
                    }
                };
                Ok(Some(match op {
                    "crc32" => {
                        let b = as_bytes(&args[0])?;
                        let crc = {
                            let g = b.borrow();
                            dyad_interp::bytes::crc32(&g)
                        };
                        Value::Int(crc as i64)
                    }
                    "varint_encode" => {
                        let n = as_int(&args[0], "n")?;
                        let v = dyad_interp::bytes::varint_encode(n).map_err(Flow::Panic)?;
                        Value::Bytes(Rc::new(RefCell::new(v)))
                    }
                    "varint_decode" => {
                        let b = as_bytes(&args[0])?;
                        let off = as_int(&args[1], "offset")?;
                        let r = {
                            let g = b.borrow();
                            dyad_interp::bytes::varint_decode(&g, off)
                        };
                        match r {
                            Ok((v, next)) => Value::result_ok(Value::Tuple(vec![
                                Value::Int(v),
                                Value::Int(next as i64),
                            ])),
                            Err(msg) => Value::result_err(Value::Str(msg)),
                        }
                    }
                    "get_bits" => {
                        let b = as_bytes(&args[0])?;
                        let off = as_int(&args[1], "bit_offset")?;
                        let w = as_int(&args[2], "width")?;
                        let r = {
                            let g = b.borrow();
                            dyad_interp::bytes::get_bits(&g, off, w)
                        };
                        Value::Int(r.map_err(Flow::Panic)?)
                    }
                    _ => {
                        let b = as_bytes(&args[0])?;
                        let off = as_int(&args[1], "bit_offset")?;
                        let w = as_int(&args[2], "width")?;
                        let val = as_int(&args[3], "value")?;
                        let r = {
                            let mut g = b.borrow_mut();
                            dyad_interp::bytes::set_bits(&mut g, off, w, val)
                        };
                        r.map_err(Flow::Panic)?;
                        Value::Unit
                    }
                }))
            }
            "regex.is_match" | "regex.find" | "regex.find_all" => {
                // 2026-12-19（T-DM4-03）：最小正则/字符串扫描原语（interp 同源）
                need(2, args.len())?;
                let (Value::Str(pat), Value::Str(text)) = (&args[0], &args[1]) else {
                    return Err(Flow::Panic(format!("{path} 参数应为 String")));
                };
                let op = path.strip_prefix("regex.").unwrap();
                Ok(Some(match op {
                    "is_match" => {
                        Value::Bool(dyad_interp::regex_is_match(pat, text).map_err(Flow::Panic)?)
                    }
                    "find" => match dyad_interp::regex_find(pat, text).map_err(Flow::Panic)? {
                        Some(s) => Value::option_some(Value::Str(s)),
                        None => Value::option_none(),
                    },
                    _ => {
                        let xs = dyad_interp::regex_find_all(pat, text).map_err(Flow::Panic)?;
                        Value::List(Rc::new(RefCell::new(
                            xs.into_iter().map(Value::Str).collect(),
                        )))
                    }
                }))
            }
            "fs.exists" => {
                // 签名契约 docs/标准库_v1.md §1.2：谓词语义，不失败，返回 Bool
                need(1, args.len())?;
                let Value::Str(p) = &args[0] else {
                    return Err(Flow::Panic("fs.exists 参数应为 String".into()));
                };
                Ok(Some(Value::Bool(std::path::Path::new(p).exists())))
            }
            "fs.walk" => {
                // 2026-12-19（DM3/DM4 缺口 P2）：递归遍历目录下全部文件
                need(1, args.len())?;
                let Value::Str(p) = &args[0] else {
                    return Err(Flow::Panic("fs.walk 参数应为 String".into()));
                };
                Ok(Some(match dyad_interp::fs_walk(p) {
                    Ok(v) => Value::result_ok(v),
                    Err(msg) => Value::result_err(Value::Str(msg)),
                }))
            }
            "fs.read" | "fs.write" | "fs.append" | "fs.mkdir" | "fs.mkdir_all" | "fs.remove"
            | "fs.remove_all" | "fs.list" | "fs.rename" | "fs.size" => {
                // 签名契约见 docs/标准库_v1.md §3：错误统一 Err(String) 沿 `?` 传播
                // （复用 interp fs_io，双后端一致）
                let op = path.strip_prefix("fs.").unwrap();
                let arity = if op == "write" || op == "append" || op == "rename" {
                    2
                } else {
                    1
                };
                need(arity, args.len())?;
                let Value::Str(p) = &args[0] else {
                    return Err(Flow::Panic(format!("fs.{op} 参数应为 String")));
                };
                let content = if arity == 2 {
                    // rename 的第二参数是新路径（其余为写入内容）
                    let what = if op == "rename" {
                        "新路径"
                    } else {
                        "内容"
                    };
                    match &args[1] {
                        Value::Str(s) => Some(s.as_str()),
                        _ => return Err(Flow::Panic(format!("fs.{op} {what}参数应为 String"))),
                    }
                } else {
                    None
                };
                Ok(Some(match dyad_interp::fs_io(op, p, content) {
                    Ok(v) => Value::result_ok(v),
                    Err(msg) => Value::result_err(Value::Str(msg)),
                }))
            }
            _ => Err(Flow::Panic(format!("未知内建 {path}"))),
        }
    }

    /// struct 字面量构造（对齐 interp：未知字段 → 位置实参 → 缺字段 三级校验 → must）
    pub fn make_struct(
        &mut self,
        sname: &str,
        field_names: &[String],
        values: Vec<Value>,
        has_pos: bool,
    ) -> Result<Value, Flow> {
        let decl = self.prog.structs.get(sname).cloned().unwrap_or_default();
        let mut map: HashMap<String, Value> = HashMap::new();
        for (fname, v) in field_names.iter().zip(values) {
            if !decl.contains(fname) {
                return Err(Flow::Panic(format!("{sname} 无字段 {fname}")));
            }
            map.insert(fname.clone(), v);
        }
        if has_pos {
            return Err(Flow::Panic("struct 字面量须用命名参数".into()));
        }
        let missing: Vec<String> = decl
            .iter()
            .filter(|f| !map.contains_key(*f))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(Flow::Panic(format!(
                "{sname} 缺少字段：{}",
                missing.join(", ")
            )));
        }
        // 构造点执行字段 must 约束
        if let Some(musts) = self.prog.struct_musts.get(sname).cloned() {
            for (fname, cs) in &musts {
                let v = map.get(fname).cloned().unwrap_or(Value::Unit);
                for c in cs {
                    self.apply_must(sname, fname, &v, c)?;
                }
            }
        }
        Ok(Value::struct_val(sname.to_string(), map))
    }

    /// 方法分派（对齐 interp call_method）：内建表 → impl 表
    pub fn call_method(
        &mut self,
        recv: Value,
        name: &str,
        mut pos: Vec<Value>,
        mut named: Vec<(String, Value)>,
    ) -> Result<MethodOut, Flow> {
        // 命名实参：impl 方法按签名绑定；内建方法按 std.dyi 契约形参名对位
        // （复用 dyad_interp::rebind_builtin_named，对齐 interp）；无契约内建仍拒绝
        let impl_recv = matches!(recv, Value::Struct(..) | Value::EnumVariant(..));
        if !named.is_empty() && !impl_recv {
            match dyad_interp::rebind_builtin_named(&recv, name, pos, &named) {
                None => return Err(Flow::Panic(format!("{name} 不支持命名实参"))),
                Some(Ok(p)) => {
                    pos = p;
                    named.clear();
                }
                Some(Err(msg)) => return Err(Flow::Panic(msg)),
            }
        }
        match (&recv, name) {
            // Float.to_int（2026-12-10）：截断向零（Rust `as i64`：NaN→0，溢出饱和）
            (Value::Int(n), "chr") => {
                // P1：Unicode 码点 → 单字符 String（非法码点/代理区 → Panic）
                if !pos.is_empty() {
                    return Err(Flow::Panic("chr 不需要参数".into()));
                }
                if *n < 0 || *n > 0x10FFFF {
                    return Err(Flow::Panic(format!("chr 码点越界：{n}")));
                }
                match char::from_u32(*n as u32) {
                    Some(c) => Ok(MethodOut::Value(Value::Str(c.to_string()))),
                    None => Err(Flow::Panic(format!("chr 非法 Unicode 标量值：{n}"))),
                }
            }
            (Value::Float(x), "to_int") => {
                if !pos.is_empty() {
                    return Err(Flow::Panic("to_int 不需要参数".into()));
                }
                Ok(MethodOut::Value(Value::Int(*x as i64)))
            }
            (Value::Str(s), "len") => Ok(MethodOut::Value(Value::Int(s.chars().count() as i64))),
            // T-DM1-12：UTF-8 字节数（len 为字符数；体积口径用本方法）
            (Value::Str(s), "byte_len") => Ok(MethodOut::Value(Value::Int(s.len() as i64))),
            // String 方法广度（待办 #22）：find 下标为字符语义（同 len）；
            // split 空分隔符 / replace 空 from → Panic（程序员 bug）
            (Value::Str(s), "contains") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("contains 需要 1 个参数".into()));
                }
                let Value::Str(sub) = &pos[0] else {
                    return Err(Flow::Panic("contains 参数应为 String".into()));
                };
                Ok(MethodOut::Value(Value::Bool(s.contains(sub.as_str()))))
            }
            (Value::Str(s), "find") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("find 需要 1 个参数".into()));
                }
                let Value::Str(sub) = &pos[0] else {
                    return Err(Flow::Panic("find 参数应为 String".into()));
                };
                let idx = s.find(sub.as_str()).map(|b| s[..b].chars().count() as i64);
                Ok(MethodOut::Value(idx.map_or_else(Value::option_none, |i| {
                    Value::option_some(Value::Int(i))
                })))
            }
            (Value::Str(s), "trim") => {
                if !pos.is_empty() {
                    return Err(Flow::Panic("trim 不需要参数".into()));
                }
                Ok(MethodOut::Value(Value::Str(s.trim().to_string())))
            }
            (Value::Str(s), "split") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("split 需要 1 个参数".into()));
                }
                let Value::Str(sep) = &pos[0] else {
                    return Err(Flow::Panic("split 分隔符应为 String".into()));
                };
                if sep.is_empty() {
                    return Err(Flow::Panic("split 分隔符不能为空".into()));
                }
                let parts: Vec<Value> = s
                    .split(sep.as_str())
                    .map(|p| Value::Str(p.to_string()))
                    .collect();
                Ok(MethodOut::Value(Value::List(Rc::new(RefCell::new(parts)))))
            }
            (Value::Str(s), "replace") => {
                if pos.len() != 2 {
                    return Err(Flow::Panic("replace 需要 2 个参数".into()));
                }
                let Value::Str(from) = &pos[0] else {
                    return Err(Flow::Panic("replace 第一参数应为 String".into()));
                };
                let Value::Str(to) = &pos[1] else {
                    return Err(Flow::Panic("replace 第二参数应为 String".into()));
                };
                if from.is_empty() {
                    return Err(Flow::Panic("replace 查找串不能为空".into()));
                }
                Ok(MethodOut::Value(Value::Str(
                    s.replace(from.as_str(), to.as_str()),
                )))
            }
            (Value::Str(s), "codepoints") => {
                // P0：按 Unicode 码点拆分（Rust char 即 Unicode 标量值）
                if !pos.is_empty() {
                    return Err(Flow::Panic("codepoints 不需要参数".into()));
                }
                let out: Vec<Value> = s.chars().map(|c| Value::Int(c as u32 as i64)).collect();
                Ok(MethodOut::Value(Value::List(Rc::new(RefCell::new(out)))))
            }
            (Value::Str(s), "parse_int") => {
                // P1：先 trim 再按 i64 严格解析；非法 → Err（文案双后端同源 Rust）
                if !pos.is_empty() {
                    return Err(Flow::Panic("parse_int 不需要参数".into()));
                }
                Ok(MethodOut::Value(match s.trim().parse::<i64>() {
                    Ok(v) => Value::result_ok(Value::Int(v)),
                    Err(e) => Value::result_err(Value::Str(e.to_string())),
                }))
            }
            (Value::Str(s), "starts_with") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("starts_with 需要 1 个参数".into()));
                }
                let Value::Str(p) = &pos[0] else {
                    return Err(Flow::Panic("starts_with 参数应为 String".into()));
                };
                Ok(MethodOut::Value(Value::Bool(s.starts_with(p.as_str()))))
            }
            (Value::Str(s), "ends_with") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("ends_with 需要 1 个参数".into()));
                }
                let Value::Str(p) = &pos[0] else {
                    return Err(Flow::Panic("ends_with 参数应为 String".into()));
                };
                Ok(MethodOut::Value(Value::Bool(s.ends_with(p.as_str()))))
            }
            (Value::Str(s), "slice") => {
                // P1：字符下标半开区间 [start, end)，与 len/find 字符语义一致
                if pos.len() != 2 {
                    return Err(Flow::Panic("slice 需要 2 个参数".into()));
                }
                let (Value::Int(a), Value::Int(b)) = (&pos[0], &pos[1]) else {
                    return Err(Flow::Panic("slice 参数应为 Int".into()));
                };
                let chars: Vec<char> = s.chars().collect();
                if *a < 0 || *b < *a || (*b as usize) > chars.len() {
                    return Err(Flow::Panic(format!(
                        "slice 下标越界：{a}..{b}（长度 {}）",
                        chars.len()
                    )));
                }
                let out: String = chars[*a as usize..*b as usize].iter().collect();
                Ok(MethodOut::Value(Value::Str(out)))
            }
            (Value::Str(s), "parse_float") => {
                // C5 批：先 trim 再按 f64 严格解析；非法 → Err（文案双后端同源 Rust）
                if !pos.is_empty() {
                    return Err(Flow::Panic("parse_float 不需要参数".into()));
                }
                Ok(MethodOut::Value(match s.trim().parse::<f64>() {
                    Ok(f) => Value::result_ok(Value::Float(f)),
                    Err(e) => Value::result_err(Value::Str(e.to_string())),
                }))
            }
            (Value::List(l), "len") => Ok(MethodOut::Value(Value::Int(l.borrow().len() as i64))),
            (Value::List(l), "push") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("push 需要 1 个参数".into()));
                }
                l.borrow_mut().push(pos.into_iter().next().unwrap());
                Ok(MethodOut::Value(Value::Unit))
            }
            (Value::List(l), "pop") => {
                // C3 批：移除并返回末尾元素；空表 → Panic（程序员 bug 契约），
                // 文案与 interp 逐字一致
                if !pos.is_empty() {
                    return Err(Flow::Panic("pop 不需要参数".into()));
                }
                match l.borrow_mut().pop() {
                    Some(v) => Ok(MethodOut::Value(v)),
                    None => Err(Flow::Panic("List.pop 空表不可弹出".into())),
                }
            }
            (Value::List(l), "remove") => {
                // C3 批：移除并返回下标 i 处元素（右侧左移）；越界 → Panic，
                // 文案与 interp 逐字一致（parity 锁）
                if pos.len() != 1 {
                    return Err(Flow::Panic("remove 需要 1 个参数".into()));
                }
                let idx = match pos.into_iter().next().unwrap() {
                    Value::Int(n) => n,
                    other => {
                        return Err(Flow::Panic(format!(
                            "List.remove 下标应为 Int，得到 {}",
                            display(&other)
                        )))
                    }
                };
                let len = l.borrow().len() as i64;
                if idx < 0 || idx >= len {
                    return Err(Flow::Panic(format!(
                        "List.remove 下标越界：{idx}（长度 {len}）"
                    )));
                }
                Ok(MethodOut::Value(l.borrow_mut().remove(idx as usize)))
            }
            (Value::List(l), "insert") => {
                // C3 批：下标 i 处插入（右侧右移，就地更新）；i == len 合法即尾部追加；
                // 越界/负数 → Panic，文案与 interp 逐字一致（parity 锁）
                if pos.len() != 2 {
                    return Err(Flow::Panic("insert 需要 2 个参数".into()));
                }
                let mut it = pos.into_iter();
                let idx = match it.next().unwrap() {
                    Value::Int(n) => n,
                    other => {
                        return Err(Flow::Panic(format!(
                            "List.insert 下标应为 Int，得到 {}",
                            display(&other)
                        )))
                    }
                };
                let len = l.borrow().len() as i64;
                if idx < 0 || idx > len {
                    return Err(Flow::Panic(format!(
                        "List.insert 下标越界：{idx}（长度 {len}）"
                    )));
                }
                let v = it.next().unwrap();
                l.borrow_mut().insert(idx as usize, v);
                Ok(MethodOut::Value(Value::Unit))
            }
            (Value::List(l), "fold") => {
                // 2026-12-10：泛型累加 fold(init, f)，f(acc, x) -> acc；空表返回 init
                if pos.len() != 2 {
                    return Err(Flow::Panic("fold 需要 2 个参数（init, f）".into()));
                }
                let mut it = pos.into_iter();
                let mut acc = it.next().unwrap();
                let f = it.next().unwrap();
                let items = l.borrow().clone();
                for item in items {
                    acc = self.invoke_now(f.clone(), vec![acc, item], Vec::new())?;
                }
                Ok(MethodOut::Value(acc))
            }
            (Value::List(l), "sum") => {
                // 2026-12-10：数值求和（Int/Float；混合按 Float）；空表 → Int 0；
                // 非数值元素 → Panic（与 interp 文案逐字一致）
                if !pos.is_empty() {
                    return Err(Flow::Panic("sum 不需要参数".into()));
                }
                let items = l.borrow().clone();
                let mut int_sum: i64 = 0;
                let mut float_sum: f64 = 0.0;
                let mut has_float = false;
                for v in &items {
                    match v {
                        Value::Int(n) => {
                            int_sum = int_sum.wrapping_add(*n);
                            float_sum += *n as f64;
                        }
                        Value::Float(x) => {
                            float_sum += *x;
                            has_float = true;
                        }
                        other => {
                            return Err(Flow::Panic(format!(
                                "List.sum 仅支持 Int/Float 元素，得到 {}",
                                display(other)
                            )))
                        }
                    }
                }
                Ok(MethodOut::Value(if has_float {
                    Value::Float(float_sum)
                } else {
                    Value::Int(int_sum)
                }))
            }
            (Value::List(l), "map") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("map 需要 1 个参数".into()));
                }
                let f = pos.into_iter().next().unwrap();
                let items = l.borrow().clone();
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.invoke_now(f.clone(), vec![item], Vec::new())?);
                }
                Ok(MethodOut::Value(Value::List(Rc::new(RefCell::new(out)))))
            }
            (Value::List(l), "chunks") => {
                let n = match pos.first() {
                    Some(Value::Int(n)) if *n > 0 => *n as usize,
                    _ => return Err(Flow::Panic("chunks 参数应为正 Int".into())),
                };
                let items = l.borrow().clone();
                let mut out: Vec<Value> = Vec::new();
                for chunk in items.chunks(n) {
                    out.push(Value::List(Rc::new(RefCell::new(chunk.to_vec()))));
                }
                Ok(MethodOut::Value(Value::List(Rc::new(RefCell::new(out)))))
            }
            (Value::List(l), "sort") => {
                // P0：就地升序稳定排序（Int/Float/String/Bool 元素）。
                // 预检相邻可比性（组连续段边界必相邻、NaN 参与同理），
                // 复用 interp value_order 保证双后端同序同文案
                if !pos.is_empty() {
                    return Err(Flow::Panic("sort 不需要参数".into()));
                }
                {
                    let g = l.borrow();
                    for w in g.windows(2) {
                        if dyad_interp::value_order(&w[0], &w[1]).is_none() {
                            return Err(Flow::Panic(format!(
                                "List.sort 元素不可比较：{} 与 {}",
                                display(&w[0]),
                                display(&w[1])
                            )));
                        }
                    }
                }
                l.borrow_mut().sort_by(|a, b| {
                    dyad_interp::value_order(a, b).unwrap_or(std::cmp::Ordering::Equal)
                });
                Ok(MethodOut::Value(Value::Unit))
            }
            (Value::List(l), "sort_by") => {
                // P0：cmp 返回负数 → a 在前；稳定排序（Rust sort_by）。
                // 排序在克隆上做（cmp 可触发任意 Dyad 代码）；非首个错误短路为
                // 相等，排序完成后传播首个错误（对齐 interp：同一比较序列）
                if pos.len() != 1 {
                    return Err(Flow::Panic("sort_by 需要 1 个参数".into()));
                }
                let f = pos.into_iter().next().unwrap();
                let mut items = l.borrow().clone();
                let mut err: Option<Flow> = None;
                items.sort_by(|a, b| {
                    if err.is_some() {
                        return std::cmp::Ordering::Equal;
                    }
                    match self.invoke_now(f.clone(), vec![a.clone(), b.clone()], Vec::new()) {
                        Ok(Value::Int(n)) => n.cmp(&0),
                        Ok(other) => {
                            err = Some(Flow::Panic(format!(
                                "sort_by 比较函数应返回 Int，得到 {}",
                                display(&other)
                            )));
                            std::cmp::Ordering::Equal
                        }
                        Err(e) => {
                            err = Some(e);
                            std::cmp::Ordering::Equal
                        }
                    }
                });
                *l.borrow_mut() = items;
                if let Some(e) = err {
                    return Err(e);
                }
                Ok(MethodOut::Value(Value::Unit))
            }
            (Value::Map(_), "get") => {
                // 缺键 → None（docs/标准库_v1.md §1.3）；m[key] 索引缺键仍 Panic
                if pos.len() != 1 {
                    return Err(Flow::Panic("get 需要 1 个参数".into()));
                }
                let k = MapKey::from_value(&pos[0]).map_err(Flow::Panic)?;
                if let Value::Map(m) = &recv {
                    let v = m
                        .borrow()
                        .get(&k)
                        .cloned()
                        .map_or_else(Value::option_none, Value::option_some);
                    Ok(MethodOut::Value(v))
                } else {
                    unreachable!()
                }
            }
            (Value::Map(m), op @ ("keys" | "values" | "items")) => {
                // P0 迭代补齐：BTreeMap 按键升序（与 display 序一致），契约注明确定性序
                if !pos.is_empty() {
                    return Err(Flow::Panic(format!("{op} 不需要参数")));
                }
                let g = m.borrow();
                let out: Vec<Value> = match op {
                    "keys" => g.keys().map(|k| k.to_value()).collect(),
                    "values" => g.values().cloned().collect(),
                    _ => g
                        .iter()
                        .map(|(k, v)| Value::Tuple(vec![k.to_value(), v.clone()]))
                        .collect(),
                };
                Ok(MethodOut::Value(Value::List(Rc::new(RefCell::new(out)))))
            }
            (Value::Map(m), "size") => {
                if !pos.is_empty() {
                    return Err(Flow::Panic("size 不需要参数".into()));
                }
                Ok(MethodOut::Value(Value::Int(m.borrow().len() as i64)))
            }
            (Value::Map(_), "insert") => {
                // C1 批：插入或覆盖（引用语义，就地更新），返回是否新增键；
                // BTreeMap 按键升序 → 迭代序确定性不变
                if pos.len() != 2 {
                    return Err(Flow::Panic("insert 需要 2 个参数".into()));
                }
                let k = MapKey::from_value(&pos[0]).map_err(Flow::Panic)?;
                let v = pos[1].clone();
                if let Value::Map(m) = &recv {
                    let is_new = m.borrow_mut().insert(k, v).is_none();
                    Ok(MethodOut::Value(Value::Bool(is_new)))
                } else {
                    unreachable!()
                }
            }
            (Value::Map(_), "remove") => {
                // C1 批：删除键，返回是否存在（不存在返回 false，不报错）
                if pos.len() != 1 {
                    return Err(Flow::Panic("remove 需要 1 个参数".into()));
                }
                let k = MapKey::from_value(&pos[0]).map_err(Flow::Panic)?;
                if let Value::Map(m) = &recv {
                    let existed = m.borrow_mut().remove(&k).is_some();
                    Ok(MethodOut::Value(Value::Bool(existed)))
                } else {
                    unreachable!()
                }
            }
            (Value::Task(t), "status") => {
                // 决策 #15：任务状态观测 → TaskStatus 内建枚举
                // 调度器任务按真实状态映射；即时 Task（顺序语义包装值）恒 Done
                let id_or = match &**t {
                    Value::Int(i) if *i >= 0 => Some(*i),
                    _ => None,
                };
                match id_or {
                    Some(id) => Ok(MethodOut::Value(self.task_status_value(id)?)),
                    None => Ok(MethodOut::Value(Value::enum_variant(
                        "TaskStatus",
                        "Done",
                        vec![],
                    ))),
                }
            }
            (Value::Task(t), "join") => {
                // 调度器任务：跑到完成；即时 Task：结果直接呈现（顺序语义）
                // join 结果：Result 原样返回，否则包为 Ok；join 一次性检查在 check 层 D0108
                let id_or = match &**t {
                    Value::Int(i) if *i >= 0 => Some(*i as usize),
                    _ => None,
                };
                match id_or {
                    Some(id) => match self.schedule_join(id, None)? {
                        Some(v) => Ok(MethodOut::Value(v)),
                        None => Ok(MethodOut::Value(Value::join_cancelled())),
                    },
                    None => {
                        let inner = (**t).clone();
                        if matches!(
                            &inner,
                            Value::EnumVariant(ev) if ev.enum_name == "Result"
                        ) {
                            Ok(MethodOut::Value(inner))
                        } else {
                            Ok(MethodOut::Value(Value::result_ok(inner)))
                        }
                    }
                }
            }
            (Value::Task(t), "join_timeout") => {
                // 调度器任务：步数配额 = Duration 微秒换算（1ms ≈ 1000 步）；
                // 配额耗尽 → Elapsed，任务标记取消（取消传播）
                // 非 Duration 实参对齐 interp：忽略（等同 join）
                let id_or = match &**t {
                    Value::Int(i) if *i >= 0 => Some(*i as usize),
                    _ => None,
                };
                match id_or {
                    Some(id) => {
                        let budget = match pos.first() {
                            Some(Value::Duration(us)) => Some((*us as u64 / 1000) * STEPS_PER_MS),
                            _ => None,
                        };
                        match self.schedule_join(id, budget)? {
                            Some(v) => Ok(MethodOut::Value(v)),
                            None => {
                                self.tasks[id].state = TaskState::Cancelled;
                                // 唤醒停车等本任务的 select（join 臂视收尾即就绪）
                                let waiters = std::mem::take(&mut self.tasks[id].waiters);
                                for wid in waiters {
                                    if let Some(w) = self.tasks.get_mut(wid) {
                                        if matches!(w.state, TaskState::Blocked) {
                                            w.state = TaskState::Pending;
                                        }
                                    }
                                }
                                Ok(MethodOut::Value(Value::result_err(Value::join_elapsed())))
                            }
                        }
                    }
                    None => {
                        let inner = (**t).clone();
                        if matches!(
                            &inner,
                            Value::EnumVariant(ev) if ev.enum_name == "Result"
                        ) {
                            Ok(MethodOut::Value(inner))
                        } else {
                            Ok(MethodOut::Value(Value::result_ok(inner)))
                        }
                    }
                }
            }
            (Value::Semaphore(_), "acquire") => Ok(MethodOut::Value(Value::Permit)),
            (Value::Permit, "release") => Ok(MethodOut::Value(Value::Unit)),
            (Value::Channel(ch), "send") => {
                // 决策 #12：vm 真实阻塞——缓冲满 / rendezvous 无等待接收方时：
                // main 上下文自旋运行其他任务；任务上下文自旋一轮仍无进展 → 停车
                if pos.len() != 1 {
                    return Err(Flow::Panic("send 需要 1 个参数（v）".into()));
                }
                let v = pos[0].clone();
                loop {
                    let sent = {
                        let mut st = ch.borrow_mut();
                        if st.closed {
                            return Err(Flow::Panic(
                                "向已关闭的 Channel 发送（close 后不可再 send）".into(),
                            ));
                        }
                        if st.cap > 0 && st.buf.len() < st.cap {
                            st.buf.push_back(v.clone());
                            true
                        } else if st.cap == 0 && st.recv_waiting > 0 && st.buf.is_empty() {
                            // rendezvous 握手：接收方已登记等待，入队即交付
                            st.buf.push_back(v.clone());
                            true
                        } else {
                            false
                        }
                    };
                    if sent {
                        self.wake_channel(&ch);
                        return Ok(MethodOut::Value(Value::Unit));
                    }
                    if self.spin_run_others()? {
                        continue;
                    }
                    if self.cur_task.is_none() {
                        return Err(Flow::Panic(
                            "Channel 发送死锁：缓冲已满且无其他可运行任务（接收方已全部退出？）"
                                .into(),
                        ));
                    }
                    // 停车：恢复栈（接收者+实参）+ 回退 ip → 登记等待表
                    self.stack.push(Value::Channel(ch.clone()));
                    self.stack.push(v.clone());
                    self.park_rollback_ip();
                    let me = self.cur_task.unwrap();
                    self.tasks[me].blocked_on = Some("channel".into());
                    ch.borrow_mut().waiting.push(me);
                    return Err(Flow::Blocked);
                }
            }
            (Value::Channel(ch), "try_send") => {
                // T-DM1-07：非阻塞发送尝试（参考 send 的就绪判定，但不阻塞/不登记等待）；
                // 已关闭 → Panic（与 send 同契约，文案双后端一致）
                if pos.len() != 1 {
                    return Err(Flow::Panic("try_send 需要 1 个参数（v）".into()));
                }
                let v = pos[0].clone();
                let ok = {
                    let mut st = ch.borrow_mut();
                    if st.closed {
                        return Err(Flow::Panic(
                            "向已关闭的 Channel 发送（close 后不可再 send）".into(),
                        ));
                    }
                    let ok = if st.cap == 0 {
                        st.recv_waiting > 0 && st.buf.is_empty()
                    } else {
                        st.buf.len() < st.cap
                    };
                    if ok {
                        st.buf.push_back(v);
                    }
                    ok
                };
                if ok {
                    self.wake_channel(&ch);
                }
                Ok(MethodOut::Value(Value::Bool(ok)))
            }
            (Value::Channel(ch), "recv") => {
                // 决策 #12：空且未关闭 → 阻塞等待。rendezvous 在开始等待前登记
                // recv_waiting（main 自旋与任务停车都要登记，发送方据此握手交付）；
                // 任务上下文停车（Err(Flow::Blocked)），main 自旋至无任务可跑 → 死锁
                let mut waiting = false;
                loop {
                    let out = {
                        let mut st = ch.borrow_mut();
                        if let Some(v) = st.buf.pop_front() {
                            // cap=0 每个入队值都对应一次握手登记（发送方仅在
                            // recv_waiting>0 时交付），取走即配对核销
                            if st.cap == 0 {
                                st.recv_waiting = st.recv_waiting.saturating_sub(1);
                            }
                            Some(Ok(MethodOut::Value(Value::result_ok(v))))
                        } else if st.closed {
                            if st.cap == 0 && waiting {
                                st.recv_waiting = st.recv_waiting.saturating_sub(1);
                            }
                            Some(Ok(MethodOut::Value(Value::result_err(
                                Value::channel_closed(),
                            ))))
                        } else {
                            if st.cap == 0 && !waiting {
                                st.recv_waiting += 1;
                                waiting = true;
                            }
                            None
                        }
                    };
                    if let Some(r) = out {
                        self.wake_channel(&ch);
                        return r;
                    }
                    if self.spin_run_others()? {
                        continue;
                    }
                    if self.cur_task.is_none() {
                        return Err(Flow::Panic(
                            "Channel 接收死锁：通道为空且未关闭，无其他可运行任务（发送方已全部退出？）"
                                .into(),
                        ));
                    }
                    // 停车：恢复栈（接收者）+ 回退 ip → 登记等待表（唤醒后重跑 recv 指令）
                    self.stack.push(Value::Channel(ch.clone()));
                    self.park_rollback_ip();
                    let me = self.cur_task.unwrap();
                    self.tasks[me].blocked_on = Some("channel".into());
                    ch.borrow_mut().waiting.push(me);
                    return Err(Flow::Blocked);
                }
            }
            (Value::Channel(ch), "close") => {
                ch.borrow_mut().closed = true;
                self.wake_channel(&ch);
                Ok(MethodOut::Value(Value::Unit))
            }
            (Value::Mutex(st), "lock") => {
                // 决策 #13：空闲即占用；自死锁 Panic；被他人持有 → main 自旋 /
                // 任务停车（Err(Flow::Blocked)，unlock 唤醒后重跑 lock 指令重探）
                if !pos.is_empty() || !named.is_empty() {
                    return Err(Flow::Panic("lock 不接受实参".into()));
                }
                let me = self
                    .cur_task
                    .map(MutexHolder::Task)
                    .unwrap_or(MutexHolder::Main);
                loop {
                    let acquired = {
                        let mut s = st.borrow_mut();
                        if s.holder.is_none() {
                            s.holder = Some(me.clone());
                            true
                        } else {
                            false
                        }
                    };
                    if acquired {
                        return Ok(MethodOut::Value(Value::MutexGuard(st.clone())));
                    }
                    // 自死锁：持有者就是当前上下文（main 重复 lock / 同任务重复 lock）
                    let self_dead = st.borrow().holder.as_ref() == Some(&me);
                    if self_dead {
                        return Err(Flow::Panic(
                            "Mutex 重复加锁（自死锁）：锁已被持有且未释放".into(),
                        ));
                    }
                    if self.spin_run_others()? {
                        continue;
                    }
                    if self.cur_task.is_none() {
                        return Err(Flow::Panic(
                            "Mutex 加锁死锁：锁被其他任务持有且无其他可运行任务（持有方已阻塞？）"
                                .into(),
                        ));
                    }
                    // 停车：恢复接收者 + 回退 ip → 登记等待表（unlock 后重探）
                    self.stack.push(Value::Mutex(st.clone()));
                    self.park_rollback_ip();
                    let me = self.cur_task.unwrap();
                    self.tasks[me].blocked_on = Some("mutex".into());
                    st.borrow_mut().waiting.push(me);
                    return Err(Flow::Blocked);
                }
            }
            (Value::MutexGuard(st), "unlock") => {
                if !pos.is_empty() || !named.is_empty() {
                    return Err(Flow::Panic("unlock 不接受实参".into()));
                }
                {
                    let mut s = st.borrow_mut();
                    if s.holder.is_none() {
                        return Err(Flow::Panic("Mutex 未加锁：unlock 无可释放的锁".into()));
                    }
                    s.holder = None;
                }
                // 唤醒停车等待本锁的任务（对齐 wake_channel：过度唤醒无害，重探后
                // 仍被持有会再次停车登记）
                let ids: Vec<usize> = st.borrow_mut().waiting.drain(..).collect();
                for wid in ids {
                    if let Some(w) = self.tasks.get_mut(wid) {
                        if matches!(w.state, TaskState::Blocked) {
                            w.state = TaskState::Pending;
                        }
                    }
                }
                Ok(MethodOut::Value(Value::Unit))
            }
            (Value::Headers(h), m @ ("get" | "has" | "all" | "names")) => {
                // RFC-0010：头名大小写不敏感；get 返回首个匹配；all 保序返回全部同名值；
                // names 按首次出现去重（保留原始大小写）——对齐 interp
                if m == "names" {
                    if !pos.is_empty() || !named.is_empty() {
                        return Err(Flow::Panic("names 不接受实参".into()));
                    }
                    let mut seen: Vec<String> = Vec::new();
                    for (k, _) in h.iter() {
                        if !seen.iter().any(|s| s.eq_ignore_ascii_case(k)) {
                            seen.push(k.clone());
                        }
                    }
                    let vals: Vec<Value> = seen.into_iter().map(Value::Str).collect();
                    return Ok(MethodOut::Value(Value::List(Rc::new(RefCell::new(vals)))));
                }
                if pos.len() != 1 {
                    return Err(Flow::Panic(format!("{m} 需要 1 个参数（name）")));
                }
                let Value::Str(name) = &pos[0] else {
                    return Err(Flow::Panic(format!("{m} 头名应为 String")));
                };
                match m {
                    "get" => {
                        for (k, v) in h.iter() {
                            if k.eq_ignore_ascii_case(name) {
                                return Ok(MethodOut::Value(Value::option_some(Value::Str(
                                    v.clone(),
                                ))));
                            }
                        }
                        Ok(MethodOut::Value(Value::option_none()))
                    }
                    "has" => Ok(MethodOut::Value(Value::Bool(
                        h.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)),
                    ))),
                    _ => {
                        let vals: Vec<Value> = h
                            .iter()
                            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
                            .map(|(_, v)| Value::Str(v.clone()))
                            .collect();
                        Ok(MethodOut::Value(Value::List(Rc::new(RefCell::new(vals)))))
                    }
                }
            }
            (Value::HttpServer(s), m @ ("get" | "post" | "put" | "delete")) => {
                // 路由注册（docs/标准库_v1.md §4.1）：server.get(path, handler) → Unit
                if pos.len() != 2 {
                    return Err(Flow::Panic(format!("{m} 需要 2 个参数（path, handler）")));
                }
                let Value::Str(path) = &pos[0] else {
                    return Err(Flow::Panic(format!("{m} 路径参数应为 String")));
                };
                s.borrow_mut()
                    .routes
                    .push((m.to_uppercase(), path.clone(), pos[1].clone()));
                Ok(MethodOut::Value(Value::Unit))
            }
            (Value::HttpServer(s), "run") => {
                // 阻塞执行（§4.1：run -> Never；单线程顺序处理请求）
                let st = s.clone();
                self.http_server_run(&st).map(MethodOut::Value)
            }
            (Value::Bytes(b), m @ ("len" | "get" | "set" | "push" | "to_list" | "slice")) => {
                match m {
                    "len" => {
                        if !pos.is_empty() {
                            return Err(Flow::Panic("len 不接受实参".into()));
                        }
                        Ok(MethodOut::Value(Value::Int(b.borrow().len() as i64)))
                    }
                    "to_list" => {
                        if !pos.is_empty() {
                            return Err(Flow::Panic("to_list 不接受实参".into()));
                        }
                        let out: Vec<Value> =
                            b.borrow().iter().map(|x| Value::Int(*x as i64)).collect();
                        Ok(MethodOut::Value(Value::List(Rc::new(RefCell::new(out)))))
                    }
                    "get" => {
                        if pos.len() != 1 {
                            return Err(Flow::Panic("get 需要 1 个参数（i）".into()));
                        }
                        let Value::Int(i) = pos[0] else {
                            return Err(Flow::Panic("get 下标应为 Int".into()));
                        };
                        let g = b.borrow();
                        if i < 0 || (i as usize) >= g.len() {
                            return Err(Flow::Panic(format!(
                                "Bytes 下标越界：{i}（长度 {}）",
                                g.len()
                            )));
                        }
                        Ok(MethodOut::Value(Value::Int(g[i as usize] as i64)))
                    }
                    "set" => {
                        if pos.len() != 2 {
                            return Err(Flow::Panic("set 需要 2 个参数（i, v）".into()));
                        }
                        let (Value::Int(i), Value::Int(v)) = (&pos[0], &pos[1]) else {
                            return Err(Flow::Panic("set 参数应为 (Int, Int)".into()));
                        };
                        if *v < 0 || *v > 255 {
                            return Err(Flow::Panic(format!("Bytes 元素须在 0..=255，得到 {v}")));
                        }
                        let mut g = b.borrow_mut();
                        if *i < 0 || (*i as usize) >= g.len() {
                            return Err(Flow::Panic(format!(
                                "Bytes 下标越界：{i}（长度 {}）",
                                g.len()
                            )));
                        }
                        g[*i as usize] = *v as u8;
                        Ok(MethodOut::Value(Value::Unit))
                    }
                    "push" => {
                        if pos.len() != 1 {
                            return Err(Flow::Panic("push 需要 1 个参数（v）".into()));
                        }
                        let Value::Int(v) = pos[0] else {
                            return Err(Flow::Panic("push 值应为 Int".into()));
                        };
                        if v < 0 || v > 255 {
                            return Err(Flow::Panic(format!("Bytes 元素须在 0..=255，得到 {v}")));
                        }
                        b.borrow_mut().push(v as u8);
                        Ok(MethodOut::Value(Value::Unit))
                    }
                    _ => {
                        if pos.len() != 2 {
                            return Err(Flow::Panic("slice 需要 2 个参数（start, end）".into()));
                        }
                        let (Value::Int(start), Value::Int(end)) = (&pos[0], &pos[1]) else {
                            return Err(Flow::Panic("slice 参数应为 (Int, Int)".into()));
                        };
                        let v = dyad_interp::bytes::bytes_slice(&b.borrow(), *start, *end)
                            .map_err(Flow::Panic)?;
                        Ok(MethodOut::Value(Value::Bytes(Rc::new(RefCell::new(v)))))
                    }
                }
            }
            (Value::Float32Array(a), m @ ("len" | "get" | "set" | "push" | "to_list" | "axpy")) => {
                match m {
                    "len" => {
                        if !pos.is_empty() {
                            return Err(Flow::Panic("len 不接受实参".into()));
                        }
                        Ok(MethodOut::Value(Value::Int(a.borrow().len() as i64)))
                    }
                    "to_list" => {
                        if !pos.is_empty() {
                            return Err(Flow::Panic("to_list 不接受实参".into()));
                        }
                        let out: Vec<Value> =
                            a.borrow().iter().map(|x| Value::Float(*x as f64)).collect();
                        Ok(MethodOut::Value(Value::List(Rc::new(RefCell::new(out)))))
                    }
                    "get" => {
                        if pos.len() != 1 {
                            return Err(Flow::Panic("get 需要 1 个参数（i）".into()));
                        }
                        let Value::Int(i) = pos[0] else {
                            return Err(Flow::Panic("get 下标应为 Int".into()));
                        };
                        let g = a.borrow();
                        if i < 0 || (i as usize) >= g.len() {
                            return Err(Flow::Panic(format!(
                                "Float32Array 下标越界：{i}（长度 {}）",
                                g.len()
                            )));
                        }
                        Ok(MethodOut::Value(Value::Float(g[i as usize] as f64)))
                    }
                    "set" => {
                        if pos.len() != 2 {
                            return Err(Flow::Panic("set 需要 2 个参数（i, v）".into()));
                        }
                        let Value::Int(i) = pos[0] else {
                            return Err(Flow::Panic("set 下标应为 Int".into()));
                        };
                        let Value::Float(v) = pos[1] else {
                            return Err(Flow::Panic("set 值应为 Float".into()));
                        };
                        let mut g = a.borrow_mut();
                        if i < 0 || (i as usize) >= g.len() {
                            return Err(Flow::Panic(format!(
                                "Float32Array 下标越界：{i}（长度 {}）",
                                g.len()
                            )));
                        }
                        g[i as usize] = v as f32;
                        Ok(MethodOut::Value(Value::Unit))
                    }
                    "push" => {
                        if pos.len() != 1 {
                            return Err(Flow::Panic("push 需要 1 个参数（v）".into()));
                        }
                        let Value::Float(v) = pos[0] else {
                            return Err(Flow::Panic("push 值应为 Float".into()));
                        };
                        a.borrow_mut().push(v as f32);
                        Ok(MethodOut::Value(Value::Unit))
                    }
                    _ => {
                        if pos.len() != 2 {
                            return Err(Flow::Panic("axpy 需要 2 个参数（x, alpha）".into()));
                        }
                        let Value::Float32Array(x) = &pos[0] else {
                            return Err(Flow::Panic(format!(
                                "Float32Array.axpy 参数 x 应为 Float32Array，得到 {}",
                                display(&pos[0])
                            )));
                        };
                        let Value::Float(alpha) = pos[1] else {
                            return Err(Flow::Panic(format!(
                                "Float32Array.axpy 参数 alpha 应为 Float，得到 {}",
                                display(&pos[1])
                            )));
                        };
                        let mut g = a.borrow_mut();
                        let xb = x.borrow();
                        if g.len() != xb.len() {
                            return Err(Flow::Panic(format!(
                                "Float32Array.axpy 维度不一致：{} vs {}",
                                g.len(),
                                xb.len()
                            )));
                        }
                        let alpha32 = alpha as f32;
                        for i in 0..g.len() {
                            g[i] += alpha32 * xb[i];
                        }
                        Ok(MethodOut::Value(Value::Unit))
                    }
                }
            }
            (Value::HttpResponse(r), m @ ("status" | "body" | "json")) => {
                // 只读访问器（docs/标准库_v1.md §4.4，对齐 interp）
                if !pos.is_empty() || !named.is_empty() {
                    return Err(Flow::Panic(format!("{m} 不接受实参")));
                }
                match m {
                    "status" => {
                        let (variant, payload) = status_code_variant(r.status);
                        Ok(MethodOut::Value(Value::enum_variant(
                            "Status", variant, payload,
                        )))
                    }
                    "body" => Ok(MethodOut::Value(Value::Str(r.body.clone()))),
                    _ => Ok(MethodOut::Value(match dyad_interp::json_parse(&r.body) {
                        Ok(v) => Value::result_ok(v),
                        Err(msg) => Value::result_err(Value::Str(msg)),
                    })),
                }
            }
            _ => {
                if let Some((idx, vals)) =
                    self.resolve_impl_method(&recv, name, pos.clone(), named.clone())?
                {
                    Ok(MethodOut::Frame(idx, vals))
                } else if let Some(out) = self.call_fn_field(&recv, name, pos, named)? {
                    Ok(out)
                } else {
                    Err(Flow::Panic(format!("{} 无方法 {name}", display(&recv))))
                }
            }
        }
    }

    /// C10（T-DM1-05）：fn 类型字段直调回退——recv 为 struct 且字段存在、值为
    /// FnRef/VmClosure 时按 call_value 语义调用（对齐 interp call_value：Closure
    /// 拒命名实参）；否则 None（保持原「无方法」文案，parity 锁）
    fn call_fn_field(
        &mut self,
        recv: &Value,
        name: &str,
        pos: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> Result<Option<MethodOut>, Flow> {
        let Value::Struct(inst) = recv else {
            return Ok(None);
        };
        let Some(f) = inst.borrow().get_cloned(name) else {
            return Ok(None);
        };
        if !matches!(f, Value::FnRef(_) | Value::VmClosure(_)) {
            return Ok(None);
        }
        Ok(Some(match self.bind_call(&f, pos, named)? {
            BoundCall::Fn(idx, bound) => MethodOut::Frame(idx, bound),
            BoundCall::Closure(idx, locals) => MethodOut::Closure(idx, locals),
        }))
    }

    /// impl 方法解析与实参绑定（call_method 的 impl 分支抽出，native 后端复用）：
    /// 命中 → Some((code object 下标, 含 self 的实参表))；未命中 → None
    pub fn resolve_impl_method(
        &mut self,
        recv: &Value,
        name: &str,
        mut pos: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> Result<Option<(u32, Vec<Value>)>, Flow> {
        let tname = match recv {
            Value::Struct(inst) => inst.borrow().name().to_string(),
            Value::EnumVariant(ev) => ev.enum_name.clone(),
            _ => String::new(),
        };
        let Some(&idx) = self.prog.methods.get(&tname).and_then(|m| m.get(name)) else {
            return Ok(None);
        };
        let code = Rc::new(self.prog.code_objects[idx as usize].clone());
        // 对齐 interp bind_params：命名按名对位、其余按位（跳 self）；未匹配命名静默丢弃
        let mut bound: Vec<Value> = Vec::new();
        for (i, p) in code.params.iter().enumerate() {
            if i == 0 && code.is_method {
                continue; // self
            }
            if let Some(j) = named.iter().position(|(n, _)| n == &p.name) {
                bound.push(named[j].1.clone());
            } else if !pos.is_empty() {
                bound.push(pos.remove(0));
            } else {
                return Err(Flow::Panic(format!("参数 {} 缺少实参", p.name)));
            }
        }
        if !pos.is_empty() {
            return Err(Flow::Panic("实参个数超出参数表".into()));
        }
        let mut vals = vec![recv.clone()];
        vals.extend(bound);
        Ok(Some((idx, vals)))
    }

    /// FFI：Py 句柄方法调用桥（native 后端复用）。
    /// Py 异常 → Err(Flow::Err(result_err(e)))，调用方按 err 侧返回处理（对齐 step 语义）
    pub fn py_call_method(
        &mut self,
        recv: Value,
        name: &str,
        pos: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> Result<Value, Flow> {
        if name == "as" {
            return Err(Flow::Panic("as[T]() 缺少类型实参".into()));
        }
        let dyi = Rc::clone(&self.dyi);
        let throws = dyi
            .method_pool(name)
            .first()
            .map(|f| f.throws)
            .unwrap_or(false);
        let f = dyad_interp::py::get_attr(&recv, name).map_err(Flow::Panic)?;
        match dyad_interp::py::call_value(&f, &pos, &named) {
            Ok(r) => Ok(if throws { Value::result_ok(r) } else { r }),
            Err(e) => Err(Flow::Err(Value::result_err(e))),
        }
    }

    /// FFI：py 模块前缀调用桥（native 后端复用）。
    /// Py 异常 → Err(Flow::Err(result_err(e)))，调用方按 err 侧返回处理（对齐 step 语义）
    pub fn exec_call_py(
        &mut self,
        path: &str,
        pos: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> Result<Value, Flow> {
        let segs: Vec<&str> = path.split('.').collect();
        let mut v = self
            .py_modules
            .get(segs[0])
            .cloned()
            .ok_or_else(|| Flow::Panic(format!("未知 Py 模块 {}", segs[0])))?;
        for s in &segs[1..segs.len() - 1] {
            v = dyad_interp::py::get_attr(&v, s).map_err(Flow::Panic)?;
        }
        let f = dyad_interp::py::get_attr(&v, segs[segs.len() - 1]).map_err(Flow::Panic)?;
        let dyi = Rc::clone(&self.dyi);
        let seg_owned: Vec<String> = segs.iter().map(|s| s.to_string()).collect();
        let throws = dyi
            .module_fn(segs[0], &seg_owned[1..])
            .map(|f| f.throws)
            .or_else(|| {
                if segs.len() >= 3 {
                    dyi.class_method(segs[segs.len() - 2], segs[segs.len() - 1])
                        .map(|f| f.throws)
                } else {
                    None
                }
            })
            .unwrap_or(false);
        match dyad_interp::py::call_value(&f, &pos, &named) {
            Ok(r) => Ok(if throws { Value::result_ok(r) } else { r }),
            Err(e) => Err(Flow::Err(Value::result_err(e))),
        }
    }

    // ── must 校验（对齐 interp apply_must/must_int/must_len；参数求值走 mini-eval）──

    /// `?` 传播前的 From 转换（决策 #19，对齐 interp convert_err_via_from）：
    /// err 侧载荷类型 ≠ 当前函数错误类型时，查 from_pool[E] 转换（待办 #20：
    /// 多 impl From[X] for E 按载荷类型名遍历匹配，None 参数作兜底候选）
    pub fn convert_err_via_from(&mut self, v: Value, code: &Rc<CodeObj>) -> Result<Value, Flow> {
        let Some(err_ty) = &code.err_ty else {
            return Ok(v);
        };
        // 只处理 Result.Err 单载荷（JoinError 同名直通；Option 无错误收敛概念）
        let (payload_ty, payload) = match &v {
            Value::EnumVariant(ev)
                if ev.enum_name == "Result" && ev.variant == "Err" && ev.payload.len() == 1 =>
            {
                (payload_type_name(&ev.payload[0]), ev.payload[0].clone())
            }
            _ => return Ok(v),
        };
        if payload_ty.as_deref() == Some(err_ty.as_str()) {
            return Ok(v); // 同类型，无需转换
        }
        if let Some(pool) = self.prog.from_pool.get(err_ty) {
            // 载荷类型名不可知（Py 句柄等）：取首个候选（单 impl 先例）
            let cand = match &payload_ty {
                None => pool.first(),
                Some(name) => pool
                    .iter()
                    .find(|c| c.param.as_deref() == Some(name.as_str()))
                    .or_else(|| pool.iter().find(|c| c.param.is_none())),
            };
            if let Some(c) = cand {
                let conv = Rc::new(self.prog.code_objects[c.idx as usize].clone());
                let depth = self.frames.len();
                self.push_fn_frame(conv, vec![payload])?;
                if let Ok(FrameOut::Value(r) | FrameOut::ErrVal(r)) = self.exec_frames(depth) {
                    return Ok(Value::result_err(r));
                }
            }
        }
        Ok(v)
    }

    pub fn check_ret_musts(&mut self, code: &Rc<CodeObj>, v: &Value) -> Result<(), Flow> {
        if code.ret_musts.is_empty() {
            return Ok(());
        }
        for c in &code.ret_musts {
            self.apply_must(&code.name, "返回值", v, c)?;
        }
        Ok(())
    }

    pub fn check_field_musts(&mut self, sname: &str, field: &str, v: &Value) -> Result<(), Flow> {
        let cs = self
            .prog
            .struct_musts
            .get(sname)
            .and_then(|m| m.get(field))
            .cloned()
            .unwrap_or_default();
        for c in &cs {
            self.apply_must(sname, field, v, c)?;
        }
        Ok(())
    }

    /// must 约束参数求值（mini-eval）：字面量 / 负号 / 算术 / 单段名称 / 区间表达式。
    /// interp 全量 eval_expr 的子集；check 层已保证约束合法性（D0109）
    fn must_eval(&self, e: &Expr) -> Result<Value, Flow> {
        match e {
            Expr::Int { text, .. } => Ok(Value::Int(text.parse().unwrap_or(0))),
            Expr::Float { text, .. } => Ok(Value::Float(text.parse().unwrap_or(0.0))),
            Expr::Bool { value, .. } => Ok(Value::Bool(*value)),
            Expr::NoneLit { .. } => Ok(Value::option_none()),
            Expr::Str { parts, .. } => {
                let mut out = String::new();
                for p in parts {
                    match p {
                        StrPart::Lit(s) => out.push_str(s),
                        StrPart::Interp(x) => {
                            let v = self.must_eval(x)?;
                            out.push_str(&display(&v));
                        }
                    }
                }
                Ok(Value::Str(out))
            }
            Expr::UnaryNeg { inner, .. } => {
                let v = self.must_eval(inner)?;
                match v {
                    Value::Int(n) => Ok(Value::Int(-n)),
                    Value::Float(f) => Ok(Value::Float(-f)),
                    other => Err(Flow::Panic(format!("无法取负：{}", display(&other)))),
                }
            }
            Expr::UnaryNot { inner, .. } => {
                // C5 批：must 约束求值同支持 not / !
                let v = self.must_eval(inner)?;
                match v {
                    Value::Bool(b) => Ok(Value::Bool(!b)),
                    other => Err(Flow::Panic(format!("无法取非：{}", display(&other)))),
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let l = self.must_eval(lhs)?;
                let r = self.must_eval(rhs)?;
                apply_binop(*op, &l, &r)
            }
            Expr::Path { segs, .. } if segs.len() == 1 => {
                let name = &segs[0];
                // 名称 → 当前帧槽位（must 参数引用局部变量）
                if let Some(f) = self.frames.last() {
                    if let Some(slot) = f.code.names.get(name) {
                        return Ok(f.locals.get(*slot as usize).cloned().unwrap_or(Value::Unit));
                    }
                }
                match name.as_str() {
                    "None" => Ok(Value::option_none()),
                    "Elapsed" => Ok(Value::join_elapsed()),
                    "Cancelled" => Ok(Value::join_cancelled()),
                    _ => Err(Flow::Panic(format!("未知名称：{name}"))),
                }
            }
            Expr::Range {
                from,
                to,
                inclusive,
                ..
            } => {
                let f = self.must_eval(from)?;
                let Value::Int(f) = f else {
                    return Err(Flow::Panic("range 起点应为 Int".into()));
                };
                let t = match to {
                    Some(t) => match self.must_eval(t)? {
                        Value::Int(n) => n,
                        _ => return Err(Flow::Panic("range 终点应为 Int".into())),
                    },
                    None => return Err(Flow::Panic("开区间 range 暂不支持运行时迭代".into())),
                };
                Ok(Value::Range(f, t, *inclusive))
            }
            _ => Err(Flow::Panic(
                "VM 暂不支持 must 参数中的该表达式（受支持：字面量/名称/算术/区间）".into(),
            )),
        }
    }

    fn must_int(&self, e: &Expr, sname: &str, field: &str, op: &str) -> Result<i64, Flow> {
        match self.must_eval(e)? {
            Value::Int(n) => Ok(n),
            other => Err(Flow::Panic(format!(
                "{sname}.{field}: must {op} 参数应为 Int，得到 {}",
                display(&other)
            ))),
        }
    }

    fn must_len(&self, v: &Value, sname: &str, field: &str) -> Result<i64, Flow> {
        match v {
            Value::Str(s) => Ok(s.chars().count() as i64),
            Value::List(l) => Ok(l.borrow().len() as i64),
            Value::Map(m) => Ok(m.borrow().len() as i64),
            other => Err(Flow::Panic(format!(
                "{sname}.{field}: len 约束只作用于 String/List/Map，得到 {}",
                display(other)
            ))),
        }
    }

    pub fn apply_must(
        &mut self,
        sname: &str,
        field: &str,
        v: &Value,
        c: &Constraint,
    ) -> Result<(), Flow> {
        // must 约束整名匹配（fs.exists 等点式路径存为多段 path）
        let op = c.path.join(".");
        let op = op.as_str();
        // 可空字段：None 直通；Some(x) 解包校验
        let v_opt;
        let v = match v {
            Value::EnumVariant(ev) if ev.variant == "None" && ev.payload.is_empty() => {
                return Ok(());
            }
            Value::EnumVariant(ev) if ev.variant == "Some" && ev.payload.len() == 1 => {
                v_opt = &ev.payload[0];
                &v_opt
            }
            v => v,
        };
        let fail = |desc: String| -> Flow {
            Flow::Panic(format!(
                "must 校验失败：{sname}.{field} 值 {} 不满足 {desc}",
                display(v)
            ))
        };
        let param_err = |expected: &str, got: &Value| -> Flow {
            Flow::Panic(format!(
                "{sname}.{field}: must {op} 参数应为 {expected}，得到 {}",
                display(got)
            ))
        };
        let (ok, desc) = match op {
            "len" => {
                let a = c.args.first().ok_or_else(|| fail("len()".into()))?;
                match a {
                    Expr::Range {
                        from,
                        to,
                        inclusive,
                        ..
                    } => {
                        let lo = self.must_int(from, sname, field, op)?;
                        let to = to.as_ref().ok_or_else(|| fail("len(下界..上界)".into()))?;
                        let hi = self.must_int(to, sname, field, op)?;
                        let n = self.must_len(v, sname, field)?;
                        let d = if *inclusive {
                            format!("len({lo}..={hi})")
                        } else {
                            format!("len({lo}..{hi})")
                        };
                        let ok = if *inclusive {
                            n >= lo && n <= hi
                        } else {
                            n > lo && n < hi
                        };
                        (ok, d)
                    }
                    _ => {
                        let n = self.must_len(v, sname, field)?;
                        match self.must_eval(a)? {
                            Value::Int(x) => (n == x, format!("len({x})")),
                            other => return Err(param_err("Int 或区间", &other)),
                        }
                    }
                }
            }
            "range" => {
                let a = c.args.first().ok_or_else(|| fail("range()".into()))?;
                let Expr::Range {
                    from,
                    to,
                    inclusive,
                    ..
                } = a
                else {
                    let other = self.must_eval(a)?;
                    return Err(param_err("区间表达式", &other));
                };
                let lo_v = self.must_eval(from)?;
                let lo_v = match &lo_v {
                    Value::Int(_) | Value::Float(_) => lo_v,
                    other => return Err(param_err("数值下界", other)),
                };
                let hi_v = match to.as_ref() {
                    Some(t) => {
                        let h = self.must_eval(t)?;
                        match &h {
                            Value::Int(_) | Value::Float(_) => Some(h),
                            other => return Err(param_err("数值上界", other)),
                        }
                    }
                    None => None,
                };
                let ge_lo = num_cmp(v, &lo_v).is_some_and(|o| o != std::cmp::Ordering::Less);
                let ok = match (&hi_v, *inclusive) {
                    (Some(hi), true) => {
                        ge_lo && num_cmp(v, hi).is_some_and(|o| o != std::cmp::Ordering::Greater)
                    }
                    (Some(hi), false) => ge_lo && num_cmp(v, hi) == Some(std::cmp::Ordering::Less),
                    (None, _) => ge_lo,
                };
                let d = match (&hi_v, *inclusive) {
                    (Some(hi), true) => format!("range({}..={})", display(&lo_v), display(hi)),
                    (Some(hi), false) => format!("range({}..{})", display(&lo_v), display(hi)),
                    (None, _) => format!("range({}..)", display(&lo_v)),
                };
                (ok, d)
            }
            "min" | "max" => {
                let a = c.args.first().ok_or_else(|| fail(format!("{op}()")))?;
                let av = self.must_eval(a)?;
                let Some(cmp) = num_cmp(v, &av) else {
                    return Err(param_err("数值", &av));
                };
                let ok = if op == "min" {
                    cmp != std::cmp::Ordering::Less
                } else {
                    cmp != std::cmp::Ordering::Greater
                };
                (ok, format!("{op}({})", display(&av)))
            }
            "one_of" => {
                let mut opts = Vec::new();
                let mut hit = false;
                for a in &c.args {
                    let av = self.must_eval(a)?;
                    if display(&av) == display(v) {
                        hit = true;
                    }
                    opts.push(display(&av));
                }
                (hit, format!("one_of({})", opts.join(" | ")))
            }
            "format" => {
                let a = c.args.first().ok_or_else(|| fail("format()".into()))?;
                let name = match a {
                    Expr::Path { segs, .. } if segs.len() == 1 => segs[0].clone(),
                    Expr::Str { parts, .. } if matches!(parts.as_slice(), [StrPart::Lit(_)]) => {
                        match &parts[0] {
                            StrPart::Lit(s) => s.clone(),
                            _ => return Err(param_err("格式名", v)),
                        }
                    }
                    _ => return Err(fail("format()".into())),
                };
                let Value::Str(s) = v else {
                    return Err(param_err("String 字段值", v));
                };
                let ok = match name.as_str() {
                    "Email" => {
                        let at = s.find('@');
                        match at {
                            Some(i) => {
                                let dom = &s[i + 1..];
                                i > 0 && dom.contains('.') && !s.contains(' ')
                            }
                            None => false,
                        }
                    }
                    "Url" => s.starts_with("http://") || s.starts_with("https://"),
                    _ => {
                        return Err(Flow::Panic(format!(
                            "未知格式约束 format({name})：内建格式仅 Email / Url"
                        )))
                    }
                };
                (ok, format!("format({name})"))
            }
            "fs.exists" => {
                let Value::Str(p) = v else {
                    return Err(param_err("String 路径", v));
                };
                (std::path::Path::new(p).exists(), "fs.exists".into())
            }
            _ => return Err(Flow::Panic(format!("未知 must 约束 {op}"))),
        };
        if ok {
            Ok(())
        } else {
            Err(fail(desc))
        }
    }
}

// ── http server（docs/标准库_v1.md §4；interp/vm 双后端 parity）──

impl Vm {
    /// 立即调用一个方法并取回结果（http Err.status() 状态码接管用）
    fn invoke_method_now(
        &mut self,
        recv: Value,
        name: &str,
        pos: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> Result<Value, Flow> {
        match self.call_method(recv, name, pos, named)? {
            MethodOut::Value(v) => Ok(v),
            MethodOut::Frame(idx, args) => {
                self.exec_frame_now(Rc::new(self.prog.code_objects[idx as usize].clone()), args)
            }
            MethodOut::Closure(idx, locals) => self.exec_closure_frame_now(
                Rc::new(self.prog.code_objects[idx as usize].clone()),
                locals,
            ),
        }
    }

    /// 阻塞服务循环（§4.1：run -> Never；单线程顺序处理请求，与 interp 同源语义）
    fn http_server_run(&mut self, st: &Rc<RefCell<HttpServerState>>) -> Result<Value, Flow> {
        use std::io::Write;
        let addr = st.borrow().addr.clone();
        let bind_addr = if addr.starts_with(':') {
            format!("127.0.0.1{addr}")
        } else {
            addr.clone()
        };
        let listener = std::net::TcpListener::bind(&bind_addr)
            .map_err(|e| Flow::Panic(format!("server.run 绑定失败 {bind_addr}：{e}")))?;
        if let Ok(local) = listener.local_addr() {
            self.http_bound_port
                .store(local.port(), std::sync::atomic::Ordering::Release);
        }
        let limit = self.http_request_limit;
        let mut served = 0usize;
        for stream in listener.incoming() {
            let mut stream = match stream {
                Ok(s) => s,
                Err(_) => continue,
            };
            let Some(req) = dyad_interp::read_http_request(&mut stream) else {
                continue;
            };
            served += 1;
            let resp = match self.http_handle_request(st, &req) {
                Ok(Value::Str(s)) => s,
                Ok(_) => dyad_interp::http_response(
                    500,
                    "Internal Server Error",
                    &dyad_interp::json_error_body("内部错误"),
                ),
                Err(Flow::Exit(c)) => return Err(Flow::Exit(c)),
                Err(Flow::Panic(p)) => dyad_interp::http_response(
                    500,
                    "Internal Server Error",
                    &dyad_interp::json_error_body(&p),
                ),
                Err(_) => dyad_interp::http_response(
                    500,
                    "Internal Server Error",
                    &dyad_interp::json_error_body("内部错误"),
                ),
            };
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            if let Some(n) = limit {
                if served >= n {
                    break;
                }
            }
        }
        Ok(Value::Unit)
    }

    /// 单请求处理：路由匹配（404/405）→ 装配实参 → 调 handler →
    /// Ok→200 + json.stringify / Err→status() 接管否则 500
    fn http_handle_request(
        &mut self,
        st: &Rc<RefCell<HttpServerState>>,
        req: &dyad_interp::HttpRequest,
    ) -> Result<Value, Flow> {
        let routes = st.borrow().routes.clone();
        let mut found: Option<(Vec<(String, String)>, Value)> = None;
        let mut path_exists = false;
        for (m, pat, h) in &routes {
            if let Some(caps) = dyad_interp::match_route(pat, &req.path) {
                path_exists = true;
                if *m == req.method {
                    found = Some((caps, h.clone()));
                    break;
                }
            }
        }
        let Some((caps, handler)) = found else {
            let (code, reason) = if path_exists {
                (405u16, "Method Not Allowed")
            } else {
                (404, "Not Found")
            };
            let body = dyad_interp::json_error_body(&format!("{} {}", req.method, req.path));
            return Ok(Value::Str(dyad_interp::http_response(code, reason, &body)));
        };
        let state = st.borrow().state.clone();
        match self.http_call_handler(&handler, &caps, req, &state) {
            Ok(Ok(v)) => {
                if let Value::EnumVariant(ev) = &v {
                    if ev.enum_name == "Result" {
                        if ev.variant == "Ok" && ev.payload.len() == 1 {
                            return self.http_json_response(200, &ev.payload[0]);
                        }
                        if ev.variant == "Err" && ev.payload.len() == 1 {
                            let code = self.err_status_code(&ev.payload[0]);
                            return self.http_error_response(code, &ev.payload[0]);
                        }
                    }
                }
                self.http_json_response(200, &v)
            }
            Ok(Err((code, msg))) => {
                let (reason, _) = dyad_interp::response_reason(code);
                Ok(Value::Str(dyad_interp::http_response(
                    code,
                    reason,
                    &dyad_interp::json_error_body(&msg),
                )))
            }
            Err(Flow::Panic(p)) => Ok(Value::Str(dyad_interp::http_response(
                500,
                "Internal Server Error",
                &dyad_interp::json_error_body(&p),
            ))),
            Err(other) => Err(other),
        }
    }

    fn http_json_response(&mut self, code: u16, v: &Value) -> Result<Value, Flow> {
        let body = match dyad_interp::json_stringify(&dyad_interp::error_to_json(v)) {
            Ok(Value::Str(s)) => s,
            _ => dyad_interp::json_error_body(&display(v)),
        };
        let (reason, ct) = dyad_interp::response_reason(code);
        Ok(Value::Str(dyad_interp::http_response_ct(
            code, reason, &body, ct,
        )))
    }

    fn http_error_response(&mut self, code: u16, e: &Value) -> Result<Value, Flow> {
        let body = match dyad_interp::json_stringify(&dyad_interp::error_to_json(e)) {
            Ok(Value::Str(s)) => format!("{{\"error\": {s}}}"),
            _ => dyad_interp::json_error_body(&display(e)),
        };
        let (reason, ct) = dyad_interp::response_reason(code);
        Ok(Value::Str(dyad_interp::http_response_ct(
            code, reason, &body, ct,
        )))
    }

    fn err_status_code(&mut self, e: &Value) -> u16 {
        if let Some(tn) = payload_type_name(e) {
            if self
                .prog
                .methods
                .get(&tn)
                .map(|m| m.contains_key("status"))
                .unwrap_or(false)
            {
                if let Ok(v) = self.invoke_method_now(e.clone(), "status", Vec::new(), Vec::new()) {
                    if let Some(code) = dyad_interp::status_variant_code(&v) {
                        return code;
                    }
                }
            }
        }
        500
    }

    /// handler 实参装配（对齐 interp http_call_handler）：
    /// 路径参数按名绑定 / 有默认值形参 → query / 带 must 的 struct 形参 → JSON body
    /// （失败 422）/ 剩余唯一形参 → state 注入
    fn http_call_handler(
        &mut self,
        handler: &Value,
        caps: &[(String, String)],
        req: &dyad_interp::HttpRequest,
        state: &Value,
    ) -> Result<Result<Value, (u16, String)>, Flow> {
        match handler {
            Value::FnRef(name) => {
                let Some(&idx) = self.prog.fns.get(name) else {
                    return Ok(Err((500, format!("未知 handler {name}"))));
                };
                let code = self.prog.code_objects[idx as usize].clone();
                let mut args: Vec<Value> = Vec::new();
                let mut state_used = false;
                for (pi, p) in code.params.iter().enumerate() {
                    if code.is_method && pi == 0 {
                        continue;
                    }
                    if let Some((_, raw)) = caps.iter().find(|(n, _)| n == &p.name) {
                        let parsed = match &p.ty {
                            Some(ty) => dyad_interp::parse_typed(raw, ty),
                            None => Err("类型不可从请求装配".into()),
                        };
                        match parsed {
                            Ok(v) => args.push(v),
                            Err(e) => return Ok(Err((400, format!("路径参数 {}：{e}", p.name)))),
                        }
                        continue;
                    }
                    if let Some(ty) = &p.ty {
                        if dyad_interp::type_last_name(ty).as_deref() == Some("Headers") {
                            args.push(Value::Headers(Rc::new(req.headers.clone())));
                            continue;
                        }
                    }
                    if let Some(dc) = p.default_code {
                        match req.query.get(&p.name) {
                            Some(raw) => {
                                let parsed = match &p.ty {
                                    Some(ty) => dyad_interp::parse_typed(raw, ty),
                                    None => Err("类型不可从请求装配".into()),
                                };
                                match parsed {
                                    Ok(v) => args.push(v),
                                    Err(e) => {
                                        return Ok(Err((
                                            422,
                                            format!("query 参数 {}：{e}", p.name),
                                        )))
                                    }
                                }
                            }
                            None => {
                                let dcode = Rc::new(self.prog.code_objects[dc as usize].clone());
                                match self.exec_frame_now(dcode, Vec::new()) {
                                    Ok(v) => args.push(v),
                                    Err(Flow::Panic(pm)) => return Err(Flow::Panic(pm)),
                                    Err(_) => {
                                        return Ok(Err((
                                            500,
                                            format!("参数 {} 默认值求值失败", p.name),
                                        )))
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if let Some(sname) = p.ty.as_ref().and_then(dyad_interp::type_last_name) {
                        if self.prog.struct_musts.contains_key(&sname) {
                            match self.build_body_struct(&sname, &req.body) {
                                Ok(v) => args.push(v),
                                Err(e) => return Ok(Err((422, e))),
                            }
                            continue;
                        }
                    }
                    if state_used {
                        return Ok(Err((
                            500,
                            format!(
                                "handler 形参 {} 无法装配（路径参数/query/state 至多一个 state 形参）",
                                p.name
                            ),
                        )));
                    }
                    state_used = true;
                    args.push(state.clone());
                }
                self.invoke_now(Value::FnRef(name.clone()), args, Vec::new())
                    .map(Ok)
            }
            Value::VmClosure(_) => {
                let mut args: Vec<Value> =
                    caps.iter().map(|(_, v)| Value::Str(v.clone())).collect();
                args.push(state.clone());
                self.invoke_now(handler.clone(), args, Vec::new()).map(Ok)
            }
            _ => Ok(Err((500, "handler 必须是具名函数或闭包".into()))),
        }
    }

    /// JSON body → must struct（对齐 interp：字段齐全性 + must 校验；失败 422）
    fn build_body_struct(&mut self, sname: &str, body: &str) -> Result<Value, String> {
        let parsed =
            dyad_interp::json_parse(body).map_err(|e| format!("JSON body 解析失败：{e}"))?;
        let Value::Map(m) = parsed else {
            return Err("JSON body 应为对象".into());
        };
        let field_names = self
            .prog
            .structs
            .get(sname)
            .cloned()
            .ok_or_else(|| format!("未知 struct {sname}"))?;
        let mut fields: HashMap<String, Value> = HashMap::new();
        for f in field_names {
            let v = m
                .borrow()
                .get(&MapKey::Str(f.clone()))
                .cloned()
                .ok_or_else(|| format!("缺少字段 {f}"))?;
            fields.insert(f, v);
        }
        if let Some(musts) = self.prog.struct_musts.get(sname).cloned() {
            for (fname, cs) in &musts {
                let v = fields.get(fname).cloned().unwrap_or(Value::Unit);
                for c in cs {
                    self.apply_must(sname, fname, &v, c).map_err(|f| match f {
                        Flow::Panic(p) => p,
                        _ => "must 校验失败".into(),
                    })?;
                }
            }
        }
        Ok(Value::struct_val(sname.to_string(), fields))
    }
}

/// FFI：`?` From 转换判据——err 侧载荷的类型名（Struct 名 / 枚举名，对齐 interp）
fn payload_type_name(v: &Value) -> Option<String> {
    match v {
        Value::Struct(inst) => Some(inst.borrow().name().to_string()),
        Value::EnumVariant(ev) => Some(ev.enum_name.clone()),
        _ => None,
    }
}

enum OrOut {
    KeepTrue,
    Some(Value),
    Fall,
}

#[derive(Debug)]
pub enum MethodOut {
    Value(Value),
    /// impl 方法：code object 下标 + 含 self 的实参表，调用方压帧执行
    /// （VM 走 push_fn_frame；native/wasm 走 call_buf → 生成码/wasm shim）
    Frame(u32, Vec<Value>),
    /// C10（T-DM1-05）：fn 类型字段直调的闭包——code 下标 + 完整槽位 locals
    /// （captures+params+…，bind_call Closure 布局），调用方按闭包布局压帧
    /// （VM 直接压 VFrame；native/wasm 走 call_buf，同 Frame 共用 call_buf 路径）
    Closure(u32, Vec<Value>),
}

/// bind_call 结果：具名函数（code object 下标 + 已绑定实参）或闭包（code 下标 + 含捕获的完整槽位）
pub enum BoundCall {
    Fn(u32, Vec<Value>),
    Closure(u32, Vec<Value>),
}

/// fs.glob（对齐 interp：相对路径基于当前目录；目录展开 + 通配匹配）
fn collect_glob(pat: &str, out: &mut Vec<String>) -> Result<(), Flow> {
    // 与 interp fs_glob 相同策略：拆出无通配的目录前缀，扫描 + wildcard_match
    let (dir_part, pat_part) = match pat.rfind('/') {
        Some(i) => (&pat[..=i], &pat[i + 1..]),
        None => ("", pat),
    };
    let has_wild = pat.contains('*') || pat.contains('?');
    if !has_wild {
        if std::path::Path::new(pat).exists() {
            out.push(pat.to_string());
        }
        return Ok(());
    }
    let base = if dir_part.is_empty() {
        ".".to_string()
    } else {
        dir_part.trim_end_matches('/').to_string()
    };
    let rd = std::fs::read_dir(&base).map_err(|_| Flow::Panic(format!("目录不存在：{base}")))?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if wildcard_match(pat_part, &name) {
            let full = if dir_part.is_empty() {
                name.clone()
            } else {
                format!("{dir_part}{name}")
            };
            out.push(full);
        }
    }
    Ok(())
}
