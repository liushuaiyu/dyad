//! 树遍历解释器（Phase 2 第一步）
//!
//! 覆盖：语句（let/guard/if/for/defer/assign）、表达式（match/闭包/spawn-join/?/插值）、
//! 方法分派（内建 + impl）、内建标准预导入（规格 §1.3）。
//!
//! v0 顺序语义限制（刻意简化，均记录在待办清单）：
//! - `spawn` 立即求值任务体（`spawn fn() {...}` 直接调用该闭包）；join 返回已完成结果，
//!   无真实并发与 Elapsed 路径
//! - `exit()` 直接终止，帧内 defer 仍按 LIFO 执行
//! - List/Map/Struct 内部可变：`push` 等作用于共享底层数据（Python 式）
//! - 方法调用：impl 方法按签名绑定命名实参；内建方法按 std.dyi 契约形参名
//!   对位命名实参（rebind_builtin_named，vm 同规则）；无契约内建仅位置实参
//!
//! defer 语义（2026-11-20 修复，RFC-0005 坑 11）：函数体作用域手动管理，
//! 边界求值时可访问体级绑定（对齐 VM/native 共享槽位）。残余限制：嵌套块
//! （if/for）内 let 的 defer 引用仍查名失败被 `let _ =` 吞掉（VM/native 无此
//! 限制；defer 通常引用参数或体级绑定，先记录不深修）。
//!
//! 内存语义（RFC-0003 定案，2026-11-11）：值模型为 RC 引用语义（Rc<RefCell<Value>>），
//! 基本类型值拷贝；引用环 v0.x 会泄漏（已知限制）——周期收集器/weak 评估结论（2026-11-12，
//! RFC-0004）：判据未触发（无真实用户数据，语料零环面），维持已知限制，预案见 RFC-0004 §6。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dyad_syntax::ast::*;
use dyad_syntax::Program;

use crate::value::{
    display, ClosureVal, EnumVariantVal, HttpResponseState, HttpServerState, MapKey, MutexHolder,
    Value,
};

/// 控制流信号（以 Result 的 Err 通道传播）
pub enum Flow {
    /// return（含 match 臂内 return）
    Return(Value),
    /// `?` 提前返回：函数返回值 = 携带的 Err/None 值
    Err(Value),
    /// exit(n)：帧内 defer 执行完毕后终止
    Exit(i32),
    /// 运行时错误（未知名、类型不符操作等）
    Panic(String),
    /// break（C4 批）：跳出一层循环；仅 while/for 体执行处拦截，其余位置传播即内部错误
    Break,
    /// 仅 vm 后端产生（示例 4 / 决策 #12）：绿色线程在 Channel 阻塞点停车，
    /// 由调度器登记等待、被唤醒后重跑当前指令。interp 顺序语义不会产生此信号
    Blocked,
}

type Eval = Result<Value, Flow>;

/// 二元运算（VM 与解释器共用，保证语义/文案单一来源）
pub fn apply_binop(op: BinOp, l: &Value, r: &Value) -> Eval {
    use BinOp::*;
    let numeric = |v: &Value| -> Option<(f64, bool)> {
        match v {
            Value::Int(n) => Some((*n as f64, true)),
            Value::Float(f) => Some((*f, false)),
            _ => None,
        }
    };
    match op {
        BitAnd | BitOr | BitXor | Shl | Shr => {
            let (Value::Int(a), Value::Int(b)) = (l, r) else {
                return Err(Flow::Panic(format!(
                    "位运算仅支持 Int，得到 {} 与 {}",
                    display(l),
                    display(r)
                )));
            };
            let res = match op {
                BitAnd => a & b,
                BitOr => a | b,
                BitXor => a ^ b,
                Shl | Shr => {
                    if *b < 0 || *b >= 64 {
                        return Err(Flow::Panic(format!("移位位数越界：{b}（应为 0..=63）")));
                    }
                    if op == Shl {
                        a.wrapping_shl(*b as u32)
                    } else {
                        a.wrapping_shr(*b as u32)
                    }
                }
                _ => unreachable!(),
            };
            Ok(Value::Int(res))
        }
        Add => match (l, r) {
            // RFC-0013：Int 溢出统一 64 位二补数环绕（对齐 native/wasm 快路径）
            (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a.wrapping_add(*b))),
            (Value::Str(a), Value::Str(b)) => Ok(Value::Str(format!("{a}{b}"))),
            _ => {
                if let (Some((a, ai)), Some((b, bi))) = (numeric(l), numeric(r)) {
                    if ai && bi {
                        return Ok(Value::Int(a as i64 + b as i64));
                    }
                    return Ok(Value::Float(a + b));
                }
                Err(Flow::Panic(format!(
                    "不支持的 +：{} 与 {}",
                    display(l),
                    display(r)
                )))
            }
        },
        Sub | Mul | Div | Rem | Lt | Le | Gt | Ge => {
            if let (Value::Int(a), Value::Int(b)) = (l, r) {
                match op {
                    // RFC-0013：Int 溢出统一 64 位二补数环绕（对齐 native/wasm 快路径）
                    Sub => return Ok(Value::Int(a.wrapping_sub(*b))),
                    Mul => return Ok(Value::Int(a.wrapping_mul(*b))),
                    Div => return Ok(Value::Int(a / b)),
                    // C5 批：% 取模，Rust 截断取余语义（Int%Int 同号；Float 走 f64 rem）
                    Rem => return Ok(Value::Int(a % b)),
                    Lt => return Ok(Value::Bool(a < b)),
                    Le => return Ok(Value::Bool(a <= b)),
                    Gt => return Ok(Value::Bool(a > b)),
                    Ge => return Ok(Value::Bool(a >= b)),
                    _ => {}
                }
            }
            if let (Some((a, _)), Some((b, _))) = (numeric(l), numeric(r)) {
                match op {
                    Lt => return Ok(Value::Bool(a < b)),
                    Le => return Ok(Value::Bool(a <= b)),
                    Gt => return Ok(Value::Bool(a > b)),
                    Ge => return Ok(Value::Bool(a >= b)),
                    // Float 算术三运算各自独立——v0.1 曾把 Mul/Div 粘贴成 a - b
                    //（两后端 vm/interp 同源共错，assert_eq 拦截：2.0*3.0 → -1）
                    Sub => return Ok(Value::Float(a - b)),
                    Mul => return Ok(Value::Float(a * b)),
                    Div => return Ok(Value::Float(a / b)),
                    Rem => return Ok(Value::Float(a % b)),
                    _ => {}
                }
            }
            if let (Value::Str(a), Value::Str(b)) = (l, r) {
                return Ok(Value::Bool(match op {
                    Lt => a < b,
                    Le => a <= b,
                    Gt => a > b,
                    Ge => a >= b,
                    _ => return Err(Flow::Panic("字符串不支持算术运算".into())),
                }));
            }
            Err(Flow::Panic(format!(
                "不支持的运算：{} {:?} {}",
                display(l),
                op,
                display(r)
            )))
        }
        Eq | Ne => {
            let same = value_eq(l, r);
            Ok(Value::Bool(if op == Eq { same } else { !same }))
        }
        _ => Err(Flow::Panic(format!("不支持的运算符 {op:?}"))),
    }
}

/// 未捕获错误的显示值：解包 Result Err / JoinError Failed 的载荷（E.Bad → "Bad"），
/// None / Elapsed / Cancelled 保持变体本身
/// 当前进程常驻内存（kB）；跨平台：Linux /proc → Unix ps → Windows PowerShell；失败返回 -1。
/// P2（2026-12-18）：内存分账压测从“仅 Linux /proc 手解析”升级为 std 内建 `process.rss_kb()`。
pub fn process_rss_kb() -> i64 {
    if let Ok(text) = std::fs::read_to_string("/proc/self/status") {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
                if let Ok(v) = digits.parse::<i64>() {
                    return v;
                }
            }
        }
    }
    #[cfg(unix)]
    {
        let pid = std::process::id().to_string();
        if let Ok(out) = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout);
                if let Ok(v) = s.trim().parse::<i64>() {
                    return v;
                }
            }
        }
    }
    #[cfg(windows)]
    {
        let cmd = format!("(Get-Process -Id {}).WorkingSet64", std::process::id());
        if let Ok(out) = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &cmd])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout);
                if let Ok(bytes) = s.trim().parse::<i64>() {
                    return bytes / 1024;
                }
            }
        }
    }
    -1
}

pub fn unwrap_err(v: Value) -> Value {
    match v {
        Value::EnumVariant(ev) => {
            if (ev.enum_name == "Result" && ev.variant == "Err")
                || (ev.enum_name == "JoinError" && ev.variant == "Failed")
            {
                if ev.payload.len() == 1 {
                    return ev.payload[0].clone();
                }
                return Value::EnumVariant(ev);
            }
            Value::EnumVariant(ev)
        }
        other => other,
    }
}

/// FFI：`?` From 转换判据——err 侧载荷的类型名（Struct 名 / 枚举名）
pub fn payload_type_name(v: &Value) -> Option<String> {
    match v {
        Value::Struct(inst) => Some(inst.borrow().name().to_string()),
        Value::EnumVariant(ev) => Some(ev.enum_name.clone()),
        _ => None,
    }
}

/// FFI：从函数返回类型提取错误类型名（Result[.., E] → E；JoinError[E] → "JoinError"）
fn err_type_name(ret: &Option<Type>) -> Option<String> {
    if let Some(Type::Path { path, args }) = ret {
        match path.last().map(|s| s.as_str()) {
            Some("Result") if args.len() == 2 => type_last_name(&args[1]),
            Some("JoinError") if args.len() == 1 => Some("JoinError".to_string()),
            _ => None,
        }
    } else {
        None
    }
}

pub fn type_last_name(t: &Type) -> Option<String> {
    match t {
        Type::Path { path, .. } => path.last().cloned(),
        Type::Option(inner) => type_last_name(inner),
        _ => None,
    }
}

/// 函数调用帧：词法作用域栈 + defer 栈（LIFO）
struct Frame {
    scopes: Vec<HashMap<String, Value>>,
    defers: Vec<Expr>,
    /// 当前函数错误类型名（`?` 传播 From 转换判据；None = 顶层/闭包）
    err_ty: Option<String>,
}

/// 运行结果
#[derive(Debug)]
pub enum RunOutcome {
    /// main 正常返回
    Done(Value),
    /// main 内 exit(n)
    Exit(i32),
    /// main 内 `?` 抛出未捕获错误
    Uncaught(Value),
}

/// REPL 单条输入的结果
pub enum SnippetOut {
    /// 求值结果（语句输入为 Unit）
    Value(Value),
    /// 注册的顶层声明名（fn / struct / enum / impl / use）
    Defined(Vec<String>),
    /// 输入中调用 exit(n)
    Exit(i32),
}

pub struct Interp {
    /// 顶层具名函数（REPL 增量注册 → 持有所有权）
    fns: HashMap<String, Rc<FnDef>>,
    /// impl 方法表：类型名 → 方法名 → 定义
    methods: HashMap<String, HashMap<String, Rc<FnDef>>>,
    /// From 收敛候选池（待办 #20）：E → (载荷类型短名, from 定义)；
    /// 多个 impl From[X] for E 共存，运行时按载荷类型名遍历匹配
    from_pool: HashMap<String, Vec<(Option<String>, Rc<FnDef>)>>,
    /// struct 名 → 字段名集合（字面量构造校验）
    structs: HashMap<String, Vec<String>>,
    /// struct 名 → 字段名 → must 约束（定位主张 #4：契约运行时执行）
    struct_musts: HashMap<String, HashMap<String, Vec<Constraint>>>,
    /// enum 名 → 变体 → 载荷个数（变体构造校验）
    enums: HashMap<String, Vec<(String, usize, Vec<String>)>>,
    /// FFI：use py.<模块> 绑定（别名 → 模块 PyHandle）
    py_modules: HashMap<String, Value>,
    /// FFI：.dyi 注册表（as[T]() 下转的类解析）
    dyi: std::rc::Rc<dyad_syntax::dyi::DyiRegistry>,
    /// FFI：use py 模块导入失败的延迟报告（run() 入口检查）
    import_error: Option<String>,
    /// 函数调用帧栈；会话模式下帧 0 为持久全局帧
    frames: Vec<Frame>,
    /// log 输出记录（测试断言用；info 同时 println，warn/error 同时 eprintln）
    pub logs: Vec<String>,
    /// http 测试钩子：run() 绑定监听后写入实际端口（Arc+AtomicU16 跨线程可读；
    /// addr ":0" 时由 OS 分配端口，测试侧轮询此值）
    pub http_bound_port: std::sync::Arc<std::sync::atomic::AtomicU16>,
    /// http 测试钩子：run() 服务满 N 个请求后返回（生产为 None，run 永不返回——
    /// 契约 run() -> Never；此偏离仅为单线程 interp 的可测性，docs/标准库_v1.md §4）
    pub http_request_limit: Option<usize>,
}

impl Interp {
    pub fn new(prog: &Program) -> Self {
        let mut it = Interp {
            fns: HashMap::new(),
            methods: HashMap::new(),
            from_pool: HashMap::new(),
            structs: HashMap::new(),
            struct_musts: HashMap::new(),
            enums: HashMap::new(),
            py_modules: HashMap::new(),
            dyi: std::rc::Rc::new(dyad_syntax::dyi::DyiRegistry::default()),
            import_error: None,
            frames: Vec::new(),
            logs: Vec::new(),
            http_bound_port: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
            http_request_limit: None,
        };
        it.add_program(prog);
        it
    }

    /// 携带 .dyi 注册表构造（FFI：as[T]() 下转解析）
    pub fn with_dyi(prog: &Program, dyi: std::rc::Rc<dyad_syntax::dyi::DyiRegistry>) -> Self {
        let mut it = Self::new(prog);
        it.dyi = dyi;
        it
    }

    /// REPL 会话：空解释器 + 持久全局帧（帧 0）
    pub fn session() -> Self {
        Interp {
            fns: HashMap::new(),
            methods: HashMap::new(),
            from_pool: HashMap::new(),
            structs: HashMap::new(),
            struct_musts: HashMap::new(),
            enums: HashMap::new(),
            py_modules: HashMap::new(),
            dyi: std::rc::Rc::new(dyad_syntax::dyi::DyiRegistry::default()),
            import_error: None,
            frames: vec![Frame {
                scopes: vec![HashMap::new()],
                defers: Vec::new(),
                err_ty: None,
            }],
            logs: Vec::new(),
            http_bound_port: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
            http_request_limit: None,
        }
    }

    /// 注册顶层声明（函数克隆持有，供 REPL 增量调用）
    pub fn add_program(&mut self, prog: &Program) {
        // 2026-12-19（DM3/DM4 缺口 P1）：内建 JsonValue 枚举变体（对齐 checker/compiler）
        self.enums.insert(
            "JsonValue".into(),
            vec![
                ("Null".into(), 0, vec![]),
                ("Bool".into(), 1, vec![]),
                ("Int".into(), 1, vec![]),
                ("Float".into(), 1, vec![]),
                ("Str".into(), 1, vec![]),
                ("Array".into(), 1, vec![]),
                ("Object".into(), 1, vec![]),
            ],
        );
        for item in &prog.items {
            match item {
                Item::Fn(f) => {
                    self.fns.insert(f.name.clone(), Rc::new(f.clone()));
                }
                Item::Struct(s) => {
                    self.structs.insert(
                        s.name.clone(),
                        s.fields.iter().map(|f| f.name.clone()).collect(),
                    );
                    // 字段 must 约束（仅收集非空的，运行时在构造/赋值点执行）
                    let mut musts: HashMap<String, Vec<Constraint>> = HashMap::new();
                    for f in &s.fields {
                        if !f.constraints.is_empty() {
                            musts.insert(f.name.clone(), f.constraints.clone());
                        }
                    }
                    if !musts.is_empty() {
                        self.struct_musts.insert(s.name.clone(), musts);
                    }
                }
                Item::Enum(e) => {
                    self.enums.insert(
                        e.name.clone(),
                        e.variants
                            .iter()
                            .map(|v| {
                                let arity = if v.fields.is_empty() {
                                    v.payload.len()
                                } else {
                                    v.fields.len()
                                };
                                (
                                    v.name.clone(),
                                    arity,
                                    v.fields.iter().map(|f| f.name.clone()).collect(),
                                )
                            })
                            .collect(),
                    );
                    // RFC-0007：登记字段名，供 Display 输出 `V(field: value)`
                    for v in &e.variants {
                        let names: Vec<String> = v.fields.iter().map(|f| f.name.clone()).collect();
                        crate::value::register_enum_fields(&e.name, &v.name, &names);
                    }
                }
                Item::Impl(imp) => {
                    match &imp.target {
                        ImplTarget::Inherent { name, .. } => {
                            let table = self.methods.entry(name.clone()).or_default();
                            for f in &imp.fns {
                                table.insert(f.name.clone(), Rc::new(f.clone()));
                            }
                        }
                        // impl From[PyError] for E：from 注册到 methods[E]["from"] 与
                        // from_pool[E]（多 impl 共存，待办 #20）；无 self 参数
                        ImplTarget::From { for_name, .. } => {
                            let table = self.methods.entry(for_name.clone()).or_default();
                            let pool = self.from_pool.entry(for_name.clone()).or_default();
                            for f in &imp.fns {
                                let fd = Rc::new(f.clone());
                                table.insert(f.name.clone(), fd.clone());
                                pool.push((
                                    f.params.first().and_then(|p| type_last_name(&p.ty)),
                                    fd,
                                ));
                            }
                        }
                    }
                }
                Item::Use(u) if u.is_py && u.path.len() >= 2 => {
                    // FFI：use py.<模块> [as 别名] → 导入模块绑定（决策 #16）
                    let module = u.path[1..].join(".");
                    match crate::py::import_module(&module) {
                        Ok(v) => {
                            let alias = u
                                .alias
                                .clone()
                                .unwrap_or_else(|| u.path.last().cloned().unwrap_or_default());
                            self.py_modules.insert(alias, v);
                        }
                        Err(e) => {
                            self.import_error = Some(format!(
                                "导入 Python 模块 {module} 失败：{}（检查 PYTHONPATH）",
                                crate::value::display(&e)
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // ── 入口 ────────────────────────────────────────────────

    /// 调用 main()，返回运行结果（求值内部错误以 Err(String) 报告）
    pub fn run(&mut self) -> Result<RunOutcome, String> {
        if let Some(e) = &self.import_error {
            return Err(e.clone());
        }
        let main = self
            .fns
            .get("main")
            .ok_or_else(|| "缺少 main() 入口函数".to_string())?
            .clone();
        match self.call_fn_def(&main, Vec::new()) {
            Ok(v) => {
                // main 返回 Err 侧值（Result Err / JoinError / None）= 未捕获错误退出
                if v.is_err_side() {
                    Ok(RunOutcome::Uncaught(unwrap_err(v)))
                } else {
                    Ok(RunOutcome::Done(v))
                }
            }
            Err(Flow::Return(v)) => Ok(RunOutcome::Done(v)),
            Err(Flow::Exit(code)) => Ok(RunOutcome::Exit(code)),
            Err(Flow::Blocked) => unreachable!("interp 顺序语义不会产生 Blocked"),
            Err(Flow::Break) => unreachable!("break 在循环体外已被 checker 拒绝（D0118）"),
            Err(Flow::Err(v)) => Ok(RunOutcome::Uncaught(unwrap_err(v))),
            Err(Flow::Panic(msg)) => Err(msg),
        }
    }

    /// 运行指定顶层函数（dyad test 入口：test_ 前缀测试函数逐个隔离调用）
    pub fn run_fn(&mut self, name: &str) -> Result<RunOutcome, String> {
        if let Some(e) = &self.import_error {
            return Err(e.clone());
        }
        let f = self
            .fns
            .get(name)
            .ok_or_else(|| format!("缺少函数 {name}"))?
            .clone();
        if !f.params.is_empty() {
            return Err(format!(
                "{} 参数个数不符：期望 {}，实际 0",
                name,
                f.params.len()
            ));
        }
        match self.call_fn_def(&f, Vec::new()) {
            Ok(v) => {
                if v.is_err_side() {
                    Ok(RunOutcome::Uncaught(unwrap_err(v)))
                } else {
                    Ok(RunOutcome::Done(v))
                }
            }
            Err(Flow::Return(v)) => Ok(RunOutcome::Done(v)),
            Err(Flow::Exit(code)) => Ok(RunOutcome::Exit(code)),
            Err(Flow::Err(v)) => Ok(RunOutcome::Uncaught(unwrap_err(v))),
            Err(Flow::Panic(msg)) => Err(msg),
            Err(Flow::Blocked) => unreachable!("interp 顺序语义不会产生 Blocked"),
            Err(Flow::Break) => unreachable!("break 在循环体外已被 checker 拒绝（D0118）"),
        }
    }

    // ── REPL 会话求值 ────────────────────────────────────────    /// 求值一段 REPL 输入：
    /// - 整体可作为程序解析（fn/struct/enum/impl/use…）→ 注册声明，返回 Defined
    /// - 否则包成函数体 → 在会话全局帧上求值，语句绑定归入全局层，返回 Value
    ///
    /// v0 限制：逐行不做类型检查；会话帧栈无清理（长会话内存只增不减）
    pub fn eval_snippet(&mut self, src: &str) -> Result<SnippetOut, String> {
        // 1) 声明输入：fn / struct / enum / impl / use
        match dyad_syntax::parse(src) {
            Ok(prog) if !prog.items.is_empty() => {
                let names: Vec<String> = prog.items.iter().map(item_name).collect();
                self.add_program(&prog);
                return Ok(SnippetOut::Defined(names));
            }
            _ => {}
        }

        // 2) 表达式/语句输入：包进函数体（顶层仅允许声明）
        let mut wrapped = String::from("fn main():\n");
        for line in src.lines() {
            if !line.trim().is_empty() {
                wrapped.push_str("    ");
                wrapped.push_str(line);
                wrapped.push('\n');
            }
        }
        let prog = dyad_syntax::parse(&wrapped).map_err(|e| e.to_diagnostic().render())?;
        let body = match prog.items.last() {
            Some(Item::Fn(f)) => &f.body,
            _ => return Err("无法求值：输入既非声明也非表达式".into()),
        };

        // 输入层求值，结束后绑定回收进会话全局层（Python REPL 式持久化）
        let sess = self
            .frames
            .last_mut()
            .ok_or_else(|| "会话帧缺失".to_string())?;
        sess.scopes.push(HashMap::new());
        let mut out = Value::Unit;
        let mut flow: Option<Flow> = None;
        let n = body.stmts.len();
        for (i, s) in body.stmts.iter().enumerate() {
            // 末行表达式 = 输入的值（解析器把块尾表达式归入 Stmt::Expr）
            if i + 1 == n {
                if let Stmt::Expr(e, _) = s {
                    match self.eval_expr(e) {
                        Ok(v) => out = v,
                        Err(f) => flow = Some(f),
                    }
                    break;
                }
            }
            if let Err(f) = self.eval_stmt(s) {
                flow = Some(f);
                break;
            }
        }
        if flow.is_none() {
            if let Some(t) = &body.tail {
                match self.eval_expr(t) {
                    Ok(v) => out = v,
                    Err(f) => flow = Some(f),
                }
            }
        }
        let layer = self.frames.last_mut().unwrap().scopes.pop().unwrap();
        self.frames
            .last_mut()
            .unwrap()
            .scopes
            .last_mut()
            .unwrap()
            .extend(layer);

        match flow {
            None => Ok(SnippetOut::Value(out)),
            // 顶层 return / `?`：按普通结果呈现
            Some(Flow::Return(v)) | Some(Flow::Err(v)) => Ok(SnippetOut::Value(v)),
            Some(Flow::Exit(code)) => Ok(SnippetOut::Exit(code)),
            Some(Flow::Panic(msg)) => Err(msg),
            Some(Flow::Blocked) => unreachable!("interp 顺序语义不会产生 Blocked"),
            Some(Flow::Break) => unreachable!("break 在循环体外已被 checker 拒绝（D0118）"),
        }
    }

    // ── 帧与名字解析 ────────────────────────────────────────

    fn lookup(&self, name: &str) -> Option<Value> {
        let top = self.frames.last()?;
        for s in top.scopes.iter().rev() {
            if let Some(v) = s.get(name) {
                return Some(v.clone());
            }
        }
        if let Some(f) = self.fns.get(name) {
            return Some(Value::FnRef((*f).name.clone()));
        }
        // 内建枚举空载荷变体的裸引用
        match name {
            "None" => Some(Value::option_none()),
            "Elapsed" => Some(Value::join_elapsed()),
            "Cancelled" => Some(Value::join_cancelled()),
            _ => None,
        }
    }

    fn assign_name(&mut self, name: &str, v: Value) -> Eval {
        let top = self
            .frames
            .last_mut()
            .ok_or_else(|| Flow::Panic("无活动帧".into()))?;
        for s in top.scopes.iter_mut().rev() {
            if s.contains_key(name) {
                s.insert(name.into(), v);
                return Ok(Value::Unit);
            }
        }
        Err(Flow::Panic(format!("不能对未绑定变量赋值：{name}")))
    }

    fn bind_names(&mut self, bindings: Vec<(String, Value)>) {
        let top = self.frames.last_mut().unwrap();
        let scope = top.scopes.last_mut().unwrap();
        for (k, v) in bindings {
            scope.insert(k, v);
        }
    }

    // ── 语句求值 ────────────────────────────────────────────

    /// select 臂就绪判定（示例 4 / 决策 #12；只探测不取值，正式取值在臂体重跑 op）：
    /// recv = 有缓冲值或已关闭；join = interp 顺序语义任务体已求值完成，恒就绪
    fn select_ready(&mut self, op: &Expr) -> bool {
        let Some((recv_expr, _)) = dyad_syntax::select_op_parts(op) else {
            return true;
        };
        match self.eval_expr(&recv_expr) {
            Ok(Value::Channel(ch)) => ch.borrow().recv_ready(),
            _ => true, // 形态/类型问题由臂体正式求值报错
        }
    }

    fn eval_block(&mut self, b: &Block) -> Eval {
        self.frames.last_mut().unwrap().scopes.push(HashMap::new());
        let r = self.eval_stmts_and_tail(b);
        self.frames.last_mut().unwrap().scopes.pop();
        r
    }

    /// 求值语句序列 + 尾表达式（不推弹作用域——函数体层由 call_fn_def 手动
    /// 管理，保证 defer 边界求值时块内绑定仍可见）
    fn eval_stmts_and_tail(&mut self, b: &Block) -> Eval {
        let mut out = Value::Unit;
        for s in &b.stmts {
            if let Err(f) = self.eval_stmt(s) {
                // 控制流传播时不弹层：defer 需要访问本块绑定；
                // 残留层随函数帧整体丢弃
                return Err(f);
            }
        }
        if let Some(t) = &b.tail {
            match self.eval_expr(t) {
                Ok(v) => out = v,
                Err(f) => return Err(f),
            }
        }
        Ok(out)
    }

    fn eval_stmt(&mut self, s: &Stmt) -> Result<(), Flow> {
        match s {
            Stmt::Let { pat, value, .. } => {
                let v = self.eval_expr(value)?;
                let b = self
                    .match_pattern(pat, &v)?
                    .ok_or_else(|| Flow::Panic(format!("let 模式不匹配 {}", display(&v))))?;
                self.bind_names(b);
                Ok(())
            }
            Stmt::Guard {
                pat,
                expr,
                else_body,
                ..
            } => {
                let v = self.eval_expr(expr)?;
                let mut bound: Option<Vec<(String, Value)>> = None;
                let pass = match pat {
                    None => match &v {
                        Value::Bool(b) => *b,
                        _ => {
                            return Err(Flow::Panic(format!(
                                "guard 条件应为 Bool，得到 {}",
                                display(&v)
                            )))
                        }
                    },
                    Some(p) => {
                        // guard let：Result/Option 解包，Ok/Some 侧通过
                        if v.is_err_side() {
                            false
                        } else if let Some(pv) = v.ok_payload() {
                            let b = self.match_pattern(p, pv)?;
                            if b.is_some() {
                                bound = b;
                                true
                            } else {
                                false
                            }
                        } else {
                            return Err(Flow::Panic(format!(
                                "guard let 目标应为 Result/Option，得到 {}",
                                display(&v)
                            )));
                        }
                    }
                };
                if !pass {
                    // else 分支必须发散（checker 保证）：其控制流向外传播
                    self.eval_block(else_body)?;
                } else if let Some(b) = bound {
                    self.bind_names(b);
                }
                Ok(())
            }
            Stmt::If {
                cond, then, else_, ..
            } => {
                let c = self.eval_expr(cond)?;
                let b = match &c {
                    Value::Bool(b) => *b,
                    _ => {
                        return Err(Flow::Panic(format!(
                            "if 条件应为 Bool，得到 {}",
                            display(&c)
                        )))
                    }
                };
                if b {
                    self.eval_block(then)?;
                } else if let Some(e) = else_ {
                    match e {
                        ElseBranch::If(s) => self.eval_stmt(s)?,
                        ElseBranch::Block(blk) => {
                            self.eval_block(blk)?;
                        }
                    }
                }
                Ok(())
            }
            Stmt::For {
                pat, iter, body, ..
            } => {
                let it = self.eval_expr(iter)?;
                let items: Vec<Value> = match &it {
                    Value::List(l) => l.borrow().clone(),
                    Value::Range(from, to, inc) => {
                        let end = if *inc { *to + 1 } else { *to };
                        (*from..end).map(Value::Int).collect()
                    }
                    _ => {
                        return Err(Flow::Panic(format!(
                            "for 迭代目标应为 List 或 Range，得到 {}",
                            display(&it)
                        )))
                    }
                };
                for item in items {
                    let b = self
                        .match_pattern(pat, &item)?
                        .ok_or_else(|| Flow::Panic(format!("for 模式不匹配 {}", display(&item))))?;
                    // 迭代变量独立层：每次迭代绑定后随块结束弹栈
                    self.frames
                        .last_mut()
                        .unwrap()
                        .scopes
                        .push(b.into_iter().collect());
                    let r = self.eval_block(body);
                    self.frames.last_mut().unwrap().scopes.pop();
                    match r {
                        Ok(_) => {}
                        Err(Flow::Break) => break, // C4 批：break 跳出本层循环
                        Err(f) => return Err(f),
                    }
                }
                Ok(())
            }
            Stmt::While { cond, body, .. } => {
                // C4 批：条件循环——条件真则执行体；体 break → 跳出（其余 Flow 照旧传播）
                loop {
                    let c = self.eval_expr(cond)?;
                    let truthy = match c {
                        Value::Bool(b) => b,
                        other => {
                            return Err(Flow::Panic(format!(
                                "while 条件应为 Bool，得到 {}",
                                display(&other)
                            )))
                        }
                    };
                    if !truthy {
                        break;
                    }
                    match self.eval_block(body) {
                        Ok(_) => {}
                        Err(Flow::Break) => break,
                        Err(f) => return Err(f),
                    }
                }
                Ok(())
            }
            Stmt::Break(_) => Err(Flow::Break),
            Stmt::Return(value, _) => {
                let v = match value {
                    Some(e) => self.eval_expr(e)?,
                    None => Value::Unit,
                };
                Err(Flow::Return(v))
            }
            Stmt::Defer(e, _) => {
                self.frames.last_mut().unwrap().defers.push((**e).clone());
                Ok(())
            }
            Stmt::Select { arms, .. } => {
                // select（示例 4 / 决策 #12）：取首个就绪臂；无就绪走 default；
                // 都没有 → Panic（interp 顺序语义不阻塞，等待语义由 vm 提供）
                let mut picked: Option<usize> = None;
                for (i, arm) in arms.iter().enumerate() {
                    if arm.default_ {
                        continue;
                    }
                    if self.select_ready(arm.op.as_ref().unwrap()) {
                        picked = Some(i);
                        break;
                    }
                }
                let idx = picked.or_else(|| arms.iter().position(|a| a.default_));
                let Some(idx) = idx else {
                    return Err(Flow::Panic(
                        "select：无就绪臂（interp 顺序语义不支持阻塞等待；\
                         请加 `case _` 兜底臂，或使用 vm 后端）"
                            .into(),
                    ));
                };
                let arm = &arms[idx];
                if let Some(op) = &arm.op {
                    let v = self.eval_expr(op)?;
                    if let Some(b) = &arm.bind {
                        self.bind_names(vec![(b.clone(), v)]);
                    }
                }
                match &arm.body {
                    MatchBody::Expr(e) => {
                        self.eval_expr(e)?;
                    }
                    MatchBody::Block(b) => {
                        self.eval_block(b)?;
                    }
                }
                Ok(())
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let rhs = self.eval_expr(value)?;
                match op {
                    AssignOp::Eq => {
                        self.assign_to(target, rhs)?;
                        Ok(())
                    }
                    _ => {
                        let cur = self.eval_expr(target)?;
                        let binop = match op {
                            AssignOp::PlusEq => BinOp::Add,
                            AssignOp::MinusEq => BinOp::Sub,
                            AssignOp::StarEq => BinOp::Mul,
                            AssignOp::SlashEq => BinOp::Div,
                            AssignOp::Eq => unreachable!(),
                        };
                        let nv = self.apply_binop(binop, &cur, &rhs)?;
                        self.assign_to(target, nv)?;
                        Ok(())
                    }
                }
            }
            Stmt::Expr(e, _) => {
                self.eval_expr(e)?;
                Ok(())
            }
        }
    }

    /// 赋值目标：变量名 / 字段 / 下标
    fn assign_to(&mut self, target: &Expr, v: Value) -> Eval {
        match target {
            Expr::Path { segs, .. } if segs.len() == 1 => self.assign_name(&segs[0], v),
            Expr::Path { segs, .. } => {
                // 点链并入 Path：c.n 是对路径前缀接收者（eval_path 字段链）的末段字段赋值
                let r = self.eval_path(&segs[..segs.len() - 1])?;
                match r {
                    Value::Struct(inst) => {
                        // 字段赋值同样过 must 约束（先校验后写入）
                        let sname = inst.borrow().name().to_string();
                        let field = segs.last().unwrap();
                        self.check_field_musts(&sname, field, &v)?;
                        if !inst.borrow_mut().set(field, v) {
                            return Err(Flow::Panic(format!("{sname} 无字段 {field}")));
                        }
                        Ok(Value::Unit)
                    }
                    _ => Err(Flow::Panic(format!(
                        "不能对非 struct 值赋字段：{}",
                        display(&r)
                    ))),
                }
            }
            Expr::Field { recv, name, .. } => {
                let r = self.eval_expr(recv)?;
                match r {
                    Value::Struct(inst) => {
                        // 字段赋值同样过 must 约束（先校验后写入）
                        let sname = inst.borrow().name().to_string();
                        self.check_field_musts(&sname, name, &v)?;
                        if !inst.borrow_mut().set(name, v) {
                            return Err(Flow::Panic(format!("{sname} 无字段 {name}")));
                        }
                        Ok(Value::Unit)
                    }
                    _ => Err(Flow::Panic(format!(
                        "不能对非 struct 值赋字段：{}",
                        display(&r)
                    ))),
                }
            }
            Expr::Index { recv, idx, .. } => {
                let r = self.eval_expr(recv)?;
                let i = self.eval_expr(idx)?;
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
                        items[n as usize] = v;
                        Ok(Value::Unit)
                    }
                    (Value::Map(m), _) => {
                        let k = MapKey::from_value(&i).map_err(Flow::Panic)?;
                        m.borrow_mut().insert(k, v);
                        Ok(Value::Unit)
                    }
                    _ => Err(Flow::Panic(format!(
                        "不支持下标赋值：{}[{}]",
                        display(&r),
                        display(&i)
                    ))),
                }
            }
            _ => Err(Flow::Panic("赋值目标不合法".into())),
        }
    }

    // ── must 约束运行时执行（定位主张 #4：契约）────────────────

    /// struct 字面量构造：逐字段执行 must 约束
    fn check_struct_musts(
        &mut self,
        sname: &str,
        fields: &HashMap<String, Value>,
    ) -> Result<(), Flow> {
        for (fname, v) in fields {
            let musts = self.musts_for(sname, fname);
            for c in &musts {
                self.apply_must(sname, fname, v, c)?;
            }
        }
        Ok(())
    }

    /// 字段赋值：执行该字段的 must 约束
    fn check_field_musts(&mut self, sname: &str, field: &str, v: &Value) -> Result<(), Flow> {
        for c in self.musts_for(sname, field) {
            self.apply_must(sname, field, v, &c)?;
        }
        Ok(())
    }

    fn musts_for(&self, sname: &str, field: &str) -> Vec<Constraint> {
        self.struct_musts
            .get(sname)
            .and_then(|m| m.get(field))
            .cloned()
            .unwrap_or_default()
    }

    /// 执行单条约束。失败 → Panic（不可捕获的契约违例，显示 must 校验失败）
    fn apply_must(
        &mut self,
        sname: &str,
        field: &str,
        v: &Value,
        c: &Constraint,
    ) -> Result<(), Flow> {
        // must 约束整名匹配（fs.exists 等点式路径存为多段 path）
        let op = c.path.join(".");
        let op = op.as_str();
        // 可空字段：None 未提供视为满足；Some(x) 解包后校验（示例 1 age: Int? must range）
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
                        match self.eval_expr(a)? {
                            Value::Int(x) => (n == x, format!("len({x})")),
                            other => return Err(param_err("Int 或区间", &other)),
                        }
                    }
                }
            }
            "range" => {
                // 数值范围约束（规格 §4.4）：支持开区间与无上界；Int/Float
                let a = c.args.first().ok_or_else(|| fail("range()".into()))?;
                let Expr::Range {
                    from,
                    to,
                    inclusive,
                    ..
                } = a
                else {
                    let other = self.eval_expr(a)?;
                    return Err(param_err("区间表达式", &other));
                };
                let lo_v = self.eval_expr(from)?;
                let lo_v = match &lo_v {
                    Value::Int(_) | Value::Float(_) => lo_v,
                    other => return Err(param_err("数值下界", other)),
                };
                let hi_v = match to.as_ref() {
                    Some(t) => {
                        let h = self.eval_expr(t)?;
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
                let av = self.eval_expr(a)?;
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
                    let av = self.eval_expr(a)?;
                    if display(&av) == display(v) {
                        hit = true;
                    }
                    opts.push(display(&av));
                }
                (hit, format!("one_of({})", opts.join(" | ")))
            }
            "format" => {
                let a = c.args.first().ok_or_else(|| fail("format()".into()))?;
                // 格式名是裸标识符（format(Email)）或字符串字面量，不参与求值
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
            // check 层已拦未知约束（D0109），此处防御
            _ => return Err(Flow::Panic(format!("未知 must 约束 {op}"))),
        };
        if ok {
            Ok(())
        } else {
            Err(fail(desc))
        }
    }

    fn must_int(&mut self, e: &Expr, sname: &str, field: &str, op: &str) -> Result<i64, Flow> {
        match self.eval_expr(e)? {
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

    // ── 表达式求值 ──────────────────────────────────────────

    fn eval_expr(&mut self, e: &Expr) -> Eval {
        match e {
            Expr::Int { text, .. } => Ok(Value::Int(text.parse().unwrap_or(0))),
            Expr::Float { text, .. } => Ok(Value::Float(text.parse().unwrap_or(0.0))),
            Expr::Bool { value, .. } => Ok(Value::Bool(*value)),
            Expr::NoneLit { .. } => Ok(Value::option_none()),
            Expr::Duration { text, .. } => {
                let (n, unit): (i64, i64) = if let Some(x) = text.strip_suffix("ms") {
                    (x.parse().unwrap_or(0), 1_000)
                } else if let Some(x) = text.strip_suffix("us") {
                    (x.parse().unwrap_or(0), 1)
                } else if let Some(x) = text.strip_suffix('s') {
                    (x.parse().unwrap_or(0), 1_000_000)
                } else if let Some(x) = text.strip_suffix('m') {
                    (x.parse().unwrap_or(0), 60_000_000)
                } else if let Some(x) = text.strip_suffix('h') {
                    (x.parse().unwrap_or(0), 3_600_000_000)
                } else {
                    (0, 1)
                };
                Ok(Value::Duration(n * unit))
            }
            Expr::Str { parts, .. } => {
                let mut out = String::new();
                for p in parts {
                    match p {
                        StrPart::Lit(s) => out.push_str(s),
                        StrPart::Interp(inner) => {
                            let v = self.eval_expr(inner)?;
                            out.push_str(&display(&v));
                        }
                    }
                }
                Ok(Value::Str(out))
            }
            Expr::List { items, .. } => {
                let mut vs = Vec::new();
                for i in items {
                    vs.push(self.eval_expr(i)?);
                }
                Ok(Value::List(Rc::new(RefCell::new(vs))))
            }
            Expr::Tuple { items, .. } => {
                // C14（T-DM1-02）：`()` 即 Unit 字面量（Rust 同模型），与
                // `?` 传播产出的 Ok(Unit) 等值——空元组不再单独成值
                if items.is_empty() {
                    return Ok(Value::Unit);
                }
                let mut vs = Vec::new();
                for i in items {
                    vs.push(self.eval_expr(i)?);
                }
                Ok(Value::Tuple(vs))
            }
            Expr::Map { entries, .. } => {
                // RFC-0015：键/值按源序求值；BTreeMap 键有序，重复键后写覆盖
                let mut m = std::collections::BTreeMap::new();
                for (ke, ve) in entries {
                    let kv = self.eval_expr(ke)?;
                    let k = MapKey::from_value(&kv).map_err(Flow::Panic)?;
                    let v = self.eval_expr(ve)?;
                    m.insert(k, v);
                }
                Ok(Value::Map(Rc::new(RefCell::new(m))))
            }
            Expr::Path { segs, .. } => self.eval_path(segs),
            Expr::Field { recv, name, .. } => {
                let r = self.eval_expr(recv)?;
                match &r {
                    Value::Struct(inst) => inst
                        .borrow()
                        .get_cloned(name)
                        .ok_or_else(|| Flow::Panic(format!("无字段 {name}"))),
                    // C8 批：元组下标字段 .0/.1/…（文案与 vm/helper 逐字一致）
                    Value::Tuple(vs) => match name.parse::<usize>() {
                        Ok(i) => vs.get(i).cloned().ok_or_else(|| {
                            Flow::Panic(format!("下标越界：{i}（元组长度 {}）", vs.len()))
                        }),
                        Err(_) => Err(Flow::Panic(format!("元组字段须为非负整数下标：{name}"))),
                    },
                    // MutexGuard.v（决策 #13）：guard 直取内值（引用类型共享底层）
                    Value::MutexGuard(st) if name == "v" => Ok(st.borrow().value.clone()),
                    Value::MutexGuard(_) => Err(Flow::Panic(format!(
                        "MutexGuard 无字段 {name}（仅 .v 直取内值）"
                    ))),
                    _ => Err(Flow::Panic(format!(
                        "不能访问非 struct 值的字段：{}.{}",
                        display(&r),
                        name
                    ))),
                }
            }
            Expr::Method {
                recv,
                name,
                type_args,
                args,
                ..
            } => {
                let r = self.eval_expr(recv)?;
                // FFI：Py 句柄显式下转（决策 #18）→ Option[T]
                if name == "as" && !type_args.is_empty() {
                    if matches!(r, Value::PyHandle(_)) {
                        if let Type::Path { path, .. } = &type_args[0] {
                            let short = path.last().cloned().unwrap_or_default();
                            let full = self.dyi.resolve_class(&short).ok_or_else(|| {
                                Flow::Panic(format!("as[{short}]() 类未在 .dyi 接口声明"))
                            })?;
                            return crate::py::downcast(&r, &full).map_err(Flow::Panic);
                        }
                    }
                }
                let mut pos = Vec::new();
                let mut named = Vec::new();
                for a in args {
                    let v = self.eval_expr(&a.value)?;
                    match &a.name {
                        Some(n) => named.push((n.clone(), v)),
                        None => pos.push(v),
                    }
                }
                self.call_method(r, name, pos, named)
            }
            Expr::Call { callee, args, .. } => {
                let mut pos: Vec<Value> = Vec::new();
                let mut named: Vec<(String, Value)> = Vec::new();
                for a in args {
                    let v = self.eval_expr(&a.value)?;
                    match &a.name {
                        Some(n) => named.push((n.clone(), v)),
                        None => pos.push(v),
                    }
                }
                self.eval_call(callee, pos, named)
            }
            Expr::Index { recv, idx, .. } => {
                let r = self.eval_expr(recv)?;
                let i = self.eval_expr(idx)?;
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
                        Ok(items[n as usize].clone())
                    }
                    (Value::Map(m), _) => {
                        let k = MapKey::from_value(&i).map_err(Flow::Panic)?;
                        m.borrow()
                            .get(&k)
                            .cloned()
                            .ok_or_else(|| Flow::Panic(format!("Map 无键 {}", k.display_key())))
                    }
                    // FFI：Py 句柄下标（决策 #18）
                    (Value::PyHandle(_), _) => crate::py::get_item(&r, &i).map_err(Flow::Panic),
                    _ => Err(Flow::Panic(format!(
                        "不支持下标访问：{}[{}]",
                        display(&r),
                        display(&i)
                    ))),
                }
            }
            Expr::Question { inner, .. } => {
                let v = self.eval_expr(inner)?;
                if let Some(p) = v.ok_payload() {
                    Ok(p.clone())
                } else if v.is_err_side() {
                    // From 收敛（决策 #19）：载荷类型与当前函数错误类型不一致时，
                    // 经 impl From[X] for E 的 from 方法转换后再传播
                    let v = self.convert_err_via_from(v);
                    Err(Flow::Err(v))
                } else {
                    Err(Flow::Panic(format!(
                        "? 仅作用于 Result/Option，得到 {}",
                        display(&v)
                    )))
                }
            }
            Expr::UnaryNeg { inner, .. } => {
                let v = self.eval_expr(inner)?;
                match v {
                    Value::Int(n) => Ok(Value::Int(-n)),
                    Value::Float(f) => Ok(Value::Float(-f)),
                    _ => Err(Flow::Panic(format!("无法取负：{}", display(&v)))),
                }
            }
            Expr::UnaryNot { inner, .. } => {
                // C5 批：逻辑非（not / !），非 Bool → Panic（文案与 vm 逐字一致）
                let v = self.eval_expr(inner)?;
                match v {
                    Value::Bool(b) => Ok(Value::Bool(!b)),
                    _ => Err(Flow::Panic(format!("无法取非：{}", display(&v)))),
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => self.eval_binary(*op, lhs, rhs),
            Expr::Range {
                from,
                to,
                inclusive,
                ..
            } => {
                let f = self.eval_expr(from)?;
                let Value::Int(f) = f else {
                    return Err(Flow::Panic("range 起点应为 Int".into()));
                };
                let t = match to {
                    Some(t) => match self.eval_expr(t)? {
                        Value::Int(n) => n,
                        _ => return Err(Flow::Panic("range 终点应为 Int".into())),
                    },
                    None => return Err(Flow::Panic("开区间 range 暂不支持运行时迭代".into())),
                };
                Ok(Value::Range(f, t, *inclusive))
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let v = self.eval_expr(scrutinee)?;
                for arm in arms {
                    if let Some(b) = self.match_pattern(&arm.pat, &v)? {
                        self.frames
                            .last_mut()
                            .unwrap()
                            .scopes
                            .push(b.into_iter().collect());
                        let r = match &arm.body {
                            MatchBody::Expr(x) => self.eval_expr(x),
                            MatchBody::Block(blk) => self.eval_block(blk),
                        };
                        self.frames.last_mut().unwrap().scopes.pop();
                        return r;
                    }
                }
                Err(Flow::Panic(format!("match 无匹配分支：{}", display(&v))))
            }
            Expr::Closure { params, body, .. } => {
                let env = self
                    .frames
                    .last()
                    .map(|f| f.scopes.clone())
                    .unwrap_or_default();
                Ok(Value::Closure(Rc::new(ClosureVal {
                    params: params.clone(),
                    body: body.clone(),
                    env,
                })))
            }
            Expr::Spawn { inner, name, .. } => {
                // 决策 #15：命名实参求值（类型已在 check 层校验 String），观测用途
                // interp 顺序语义无任务表，name 求值后丢弃
                if let Some(n) = name {
                    self.eval_expr(n)?;
                }
                // v0 顺序语义：立即求值任务体；spawn fn(){...} 直接调用该闭包
                let v = match &**inner {
                    Expr::Closure { .. } => {
                        let c = self.eval_expr(inner)?;
                        self.call_value(c, Vec::new(), Vec::new())?
                    }
                    _ => self.eval_expr(inner)?,
                };
                Ok(Value::Task(Box::new(v)))
            }
            Expr::Return { value, .. } => {
                let v = match value {
                    Some(x) => self.eval_expr(x)?,
                    None => Value::Unit,
                };
                Err(Flow::Return(v))
            }
        }
    }

    fn eval_path(&mut self, segs: &[String]) -> Eval {
        if segs.len() == 1 {
            return self
                .lookup(&segs[0])
                .or_else(|| self.py_modules.get(&segs[0]).cloned())
                .ok_or_else(|| Flow::Panic(format!("未知名称：{}", segs[0])));
        }
        // 两段：Enum.Variant（空载荷变体裸引用，如 E.Bad）
        if segs.len() == 2 {
            if let Some(variants) = self.enums.get(&segs[0]) {
                if variants.iter().any(|(v, n, _)| v == &segs[1] && *n == 0) {
                    return Ok(Value::enum_variant(
                        segs[0].clone(),
                        segs[1].clone(),
                        Vec::new(),
                    ));
                }
            }
        }
        // 多段路径：变量前缀的字段链（state.repo / summary.ok）或 Py 句柄属性链
        if let Some(mut v) = self
            .lookup(&segs[0])
            .or_else(|| self.py_modules.get(&segs[0]).cloned())
        {
            for name in &segs[1..] {
                v = match v {
                    Value::Struct(inst) => inst
                        .borrow()
                        .get_cloned(name)
                        .ok_or_else(|| Flow::Panic(format!("无字段 {name}")))?,
                    // MutexGuard.v（决策 #13）：guard 直取内值（引用类型共享底层）
                    Value::MutexGuard(st) if name == "v" => st.borrow().value.clone(),
                    Value::MutexGuard(_) => {
                        return Err(Flow::Panic(format!(
                            "MutexGuard 无字段 {name}（仅 .v 直取内值）"
                        )))
                    }
                    // FFI：Py 句柄 getattr（transformers.AutoTokenizer 属性链）
                    Value::PyHandle(_) => crate::py::get_attr(&v, name).map_err(Flow::Panic)?,
                    _ => {
                        return Err(Flow::Panic(format!(
                            "不能访问非 struct 值的字段：{}.{}",
                            display(&v),
                            name
                        )))
                    }
                };
            }
            return Ok(v);
        }
        Err(Flow::Panic(format!("未知名称：{}", segs.join("."))))
    }

    /// `?` 传播前的 From 转换（决策 #19）：
    /// err 侧载荷类型 ≠ 当前函数错误类型时，查 from_pool[E] 转换（待办 #20：
    /// 多 impl From[X] for E 按载荷类型名遍历匹配，None 参数作兜底候选）
    fn convert_err_via_from(&mut self, v: Value) -> Value {
        let err_ty = self.frames.last().and_then(|f| f.err_ty.clone());
        let Some(err_ty) = err_ty else { return v };
        // 只处理 Result.Err 单载荷（JoinError 同名直通；Option 无错误收敛概念）
        let (payload_ty, payload) = match &v {
            Value::EnumVariant(ev)
                if ev.enum_name == "Result" && ev.variant == "Err" && ev.payload.len() == 1 =>
            {
                (payload_type_name(&ev.payload[0]), ev.payload[0].clone())
            }
            _ => return v,
        };
        if payload_ty.as_deref() == Some(err_ty.as_str()) {
            return v; // 同类型，无需转换
        }
        let conv = self.from_pool.get(&err_ty).and_then(|pool| {
            let cand = match &payload_ty {
                // 载荷类型名不可知（Py 句柄等）：取首个候选（单 impl 先例）
                None => pool.first(),
                Some(name) => pool
                    .iter()
                    .find(|(p, _)| p.as_deref() == Some(name.as_str()))
                    .or_else(|| pool.iter().find(|(p, _)| p.is_none())),
            };
            cand.map(|(_, f)| f.clone())
        });
        if let Some(conv) = conv {
            if let Ok(converted) = self.call_fn_def(&conv, vec![payload]) {
                return Value::enum_variant("Result", "Err", vec![converted]);
            }
        }
        v
    }

    fn eval_binary(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr) -> Eval {
        // and/or 短路；orelse 兜底 Option（决策 #4：None → 右侧）
        match op {
            BinOp::And => {
                let l = self.eval_expr(lhs)?;
                match &l {
                    Value::Bool(false) => Ok(Value::Bool(false)),
                    Value::Bool(true) => self.eval_expr(rhs),
                    _ => Err(Flow::Panic(format!(
                        "and 左侧应为 Bool，得到 {}",
                        display(&l)
                    ))),
                }
            }
            BinOp::Or => {
                let l = self.eval_expr(lhs)?;
                match &l {
                    Value::Bool(false) => self.eval_expr(rhs),
                    Value::Bool(true) => Ok(Value::Bool(true)),
                    _ => Err(Flow::Panic(format!(
                        "or 左侧应为 Bool，得到 {}",
                        display(&l)
                    ))),
                }
            }
            BinOp::OrElse => {
                let l = self.eval_expr(lhs)?;
                match &l {
                    Value::EnumVariant(ev) if ev.enum_name == "Option" => {
                        if ev.variant == "Some" {
                            Ok(l.ok_payload().unwrap().clone())
                        } else {
                            self.eval_expr(rhs)
                        }
                    }
                    _ => Err(Flow::Panic(format!(
                        "orelse 左侧应为 Option，得到 {}",
                        display(&l)
                    ))),
                }
            }
            _ => {
                let l = self.eval_expr(lhs)?;
                let r = self.eval_expr(rhs)?;
                self.apply_binop(op, &l, &r)
            }
        }
    }

    fn apply_binop(&mut self, op: BinOp, l: &Value, r: &Value) -> Eval {
        apply_binop(op, l, r)
    }

    // ── 调用：函数 / 结构体字面量 / 变体构造 / 内建 ─────────

    fn eval_call(&mut self, callee: &Expr, pos: Vec<Value>, named: Vec<(String, Value)>) -> Eval {
        match callee {
            Expr::Path { segs, .. } => self.eval_call_path(segs, pos, named),
            _ => {
                let f = self.eval_expr(callee)?;
                self.call_value(f, pos, named)
            }
        }
    }

    fn eval_call_path(
        &mut self,
        segs: &[String],
        mut pos: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> Eval {
        if segs.len() == 1 {
            let name = &segs[0];
            // 内建变体构造（无前缀）
            match name.as_str() {
                "Ok" => {
                    require_args(name, &pos, &named, 1)?;
                    return Ok(Value::result_ok(pos.remove(0)));
                }
                "Err" => {
                    require_args(name, &pos, &named, 1)?;
                    return Ok(Value::result_err(pos.remove(0)));
                }
                "Some" => {
                    require_args(name, &pos, &named, 1)?;
                    return Ok(Value::option_some(pos.remove(0)));
                }
                "None" => {
                    require_args(name, &pos, &named, 0)?;
                    return Ok(Value::option_none());
                }
                "Failed" => {
                    require_args(name, &pos, &named, 1)?;
                    return Ok(Value::join_failed(pos.remove(0)));
                }
                "Elapsed" | "Cancelled" => {
                    require_args(name, &pos, &named, 0)?;
                    return Ok(if name == "Elapsed" {
                        Value::join_elapsed()
                    } else {
                        Value::join_cancelled()
                    });
                }
                "Semaphore" => {
                    require_args(name, &pos, &named, 1)?;
                    let n = match pos[0] {
                        Value::Int(n) => n,
                        _ => return Err(Flow::Panic("Semaphore 参数应为 Int".into())),
                    };
                    return Ok(Value::Semaphore(n as i32));
                }
                "Channel" => {
                    // 决策 #12：Channel[T](cap) → Channel；cap=0 rendezvous / cap≥1 缓冲
                    require_args(name, &pos, &named, 1)?;
                    let cap = match pos[0] {
                        Value::Int(n) => n,
                        _ => return Err(Flow::Panic("Channel 参数 cap 应为 Int".into())),
                    };
                    if cap < 0 {
                        return Err(Flow::Panic("Channel cap 不应为负数".into()));
                    }
                    return Ok(Value::channel(cap));
                }
                "ChannelClosed" => {
                    require_args(name, &pos, &named, 0)?;
                    return Ok(Value::channel_closed());
                }
                "Mutex" => {
                    // 决策 #13：Mutex[T](v) → Mutex（guard 模式，docs/标准库_v1.md §5.2）
                    require_args(name, &pos, &named, 1)?;
                    return Ok(Value::mutex(pos.remove(0)));
                }
                "Float32Array" => {
                    // RFC-0014：f32 typed array 构造（List[Float] → f32 存储）
                    require_args(name, &pos, &named, 1)?;
                    return make_float32_array(&pos[0]).map_err(Flow::Panic);
                }
                "Bytes" => {
                    // RFC-0017：字节序列构造（List[Int] 0..=255）
                    require_args(name, &pos, &named, 1)?;
                    return crate::bytes::make_bytes(&pos[0])
                        .map(|v| Value::Bytes(Rc::new(RefCell::new(v))))
                        .map_err(Flow::Panic);
                }
                "Server" => {
                    // http server 构造（docs/标准库_v1.md §4.1）：Server(addr, state)，
                    // 支持命名实参（示例 1：Server(addr: ":8000", state: state)）
                    require_args(name, &pos, &named, 2)?;
                    let arg = |key: &str, i: usize| -> Result<Value, Flow> {
                        if let Some((_, v)) = named.iter().find(|(n, _)| n == key) {
                            return Ok(v.clone());
                        }
                        pos.get(i)
                            .cloned()
                            .ok_or_else(|| Flow::Panic(format!("Server 缺少实参 {key}")))
                    };
                    let Value::Str(addr) = arg("addr", 0)? else {
                        return Err(Flow::Panic("Server 地址参数应为 String".into()));
                    };
                    let state = arg("state", 1)?;
                    return Ok(Value::HttpServer(Rc::new(RefCell::new(HttpServerState {
                        addr,
                        state,
                        routes: Vec::new(),
                    }))));
                }
                "range" => {
                    require_args(name, &pos, &named, 1)?;
                    if !matches!(pos[0], Value::Range(..)) {
                        return Err(Flow::Panic("range 参数应为区间表达式".into()));
                    }
                    return Ok(pos.remove(0));
                }
                "zip" => {
                    require_args(name, &pos, &named, 2)?;
                    let (a, b) = (pos.remove(0), pos.remove(0));
                    let (Value::List(la), Value::List(lb)) = (&a, &b) else {
                        return Err(Flow::Panic("zip 参数应为 List".into()));
                    };
                    let la = la.borrow().clone();
                    let lb = lb.borrow().clone();
                    let n = la.len().min(lb.len());
                    let pairs: Vec<Value> = (0..n)
                        .map(|i| Value::Tuple(vec![la[i].clone(), lb[i].clone()]))
                        .collect();
                    return Ok(Value::List(Rc::new(RefCell::new(pairs))));
                }
                "exit" => {
                    require_args(name, &pos, &named, 1)?;
                    let code = match pos[0] {
                        Value::Int(n) => n as i32,
                        _ => return Err(Flow::Panic("exit 参数应为 Int".into())),
                    };
                    return Err(Flow::Exit(code));
                }
                // 测试脚手架（主张 #4 收尾）：断言失败一律 Panic
                "assert" => {
                    require_args(name, &pos, &named, 1)?;
                    match &pos[0] {
                        Value::Bool(true) => return Ok(Value::Unit),
                        Value::Bool(false) => return Err(Flow::Panic("断言失败".into())),
                        other => {
                            return Err(Flow::Panic(format!(
                                "assert 参数应为 Bool，得到 {}",
                                display(other)
                            )))
                        }
                    }
                }
                "print" | "println" => {
                    require_args(name, &pos, &named, 1)?;
                    let Value::Str(s) = &pos[0] else {
                        return Err(Flow::Panic(format!(
                            "{name} 参数应为 String，得到 {}",
                            display(&pos[0])
                        )));
                    };
                    if name == "print" {
                        print!("{s}");
                    } else {
                        println!("{s}");
                    }
                    return Ok(Value::Unit);
                }
                "assert_eq" => {
                    require_args(name, &pos, &named, 2)?;
                    let (a, b) = (pos.remove(0), pos.remove(0));
                    if value_eq(&a, &b) {
                        return Ok(Value::Unit);
                    }
                    return Err(Flow::Panic(format!(
                        "断言失败：{} != {}",
                        display(&a),
                        display(&b)
                    )));
                }
                "deep_clone" => {
                    require_args(name, &pos, &named, 1)?;
                    return Ok(deep_clone_value(&pos[0]));
                }
                "catch_panic" => {
                    // 2026-12-19（DM3/DM4 缺口 P1）：请求级 Panic 隔离边界
                    require_args(name, &pos, &named, 1)?;
                    let f = pos.remove(0);
                    return match self.call_value(f, Vec::new(), Vec::new()) {
                        Ok(v) => Ok(Value::result_ok(v)),
                        Err(Flow::Panic(msg)) => Ok(Value::result_err(Value::Str(msg))),
                        Err(Flow::Return(v)) => Ok(Value::result_ok(v)),
                        Err(other) => Err(other),
                    };
                }
                _ => {}
            }
            // struct 字面量
            if self.structs.contains_key(name) {
                let field_names = self.structs[name].clone();
                let mut fields = HashMap::new();
                for (n, v) in named {
                    if !field_names.contains(&n) {
                        return Err(Flow::Panic(format!("{name} 无字段 {n}")));
                    }
                    fields.insert(n, v);
                }
                if !pos.is_empty() {
                    return Err(Flow::Panic("struct 字面量须用命名参数".into()));
                }
                if fields.len() != field_names.len() {
                    let missing: Vec<String> = field_names
                        .iter()
                        .filter(|f| !fields.contains_key(*f))
                        .cloned()
                        .collect();
                    return Err(Flow::Panic(format!(
                        "{name} 缺少字段：{}",
                        missing.join(", ")
                    )));
                }
                // must 约束执行（定位主张 #4）
                self.check_struct_musts(name, &fields)?;
                return Ok(Value::struct_val(name.clone(), fields));
            }
            // 具名函数 / 闭包值
            let f = self
                .lookup(name)
                .ok_or_else(|| Flow::Panic(format!("未知调用目标：{name}")))?;
            return self.call_value(f, pos, named);
        }
        // 两段路径：内建模块（log/env/fs）+ Enum.Variant(payload...)
        if segs.len() == 2 {
            match (segs[0].as_str(), segs[1].as_str()) {
                ("log", level @ ("info" | "warn" | "error")) => {
                    require_args(&segs.join("."), &pos, &named, 1)?;
                    let msg = display(&pos[0]);
                    self.logs.push(format!("[{level}] {msg}"));
                    if level == "info" {
                        println!("[info] {msg}");
                    } else {
                        eprintln!("[{level}] {msg}");
                    }
                    return Ok(Value::Unit);
                }
                ("env", "required") => {
                    require_args("env.required", &pos, &named, 1)?;
                    let Value::Str(k) = &pos[0] else {
                        return Err(Flow::Panic("env.required 参数应为 String".into()));
                    };
                    return std::env::var(k)
                        .map(Value::Str)
                        .map_err(|_| Flow::Panic(format!("环境变量 {k} 未设置")));
                }
                ("env", "get") => {
                    require_args("env.get", &pos, &named, 1)?;
                    let Value::Str(k) = &pos[0] else {
                        return Err(Flow::Panic("env.get 参数应为 String".into()));
                    };
                    return Ok(match std::env::var(k) {
                        Ok(v) => Value::option_some(Value::Str(v)),
                        Err(_) => Value::option_none(),
                    });
                }
                ("json", op @ ("parse" | "parse_value" | "stringify")) => {
                    // 签名契约见 docs/标准库_v1.md §2：parse → Result[Map, String]；
                    // parse_value → Result[JsonValue, String]（统一值模型）；
                    // stringify 收 JsonValue/JsonValue 约束集，类型不符按程序员 bug 处理（Panic）
                    require_args(&format!("json.{op}"), &pos, &named, 1)?;
                    if op == "parse" || op == "parse_value" {
                        let Value::Str(text) = &pos[0] else {
                            return Err(Flow::Panic(format!("json.{op} 参数应为 String")));
                        };
                        return Ok(match json_parse(text) {
                            Ok(v) => {
                                let out = if op == "parse_value" {
                                    json_to_jsonvalue(&v)
                                } else {
                                    v
                                };
                                Value::result_ok(out)
                            }
                            Err(msg) => Value::result_err(Value::Str(msg)),
                        });
                    }
                    return json_stringify(&pos[0]).map_err(Flow::Panic);
                }
                (
                    "json",
                    op @ ("kind" | "is_null" | "get" | "at" | "has" | "keys" | "size" | "as_str"
                    | "as_int" | "as_float" | "as_bool" | "as_array" | "as_object"),
                ) => {
                    // 2026-12-19（DM3/DM4 缺口 P1）：JsonValue 动态访问/遍历 API
                    let arity = match op {
                        "get" | "at" | "has" => 2,
                        _ => 1,
                    };
                    require_args(&format!("json.{op}"), &pos, &named, arity)?;
                    return json_value_call(op, &pos).map_err(Flow::Panic);
                }
                ("concurrent", "dump") => {
                    // 决策 #15：任务树观测。interp 顺序语义无并发任务树（任务体
                    // spawn 即刻完成，无任务表）——恒返回仅含 main 的单节点树
                    require_args("concurrent.dump", &pos, &named, 0)?;
                    return Ok(Value::Str("main (Running)\n".into()));
                }
                ("process", "rss_kb") => {
                    require_args("process.rss_kb", &pos, &named, 0)?;
                    return Ok(Value::Int(process_rss_kb()));
                }
                ("time", "sleep") => {
                    // 2026-12-19（DM3/DM4 缺口 P1）：阻塞休眠（Duration；负值按 0）
                    require_args("time.sleep", &pos, &named, 1)?;
                    match &pos[0] {
                        Value::Duration(us) => {
                            if *us > 0 {
                                std::thread::sleep(std::time::Duration::from_micros(*us as u64));
                            }
                            return Ok(Value::Unit);
                        }
                        other => {
                            return Err(Flow::Panic(format!(
                                "time.sleep 参数应为 Duration，得到 {}",
                                display(other)
                            )))
                        }
                    }
                }
                ("time", op @ ("mono_ms" | "unix_ms" | "mono_us" | "unix_us")) => {
                    // 基础内建广度 P0 + T-DM1-12 微秒版：时钟值不做 parity 等值
                    // （vm 侧各自读时钟；类型/单调性/单位关系由 parity 测试锁定）
                    require_args(&format!("time.{op}"), &pos, &named, 0)?;
                    let us = op.ends_with("_us");
                    return Ok(Value::Int(if op.starts_with("mono") {
                        // 进程内单调：OnceLock 记起点（首次调用），差值语义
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
                    }));
                }
                ("math", op @ ("exp" | "ln" | "sqrt" | "abs" | "floor" | "ceil")) => {
                    // 基础内建广度 P0：Float→Float；域错误 Panic（文案与 vm 逐字一致）
                    require_args(&format!("math.{op}"), &pos, &named, 1)?;
                    let Value::Float(x) = &pos[0] else {
                        return Err(Flow::Panic(format!(
                            "math.{op} 参数应为 Float，得到 {}",
                            display(&pos[0])
                        )));
                    };
                    let r = match op {
                        "exp" => x.exp(),
                        "ln" => {
                            if *x <= 0.0 {
                                return Err(Flow::Panic(format!(
                                    "math.ln 定义域为 x > 0，得到 {x}"
                                )));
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
                    return Ok(Value::Float(r));
                }
                ("math", op @ ("pow" | "min" | "max")) => {
                    require_args(&format!("math.{op}"), &pos, &named, 2)?;
                    let Value::Float(a) = &pos[0] else {
                        return Err(Flow::Panic(format!(
                            "math.{op} 参数应为 Float，得到 {}",
                            display(&pos[0])
                        )));
                    };
                    let Value::Float(b) = &pos[1] else {
                        return Err(Flow::Panic(format!(
                            "math.{op} 参数应为 Float，得到 {}",
                            display(&pos[1])
                        )));
                    };
                    let r = match op {
                        "pow" => a.powf(*b),
                        "min" => a.min(*b),
                        _ => a.max(*b),
                    };
                    return Ok(Value::Float(r));
                }
                ("math", op @ ("dot" | "cosine")) => {
                    // 2026-12-19（DM3/DM4 缺口 P1）：Float 向量点积/余弦
                    require_args(&format!("math.{op}"), &pos, &named, 2)?;
                    return math_dot_cosine(op, &pos[0], &pos[1])
                        .map(Value::Float)
                        .map_err(Flow::Panic);
                }
                ("math", "f32") => {
                    // RFC-0014：IEEE-754 单精度舍入
                    require_args("math.f32", &pos, &named, 1)?;
                    let Value::Float(x) = &pos[0] else {
                        return Err(Flow::Panic(format!(
                            "math.f32 参数应为 Float，得到 {}",
                            display(&pos[0])
                        )));
                    };
                    return Ok(Value::Float((*x as f32) as f64));
                }
                ("math", "axpy") => {
                    require_args("math.axpy", &pos, &named, 3)?;
                    return math_axpy(&pos[0], &pos[1], &pos[2]).map_err(Flow::Panic);
                }
                ("math", op @ ("dot_f32" | "cosine_f32")) => {
                    require_args(&format!("math.{op}"), &pos, &named, 2)?;
                    return math_dot_cosine_f32(op, &pos[0], &pos[1])
                        .map(Value::Float)
                        .map_err(Flow::Panic);
                }
                ("io", "stdin_line") => {
                    // P0：读取 stdin 一行（去尾部换行）；EOF → None。
                    // 输入流进程级共享，不进 parity 等值（CLI e2e 管道测试覆盖）
                    require_args("io.stdin_line", &pos, &named, 0)?;
                    let mut line = String::new();
                    let n = std::io::stdin()
                        .read_line(&mut line)
                        .map_err(|e| Flow::Panic(format!("io.stdin_line 读取失败：{e}")))?;
                    if n == 0 {
                        return Ok(Value::option_none());
                    }
                    let line = line.strip_suffix('\n').unwrap_or(&line);
                    let line = line.strip_suffix('\r').unwrap_or(line);
                    return Ok(Value::option_some(Value::Str(line.to_string())));
                }
                (
                    "fs",
                    op @ ("read" | "write" | "append" | "mkdir" | "mkdir_all" | "remove"
                    | "remove_all" | "list" | "rename" | "size"),
                ) => {
                    // 签名契约见 docs/标准库_v1.md §3：错误统一 Err(String) 沿 `?` 传播
                    let arity = if op == "write" || op == "append" || op == "rename" {
                        2
                    } else {
                        1
                    };
                    require_args(&format!("fs.{op}"), &pos, &named, arity)?;
                    let Value::Str(p) = &pos[0] else {
                        return Err(Flow::Panic(format!("fs.{op} 参数应为 String")));
                    };
                    let content = if arity == 2 {
                        // rename 的第二参数是新路径（其余为写入内容）
                        let what = if op == "rename" {
                            "新路径"
                        } else {
                            "内容"
                        };
                        match &pos[1] {
                            Value::Str(s) => Some(s.as_str()),
                            _ => return Err(Flow::Panic(format!("fs.{op} {what}参数应为 String"))),
                        }
                    } else {
                        None
                    };
                    return Ok(match fs_io(op, p, content) {
                        Ok(v) => Value::result_ok(v),
                        Err(msg) => Value::result_err(Value::Str(msg)),
                    });
                }
                ("fs", "exists") => {
                    // 签名契约 docs/标准库_v1.md §1.2：谓词语义，不失败，返回 Bool
                    require_args("fs.exists", &pos, &named, 1)?;
                    let Value::Str(p) = &pos[0] else {
                        return Err(Flow::Panic("fs.exists 参数应为 String".into()));
                    };
                    return Ok(Value::Bool(std::path::Path::new(p).exists()));
                }
                ("fs", "glob") => {
                    require_args("fs.glob", &pos, &named, 1)?;
                    let Value::Str(pat) = &pos[0] else {
                        return Err(Flow::Panic("fs.glob 参数应为 String".into()));
                    };
                    return self.fs_glob(pat);
                }
                ("fs", "walk") => {
                    // 2026-12-19（DM3/DM4 缺口 P2）：递归遍历目录下全部文件
                    require_args("fs.walk", &pos, &named, 1)?;
                    let Value::Str(p) = &pos[0] else {
                        return Err(Flow::Panic("fs.walk 参数应为 String".into()));
                    };
                    return Ok(match fs_walk(p) {
                        Ok(v) => Value::result_ok(v),
                        Err(msg) => Value::result_err(Value::Str(msg)),
                    });
                }
                ("regex", op @ ("is_match" | "find" | "find_all")) => {
                    // 2026-12-19（T-DM4-03）：最小正则/字符串扫描原语（vm 共享同源实现）
                    require_args(&format!("regex.{op}"), &pos, &named, 2)?;
                    let (Value::Str(pat), Value::Str(text)) = (&pos[0], &pos[1]) else {
                        return Err(Flow::Panic(format!("regex.{op} 参数应为 String")));
                    };
                    return match op {
                        "is_match" => crate::regex::regex_is_match(pat, text)
                            .map(Value::Bool)
                            .map_err(Flow::Panic),
                        "find" => crate::regex::regex_find(pat, text)
                            .map(|o| match o {
                                Some(s) => Value::option_some(Value::Str(s)),
                                None => Value::option_none(),
                            })
                            .map_err(Flow::Panic),
                        _ => crate::regex::regex_find_all(pat, text)
                            .map(|xs| {
                                Value::List(Rc::new(RefCell::new(
                                    xs.into_iter().map(Value::Str).collect(),
                                )))
                            })
                            .map_err(Flow::Panic),
                    };
                }
                (
                    "bytes",
                    op @ ("crc32" | "varint_encode" | "varint_decode" | "get_bits" | "set_bits"),
                ) => {
                    // 2026-12-19（RFC-0017）：Bytes 算法原语（interp/vm 同源）
                    let pname = format!("bytes.{op}");
                    let arity = match op {
                        "crc32" | "varint_encode" => 1,
                        "varint_decode" => 2,
                        "get_bits" => 3,
                        _ => 4,
                    };
                    require_args(&pname, &pos, &named, arity)?;
                    let as_bytes = |v: &Value| -> Result<Rc<RefCell<Vec<u8>>>, Flow> {
                        match v {
                            Value::Bytes(b) => Ok(b.clone()),
                            other => Err(Flow::Panic(format!(
                                "{pname} 参数应为 Bytes，得到 {}",
                                display(other)
                            ))),
                        }
                    };
                    let as_int = |v: &Value, what: &str| -> Result<i64, Flow> {
                        match v {
                            Value::Int(n) => Ok(*n),
                            other => Err(Flow::Panic(format!(
                                "{pname} {what}参数应为 Int，得到 {}",
                                display(other)
                            ))),
                        }
                    };
                    return match op {
                        "crc32" => {
                            let b = as_bytes(&pos[0])?;
                            let crc = {
                                let g = b.borrow();
                                crate::bytes::crc32(&g)
                            };
                            Ok(Value::Int(crc as i64))
                        }
                        "varint_encode" => {
                            let n = as_int(&pos[0], "n")?;
                            crate::bytes::varint_encode(n)
                                .map(|v| Value::Bytes(Rc::new(RefCell::new(v))))
                                .map_err(Flow::Panic)
                        }
                        "varint_decode" => {
                            let b = as_bytes(&pos[0])?;
                            let off = as_int(&pos[1], "offset")?;
                            let r = {
                                let g = b.borrow();
                                crate::bytes::varint_decode(&g, off)
                            };
                            Ok(match r {
                                Ok((v, next)) => Value::result_ok(Value::Tuple(vec![
                                    Value::Int(v),
                                    Value::Int(next as i64),
                                ])),
                                Err(msg) => Value::result_err(Value::Str(msg)),
                            })
                        }
                        "get_bits" => {
                            let b = as_bytes(&pos[0])?;
                            let off = as_int(&pos[1], "bit_offset")?;
                            let w = as_int(&pos[2], "width")?;
                            let r = {
                                let g = b.borrow();
                                crate::bytes::get_bits(&g, off, w)
                            };
                            r.map(Value::Int).map_err(Flow::Panic)
                        }
                        _ => {
                            let b = as_bytes(&pos[0])?;
                            let off = as_int(&pos[1], "bit_offset")?;
                            let w = as_int(&pos[2], "width")?;
                            let val = as_int(&pos[3], "value")?;
                            let r = {
                                let mut g = b.borrow_mut();
                                crate::bytes::set_bits(&mut g, off, w, val)
                            };
                            r.map(|_| Value::Unit).map_err(Flow::Panic)
                        }
                    };
                }
                ("http", op @ ("get" | "post" | "put" | "delete")) => {
                    // 签名契约 docs/标准库_v1.md §4.4：连接失败/DNS → Err(String) 沿
                    // `?` 传播；非 2xx 不是错误（status() 是数据），统一 Ok(Response)。
                    // 可选尾参 headers（待办 #21）：Map[String, String]，位置实参
                    let base = if op == "get" || op == "delete" { 1 } else { 2 };
                    if pos.len() != base && pos.len() != base + 1 {
                        return Err(Flow::Panic(format!(
                            "http.{op} 参数个数不符：期望 {base} 或 {}，实际 {}",
                            base + 1,
                            pos.len() + named.len()
                        )));
                    }
                    if !named.is_empty() {
                        return Err(Flow::Panic(format!("http.{op} 暂只支持位置实参")));
                    }
                    let Value::Str(url) = &pos[0] else {
                        return Err(Flow::Panic(format!("http.{op} url 参数应为 String")));
                    };
                    let body = if op == "post" || op == "put" {
                        match &pos[1] {
                            Value::Str(s) => Some(s.as_str()),
                            _ => {
                                return Err(Flow::Panic(format!("http.{op} body 参数应为 String")))
                            }
                        }
                    } else {
                        None
                    };
                    let headers = match pos.get(base) {
                        Some(Value::Map(m)) => {
                            let mut hs = Vec::with_capacity(m.borrow().len());
                            for (k, v) in m.borrow().iter() {
                                let Some(ks) = k.as_str() else {
                                    return Err(Flow::Panic(format!(
                                        "http.{op} headers 键应为 String：{}",
                                        k.display_key()
                                    )));
                                };
                                match v {
                                    Value::Str(s) => hs.push((ks.to_string(), s.clone())),
                                    _ => {
                                        return Err(Flow::Panic(format!(
                                            "http.{op} headers 值应为 String：{ks}"
                                        )))
                                    }
                                }
                            }
                            hs
                        }
                        Some(_) => {
                            return Err(Flow::Panic(format!(
                                "http.{op} headers 参数应为 Map[String, String]"
                            )))
                        }
                        None => Vec::new(),
                    };
                    return Ok(
                        match http_client_request(&op.to_uppercase(), url, body, &headers) {
                            Ok((status, resp_body)) => {
                                Value::result_ok(Value::HttpResponse(Rc::new(HttpResponseState {
                                    status,
                                    body: resp_body,
                                })))
                            }
                            Err(msg) => Value::result_err(Value::Str(msg)),
                        },
                    );
                }
                ("csv", "read") => {
                    // checker 契约 Result[List[Map[String,String]], String]：
                    // IO/解析失败作为 Err 值沿 `?` 传播，不是 Panic
                    require_args("csv.read", &pos, &named, 1)?;
                    let Value::Str(p) = &pos[0] else {
                        return Err(Flow::Panic("csv.read 参数应为 String".into()));
                    };
                    return Ok(match csv_read_rows(p) {
                        Ok(v) => Value::result_ok(v),
                        Err(msg) => Value::result_err(Value::Str(msg)),
                    });
                }
                _ => {}
            }
            if let Some(variants) = self.enums.get(&segs[0]).cloned() {
                if let Some((_, arity, fields)) = variants.iter().find(|(v, _, _)| v == &segs[1]) {
                    return make_enum_variant(&segs[0], &segs[1], *arity, fields, pos, named);
                }
            }
        }
        // FFI：py 模块前缀调用（torch.load / torch.cuda.is_available /
        // transformers.AutoTokenizer.from_pretrained）→ 属性链 + call；
        // throws 按 .dyi 声明包装 Ok（决策 #16/#18/#19）
        if segs.len() >= 2 && self.py_modules.contains_key(&segs[0]) {
            let mut v = self.py_modules[&segs[0]].clone();
            for s in &segs[1..segs.len() - 1] {
                v = crate::py::get_attr(&v, s).map_err(Flow::Panic)?;
            }
            let f = crate::py::get_attr(&v, &segs[segs.len() - 1]).map_err(Flow::Panic)?;
            let throws = self
                .dyi
                .module_fn(&segs[0], &segs[1..])
                .map(|f| f.throws)
                .or_else(|| {
                    if segs.len() >= 3 {
                        self.dyi
                            .class_method(&segs[segs.len() - 2], &segs[segs.len() - 1])
                            .map(|f| f.throws)
                    } else {
                        None
                    }
                })
                .unwrap_or(false);
            return match crate::py::call_value(&f, &pos, &named) {
                Ok(r) => Ok(if throws { Value::result_ok(r) } else { r }),
                Err(e) => Err(Flow::Err(Value::result_err(e))),
            };
        }
        // 方法分派兜底：`xs.len()` / `b.items.push(...)` 解析为 Call{Path}
        // （点链并入 Path），前缀=接收者（可为字段链）、末段=方法名
        let (last, prefix) = segs.split_last().unwrap();
        if let Ok(recv) = self.eval_path(prefix) {
            return self.call_method(recv, last, pos, named);
        }
        Err(Flow::Panic(format!("未知调用目标：{}", segs.join("."))))
    }

    fn call_value(&mut self, f: Value, pos: Vec<Value>, named: Vec<(String, Value)>) -> Eval {
        match f {
            Value::FnRef(name) => {
                let def = self
                    .fns
                    .get(&name)
                    .ok_or_else(|| Flow::Panic(format!("未知函数 {name}")))?
                    .clone();
                let args = bind_params(&def.params, pos, named)?;
                self.call_fn_def(&def, args)
            }
            Value::Closure(c) => {
                // 闭包帧：捕获快照 + 参数层
                let mut args = pos;
                if !named.is_empty() {
                    return Err(Flow::Panic("闭包调用不支持命名实参".into()));
                }
                if args.len() != c.params.len() {
                    return Err(Flow::Panic(format!(
                        "闭包参数个数不符：期望 {}，实际 {}",
                        c.params.len(),
                        args.len()
                    )));
                }
                let params: HashMap<String, Value> =
                    c.params.iter().cloned().zip(args.drain(..)).collect();
                let mut frame = Frame {
                    scopes: c.env.clone(),
                    defers: Vec::new(),
                    err_ty: None,
                };
                frame.scopes.push(params);
                self.frames.push(frame);
                let r = self.eval_block(&c.body);
                self.frames.pop();
                r
            }
            Value::PyHandle(_) => {
                // FFI：Py 句柄调用（决策 #18）——成功 → Ok 包装（checker 契约
                // Result[Py, PyError]）；Python 异常 → Err(PyError)（决策 #19）
                crate::py::call_value(&f, &pos, &named)
                    .map(Value::result_ok)
                    .map_err(|e| Flow::Err(Value::result_err(e)))
            }
            _ => Err(Flow::Panic(format!("不可调用：{}", display(&f)))),
        }
    }

    /// 调用函数定义：args 按参数顺序对位（impl 方法第一个实参为 self）
    fn call_fn_def(&mut self, f: &FnDef, args: Vec<Value>) -> Eval {
        if args.len() != f.params.len() {
            return Err(Flow::Panic(format!(
                "{} 参数个数不符：期望 {}，实际 {}",
                f.name,
                f.params.len(),
                args.len()
            )));
        }
        // 前置条件：参数级 must 约束在函数入口执行（RFC-0001 方案 A）
        for (p, a) in f.params.iter().zip(&args) {
            for c in &p.musts {
                self.apply_must(&f.name, &p.name, a, c)?;
            }
        }
        let params: HashMap<String, Value> = f
            .params
            .iter()
            .cloned()
            .zip(args)
            .map(|(p, v)| (p.name, v))
            .collect();
        let frame = Frame {
            scopes: vec![params],
            defers: Vec::new(),
            err_ty: err_type_name(&f.ret),
        };
        self.frames.push(frame);
        // 函数体块作用域手动管理：defer 在边界求值时需仍能访问块内绑定
        // （对齐 VM/native 共享槽位语义——原实现 eval_block 成功路径先弹层，
        // defer 引用块内局部变量会因查名失败被 `let _ =` 静默吞掉）
        self.frames.last_mut().unwrap().scopes.push(HashMap::new());
        let r = self.eval_stmts_and_tail(&f.body);
        while let Some(d) = self.frames.last_mut().unwrap().defers.pop() {
            let _ = self.eval_expr(&d);
        }
        self.frames.last_mut().unwrap().scopes.pop();
        self.frames.pop();
        // 函数边界：return / `?` 提前返回均成为函数返回值（不再向外传播）
        match r {
            Err(Flow::Return(v)) | Err(Flow::Err(v)) => self.check_ret_musts(f, v),
            Ok(v) => self.check_ret_musts(f, v),
            other => other,
        }
    }

    /// 后置条件：返回类型级 must 约束（RFC-0001 方案 A，返回点执行）
    fn check_ret_musts(&mut self, f: &FnDef, v: Value) -> Eval {
        if f.ret_musts.is_empty() {
            return Ok(v);
        }
        for c in &f.ret_musts {
            self.apply_must(&f.name, "返回值", &v, c)?;
        }
        Ok(v)
    }

    // ── 方法分派 ────────────────────────────────────────────

    fn call_method(
        &mut self,
        recv: Value,
        name: &str,
        mut pos: Vec<Value>,
        mut named: Vec<(String, Value)>,
    ) -> Eval {
        // FFI：Py 句柄方法调用 → getattr(name) + call（kwargs 透传，决策 #26）；
        // throws 按 .dyi 方法池首个声明包装 Ok（对齐 checker Ty::Py 分派）
        if let Value::PyHandle(_) = recv {
            if name == "as" {
                // as[T]() 应在 Expr::Method 处理；此兜底不应到达
                return Err(Flow::Panic("as[T]() 缺少类型实参".into()));
            }
            let f = crate::py::get_attr(&recv, name).map_err(Flow::Panic)?;
            let throws = self
                .dyi
                .method_pool(name)
                .first()
                .map(|f| f.throws)
                .unwrap_or(false);
            return crate::py::call_value(&f, &pos, &named)
                .map(|r| if throws { Value::result_ok(r) } else { r })
                .map_err(|e| Flow::Err(Value::result_err(e)));
        }
        // 命名实参：impl 方法按签名绑定；内建方法按 std.dyi 契约形参名对位
        // （rebind_builtin_named，vm 同规则）；无契约内建仍拒绝
        let impl_recv = matches!(recv, Value::Struct(..) | Value::EnumVariant(..));
        if !named.is_empty() && !impl_recv {
            match rebind_builtin_named(&recv, name, pos, &named) {
                None => return Err(Flow::Panic(format!("{name} 不支持命名实参"))),
                Some(Ok(p)) => {
                    pos = p;
                    named.clear();
                }
                Some(Err(msg)) => return Err(Flow::Panic(msg)),
            }
        }
        // 1) 内建方法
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
                    Some(c) => return Ok(Value::Str(c.to_string())),
                    None => {
                        return Err(Flow::Panic(format!("chr 非法 Unicode 标量值：{n}")));
                    }
                }
            }
            (Value::Float(_), "to_int") => {
                if !pos.is_empty() {
                    return Err(Flow::Panic("to_int 不需要参数".into()));
                }
                if let Value::Float(x) = &recv {
                    return Ok(Value::Int(*x as i64));
                }
            }
            (Value::Str(_), "len") => {
                if !pos.is_empty() {
                    return Err(Flow::Panic("len 不需要参数".into()));
                }
                if let Value::Str(s) = &recv {
                    return Ok(Value::Int(s.chars().count() as i64));
                }
            }
            // T-DM1-12：UTF-8 字节数（len 为字符数；体积口径用本方法）
            (Value::Str(_), "byte_len") => {
                if !pos.is_empty() {
                    return Err(Flow::Panic("byte_len 不需要参数".into()));
                }
                if let Value::Str(s) = &recv {
                    return Ok(Value::Int(s.len() as i64));
                }
            }
            // String 方法广度（待办 #22）：find 下标为字符语义（同 len）；
            // split 空分隔符 / replace 空 from → Panic（程序员 bug）
            (Value::Str(_), "contains") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("contains 需要 1 个参数".into()));
                }
                let Value::Str(sub) = &pos[0] else {
                    return Err(Flow::Panic("contains 参数应为 String".into()));
                };
                if let Value::Str(s) = &recv {
                    return Ok(Value::Bool(s.contains(sub.as_str())));
                }
            }
            (Value::Str(_), "find") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("find 需要 1 个参数".into()));
                }
                let Value::Str(sub) = &pos[0] else {
                    return Err(Flow::Panic("find 参数应为 String".into()));
                };
                if let Value::Str(s) = &recv {
                    let idx = s.find(sub.as_str()).map(|b| s[..b].chars().count() as i64);
                    return Ok(
                        idx.map_or_else(Value::option_none, |i| Value::option_some(Value::Int(i)))
                    );
                }
            }
            (Value::Str(_), "trim") => {
                if !pos.is_empty() {
                    return Err(Flow::Panic("trim 不需要参数".into()));
                }
                if let Value::Str(s) = &recv {
                    return Ok(Value::Str(s.trim().to_string()));
                }
            }
            (Value::Str(_), "split") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("split 需要 1 个参数".into()));
                }
                let Value::Str(sep) = &pos[0] else {
                    return Err(Flow::Panic("split 分隔符应为 String".into()));
                };
                if sep.is_empty() {
                    return Err(Flow::Panic("split 分隔符不能为空".into()));
                }
                if let Value::Str(s) = &recv {
                    let parts: Vec<Value> = s
                        .split(sep.as_str())
                        .map(|p| Value::Str(p.to_string()))
                        .collect();
                    return Ok(Value::List(Rc::new(RefCell::new(parts))));
                }
            }
            (Value::Str(_), "replace") => {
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
                if let Value::Str(s) = &recv {
                    return Ok(Value::Str(s.replace(from.as_str(), to.as_str())));
                }
            }
            (Value::Str(_), "codepoints") => {
                // P0：按 Unicode 码点拆分（Rust char 即 Unicode 标量值）
                if !pos.is_empty() {
                    return Err(Flow::Panic("codepoints 不需要参数".into()));
                }
                if let Value::Str(s) = &recv {
                    let out: Vec<Value> = s.chars().map(|c| Value::Int(c as u32 as i64)).collect();
                    return Ok(Value::List(Rc::new(RefCell::new(out))));
                }
            }
            (Value::Str(_), "parse_int") => {
                // P1：先 trim 再按 i64 严格解析；非法 → Err（文案双后端同源 Rust）
                if !pos.is_empty() {
                    return Err(Flow::Panic("parse_int 不需要参数".into()));
                }
                if let Value::Str(s) = &recv {
                    return Ok(match s.trim().parse::<i64>() {
                        Ok(v) => Value::result_ok(Value::Int(v)),
                        Err(e) => Value::result_err(Value::Str(e.to_string())),
                    });
                }
            }
            (Value::Str(_), "starts_with") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("starts_with 需要 1 个参数".into()));
                }
                let Value::Str(p) = &pos[0] else {
                    return Err(Flow::Panic("starts_with 参数应为 String".into()));
                };
                if let Value::Str(s) = &recv {
                    return Ok(Value::Bool(s.starts_with(p.as_str())));
                }
            }
            (Value::Str(_), "ends_with") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("ends_with 需要 1 个参数".into()));
                }
                let Value::Str(p) = &pos[0] else {
                    return Err(Flow::Panic("ends_with 参数应为 String".into()));
                };
                if let Value::Str(s) = &recv {
                    return Ok(Value::Bool(s.ends_with(p.as_str())));
                }
            }
            (Value::Str(_), "slice") => {
                // P1：字符下标半开区间 [start, end)，与 len/find 字符语义一致
                if pos.len() != 2 {
                    return Err(Flow::Panic("slice 需要 2 个参数".into()));
                }
                let (Value::Int(a), Value::Int(b)) = (&pos[0], &pos[1]) else {
                    return Err(Flow::Panic("slice 参数应为 Int".into()));
                };
                if let Value::Str(s) = &recv {
                    let chars: Vec<char> = s.chars().collect();
                    if *a < 0 || *b < *a || (*b as usize) > chars.len() {
                        return Err(Flow::Panic(format!(
                            "slice 下标越界：{a}..{b}（长度 {}）",
                            chars.len()
                        )));
                    }
                    let out: String = chars[*a as usize..*b as usize].iter().collect();
                    return Ok(Value::Str(out));
                }
            }
            (Value::Str(_), "parse_float") => {
                // C5 批：先 trim 再按 f64 严格解析；非法 → Err（文案双后端同源 Rust）
                if !pos.is_empty() {
                    return Err(Flow::Panic("parse_float 不需要参数".into()));
                }
                if let Value::Str(s) = &recv {
                    return Ok(match s.trim().parse::<f64>() {
                        Ok(f) => Value::result_ok(Value::Float(f)),
                        Err(e) => Value::result_err(Value::Str(e.to_string())),
                    });
                }
            }
            (Value::List(_), "len") => {
                if let Value::List(l) = &recv {
                    return Ok(Value::Int(l.borrow().len() as i64));
                }
            }
            (Value::List(_), "push") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("push 需要 1 个参数".into()));
                }
                if let Value::List(l) = &recv {
                    l.borrow_mut().push(pos[0].clone());
                    return Ok(Value::Unit);
                }
            }
            (Value::List(l), "pop") => {
                // C3 批：移除并返回末尾元素；空表 → Panic（程序员 bug 契约）
                if !pos.is_empty() {
                    return Err(Flow::Panic("pop 不需要参数".into()));
                }
                return match l.borrow_mut().pop() {
                    Some(v) => Ok(v),
                    None => Err(Flow::Panic("List.pop 空表不可弹出".into())),
                };
            }
            (Value::List(l), "remove") => {
                // C3 批：移除并返回下标 i 处元素（右侧左移）；越界 → Panic，
                // 文案与 vm 逐字一致（parity 锁）
                if pos.len() != 1 {
                    return Err(Flow::Panic("remove 需要 1 个参数".into()));
                }
                let idx = match &pos[0] {
                    Value::Int(n) => *n,
                    other => {
                        return Err(Flow::Panic(format!(
                            "List.remove 下标应为 Int，得到 {}",
                            display(other)
                        )))
                    }
                };
                let len = l.borrow().len() as i64;
                if idx < 0 || idx >= len {
                    return Err(Flow::Panic(format!(
                        "List.remove 下标越界：{idx}（长度 {len}）"
                    )));
                }
                return Ok(l.borrow_mut().remove(idx as usize));
            }
            (Value::List(l), "insert") => {
                // C3 批：下标 i 处插入（右侧右移，就地更新）；i == len 合法即尾部追加；
                // 越界/负数 → Panic，文案与 vm 逐字一致（parity 锁）
                if pos.len() != 2 {
                    return Err(Flow::Panic("insert 需要 2 个参数".into()));
                }
                let idx = match &pos[0] {
                    Value::Int(n) => *n,
                    other => {
                        return Err(Flow::Panic(format!(
                            "List.insert 下标应为 Int，得到 {}",
                            display(other)
                        )))
                    }
                };
                let len = l.borrow().len() as i64;
                if idx < 0 || idx > len {
                    return Err(Flow::Panic(format!(
                        "List.insert 下标越界：{idx}（长度 {len}）"
                    )));
                }
                l.borrow_mut().insert(idx as usize, pos[1].clone());
                return Ok(Value::Unit);
            }
            (Value::List(_), "fold") => {
                // 2026-12-10：泛型累加 fold(init, f)，f(acc, x) -> acc；
                // 空表返回 init（与 vm 同序，逐元素左折叠）
                if pos.len() != 2 {
                    return Err(Flow::Panic("fold 需要 2 个参数（init, f）".into()));
                }
                if let Value::List(l) = &recv {
                    let mut acc = pos[0].clone();
                    let f = pos[1].clone();
                    let items = l.borrow().clone();
                    for item in items {
                        acc = self.call_value(f.clone(), vec![acc, item], Vec::new())?;
                    }
                    return Ok(acc);
                }
            }
            (Value::List(_), "sum") => {
                // 2026-12-10：数值求和（Int/Float；混合按 Float）；
                // 空表 → Int 0；非数值元素 → Panic（程序员 bug 契约）
                if !pos.is_empty() {
                    return Err(Flow::Panic("sum 不需要参数".into()));
                }
                if let Value::List(l) = &recv {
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
                    return Ok(if has_float {
                        Value::Float(float_sum)
                    } else {
                        Value::Int(int_sum)
                    });
                }
            }
            (Value::List(_), "map") => {
                if pos.len() != 1 {
                    return Err(Flow::Panic("map 需要 1 个参数".into()));
                }
                if let Value::List(l) = &recv {
                    let f = pos[0].clone();
                    let items = l.borrow().clone();
                    let mut out = Vec::new();
                    for item in items {
                        out.push(self.call_value(f.clone(), vec![item], Vec::new())?);
                    }
                    return Ok(Value::List(Rc::new(RefCell::new(out))));
                }
            }
            (Value::List(_), "chunks") => {
                let n = match pos.first() {
                    Some(Value::Int(n)) if *n > 0 => *n as usize,
                    _ => return Err(Flow::Panic("chunks 参数应为正 Int".into())),
                };
                if let Value::List(l) = &recv {
                    let items = l.borrow().clone();
                    let chunks: Vec<Value> = items
                        .chunks(n)
                        .map(|c| Value::List(Rc::new(RefCell::new(c.to_vec()))))
                        .collect();
                    return Ok(Value::List(Rc::new(RefCell::new(chunks))));
                }
            }
            (Value::List(l), "sort") => {
                // P0：就地升序稳定排序（Int/Float/String/Bool 元素）。
                // 预检相邻可比性——类型组（数值/字符串/布尔）间不可比较必出现在
                // 相邻对（组连续段边界），NaN 参与同理；文案与 vm 逐字一致
                if !pos.is_empty() {
                    return Err(Flow::Panic("sort 不需要参数".into()));
                }
                {
                    let g = l.borrow();
                    for w in g.windows(2) {
                        if value_order(&w[0], &w[1]).is_none() {
                            return Err(Flow::Panic(format!(
                                "List.sort 元素不可比较：{} 与 {}",
                                display(&w[0]),
                                display(&w[1])
                            )));
                        }
                    }
                }
                l.borrow_mut()
                    .sort_by(|a, b| value_order(a, b).unwrap_or(std::cmp::Ordering::Equal));
                return Ok(Value::Unit);
            }
            (Value::List(l), "sort_by") => {
                // P0：cmp 返回负数 → a 在前；稳定排序（Rust sort_by）。
                // 排序在克隆上做（cmp 可触发任意 Dyad 代码，不持有借用）；
                // 非首个错误的比较短路为相等，排序完成后传播首个错误（双后端
                // 同一 Vec::sort_by 比较序列 → 首个错误一致）
                if pos.len() != 1 {
                    return Err(Flow::Panic("sort_by 需要 1 个参数".into()));
                }
                let f = pos[0].clone();
                let mut items = l.borrow().clone();
                let mut err: Option<Flow> = None;
                items.sort_by(|a, b| {
                    if err.is_some() {
                        return std::cmp::Ordering::Equal;
                    }
                    match self.call_value(f.clone(), vec![a.clone(), b.clone()], Vec::new()) {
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
                return Ok(Value::Unit);
            }
            (Value::Map(_), "get") => {
                // 缺键 → None（docs/标准库_v1.md §1.3）；m[key] 索引缺键仍 Panic
                if pos.len() != 1 {
                    return Err(Flow::Panic("get 需要 1 个参数".into()));
                }
                let k = MapKey::from_value(&pos[0]).map_err(Flow::Panic)?;
                if let Value::Map(m) = &recv {
                    return Ok(m
                        .borrow()
                        .get(&k)
                        .cloned()
                        .map_or_else(Value::option_none, Value::option_some));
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
                return Ok(Value::List(Rc::new(RefCell::new(out))));
            }
            (Value::Map(m), "size") => {
                if !pos.is_empty() {
                    return Err(Flow::Panic("size 不需要参数".into()));
                }
                return Ok(Value::Int(m.borrow().len() as i64));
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
                    return Ok(Value::Bool(is_new));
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
                    return Ok(Value::Bool(existed));
                }
            }
            (Value::Task(_), "status") => {
                // 决策 #15：顺序语义下任务体已完成——结果为 Err → Failed，其余 → Done
                let v = match &recv {
                    Value::Task(v) => (**v).clone(),
                    _ => unreachable!(),
                };
                let is_err = matches!(
                    &v,
                    Value::EnumVariant(ev)
                        if ev.enum_name == "Result" && ev.variant == "Err"
                );
                return Ok(Value::enum_variant(
                    "TaskStatus",
                    if is_err { "Failed" } else { "Done" },
                    vec![],
                ));
            }
            (Value::Task(_), "join") | (Value::Task(_), "join_timeout") => {
                // 顺序语义：任务体结果直接呈现；Result 原样返回，否则包为 Ok
                let v = match &recv {
                    Value::Task(v) => (**v).clone(),
                    _ => unreachable!(),
                };
                if matches!(&v, Value::EnumVariant(ev) if ev.enum_name == "Result") {
                    return Ok(v);
                }
                return Ok(Value::result_ok(v));
            }
            (Value::Semaphore(_), "acquire") => {
                return Ok(Value::Permit);
            }
            (Value::Permit, "release") => {
                return Ok(Value::Unit);
            }
            (Value::Channel(ch), "send") => {
                // 决策 #12：interp 顺序语义不阻塞——满/cap=0 握手直接 Panic 提示
                if pos.len() != 1 {
                    return Err(Flow::Panic("send 需要 1 个参数（v）".into()));
                }
                let v = pos[0].clone();
                let mut st = ch.borrow_mut();
                if st.closed {
                    return Err(Flow::Panic(
                        "向已关闭的 Channel 发送（close 后不可再 send）".into(),
                    ));
                }
                if st.cap == 0 {
                    return Err(Flow::Panic(
                        "rendezvous Channel（cap=0）发送需并发调度，interp 顺序语义不支持阻塞；\
                         请使用缓冲容量（cap≥1）或 vm 后端"
                            .into(),
                    ));
                }
                if st.buf.len() >= st.cap {
                    return Err(Flow::Panic(format!(
                        "Channel 已满（cap={}）：阻塞发送需并发调度，interp 顺序语义不支持；\
                         请增大容量或使用 vm 后端",
                        st.cap
                    )));
                }
                st.buf.push_back(v);
                return Ok(Value::Unit);
            }
            (Value::Channel(ch), "try_send") => {
                // T-DM1-07：非阻塞发送尝试（满/无就绪接收方 → false）；
                // 已关闭 → Panic（与 send 同契约，双后端文案一致）
                if pos.len() != 1 {
                    return Err(Flow::Panic("try_send 需要 1 个参数（v）".into()));
                }
                let v = pos[0].clone();
                let mut st = ch.borrow_mut();
                if st.closed {
                    return Err(Flow::Panic(
                        "向已关闭的 Channel 发送（close 后不可再 send）".into(),
                    ));
                }
                let ok = if st.cap == 0 {
                    // rendezvous：interp 顺序语义下 recv 不会登记等待 → 恒 false
                    st.recv_waiting > 0 && st.buf.is_empty()
                } else {
                    st.buf.len() < st.cap
                };
                if ok {
                    st.buf.push_back(v);
                }
                return Ok(Value::Bool(ok));
            }
            (Value::Channel(ch), "recv") => {
                // 就绪路径：有值取值；关闭且取尽 → Err(ChannelClosed)
                // 阻塞路径（空且未关闭）interp 报 Panic（vm 走自旋调度真实阻塞）
                let mut st = ch.borrow_mut();
                if let Some(v) = st.buf.pop_front() {
                    return Ok(Value::result_ok(v));
                }
                if st.closed {
                    return Ok(Value::result_err(Value::channel_closed()));
                }
                return Err(Flow::Panic(
                    "Channel 为空：阻塞接收需并发调度，interp 顺序语义不支持；\
                     请先 send 后 recv、加 `case _` 兜底臂，或使用 vm 后端"
                        .into(),
                ));
            }
            (Value::Channel(ch), "close") => {
                ch.borrow_mut().closed = true;
                return Ok(Value::Unit);
            }
            (Value::Mutex(st), "lock") => {
                // 决策 #13：interp 顺序语义无竞争——空闲即占用；
                // 已被持有（本上下文）→ 自死锁 Panic（文案与 vm 一致）
                if !pos.is_empty() || !named.is_empty() {
                    return Err(Flow::Panic("lock 不接受实参".into()));
                }
                let mut s = st.borrow_mut();
                if s.holder.is_some() {
                    return Err(Flow::Panic(
                        "Mutex 重复加锁（自死锁）：锁已被持有且未释放".into(),
                    ));
                }
                s.holder = Some(MutexHolder::Main);
                return Ok(Value::MutexGuard(st.clone()));
            }
            (Value::MutexGuard(st), "unlock") => {
                if !pos.is_empty() || !named.is_empty() {
                    return Err(Flow::Panic("unlock 不接受实参".into()));
                }
                let mut s = st.borrow_mut();
                if s.holder.is_none() {
                    return Err(Flow::Panic("Mutex 未加锁：unlock 无可释放的锁".into()));
                }
                s.holder = None;
                return Ok(Value::Unit);
            }
            (Value::Headers(h), m @ ("get" | "has" | "all" | "names")) => {
                // RFC-0010：头名大小写不敏感；get 返回首个匹配（重复头策略）；
                // all 保序返回全部同名值；names 按首次出现去重（保留原始大小写）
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
                    return Ok(Value::List(Rc::new(RefCell::new(vals))));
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
                                return Ok(Value::option_some(Value::Str(v.clone())));
                            }
                        }
                        return Ok(Value::option_none());
                    }
                    "has" => {
                        return Ok(Value::Bool(
                            h.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)),
                        ));
                    }
                    _ => {
                        let vals: Vec<Value> = h
                            .iter()
                            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
                            .map(|(_, v)| Value::Str(v.clone()))
                            .collect();
                        return Ok(Value::List(Rc::new(RefCell::new(vals))));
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
                return Ok(Value::Unit);
            }
            (Value::HttpServer(s), "run") => {
                // 阻塞执行（§4.1：run -> Never；单线程顺序处理请求，v1 决策）
                let st = s.clone();
                return self.http_server_run(&st);
            }
            (Value::Bytes(b), m @ ("len" | "get" | "set" | "push" | "to_list" | "slice")) => {
                // RFC-0017：Bytes 方法（就地引用语义；越界/类型错误 → Panic）
                match m {
                    "len" => {
                        if !pos.is_empty() {
                            return Err(Flow::Panic("len 不接受实参".into()));
                        }
                        return Ok(Value::Int(b.borrow().len() as i64));
                    }
                    "to_list" => {
                        if !pos.is_empty() {
                            return Err(Flow::Panic("to_list 不接受实参".into()));
                        }
                        let out: Vec<Value> =
                            b.borrow().iter().map(|x| Value::Int(*x as i64)).collect();
                        return Ok(Value::List(Rc::new(RefCell::new(out))));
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
                        return Ok(Value::Int(g[i as usize] as i64));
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
                        return Ok(Value::Unit);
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
                        return Ok(Value::Unit);
                    }
                    _ => {
                        if pos.len() != 2 {
                            return Err(Flow::Panic("slice 需要 2 个参数（start, end）".into()));
                        }
                        let (Value::Int(start), Value::Int(end)) = (&pos[0], &pos[1]) else {
                            return Err(Flow::Panic("slice 参数应为 (Int, Int)".into()));
                        };
                        return crate::bytes::bytes_slice(&b.borrow(), *start, *end)
                            .map(|v| Value::Bytes(Rc::new(RefCell::new(v))))
                            .map_err(Flow::Panic);
                    }
                }
            }
            (Value::Float32Array(a), m @ ("len" | "get" | "set" | "push" | "to_list" | "axpy")) => {
                // RFC-0014：f32 typed array 方法（就地引用语义；越界/类型错误 → Panic）
                match m {
                    "len" => {
                        if !pos.is_empty() {
                            return Err(Flow::Panic("len 不接受实参".into()));
                        }
                        return Ok(Value::Int(a.borrow().len() as i64));
                    }
                    "to_list" => {
                        if !pos.is_empty() {
                            return Err(Flow::Panic("to_list 不接受实参".into()));
                        }
                        let out: Vec<Value> =
                            a.borrow().iter().map(|x| Value::Float(*x as f64)).collect();
                        return Ok(Value::List(Rc::new(RefCell::new(out))));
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
                        return Ok(Value::Float(g[i as usize] as f64));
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
                        return Ok(Value::Unit);
                    }
                    "push" => {
                        if pos.len() != 1 {
                            return Err(Flow::Panic("push 需要 1 个参数（v）".into()));
                        }
                        let Value::Float(v) = pos[0] else {
                            return Err(Flow::Panic("push 值应为 Float".into()));
                        };
                        a.borrow_mut().push(v as f32);
                        return Ok(Value::Unit);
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
                        return Ok(Value::Unit);
                    }
                }
            }
            (Value::HttpResponse(r), m @ ("status" | "body" | "json")) => {
                // 只读访问器（docs/标准库_v1.md §4.4），不接受实参
                if !pos.is_empty() || !named.is_empty() {
                    return Err(Flow::Panic(format!("{m} 不接受实参")));
                }
                match m {
                    "status" => {
                        // 反向映射 §4.3 表；表外码 → Other(Int)（与「变体带 Int
                        // 载荷时以载荷为准」双向兼容）
                        let (variant, payload) = status_code_variant(r.status);
                        return Ok(Value::enum_variant("Status", variant, payload));
                    }
                    "body" => return Ok(Value::Str(r.body.clone())),
                    _ => {
                        // json() = json.parse 的便捷入口：解析失败 Err(String)
                        return Ok(match json_parse(&r.body) {
                            Ok(v) => Value::result_ok(v),
                            Err(msg) => Value::result_err(Value::Str(msg)),
                        });
                    }
                }
            }
            _ => {}
        }
        // 2) impl 方法（struct / enum）：命名实参按签名绑定（跳 self），位置兜底
        let type_name = match &recv {
            Value::Struct(inst) => inst.borrow().name().to_string(),
            Value::EnumVariant(ev) => ev.enum_name.clone(),
            _ => String::new(),
        };
        if let Some(def) = self
            .methods
            .get(&type_name)
            .and_then(|m| m.get(name))
            .cloned()
        {
            let mut vals = vec![recv];
            let mut bound = bind_params(&def.params, pos, named)?;
            vals.append(&mut bound);
            return self.call_fn_def(&def, vals);
        }
        // 3) C10（T-DM1-05）：fn 类型字段直调回退——字段存在且为 FnRef/Closure
        // 才回退（call_value 语义：Closure 拒命名实参），否则保持原「无方法」文案
        //（parity 锁：vm 同文案）
        if let Value::Struct(inst) = &recv {
            if let Some(f) = inst.borrow().get_cloned(name) {
                if matches!(f, Value::FnRef(_) | Value::Closure(_)) {
                    return self.call_value(f, pos, named);
                }
            }
        }
        Err(Flow::Panic(format!("{} 无方法 {name}", display(&recv))))
    }

    // ── 模式匹配 ────────────────────────────────────────────

    /// 返回绑定量；None = 不匹配
    fn match_pattern(&self, p: &Pattern, v: &Value) -> Result<Option<Vec<(String, Value)>>, Flow> {
        match p {
            Pattern::Wildcard => Ok(Some(vec![])),
            Pattern::Binding(name) => {
                // 裸 Ident 若与 scrutinee 枚举的无载荷变体同名 → 变体匹配（不绑定）
                if let Value::EnumVariant(ev) = v {
                    if ev.payload.is_empty() && &ev.variant == name {
                        return Ok(Some(vec![]));
                    }
                }
                Ok(Some(vec![(name.clone(), v.clone())]))
            }
            Pattern::Tuple(ps) => match v {
                Value::Tuple(vs) if vs.len() == ps.len() => {
                    let mut out = vec![];
                    for (pp, vv) in ps.iter().zip(vs) {
                        match self.match_pattern(pp, vv)? {
                            Some(b) => out.extend(b),
                            None => return Ok(None),
                        }
                    }
                    Ok(Some(out))
                }
                _ => Ok(None),
            },
            Pattern::Variant {
                path,
                payloads,
                named,
            } => match v {
                Value::EnumVariant(ev) if ev.variant == path[path.len() - 1] => {
                    if let Some(ns) = named {
                        if ns.len() != ev.payload.len() {
                            return Ok(None);
                        }
                        let fields = self
                            .enums
                            .get(&ev.enum_name)
                            .and_then(|vs| vs.iter().find(|(n, _, _)| n == &ev.variant))
                            .map(|(_, _, f)| f.clone())
                            .unwrap_or_default();
                        if fields.is_empty() {
                            return Ok(None);
                        }
                        let mut out = vec![];
                        for (fname, pp) in ns {
                            let Some(i) = fields.iter().position(|f| f == fname) else {
                                return Ok(None);
                            };
                            match self.match_pattern(pp, &ev.payload[i])? {
                                Some(b) => out.extend(b),
                                None => return Ok(None),
                            }
                        }
                        Ok(Some(out))
                    } else {
                        match payloads {
                            None => {
                                if ev.payload.is_empty() {
                                    Ok(Some(vec![]))
                                } else {
                                    Ok(None)
                                }
                            }
                            Some(ps) => {
                                if ps.len() != ev.payload.len() {
                                    return Ok(None);
                                }
                                let mut out = vec![];
                                for (pp, vv) in ps.iter().zip(ev.payload.iter()) {
                                    match self.match_pattern(pp, vv)? {
                                        Some(b) => out.extend(b),
                                        None => return Ok(None),
                                    }
                                }
                                Ok(Some(out))
                            }
                        }
                    }
                }
                _ => Ok(None),
            },
            Pattern::Literal(l) => {
                let eq = match (l, v) {
                    (Lit::Int(s), Value::Int(n)) => {
                        s.parse::<i64>().map(|x| x == *n).unwrap_or(false)
                    }
                    (Lit::Float(s), Value::Float(f)) => {
                        s.parse::<f64>().map(|x| x == *f).unwrap_or(false)
                    }
                    (Lit::Str(s), Value::Str(v)) => s == v,
                    (Lit::Bool(b), Value::Bool(v)) => b == v,
                    _ => false,
                };
                Ok(if eq { Some(vec![]) } else { None })
            }
        }
    }

    // ── 内建实现 ────────────────────────────────────────────

    fn fs_glob(&mut self, pat: &str) -> Eval {
        // 简化 glob：仅支持目录前缀 + `*`/`?` 文件名通配
        let (dir, file_pat) = match pat.rfind('/') {
            Some(i) => (&pat[..i], &pat[i + 1..]),
            None => (".", pat),
        };
        let entries = std::fs::read_dir(dir)
            .map_err(|e| Flow::Panic(format!("fs.glob 读取目录失败：{e}")))?;
        let mut out = Vec::new();
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if wildcard_match(file_pat, &name) {
                out.push(Value::Str(if dir == "." {
                    name
                } else {
                    format!("{dir}/{name}")
                }));
            }
        }
        out.sort_by_key(|v| display(v));
        Ok(Value::List(Rc::new(RefCell::new(out))))
    }

    // ── http server（docs/标准库_v1.md §4.1~4.3，v1 仅 interp 后端）────
    //
    // v1 决策：单线程顺序处理请求（vm 单线程协作式调度 accept 会阻塞、wasm 无
    // 网络）；「每请求一个绿色线程」挂账。测试钩子：http_bound_port / http_request_limit。

    fn http_server_run(&mut self, st: &Rc<RefCell<HttpServerState>>) -> Eval {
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
            let Some(req) = read_http_request(&mut stream) else {
                continue;
            };
            served += 1;
            let resp = match self.http_handle_request(st, &req) {
                Ok(Value::Str(s)) => s,
                Ok(_) => http_response(500, "Internal Server Error", &json_error_body("内部错误")),
                Err(Flow::Exit(c)) => return Err(Flow::Exit(c)),
                Err(Flow::Panic(p)) => {
                    http_response(500, "Internal Server Error", &json_error_body(&p))
                }
                Err(_) => http_response(500, "Internal Server Error", &json_error_body("内部错误")),
            };
            let _ = stream.write_all(resp.as_bytes());
            let _ = std::io::Write::flush(&mut stream);
            if let Some(n) = limit {
                if served >= n {
                    break;
                }
            }
        }
        // 仅在 http_request_limit 测试钩子下到达；生产 run() -> Never
        Ok(Value::Unit)
    }

    /// 单请求处理：路由匹配（§4.2 框架行为 404/405）→ 装配实参 → 调 handler →
    /// Ok→200 + json.stringify / Err→status() 接管否则 500（§4.2）
    fn http_handle_request(
        &mut self,
        st: &Rc<RefCell<HttpServerState>>,
        req: &HttpRequest,
    ) -> Eval {
        let routes = st.borrow().routes.clone();
        let mut found: Option<(Vec<(String, String)>, Value)> = None;
        let mut path_exists = false;
        for (m, pat, h) in &routes {
            if let Some(caps) = match_route(pat, &req.path) {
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
            let body = json_error_body(&format!("{} {}", req.method, req.path));
            return Ok(Value::Str(http_response(code, reason, &body)));
        };
        let state = st.borrow().state.clone();
        match self.http_call_handler(&handler, &caps, req, &state) {
            Ok(Ok(v)) => {
                // handler 返回 Result[R, E]：Ok → 200 + json.stringify；非 Result 值宽容同 Ok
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
                // 装配层框架错误（路径参数 400 / body·query 422 / handler 500）
                let (reason, _) = response_reason(code);
                Ok(Value::Str(http_response(
                    code,
                    reason,
                    &json_error_body(&msg),
                )))
            }
            Err(Flow::Panic(p)) => Ok(Value::Str(http_response(
                500,
                "Internal Server Error",
                &json_error_body(&p),
            ))),
            Err(other) => Err(other),
        }
    }

    /// handler Ok 返回值 → HTTP 响应文本：struct → JSON 对象（字段按名称序，
    /// FastAPI 等价体验：handler 直接返回 struct；不改 json.stringify 的 JsonValue 契约）。
    /// RFC-0012：enum / 不可表达值退化为 Display 字符串，不再整棵回落
    fn http_json_response(&mut self, code: u16, v: &Value) -> Eval {
        let body = match json_stringify(&error_to_json(v)) {
            Ok(Value::Str(s)) => s,
            _ => json_error_body(&display(v)),
        };
        let (reason, ct) = response_reason(code);
        Ok(Value::Str(http_response_ct(code, reason, &body, ct)))
    }

    /// handler Err 载荷 → 错误响应 `{"error": <converted>}`（RFC-0012）：
    /// struct 保留全部字段、enum 字段退化为 Display 字符串；裸 enum 仍为 `{"error": "<display>"}`
    fn http_error_response(&mut self, code: u16, e: &Value) -> Eval {
        let body = match json_stringify(&error_to_json(e)) {
            Ok(Value::Str(s)) => format!("{{\"error\": {s}}}"),
            _ => json_error_body(&display(e)),
        };
        let (reason, ct) = response_reason(code);
        Ok(Value::Str(http_response_ct(code, reason, &body, ct)))
    }

    /// 错误值的状态码：E 实现 status() 即接管（§4.2），否则 500
    fn err_status_code(&mut self, e: &Value) -> u16 {
        if let Some(tn) = payload_type_name(e) {
            if self
                .methods
                .get(&tn)
                .map(|m| m.contains_key("status"))
                .unwrap_or(false)
            {
                if let Ok(v) = self.call_method(e.clone(), "status", Vec::new(), Vec::new()) {
                    if let Some(code) = status_variant_code(&v) {
                        return code;
                    }
                }
            }
        }
        500
    }

    /// handler 实参装配（§4.1 装配表）：路径参数按名绑定 / 有默认值形参 → query /
    /// 带 must 的 struct 形参 → JSON body（失败 422）/ 剩余唯一形参 → state 注入。
    /// Ok(Ok(v)) = handler 返回值；Ok(Err((code, msg))) = 装配层框架错误；Err(Flow) 透传
    fn http_call_handler(
        &mut self,
        handler: &Value,
        caps: &[(String, String)],
        req: &HttpRequest,
        state: &Value,
    ) -> Result<Result<Value, (u16, String)>, Flow> {
        match handler {
            Value::FnRef(name) => {
                let Some(def) = self.fns.get(name).cloned() else {
                    return Ok(Err((500, format!("未知 handler {name}"))));
                };
                let mut args: Vec<Value> = Vec::new();
                let mut state_used = false;
                for p in &def.params {
                    if p.self_ {
                        continue;
                    }
                    if let Some((_, raw)) = caps.iter().find(|(n, _)| n == &p.name) {
                        match parse_typed(raw, &p.ty) {
                            Ok(v) => args.push(v),
                            Err(e) => return Ok(Err((400, format!("路径参数 {}：{e}", p.name)))),
                        }
                        continue;
                    }
                    // RFC-0010：Headers 形参 → 请求头（不透明只读视图）
                    if type_last_name(&p.ty).as_deref() == Some("Headers") {
                        args.push(Value::Headers(Rc::new(req.headers.clone())));
                        continue;
                    }
                    if p.default.is_some() {
                        match req.query.get(&p.name) {
                            Some(raw) => match parse_typed(raw, &p.ty) {
                                Ok(v) => args.push(v),
                                Err(e) => {
                                    return Ok(Err((422, format!("query 参数 {}：{e}", p.name))))
                                }
                            },
                            None => match self.eval_expr(p.default.as_ref().unwrap()) {
                                Ok(v) => args.push(v),
                                Err(Flow::Panic(p)) => return Err(Flow::Panic(p)),
                                Err(_) => {
                                    return Ok(Err((
                                        500,
                                        format!("参数 {} 默认值求值失败", p.name),
                                    )))
                                }
                            },
                        }
                        continue;
                    }
                    if let Some(sname) = type_last_name(&p.ty) {
                        if self.struct_musts.contains_key(&sname) {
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
                // handler 内 return/?/panic 均在函数边界收敛为返回值（call_fn_def 契约）
                self.call_fn_def(&def, args).map(Ok)
            }
            Value::Closure(_) => {
                // 最小面：闭包 handler 无类型/名信息，按位装配（路径参数 → state）
                let mut args: Vec<Value> =
                    caps.iter().map(|(_, v)| Value::Str(v.clone())).collect();
                args.push(state.clone());
                self.call_value(handler.clone(), args, Vec::new()).map(Ok)
            }
            _ => Ok(Err((500, "handler 必须是具名函数或闭包".into()))),
        }
    }

    /// JSON body → must struct（§4.1 第 4 行）：json.parse + 字段齐全性 + must 校验；
    /// 任一失败 → Err(String)（调用侧收敛为 422，不进入 handler）
    fn build_body_struct(&mut self, sname: &str, body: &str) -> Result<Value, String> {
        let parsed = json_parse(body).map_err(|e| format!("JSON body 解析失败：{e}"))?;
        let Value::Map(m) = parsed else {
            return Err("JSON body 应为对象".into());
        };
        let field_names = self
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
        self.check_struct_musts(sname, &fields)
            .map_err(|f| match f {
                Flow::Panic(p) => p,
                _ => "must 校验失败".into(),
            })?;
        Ok(Value::struct_val(sname.to_string(), fields))
    }
}

// ── 自由函数 ────────────────────────────────────────────────

// ── http server 共享辅助（docs/标准库_v1.md §4，v1 仅 interp 后端）──

/// 已解析的 HTTP 请求（方法 / 路径 / query / body / 请求头）
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub body: String,
    /// RFC-0010：保序、保留重复，名字保留原始大小写（仅 trim 首尾空白）
    pub headers: Vec<(String, String)>,
}

/// 最小 HTTP 解析：request line + 全部请求头（Content-Length 用于读 body）+ body。
/// 连接关闭 / 截断 → None（跳过该连接）
pub fn read_http_request(stream: &mut std::net::TcpStream) -> Option<HttpRequest> {
    use std::io::{BufRead, Read};
    let mut reader = std::io::BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_uppercase();
    let target = parts.next()?.to_string();
    let mut content_length = 0usize;
    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let t = line.trim();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            let name = k.trim();
            let value = v.trim();
            // RFC-0010：收集全部头（保序、保留重复）；按 HTTP 原文取值，不做 URL 解码
            headers.push((name.to_string(), value.to_string()));
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    drop(reader);
    let (path, query_str) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    let mut query = HashMap::new();
    for pair in query_str.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(url_decode(k), url_decode(v));
    }
    Some(HttpRequest {
        method,
        path,
        query,
        body: String::from_utf8_lossy(&body).to_string(),
        headers,
    })
}

/// 路由匹配：模式段 `:name` 捕获整段，`:name:suffix` 捕获去掉字面后缀的前缀
/// （RFC-0011）；段数不等、字面段不符、后缀不匹配或捕获前缀为空 → None
pub fn match_route(pattern: &str, path: &str) -> Option<Vec<(String, String)>> {
    let ps: Vec<&str> = pattern.split('/').collect();
    let vs: Vec<&str> = path.split('/').collect();
    if ps.len() != vs.len() {
        return None;
    }
    let mut caps = Vec::new();
    for (p, v) in ps.iter().zip(&vs) {
        if let Some((name, suffix)) = dyad_syntax::parse_route_segment(p) {
            // 先解码整段再按字面后缀切分（RFC-0011 §7-3）：`%3A` 等编码可与后缀字面量匹配
            let decoded = url_decode(v);
            let Some(prefix) = decoded.strip_suffix(suffix) else {
                return None;
            };
            if prefix.is_empty() {
                return None;
            }
            caps.push((name.to_string(), prefix.to_string()));
        } else if p != v {
            return None;
        }
    }
    Some(caps)
}

/// query/路径段百分号解码（+ → 空格；非法 % 序列原样保留）
fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    Ok(c) => out.push(c),
                    Err(_) => out.push(b'%'),
                }
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 字符串按形参声明类型解析（§4.1：路径参数类型必须可解析 Int/Float/String；
/// query 参数同规则，另收 Bool）
pub fn parse_typed(s: &str, ty: &Type) -> Result<Value, String> {
    if let Type::Path { path, args } = ty {
        if args.is_empty() && path.len() == 1 {
            return match path[0].as_str() {
                "Int" => s
                    .parse::<i64>()
                    .map(Value::Int)
                    .map_err(|_| format!("应为 Int，得到 \"{s}\"")),
                "Float" => s
                    .parse::<f64>()
                    .map(Value::Float)
                    .map_err(|_| format!("应为 Float，得到 \"{s}\"")),
                "Bool" => match s {
                    "true" => Ok(Value::Bool(true)),
                    "false" => Ok(Value::Bool(false)),
                    _ => Err(format!("应为 Bool，得到 \"{s}\"")),
                },
                "String" => Ok(Value::Str(s.to_string())),
                other => Err(format!("类型 {other} 不可从请求装配")),
            };
        }
    }
    Err("类型不可从请求装配".into())
}

/// Status 枚举变体 → HTTP 状态码（§4.3；变体带 Int 载荷时以载荷为准）
pub fn status_variant_code(v: &Value) -> Option<u16> {
    if let Value::EnumVariant(ev) = v {
        if ev.enum_name == "Status" {
            if let Some(Value::Int(n)) = ev.payload.first() {
                return Some(*n as u16);
            }
            return Some(match ev.variant.as_str() {
                "Ok" => 200,
                "Created" => 201,
                "NoContent" => 204,
                "BadRequest" => 400,
                "Unauthorized" => 401,
                "Forbidden" => 403,
                "NotFound" => 404,
                "Conflict" => 409,
                "UnprocessableEntity" => 422,
                "InternalServerError" => 500,
                "NotImplemented" => 501,
                "ServiceUnavailable" => 503,
                _ => return None,
            });
        }
    }
    None
}

pub fn response_reason(code: u16) -> (&'static str, &'static str) {
    match code {
        200 => ("OK", "application/json"),
        201 => ("Created", "application/json"),
        204 => ("No Content", "application/json"),
        400 => ("Bad Request", "application/json"),
        401 => ("Unauthorized", "application/json"),
        403 => ("Forbidden", "application/json"),
        404 => ("Not Found", "application/json"),
        405 => ("Method Not Allowed", "application/json"),
        409 => ("Conflict", "application/json"),
        422 => ("Unprocessable Entity", "application/json"),
        500 => ("Internal Server Error", "application/json"),
        501 => ("Not Implemented", "application/json"),
        503 => ("Service Unavailable", "application/json"),
        _ => ("OK", "application/json"),
    }
}

/// HTTP/1.1 响应文本（Connection: close，Content-Length 精确）
pub fn http_response(code: u16, reason: &str, body: &str) -> String {
    http_response_ct(code, reason, body, "application/json")
}

pub fn http_response_ct(code: u16, reason: &str, body: &str, ct: &str) -> String {
    format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// 框架错误响应体：{"error": "..."}（字符串经 JSON 转义；Rust 字面量单花括号，
/// `{{` 形态仅 Dyad 源码内的转义约定）
pub fn json_error_body(msg: &str) -> String {
    let mut out = String::from("{\"error\": \"");
    for c in msg.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push_str("\"}");
    out
}

// ── http client 共享辅助（docs/标准库_v1.md §4.4，interp/vm 双后端一致）──
//
// v1 决策：client 为有界阻塞调用（同 fs.read 先例，vm 可复用）；无超时参数
// （§4.4：出现真实需求走 RFC）；响应仅识别 Content-Length，否则读到连接关闭
// （chunked 挂账）。连接失败 / DNS / 非法 URL → Err(String)；非 2xx 不是错误，
// status() 是数据。https:// 走 ureq（rustls，纯 Rust TLS，待办 #21 2026-12-02
// 定案），http:// 走 std::net 手写 HTTP/1.1（行为冻结不迁移）。

/// 最小 HTTP/1.1 客户端请求：返回 (状态码, 响应体文本)；
/// headers 为自定义请求头（可选尾参，追加在默认头之后）
pub fn http_client_request(
    method: &str,
    url: &str,
    body: Option<&str>,
    headers: &[(String, String)],
) -> Result<(u16, String), String> {
    if url.starts_with("https://") {
        return https_client_request(method, url, body, headers);
    }
    use std::io::Write;
    let (host, port, path) = parse_http_url(url)?;
    let mut stream = std::net::TcpStream::connect((host.as_str(), port))
        .map_err(|e| format!("连接 {host}:{port} 失败：{e}"))?;
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    if let Some(b) = body {
        // §4.4 冻结：post/put 以 application/json 发送（自定义 Content-Type 时不覆盖）
        if !has_header(headers, "Content-Type") {
            req.push_str("Content-Type: application/json\r\n");
        }
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("http 请求发送失败：{e}"))?;
    read_http_response(&mut stream)
}

fn has_header(headers: &[(String, String)], name: &str) -> bool {
    headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
}

/// https:// 请求：ureq + rustls。非 2xx 不是错误（§4.4）——ureq 的
/// Error::Status 携带响应，拆包当正常响应处理（status() 是数据）
fn https_client_request(
    method: &str,
    url: &str,
    body: Option<&str>,
    headers: &[(String, String)],
) -> Result<(u16, String), String> {
    let agent = ureq::AgentBuilder::new().build();
    let mut req = match method {
        "GET" => agent.get(url),
        "POST" => agent.post(url),
        "PUT" => agent.put(url),
        "DELETE" => agent.delete(url),
        _ => return Err(format!("不支持的 http 方法 \"{method}\"")),
    };
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let result = if let Some(b) = body {
        if !has_header(headers, "Content-Type") {
            req = req.set("Content-Type", "application/json");
        }
        req.send_string(b)
    } else {
        req.call()
    };
    let resp = match result {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(e) => return Err(format!("https 请求失败：{e}")),
    };
    let status = resp.status();
    let text = resp
        .into_string()
        .map_err(|e| format!("https 响应读取失败：{e}"))?;
    Ok((status, text))
}

/// URL 解析：仅 http://host[:port]/path（默认端口 80；路径缺省 "/"）；
/// https:// 已在 http_client_request 分流
fn parse_http_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "非法 URL：仅支持 http:// 或 https://".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err("URL 缺少主机名".into());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (
            h.to_string(),
            p.parse::<u16>().map_err(|_| format!("非法端口 \"{p}\""))?,
        ),
        None => (authority.to_string(), 80),
    };
    Ok((host, port, path.to_string()))
}

/// 读响应：状态行 + 头（只取 Content-Length）+ body（定长或读到关闭）
fn read_http_response(stream: &mut std::net::TcpStream) -> Result<(u16, String), String> {
    use std::io::{BufRead, Read};
    let mut reader = std::io::BufReader::new(stream);
    let mut status_line = String::new();
    reader
        .read_line(&mut status_line)
        .map_err(|e| format!("http 响应读取失败：{e}"))?;
    let code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| format!("非法响应状态行：{}", status_line.trim()))?;
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let t = line.trim_end();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().ok();
            }
        }
    }
    let body = match content_length {
        Some(n) => {
            let mut buf = vec![0u8; n];
            reader
                .read_exact(&mut buf)
                .map_err(|e| format!("http 响应体读取失败：{e}"))?;
            String::from_utf8_lossy(&buf).to_string()
        }
        None => {
            let mut buf = Vec::new();
            reader
                .read_to_end(&mut buf)
                .map_err(|e| format!("http 响应体读取失败：{e}"))?;
            String::from_utf8_lossy(&buf).to_string()
        }
    };
    Ok((code, body))
}

/// 状态码 → Status 变体（§4.3 表的反向映射）；表外码 → Other(Int)，
/// 与「变体带 Int 载荷时以载荷为准」双向兼容（status_variant_code 的镜像）
pub fn status_code_variant(code: u16) -> (&'static str, Vec<Value>) {
    match code {
        200 => ("Ok", Vec::new()),
        201 => ("Created", Vec::new()),
        204 => ("NoContent", Vec::new()),
        400 => ("BadRequest", Vec::new()),
        401 => ("Unauthorized", Vec::new()),
        403 => ("Forbidden", Vec::new()),
        404 => ("NotFound", Vec::new()),
        409 => ("Conflict", Vec::new()),
        422 => ("UnprocessableEntity", Vec::new()),
        500 => ("InternalServerError", Vec::new()),
        501 => ("NotImplemented", Vec::new()),
        503 => ("ServiceUnavailable", Vec::new()),
        _ => ("Other", vec![Value::Int(code as i64)]),
    }
}

/// fs 内建统一实现（interp/vm 共享，保证双后端语义一致；签名契约 docs/标准库_v1.md §3）。
/// op ∈ read|write|append|mkdir|mkdir_all|remove|remove_all|list。
/// 错误统一 Err(String)（含 os error 原文），调用侧包装 result_err 沿 `?` 传播。
pub fn fs_io(op: &str, path: &str, content: Option<&str>) -> Result<Value, String> {
    match op {
        "read" => std::fs::read_to_string(path)
            .map(Value::Str)
            .map_err(|e| format!("fs.read 失败 {path}：{e}")),
        "write" => {
            let c = content.ok_or("fs.write 缺少内容参数")?;
            std::fs::write(path, c)
                .map(|_| Value::Unit)
                .map_err(|e| format!("fs.write 失败 {path}：{e}"))
        }
        "append" => {
            let c = content.ok_or("fs.append 缺少内容参数")?;
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|e| format!("fs.append 失败 {path}：{e}"))?;
            std::io::Write::write_all(&mut f, c.as_bytes())
                .map(|_| Value::Unit)
                .map_err(|e| format!("fs.append 失败 {path}：{e}"))
        }
        "mkdir" => {
            // 幂等：已是目录 → Ok；已存在但非目录 → Err
            match std::fs::metadata(path) {
                Ok(m) if m.is_dir() => Ok(Value::Unit),
                Ok(_) => Err(format!("fs.mkdir 失败 {path}：已存在同名文件")),
                Err(_) => std::fs::create_dir(path)
                    .map(|_| Value::Unit)
                    .map_err(|e| format!("fs.mkdir 失败 {path}：{e}")),
            }
        }
        "mkdir_all" => std::fs::create_dir_all(path)
            .map(|_| Value::Unit)
            .map_err(|e| format!("fs.mkdir_all 失败 {path}：{e}")),
        "remove" => {
            // 仅文件/空目录（签名契约）：先按文件删，目录则按空目录删
            match std::fs::remove_file(path) {
                Ok(_) => Ok(Value::Unit),
                Err(file_e) => match std::fs::remove_dir(path) {
                    Ok(_) => Ok(Value::Unit),
                    Err(_) => Err(format!("fs.remove 失败 {path}：{file_e}")),
                },
            }
        }
        "remove_all" => {
            // 递归删除；普通文件也可删（remove_dir_all 不收普通文件，先判类型）；
            // 幂等：路径不存在 → Ok（与 std.dyi 声明、mkdir 家族口径一致）
            match std::fs::metadata(path) {
                Err(_) => Ok(()),
                Ok(m) if m.is_file() => std::fs::remove_file(path),
                _ => std::fs::remove_dir_all(path),
            }
            .map(|_| Value::Unit)
            .map_err(|e| format!("fs.remove_all 失败 {path}：{e}"))
        }
        "size" => std::fs::metadata(path)
            .map(|m| Value::Int(m.len() as i64))
            .map_err(|e| format!("fs.size 失败 {path}：{e}")),
        "list" => {
            let entries =
                std::fs::read_dir(path).map_err(|e| format!("fs.list 失败 {path}：{e}"))?;
            let mut out: Vec<Value> = entries
                .flatten()
                .map(|e| Value::Str(e.file_name().to_string_lossy().to_string()))
                .collect();
            // 确定性顺序（对齐 fs.glob 的排序口径），便于双后端对照
            out.sort_by_key(|v| match v {
                Value::Str(s) => s.clone(),
                _ => String::new(),
            });
            Ok(Value::List(Rc::new(RefCell::new(out))))
        }
        "rename" => {
            // P0：文件/目录重命名/移动；新路径经 content 形参传入
            let to = content.ok_or("fs.rename 缺少新路径参数")?;
            std::fs::rename(path, to)
                .map(|_| Value::Unit)
                .map_err(|e| format!("fs.rename 失败 {path}：{e}"))
        }
        _ => Err(format!("fs.{op} 不存在")),
    }
}

/// json.parse：JSON 文本 → 值（C2 批 2026-12-09 放开顶层：任意 JSON 值均可解析，
/// 与 checker"V 按使用点绑定"配套——此前 v0 过渡限顶层对象）。
/// 值映射：null→Option None / true|false→Bool / 整数→Int / 小数或指数→Float /
/// string→Str / array→List / object→Map（键须 String）。错误统一 Err(String)（含原因与偏移）。
pub fn json_parse(text: &str) -> Result<Value, String> {
    let mut p = JsonParser {
        c: text.chars().collect(),
        i: 0,
    };
    p.ws();
    if p.i >= p.c.len() {
        return Err("json.parse 失败：空输入".to_string());
    }
    let v = p.value()?;
    p.ws();
    if p.i < p.c.len() {
        return Err(p.err("值后有多余内容"));
    }
    Ok(v)
}

struct JsonParser {
    c: Vec<char>,
    i: usize,
}

impl JsonParser {
    fn err(&self, msg: &str) -> String {
        format!("json.parse 失败：{}（偏移 {}）", msg, self.i)
    }
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }
    fn ws(&mut self) {
        while matches!(self.peek(), Some(ch) if ch.is_whitespace()) {
            self.i += 1;
        }
    }
    fn lit(&mut self, word: &str) -> Result<(), String> {
        if self.c[self.i..]
            .iter()
            .collect::<String>()
            .starts_with(word)
        {
            self.i += word.chars().count();
            Ok(())
        } else {
            Err(self.err(&format!("非法字面量，应为 {word}")))
        }
    }
    fn value(&mut self) -> Result<Value, String> {
        self.ws();
        match self.peek() {
            Some('{') => self.object(),
            Some('[') => self.array(),
            Some('"') => Ok(Value::Str(self.string()?)),
            Some('t') => self.lit("true").map(|_| Value::Bool(true)),
            Some('f') => self.lit("false").map(|_| Value::Bool(false)),
            Some('n') => self.lit("null").map(|_| Value::option_none()),
            Some(ch) if ch == '-' || ch.is_ascii_digit() => self.number(),
            _ => Err(self.err("非法字符")),
        }
    }
    fn object(&mut self) -> Result<Value, String> {
        self.i += 1; // '{'
        let mut m = std::collections::BTreeMap::new();
        self.ws();
        if self.peek() == Some('}') {
            self.i += 1;
            return Ok(Value::Map(Rc::new(RefCell::new(m))));
        }
        loop {
            self.ws();
            if self.peek() != Some('"') {
                return Err(self.err("对象键应为字符串"));
            }
            let k = self.string()?;
            self.ws();
            if self.peek() != Some(':') {
                return Err(self.err("对象键后应为 ':'"));
            }
            self.i += 1;
            let v = self.value()?;
            m.insert(MapKey::Str(k), v);
            self.ws();
            match self.peek() {
                Some(',') => self.i += 1,
                Some('}') => {
                    self.i += 1;
                    return Ok(Value::Map(Rc::new(RefCell::new(m))));
                }
                _ => return Err(self.err("对象成员后应为 ',' 或 '}'")),
            }
        }
    }
    fn array(&mut self) -> Result<Value, String> {
        self.i += 1; // '['
        let mut items = Vec::new();
        self.ws();
        if self.peek() == Some(']') {
            self.i += 1;
            return Ok(Value::List(Rc::new(RefCell::new(items))));
        }
        loop {
            items.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(',') => self.i += 1,
                Some(']') => {
                    self.i += 1;
                    return Ok(Value::List(Rc::new(RefCell::new(items))));
                }
                _ => return Err(self.err("数组元素后应为 ',' 或 ']'")),
            }
        }
    }
    fn string(&mut self) -> Result<String, String> {
        self.i += 1; // '"'
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return Err(self.err("字符串未闭合")),
                Some('"') => {
                    self.i += 1;
                    return Ok(out);
                }
                Some('\\') => {
                    self.i += 1;
                    // 单字符转义统一在此前进一位；\u 路径由 hex4/代理对自消费
                    let mut simple = true;
                    match self.peek() {
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('/') => out.push('/'),
                        Some('b') => out.push('\u{08}'),
                        Some('f') => out.push('\u{0c}'),
                        Some('n') => out.push('\n'),
                        Some('r') => out.push('\r'),
                        Some('t') => out.push('\t'),
                        Some('u') => {
                            simple = false;
                            self.i += 1;
                            let hi = self.hex4()?;
                            let scalar = if (0xD800..=0xDBFF).contains(&hi) {
                                // 代理对：\uXXXX\uXXXX 合成
                                if self.c.get(self.i) != Some(&'\\')
                                    || self.c.get(self.i + 1) != Some(&'u')
                                {
                                    return Err(self.err("孤立高代理，缺少低代理"));
                                }
                                self.i += 2;
                                let lo = self.hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return Err(self.err("低代理越界"));
                                }
                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                            } else {
                                hi
                            };
                            match char::from_u32(scalar) {
                                Some(ch) => out.push(ch),
                                None => return Err(self.err("非法 Unicode 码点")),
                            }
                        }
                        _ => return Err(self.err("非法转义")),
                    }
                    if simple {
                        self.i += 1;
                    }
                }
                Some(ch) => {
                    out.push(ch);
                    self.i += 1;
                }
            }
        }
    }
    fn hex4(&mut self) -> Result<u32, String> {
        let s: String = self
            .c
            .get(self.i..self.i + 4)
            .unwrap_or(&[])
            .iter()
            .collect();
        if s.chars().count() != 4 || !s.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(self.err("\\u 后应为 4 位十六进制"));
        }
        let v = u32::from_str_radix(&s, 16).map_err(|_| self.err("\\u 解析失败"))?;
        self.i += 4;
        Ok(v)
    }
    fn number(&mut self) -> Result<Value, String> {
        let start = self.i;
        if self.peek() == Some('-') {
            self.i += 1;
        }
        while matches!(self.peek(), Some(ch) if ch.is_ascii_digit()) {
            self.i += 1;
        }
        let mut is_float = false;
        if self.peek() == Some('.') {
            is_float = true;
            self.i += 1;
            while matches!(self.peek(), Some(ch) if ch.is_ascii_digit()) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            is_float = true;
            self.i += 1;
            if matches!(self.peek(), Some('+') | Some('-')) {
                self.i += 1;
            }
            while matches!(self.peek(), Some(ch) if ch.is_ascii_digit()) {
                self.i += 1;
            }
        }
        let text: String = self.c[start..self.i].iter().collect();
        if !is_float {
            if let Ok(n) = text.parse::<i64>() {
                return Ok(Value::Int(n));
            }
        }
        text.parse::<f64>()
            .map(Value::Float)
            .map_err(|_| self.err("非法数字"))
    }
}

/// json.stringify：值 → JSON 文本（docs/标准库_v1.md §2）。
/// None→null / Bool / Int / Float / Str / List / Map（键须 String）；Option Some 展开、
/// 其他 enum/struct/tuple/Task 等非 JsonValue → Err（调用方按契约转 Panic——类型不符是程序员 bug）。
pub fn json_stringify(v: &Value) -> Result<Value, String> {
    let mut out = String::new();
    stringify_into(v, &mut out)?;
    Ok(Value::Str(out))
}

/// 2026-12-19（DM3/DM4 缺口 P1）：原始 JSON 值（json_parse 产物）→ 内建 JsonValue 枚举。
pub fn json_to_jsonvalue(raw: &Value) -> Value {
    let mk = |variant: &str, payload: Vec<Value>| {
        Value::EnumVariant(Rc::new(EnumVariantVal {
            enum_name: "JsonValue".into(),
            variant: variant.into(),
            payload,
        }))
    };
    match raw {
        Value::Bool(b) => mk("Bool", vec![Value::Bool(*b)]),
        Value::Int(n) => mk("Int", vec![Value::Int(*n)]),
        Value::Float(f) => mk("Float", vec![Value::Float(*f)]),
        Value::Str(s) => mk("Str", vec![Value::Str(s.clone())]),
        Value::List(items) => {
            let conv: Vec<Value> = items.borrow().iter().map(json_to_jsonvalue).collect();
            mk("Array", vec![Value::List(Rc::new(RefCell::new(conv)))])
        }
        Value::Map(m) => {
            let mut out = std::collections::BTreeMap::new();
            for (k, val) in m.borrow().iter() {
                out.insert(MapKey::Str(k.display_key()), json_to_jsonvalue(val));
            }
            mk("Object", vec![Value::Map(Rc::new(RefCell::new(out)))])
        }
        Value::EnumVariant(ev) if ev.enum_name == "Option" => {
            if ev.variant == "Some" {
                ev.payload
                    .first()
                    .map(json_to_jsonvalue)
                    .unwrap_or_else(|| mk("Null", vec![]))
            } else {
                mk("Null", vec![])
            }
        }
        Value::Unit => mk("Null", vec![]),
        other => other.clone(),
    }
}

fn jv_parts<'a>(v: &'a Value, op: &str) -> Result<(&'a str, &'a [Value]), String> {
    match v {
        Value::EnumVariant(ev) if ev.enum_name == "JsonValue" => {
            Ok((ev.variant.as_str(), ev.payload.as_slice()))
        }
        other => Err(format!(
            "json.{op} 参数应为 JsonValue，得到 {}",
            display(other)
        )),
    }
}

/// 2026-12-19（DM3/DM4 缺口 P1）：JsonValue 动态访问/遍历 API 共享实现（interp/vm 同文案）。
pub fn json_value_call(op: &str, args: &[Value]) -> Result<Value, String> {
    let (variant, payload) = jv_parts(&args[0], op)?;
    let none = Value::option_none;
    match op {
        "kind" => {
            let k = match variant {
                "Null" => "null",
                "Bool" => "bool",
                "Int" => "int",
                "Float" => "float",
                "Str" => "string",
                "Array" => "array",
                "Object" => "object",
                _ => "unknown",
            };
            Ok(Value::Str(k.into()))
        }
        "is_null" => Ok(Value::Bool(variant == "Null")),
        "get" | "has" => {
            let Value::Str(key) = &args[1] else {
                return Err(format!("json.{op} 第二参数应为 String"));
            };
            let found = if variant == "Object" {
                match payload.first() {
                    Some(Value::Map(m)) => m.borrow().get(&MapKey::Str(key.clone())).cloned(),
                    _ => None,
                }
            } else {
                None
            };
            if op == "has" {
                Ok(Value::Bool(found.is_some()))
            } else {
                Ok(match found {
                    Some(v) => Value::option_some(v),
                    None => none(),
                })
            }
        }
        "at" => {
            let Value::Int(idx) = &args[1] else {
                return Err("json.at 第二参数应为 Int".into());
            };
            if variant == "Array" {
                if let Some(Value::List(items)) = payload.first() {
                    let b = items.borrow();
                    if *idx >= 0 && (*idx as usize) < b.len() {
                        return Ok(Value::option_some(b[*idx as usize].clone()));
                    }
                }
            }
            Ok(none())
        }
        "keys" => {
            let mut out = Vec::new();
            if variant == "Object" {
                if let Some(Value::Map(m)) = payload.first() {
                    for k in m.borrow().keys() {
                        out.push(k.to_value());
                    }
                }
            }
            Ok(Value::List(Rc::new(RefCell::new(out))))
        }
        "size" => {
            let n = match variant {
                "Array" => match payload.first() {
                    Some(Value::List(items)) => items.borrow().len() as i64,
                    _ => 0,
                },
                "Object" => match payload.first() {
                    Some(Value::Map(m)) => m.borrow().len() as i64,
                    _ => 0,
                },
                "Str" => match payload.first() {
                    Some(Value::Str(s)) => s.chars().count() as i64,
                    _ => 0,
                },
                _ => 0,
            };
            Ok(Value::Int(n))
        }
        "as_str" => Ok(match (variant, payload.first()) {
            ("Str", Some(Value::Str(s))) => Value::option_some(Value::Str(s.clone())),
            _ => none(),
        }),
        "as_int" => Ok(match (variant, payload.first()) {
            ("Int", Some(Value::Int(n))) => Value::option_some(Value::Int(*n)),
            _ => none(),
        }),
        "as_float" => Ok(match (variant, payload.first()) {
            ("Float", Some(Value::Float(f))) => Value::option_some(Value::Float(*f)),
            ("Int", Some(Value::Int(n))) => Value::option_some(Value::Float(*n as f64)),
            _ => none(),
        }),
        "as_bool" => Ok(match (variant, payload.first()) {
            ("Bool", Some(Value::Bool(b))) => Value::option_some(Value::Bool(*b)),
            _ => none(),
        }),
        "as_array" => Ok(match (variant, payload.first()) {
            ("Array", Some(Value::List(_))) => Value::option_some(payload[0].clone()),
            _ => none(),
        }),
        "as_object" => Ok(match (variant, payload.first()) {
            ("Object", Some(Value::Map(_))) => Value::option_some(payload[0].clone()),
            _ => none(),
        }),
        _ => Err(format!("未知 json.{op}")),
    }
}

/// 2026-12-19（DM3/DM4 缺口 P1）：值深拷贝（List/Map/Struct/Enum 递归复制；
/// 句柄类 Channel/Mutex/Task/闭包等按引用共享）。interp/vm 共享实现。
pub fn deep_clone_value(v: &Value) -> Value {
    match v {
        Value::List(items) => {
            let out: Vec<Value> = items.borrow().iter().map(deep_clone_value).collect();
            Value::List(Rc::new(RefCell::new(out)))
        }
        Value::Map(m) => {
            let mut out = std::collections::BTreeMap::new();
            for (k, val) in m.borrow().iter() {
                out.insert(k.clone(), deep_clone_value(val));
            }
            Value::Map(Rc::new(RefCell::new(out)))
        }
        Value::Struct(inst) => {
            let (shape, vals) = {
                let s = inst.borrow();
                (
                    s.shape.clone(),
                    s.values.iter().map(deep_clone_value).collect(),
                )
            };
            Value::struct_with(shape, vals)
        }
        Value::EnumVariant(ev) => Value::EnumVariant(Rc::new(EnumVariantVal {
            enum_name: ev.enum_name.clone(),
            variant: ev.variant.clone(),
            payload: ev.payload.iter().map(deep_clone_value).collect(),
        })),
        Value::Tuple(items) => Value::Tuple(items.iter().map(deep_clone_value).collect()),
        Value::Task(inner) => Value::Task(Box::new(deep_clone_value(inner))),
        Value::Float32Array(a) => Value::Float32Array(Rc::new(RefCell::new(a.borrow().clone()))),
        Value::Bytes(b) => Value::Bytes(Rc::new(RefCell::new(b.borrow().clone()))),
        other => other.clone(),
    }
}

/// 2026-12-19（DM3/DM4 缺口 P1）：math.dot / math.cosine 共享实现（interp/vm 同文案）。
pub fn math_dot_cosine(op: &str, a: &Value, b: &Value) -> Result<f64, String> {
    let (Value::List(a), Value::List(b)) = (a, b) else {
        let bad = if !matches!(a, Value::List(_)) { a } else { b };
        return Err(format!(
            "math.{op} 参数应为 List[Float]，得到 {}",
            display(bad)
        ));
    };
    let (ab, bb) = (a.borrow(), b.borrow());
    if ab.len() != bb.len() {
        return Err(format!(
            "math.{op} 维度不一致：{} vs {}",
            ab.len(),
            bb.len()
        ));
    }
    let mut dot: f64 = 0.0;
    let mut na: f64 = 0.0;
    let mut nb: f64 = 0.0;
    for (x, y) in ab.iter().zip(bb.iter()) {
        let (Value::Float(x), Value::Float(y)) = (x, y) else {
            let bad = if !matches!(x, Value::Float(_)) { x } else { y };
            return Err(format!(
                "math.{op} 仅支持 Float 元素，得到 {}",
                display(bad)
            ));
        };
        dot += x * y;
        if op == "cosine" {
            na += x * x;
            nb += y * y;
        }
    }
    if op == "dot" {
        return Ok(dot);
    }
    if na == 0.0 || nb == 0.0 {
        return Ok(0.0);
    }
    Ok(dot / (na * nb).sqrt())
}

/// RFC-0014：f32 数值原语与 Float32Array typed array（interp/vm 共享实现与文案）。
pub fn make_float32_array(xs: &Value) -> Result<Value, String> {
    let Value::List(items) = xs else {
        return Err(format!(
            "Float32Array 构造参数应为 List[Float]，得到 {}",
            display(xs)
        ));
    };
    let mut out = Vec::with_capacity(items.borrow().len());
    for it in items.borrow().iter() {
        match it {
            Value::Float(x) => out.push(*x as f32),
            Value::Int(n) => out.push(*n as f32),
            other => {
                return Err(format!(
                    "Float32Array 仅支持 Float 元素，得到 {}",
                    display(other)
                ))
            }
        }
    }
    Ok(Value::Float32Array(Rc::new(RefCell::new(out))))
}

pub fn math_axpy(x: &Value, y: &Value, alpha: &Value) -> Result<Value, String> {
    let extract = |v: &Value| -> Result<Vec<f64>, String> {
        let Value::List(items) = v else {
            return Err(format!(
                "math.axpy 参数应为 List[Float]，得到 {}",
                display(v)
            ));
        };
        let mut out = Vec::with_capacity(items.borrow().len());
        for it in items.borrow().iter() {
            match it {
                Value::Float(f) => out.push(*f),
                other => {
                    return Err(format!(
                        "math.axpy 仅支持 Float 元素，得到 {}",
                        display(other)
                    ))
                }
            }
        }
        Ok(out)
    };
    let Value::Float(a) = alpha else {
        return Err(format!("math.axpy 参数应为 Float，得到 {}", display(alpha)));
    };
    let (vx, vy) = (extract(x)?, extract(y)?);
    if vx.len() != vy.len() {
        return Err(format!(
            "math.axpy 维度不一致：{} vs {}",
            vx.len(),
            vy.len()
        ));
    }
    let out: Vec<Value> = vx
        .iter()
        .zip(vy.iter())
        .map(|(xi, yi)| Value::Float(yi + a * xi))
        .collect();
    Ok(Value::List(Rc::new(RefCell::new(out))))
}

pub fn math_dot_cosine_f32(op: &str, a: &Value, b: &Value) -> Result<f64, String> {
    let (Value::Float32Array(a), Value::Float32Array(b)) = (a, b) else {
        let bad = if !matches!(a, Value::Float32Array(_)) {
            a
        } else {
            b
        };
        return Err(format!(
            "math.{op} 参数应为 Float32Array，得到 {}",
            display(bad)
        ));
    };
    let (va, vb) = (a.borrow(), b.borrow());
    if va.len() != vb.len() {
        return Err(format!(
            "math.{op} 维度不一致：{} vs {}",
            va.len(),
            vb.len()
        ));
    }
    let mut dot: f64 = 0.0;
    let mut na: f64 = 0.0;
    let mut nb: f64 = 0.0;
    for (x, y) in va.iter().zip(vb.iter()) {
        let (x, y) = (*x as f64, *y as f64);
        dot += x * y;
        if op == "cosine_f32" {
            na += x * x;
            nb += y * y;
        }
    }
    if op == "dot_f32" {
        return Ok(dot);
    }
    if na == 0.0 || nb == 0.0 {
        return Ok(0.0);
    }
    Ok(dot / (na * nb).sqrt())
}

/// 2026-12-19（DM3/DM4 缺口 P2）：fs.walk 递归遍历目录下全部文件（完整路径，字典序）。
pub fn fs_walk(path: &str) -> Result<Value, String> {
    fn rec(dir: &str, out: &mut Vec<String>) -> Result<(), String> {
        let entries = std::fs::read_dir(dir).map_err(|e| format!("fs.walk 失败 {dir}：{e}"))?;
        let mut items: Vec<(String, std::path::PathBuf)> = entries
            .flatten()
            .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, full) in items {
            let child = if dir.ends_with('/') {
                format!("{dir}{name}")
            } else {
                format!("{dir}/{name}")
            };
            if full.is_dir() {
                rec(&child, out)?;
            } else {
                out.push(child);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    rec(path, &mut out)?;
    Ok(Value::List(Rc::new(RefCell::new(
        out.into_iter().map(Value::Str).collect(),
    ))))
}

fn stringify_into(v: &Value, out: &mut String) -> Result<(), String> {
    match v {
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(n) => out.push_str(&n.to_string()),
        Value::Float(f) => {
            if f.is_finite() {
                // 2026-12-19（DM3/DM4 缺口 P1）：整值浮点保留小数点（1.0 → "1.0"），
                // 避免重启 json.parse 回读为 Int 造成类型漂移
                let s = f.to_string();
                out.push_str(&s);
                if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                    out.push_str(".0");
                }
            } else {
                return Err("json.stringify 不支持非有限浮点（NaN/inf 不是合法 JSON）".into());
            }
        }
        Value::Str(s) => quote_into(s, out),
        Value::List(items) => {
            out.push('[');
            for (i, it) in items.borrow().iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                stringify_into(it, out)?;
            }
            out.push(']');
        }
        Value::Map(m) => {
            out.push('{');
            for (i, (k, val)) in m.borrow().iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let ks = k.display_key();
                quote_into(&ks, out);
                out.push(':');
                stringify_into(val, out)?;
            }
            out.push('}');
        }
        Value::EnumVariant(ev) if ev.enum_name == "Option" => {
            match (ev.variant.as_str(), ev.payload.len()) {
                ("None", 0) => out.push_str("null"),
                ("Some", 1) => stringify_into(&ev.payload[0], out)?,
                _ => return Err("json.stringify 不支持非法 Option 变体".into()),
            }
        }
        Value::EnumVariant(ev) if ev.enum_name == "JsonValue" => {
            // 2026-12-19（DM3/DM4 缺口 P1）：JsonValue 统一值模型展开为原生 JSON
            match ev.variant.as_str() {
                "Null" => out.push_str("null"),
                "Bool" | "Int" | "Float" | "Str" | "Array" | "Object" => {
                    let inner = ev.payload.first().ok_or_else(|| {
                        format!("json.stringify 遇到缺少载荷的 JsonValue.{}", ev.variant)
                    })?;
                    stringify_into(inner, out)?;
                }
                other => return Err(format!("json.stringify 未知 JsonValue 变体 {other}")),
            }
        }
        Value::EnumVariant(ev) => {
            // 2026-12-19（DM3/DM4 缺口 P1）：用户 enum 序列化为带标签对象
            // {"$enum":"Name","$variant":"Variant","payload":[...]}（无载荷省略 payload）
            out.push_str("{\"$enum\":");
            quote_into(&ev.enum_name, out);
            out.push_str(",\"$variant\":");
            quote_into(&ev.variant, out);
            if !ev.payload.is_empty() {
                out.push_str(",\"payload\":[");
                for (i, it) in ev.payload.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    stringify_into(it, out)?;
                }
                out.push(']');
            }
            out.push('}');
        }
        Value::Unit => return Err("json.stringify 不支持 Unit".into()),
        Value::Tuple(_) => return Err("json.stringify 不支持元组".into()),
        Value::Struct(inst) => {
            // 2026-12-19（DM3/DM4 缺口 P1）：struct → JSON 对象（字段名升序，确定性输出）
            let s = inst.borrow();
            out.push('{');
            for (i, (k, v)) in s.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                quote_into(k, out);
                out.push(':');
                stringify_into(v, out)?;
            }
            out.push('}');
        }
        _ => return Err("json.stringify 参数不是合法 JSON 值".into()),
    }
    Ok(())
}

fn quote_into(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// HTTP 边界专用递归转换（RFC-0012）：把任意值转为 json_stringify 可接受的 JSON 值。
/// struct / Map → 对象（字段名称序 BTreeMap）；List 递归；Option 保留（None → null）；
/// 用户 enum 与其它不可表达值 → Display 字符串，避免整棵回落。
/// pub 导出供 vm 复用（vm http server 未实现，暂 interp 专用）。
pub fn error_to_json(v: &Value) -> Value {
    match v {
        Value::Struct(inst) => {
            let mut m = std::collections::BTreeMap::new();
            for (k, val) in inst.borrow().iter() {
                m.insert(MapKey::Str(k.to_string()), error_to_json(val));
            }
            Value::Map(Rc::new(RefCell::new(m)))
        }
        Value::List(items) => Value::List(Rc::new(RefCell::new(
            items.borrow().iter().map(error_to_json).collect(),
        ))),
        Value::Map(m) => {
            let mut out = std::collections::BTreeMap::new();
            for (k, val) in m.borrow().iter() {
                out.insert(MapKey::Str(k.display_key()), error_to_json(val));
            }
            Value::Map(Rc::new(RefCell::new(out)))
        }
        Value::EnumVariant(ev) if ev.enum_name == "Option" => {
            match (ev.variant.as_str(), ev.payload.len()) {
                ("None", 0) => v.clone(),
                ("Some", 1) => error_to_json(&ev.payload[0]),
                // 畸形 Option（理论上不会出现）→ Display 字符串
                _ => Value::Str(display(v)),
            }
        }
        Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Str(_) => v.clone(),
        // 用户 enum / Duration / Tuple / Unit / Task / 闭包等 → Display 字符串
        _ => Value::Str(display(v)),
    }
}

/// 接收者值 → std.dyi 契约类名（None = 无契约内建：维持仅位置实参）
fn std_class_of(v: &Value) -> Option<&'static str> {
    match v {
        Value::Str(_) => Some("String"),
        Value::List(_) => Some("List"),
        Value::Map(_) => Some("Map"),
        Value::Task(_) => Some("Task"),
        Value::Channel(_) => Some("Channel"),
        Value::Semaphore(_) => Some("Semaphore"),
        Value::Permit => Some("Permit"),
        Value::Mutex(_) => Some("Mutex"),
        Value::MutexGuard(_) => Some("MutexGuard"),
        Value::HttpServer(_) => Some("Server"),
        Value::HttpResponse(_) => Some("Response"),
        Value::Headers(_) => Some("Headers"),
        Value::Float32Array(_) => Some("Float32Array"),
        Value::Bytes(_) => Some("Bytes"),
        _ => None,
    }
}

/// 内建方法命名实参 → 位置实参重绑定（按 std.dyi 契约形参名对位）。
/// 返回 None = 接收者/方法无契约（调用方维持「{name} 不支持命名实参」）；
/// Some(Ok(pos)) = 合并后的位置实参序列（按契约形参序，named 已消费）；
/// Some(Err(msg)) = 对位错误（未知名 / 重复提供 / 个数不符）。
/// VM 复用同一实现（dyad_interp::rebind_builtin_named），保证双后端语义一致。
pub fn rebind_builtin_named(
    recv: &Value,
    name: &str,
    pos: Vec<Value>,
    named: &[(String, Value)],
) -> Option<Result<Vec<Value>, String>> {
    let cls = std_class_of(recv)?;
    let f = dyad_syntax::dyi::DyiRegistry::stdlib().class_method(cls, name)?;
    let names: Vec<&str> = f.params[f.params.len() - f.arity()..]
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    let n = names.len();
    if pos.len() + named.len() != n {
        return Some(Err(format!(
            "{name} 实参个数不符：契约需 {n} 个（{}），得到 {} 位置 + {} 命名",
            names.join(", "),
            pos.len(),
            named.len()
        )));
    }
    let mut slots: Vec<Option<Value>> = (0..n).map(|_| None).collect();
    for (i, v) in pos.into_iter().enumerate() {
        slots[i] = Some(v);
    }
    for (k, v) in named {
        match names.iter().position(|p| *p == k) {
            None => {
                return Some(Err(format!(
                    "{name} 无命名实参 `{k}`（契约形参：{}）",
                    names.join(", ")
                )))
            }
            Some(idx) if slots[idx].is_some() => {
                return Some(Err(format!("{name} 参数 `{k}` 重复提供")))
            }
            Some(idx) => slots[idx] = Some(v.clone()),
        }
    }
    Some(Ok(slots.into_iter().map(|s| s.unwrap()).collect()))
}

/// csv.read：读 CSV 文件解析为行记录（首行表头 → List[Map[String,String]]）。
/// checker 契约 Result[.., String]：错误以 Err(Str(消息)) 呈现，沿 `?` 传播。
/// VM 复用同一实现（dyad_interp::csv_read_rows），保证双后端语义一致。
pub fn csv_read_rows(path: &str) -> Result<Value, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("CSV 文件读取失败 {path}：{e}"))?;
    let rows = parse_csv(&text)?;
    let mut it = rows.into_iter();
    let header = it.next().ok_or_else(|| "CSV 文件为空".to_string())?;
    let mut out = Vec::new();
    for (i, row) in it.enumerate() {
        if row.len() != header.len() {
            return Err(format!(
                "CSV 第 {} 行列数 {} 与表头 {} 不一致",
                i + 2,
                row.len(),
                header.len()
            ));
        }
        let mut m = std::collections::BTreeMap::new();
        for (k, v) in header.iter().zip(row) {
            m.insert(MapKey::Str(k.clone()), Value::Str(v));
        }
        out.push(Value::Map(std::rc::Rc::new(std::cell::RefCell::new(m))));
    }
    Ok(Value::List(std::rc::Rc::new(std::cell::RefCell::new(out))))
}

/// RFC 4180 简化解析：逗号分隔、引号包裹字段、双引号转义；容忍 CRLF、跳过空行
fn parse_csv(text: &str) -> Result<Vec<Vec<String>>, String> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut field_started = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if in_quotes => {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            }
            '"' => {
                in_quotes = true;
                field_started = true;
            }
            ',' if !in_quotes => {
                row.push(std::mem::take(&mut field));
                field_started = true;
            }
            '\n' if !in_quotes => {
                row.push(std::mem::take(&mut field));
                // 空行（无任何字段内容）跳过
                if field_started || row.iter().any(|f| !f.is_empty()) {
                    rows.push(std::mem::take(&mut row));
                } else {
                    row.clear();
                }
                field_started = false;
            }
            '\r' => {} // CRLF 容忍
            c => {
                field.push(c);
                field_started = true;
            }
        }
    }
    if in_quotes {
        return Err("CSV 引号未闭合".into());
    }
    if field_started || row.iter().any(|f| !f.is_empty()) || !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

/// 位置参数按序 + 命名参数按名绑定到参数表（跳过 self）
fn bind_params(
    params: &[Param],
    mut pos: Vec<Value>,
    named: Vec<(String, Value)>,
) -> Result<Vec<Value>, Flow> {
    let mut out = Vec::new();
    for p in params {
        if p.self_ {
            continue;
        }
        if let Some(i) = named.iter().position(|(n, _)| n == &p.name) {
            out.push(named[i].1.clone());
        } else if !pos.is_empty() {
            out.push(pos.remove(0));
        } else {
            return Err(Flow::Panic(format!("参数 {} 缺少实参", p.name)));
        }
    }
    if !pos.is_empty() {
        return Err(Flow::Panic("实参个数超出参数表".into()));
    }
    Ok(out)
}

pub fn require_args(
    name: &str,
    pos: &[Value],
    named: &[(String, Value)],
    n: usize,
) -> Result<(), Flow> {
    if pos.len() + named.len() != n {
        return Err(Flow::Panic(format!(
            "{name} 参数个数不符：期望 {n}，实际 {}",
            pos.len() + named.len()
        )));
    }
    Ok(())
}

/// 构造 enum 变体值：位置形态校验实参个数；命名形态按字段名重排（RFC-0007）。
/// 独立成函数以避免放大 `eval_call_path` 的栈帧（fib 等深递归场景）。
fn make_enum_variant(
    enum_name: &str,
    variant: &str,
    arity: usize,
    fields: &[String],
    pos: Vec<Value>,
    named: Vec<(String, Value)>,
) -> Result<Value, Flow> {
    if fields.is_empty() {
        require_args(variant, &pos, &named, arity)?;
        return Ok(Value::enum_variant(enum_name, variant, pos));
    }
    let payload =
        require_named_variant_args(&format!("{enum_name}.{variant}"), &pos, &named, fields)?;
    Ok(Value::enum_variant(enum_name, variant, payload))
}

/// RFC-0007：命名载荷变体构造，按字段声明序重排为位置载荷
fn require_named_variant_args(
    full: &str,
    pos: &[Value],
    named: &[(String, Value)],
    fields: &[String],
) -> Result<Vec<Value>, Flow> {
    if !pos.is_empty() {
        return Err(Flow::Panic(format!(
            "变体 {full} 使用命名字段，构造请写字段名"
        )));
    }
    let mut slots: Vec<Option<Value>> = vec![None; fields.len()];
    for (name, v) in named {
        match fields.iter().position(|f| f == name) {
            Some(i) => {
                if slots[i].is_some() {
                    return Err(Flow::Panic(format!("变体 {full} 字段 {name} 重复赋值")));
                }
                slots[i] = Some(v.clone());
            }
            None => {
                return Err(Flow::Panic(format!("变体 {full} 没有字段 {name}")));
            }
        }
    }
    let mut out = Vec::with_capacity(fields.len());
    for (i, f) in fields.iter().enumerate() {
        match slots[i].take() {
            Some(v) => out.push(v),
            None => return Err(Flow::Panic(format!("变体 {full} 缺少字段 {f}"))),
        }
    }
    Ok(out)
}

/// `*` 任意串、`?` 单字符 的文件名通配
pub fn wildcard_match(pat: &str, s: &str) -> bool {
    fn rec(p: &[char], s: &[char]) -> bool {
        if p.is_empty() {
            return s.is_empty();
        }
        match p[0] {
            '*' => {
                for i in 0..=s.len() {
                    if rec(&p[1..], &s[i..]) {
                        return true;
                    }
                }
                false
            }
            '?' => !s.is_empty() && rec(&p[1..], &s[1..]),
            c => !s.is_empty() && s[0] == c && rec(&p[1..], &s[1..]),
        }
    }
    let pc: Vec<char> = pat.chars().collect();
    let sc: Vec<char> = s.chars().collect();
    rec(&pc, &sc)
}

/// 值相等：标量严格同型 + 复合类型递归（C9 批 2026-12-09 扩展：List/Map/Tuple/Struct
/// 逐元素比较——此前恒 false，T-DM1-04 被迫逐元素手写辅助；EnumVariant 载荷本就递归）。
/// VM/native 慢路径与 assert_eq 复用同一实现（双后端同语义）。
/// 已知边界：RC 引用语义下自引用环会无限递归（周期收集器同级已知限制，RFC-0004）
pub fn value_eq(l: &Value, r: &Value) -> bool {
    match (l, r) {
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::Duration(a), Value::Duration(b)) => a == b,
        (Value::Range(a, b, ca), Value::Range(c, d, cb)) => (a, b, ca) == (c, d, cb),
        (Value::Unit, Value::Unit) => true,
        // C9 批：复合类型逐元素相等（List 顺序敏感；Map 键序敏感；Struct 同名同字段）
        (Value::List(a), Value::List(b)) => {
            let (a, b) = (a.borrow(), b.borrow());
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| value_eq(x, y))
        }
        (Value::Map(a), Value::Map(b)) => {
            let (a, b) = (a.borrow(), b.borrow());
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|((ka, va), (kb, vb))| ka == kb && value_eq(va, vb))
        }
        (Value::Tuple(a), Value::Tuple(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| value_eq(x, y))
        }
        (Value::Float32Array(a), Value::Float32Array(b)) => {
            let (a, b) = (a.borrow(), b.borrow());
            *a == *b
        }
        (Value::Bytes(a), Value::Bytes(b)) => *a.borrow() == *b.borrow(),
        (Value::Struct(a), Value::Struct(b)) => {
            let (a, b) = (a.borrow(), b.borrow());
            a.shape.name == b.shape.name
                && a.shape.fields == b.shape.fields
                && a.values.len() == b.values.len()
                && a.values
                    .iter()
                    .zip(b.values.iter())
                    .all(|(x, y)| value_eq(x, y))
        }
        (Value::EnumVariant(ea), Value::EnumVariant(eb)) => {
            ea.enum_name == eb.enum_name
                && ea.variant == eb.variant
                && ea.payload.len() == eb.payload.len()
                && ea
                    .payload
                    .iter()
                    .zip(eb.payload.iter())
                    .all(|(a, b)| value_eq(a, b))
        }
        _ => false,
    }
}

/// Int/Float 混合数值比较（must 约束区间判断用）
pub fn num_cmp(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Some(x.cmp(y)),
        (Value::Int(x), Value::Float(y)) => (*x as f64).partial_cmp(y),
        (Value::Float(x), Value::Int(y)) => x.partial_cmp(&(*y as f64)),
        (Value::Float(x), Value::Float(y)) => x.partial_cmp(y),
        _ => None,
    }
}

/// 全序比较（List.sort 用）：Int/Float 数值混合、Bool false<true、String 字典序；
/// 其余组合（含 NaN 参与）不可比 → None。VM 复用同一实现，保证双后端同序同文案
pub fn value_order(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Value::Bool(x), Value::Bool(y)) => Some(x.cmp(y)),
        (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
        _ => num_cmp(a, b),
    }
}

/// 顶层声明名（REPL Defined 回显用）
fn item_name(it: &Item) -> String {
    match it {
        Item::Use(u) => format!("use {}", u.path.join(".")),
        Item::Struct(s) => s.name.clone(),
        Item::Enum(e) => e.name.clone(),
        Item::Impl(imp) => match &imp.target {
            ImplTarget::Inherent { name, .. } => format!("impl {name}"),
            ImplTarget::From { from: _, for_name } => format!("impl From for {for_name}"),
        },
        Item::Fn(f) => format!("fn {}", f.name),
    }
}
