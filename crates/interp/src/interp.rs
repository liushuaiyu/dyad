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
//! - 方法调用仅支持位置实参；命名实参用于 struct 字面量与具名函数

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dyad_syntax::ast::*;
use dyad_syntax::Program;

use crate::value::{display, ClosureVal, Value};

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
}

type Eval = Result<Value, Flow>;

/// 未捕获错误的显示值：解包 Result Err / JoinError Failed 的载荷（E.Bad → "Bad"），
/// None / Elapsed / Cancelled 保持变体本身
fn unwrap_err(v: Value) -> Value {
    match v {
        Value::EnumVariant { enum_name, variant, payload } => {
            if (enum_name == "Result" && variant == "Err")
                || (enum_name == "JoinError" && variant == "Failed")
            {
                if payload.len() == 1 {
                    return payload.into_iter().next().unwrap();
                }
                return Value::EnumVariant { enum_name, variant, payload };
            }
            Value::EnumVariant { enum_name, variant, payload }
        }
        other => other,
    }
}

/// 函数调用帧：词法作用域栈 + defer 栈（LIFO）
struct Frame {
    scopes: Vec<HashMap<String, Value>>,
    defers: Vec<Expr>,
}

/// 运行结果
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
    /// struct 名 → 字段名集合（字面量构造校验）
    structs: HashMap<String, Vec<String>>,
    /// enum 名 → 变体 → 载荷个数（变体构造校验）
    enums: HashMap<String, Vec<(String, usize)>>,
    /// 函数调用帧栈；会话模式下帧 0 为持久全局帧
    frames: Vec<Frame>,
    /// log 输出记录（测试断言用；info 同时 println，warn/error 同时 eprintln）
    pub logs: Vec<String>,
}

impl Interp {
    pub fn new(prog: &Program) -> Self {
        let mut it = Interp {
            fns: HashMap::new(),
            methods: HashMap::new(),
            structs: HashMap::new(),
            enums: HashMap::new(),
            frames: Vec::new(),
            logs: Vec::new(),
        };
        it.add_program(prog);
        it
    }

    /// REPL 会话：空解释器 + 持久全局帧（帧 0）
    pub fn session() -> Self {
        Interp {
            fns: HashMap::new(),
            methods: HashMap::new(),
            structs: HashMap::new(),
            enums: HashMap::new(),
            frames: vec![Frame { scopes: vec![HashMap::new()], defers: Vec::new() }],
            logs: Vec::new(),
        }
    }

    /// 注册顶层声明（函数克隆持有，供 REPL 增量调用）
    pub fn add_program(&mut self, prog: &Program) {
        for item in &prog.items {
            match item {
                Item::Fn(f) => {
                    self.fns.insert(f.name.clone(), Rc::new(f.clone()));
                }
                Item::Struct(s) => {
                    self.structs
                        .insert(s.name.clone(), s.fields.iter().map(|f| f.name.clone()).collect());
                }
                Item::Enum(e) => {
                    self.enums.insert(
                        e.name.clone(),
                        e.variants.iter().map(|v| (v.name.clone(), v.payload.len())).collect(),
                    );
                }
                Item::Impl(imp) => {
                    if let ImplTarget::Inherent { name, .. } = &imp.target {
                        let table = self.methods.entry(name.clone()).or_default();
                        for f in &imp.fns {
                            table.insert(f.name.clone(), Rc::new(f.clone()));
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
            Err(Flow::Err(v)) => Ok(RunOutcome::Uncaught(unwrap_err(v))),
            Err(Flow::Panic(msg)) => Err(msg),
        }
    }

    // ── REPL 会话求值 ────────────────────────────────────────

    /// 求值一段 REPL 输入：
    /// - 整体可作为程序解析（fn/struct/enum/impl/use…）→ 注册声明，返回 Defined
    /// - 否则包成函数体 → 在会话全局帧上求值，语句绑定归入全局层，返回 Value
    ///
    /// v0 限制：逐行不做类型检查；会话帧栈无清理（长会话内存只增不减）
    pub fn eval_snippet(&mut self, src: &str) -> Result<SnippetOut, String> {
        // 1) 声明输入：fn / struct / enum / impl / use
        match dyad_syntax::parse(src) {
            Ok(prog) if !prog.items.is_empty() => {
                let names: Vec<String> =
                    prog.items.iter().map(item_name).collect();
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
        let prog = dyad_syntax::parse(&wrapped)
            .map_err(|e| e.to_diagnostic().render())?;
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
        self.frames.last_mut().unwrap().scopes.last_mut().unwrap().extend(layer);

        match flow {
            None => Ok(SnippetOut::Value(out)),
            // 顶层 return / `?`：按普通结果呈现
            Some(Flow::Return(v)) | Some(Flow::Err(v)) => Ok(SnippetOut::Value(v)),
            Some(Flow::Exit(code)) => Ok(SnippetOut::Exit(code)),
            Some(Flow::Panic(msg)) => Err(msg),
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
        let top = self.frames.last_mut().ok_or_else(|| Flow::Panic("无活动帧".into()))?;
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

    fn eval_block(&mut self, b: &Block) -> Eval {
        self.frames.last_mut().unwrap().scopes.push(HashMap::new());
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
        self.frames.last_mut().unwrap().scopes.pop();
        Ok(out)
    }

    fn eval_stmt(&mut self, s: &Stmt) -> Result<(), Flow> {
        match s {
            Stmt::Let { pat, value, .. } => {
                let v = self.eval_expr(value)?;
                let b = self.match_pattern(pat, &v)?.ok_or_else(|| {
                    Flow::Panic(format!("let 模式不匹配 {}", display(&v)))
                })?;
                self.bind_names(b);
                Ok(())
            }
            Stmt::Guard { pat, expr, else_body, .. } => {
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
            Stmt::If { cond, then, else_, .. } => {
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
            Stmt::For { pat, iter, body, .. } => {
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
                    let b = self.match_pattern(pat, &item)?.ok_or_else(|| {
                        Flow::Panic(format!("for 模式不匹配 {}", display(&item)))
                    })?;
                    // 迭代变量独立层：每次迭代绑定后随块结束弹栈
                    self.frames.last_mut().unwrap().scopes.push(b.into_iter().collect());
                    let r = self.eval_block(body);
                    self.frames.last_mut().unwrap().scopes.pop();
                    r?;
                }
                Ok(())
            }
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
            Stmt::Assign { target, op, value, .. } => {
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
            Expr::Path(segs) if segs.len() == 1 => self.assign_name(&segs[0], v),
            Expr::Field { recv, name, .. } => {
                let r = self.eval_expr(recv)?;
                match r {
                    Value::Struct(_, fields) => {
                        fields.borrow_mut().insert(name.clone(), v);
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
                    (Value::Map(m), Value::Str(k)) => {
                        m.borrow_mut().insert(k.clone(), v);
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

    // ── 表达式求值 ──────────────────────────────────────────

    fn eval_expr(&mut self, e: &Expr) -> Eval {
        match e {
            Expr::Int(s) => Ok(Value::Int(s.parse().unwrap_or(0))),
            Expr::Float(s) => Ok(Value::Float(s.parse().unwrap_or(0.0))),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::NoneLit => Ok(Value::option_none()),
            Expr::Duration(s) => {
                let (n, unit): (i64, i64) = if let Some(x) = s.strip_suffix("ms") {
                    (x.parse().unwrap_or(0), 1_000)
                } else if let Some(x) = s.strip_suffix("us") {
                    (x.parse().unwrap_or(0), 1)
                } else if let Some(x) = s.strip_suffix('s') {
                    (x.parse().unwrap_or(0), 1_000_000)
                } else if let Some(x) = s.strip_suffix('m') {
                    (x.parse().unwrap_or(0), 60_000_000)
                } else if let Some(x) = s.strip_suffix('h') {
                    (x.parse().unwrap_or(0), 3_600_000_000)
                } else {
                    (0, 1)
                };
                Ok(Value::Duration(n * unit))
            }
            Expr::Str(parts) => {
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
            Expr::List(items) => {
                let mut vs = Vec::new();
                for i in items {
                    vs.push(self.eval_expr(i)?);
                }
                Ok(Value::List(Rc::new(RefCell::new(vs))))
            }
            Expr::Tuple(items) => {
                let mut vs = Vec::new();
                for i in items {
                    vs.push(self.eval_expr(i)?);
                }
                Ok(Value::Tuple(vs))
            }
            Expr::Path(segs) => self.eval_path(segs),
            Expr::Field { recv, name, .. } => {
                let r = self.eval_expr(recv)?;
                match &r {
                    Value::Struct(_, fields) => fields
                        .borrow()
                        .get(name)
                        .cloned()
                        .ok_or_else(|| Flow::Panic(format!("无字段 {name}"))),
                    _ => Err(Flow::Panic(format!(
                        "不能访问非 struct 值的字段：{}.{}",
                        display(&r),
                        name
                    ))),
                }
            }
            Expr::Method { recv, name, args, .. } => {
                let r = self.eval_expr(recv)?;
                let mut vs = Vec::new();
                for a in args {
                    vs.push(self.eval_expr(&a.value)?);
                }
                self.call_method(r, name, vs)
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
                    (Value::Map(m), Value::Str(k)) => m
                        .borrow()
                        .get(k)
                        .cloned()
                        .ok_or_else(|| Flow::Panic(format!("Map 无键 {k}"))),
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
                    Err(Flow::Err(v.clone()))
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
            Expr::Binary { op, lhs, rhs, .. } => self.eval_binary(*op, lhs, rhs),
            Expr::Range { from, to, inclusive, .. } => {
                let f = self.eval_expr(from)?;
                let Value::Int(f) = f else {
                    return Err(Flow::Panic("range 起点应为 Int".into()));
                };
                let t = match to {
                    Some(t) => match self.eval_expr(t)? {
                        Value::Int(n) => n,
                        _ => return Err(Flow::Panic("range 终点应为 Int".into())),
                    },
                    None => {
                        return Err(Flow::Panic("开区间 range 暂不支持运行时迭代".into()))
                    }
                };
                Ok(Value::Range(f, t, *inclusive))
            }
            Expr::Match { scrutinee, arms, .. } => {
                let v = self.eval_expr(scrutinee)?;
                for arm in arms {
                    if let Some(b) = self.match_pattern(&arm.pat, &v)? {
                        self.frames.last_mut().unwrap().scopes.push(b.into_iter().collect());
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
            Expr::Spawn { inner, .. } => {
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
                .ok_or_else(|| Flow::Panic(format!("未知名称：{}", segs[0])));
        }
        // 两段：Enum.Variant（空载荷变体裸引用，如 E.Bad）
        if segs.len() == 2 {
            if let Some(variants) = self.enums.get(&segs[0]) {
                if variants.iter().any(|(v, n)| v == &segs[1] && *n == 0) {
                    return Ok(Value::EnumVariant {
                        enum_name: segs[0].clone(),
                        variant: segs[1].clone(),
                        payload: Vec::new(),
                    });
                }
            }
        }
        // 多段路径：变量前缀的字段链（state.repo / summary.ok）
        if let Some(mut v) = self.lookup(&segs[0]) {
            for name in &segs[1..] {
                v = match v {
                    Value::Struct(_, fields) => fields
                        .borrow()
                        .get(name)
                        .cloned()
                        .ok_or_else(|| Flow::Panic(format!("无字段 {name}")))?,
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

    fn eval_binary(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr) -> Eval {
        // and/or 短路；or 兼容 Option 兜底（None → 右侧）
        match op {
            BinOp::And => {
                let l = self.eval_expr(lhs)?;
                match &l {
                    Value::Bool(false) => Ok(Value::Bool(false)),
                    Value::Bool(true) => self.eval_expr(rhs),
                    _ => Err(Flow::Panic(format!("and 左侧应为 Bool，得到 {}", display(&l)))),
                }
            }
            BinOp::Or => {
                let l = self.eval_expr(lhs)?;
                match &l {
                    Value::Bool(false) => self.eval_expr(rhs),
                    Value::Bool(true) => Ok(Value::Bool(true)),
                    Value::EnumVariant { enum_name, variant, .. } if enum_name == "Option" => {
                        if variant == "Some" {
                            Ok(l.ok_payload().unwrap().clone())
                        } else {
                            self.eval_expr(rhs)
                        }
                    }
                    _ => Err(Flow::Panic(format!(
                        "or 左侧应为 Bool 或 Option，得到 {}",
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
        use BinOp::*;
        let numeric = |v: &Value| -> Option<(f64, bool)> {
            match v {
                Value::Int(n) => Some((*n as f64, true)),
                Value::Float(f) => Some((*f, false)),
                _ => None,
            }
        };
        match op {
            Add => match (l, r) {
                (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a + b)),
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
            Sub | Mul | Div | Lt | Le | Gt | Ge => {
                if let (Some((a, ai)), Some((b, bi))) = (numeric(l), numeric(r)) {
                    match op {
                        Sub if ai && bi => return Ok(Value::Int(a as i64 - b as i64)),
                        Mul if ai && bi => return Ok(Value::Int(a as i64 * b as i64)),
                        Div if ai && bi => return Ok(Value::Int(a as i64 / b as i64)),
                        Lt => return Ok(Value::Bool(a < b)),
                        Le => return Ok(Value::Bool(a <= b)),
                        Gt => return Ok(Value::Bool(a > b)),
                        Ge => return Ok(Value::Bool(a >= b)),
                        Sub | Mul | Div => return Ok(Value::Float(a - b)),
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

    // ── 调用：函数 / 结构体字面量 / 变体构造 / 内建 ─────────

    fn eval_call(&mut self, callee: &Expr, pos: Vec<Value>, named: Vec<(String, Value)>) -> Eval {
        match callee {
            Expr::Path(segs) => self.eval_call_path(segs, pos, named),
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
                return Ok(Value::Struct(name.clone(), Rc::new(RefCell::new(fields))));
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
                ("fs", "glob") => {
                    require_args("fs.glob", &pos, &named, 1)?;
                    let Value::Str(pat) = &pos[0] else {
                        return Err(Flow::Panic("fs.glob 参数应为 String".into()));
                    };
                    return self.fs_glob(pat);
                }
                _ => {}
            }
            if let Some(variants) = self.enums.get(&segs[0]).cloned() {
                if let Some((_, arity)) = variants.iter().find(|(v, _)| v == &segs[1]) {
                    require_args(&segs[1], &pos, &named, *arity)?;
                    return Ok(Value::EnumVariant {
                        enum_name: segs[0].clone(),
                        variant: segs[1].clone(),
                        payload: pos,
                    });
                }
            }
        }
        // 方法分派兜底：`xs.len()` / `b.items.push(...)` 解析为 Call{Path}
        // （点链并入 Path），前缀=接收者（可为字段链）、末段=方法名
        let (last, prefix) = segs.split_last().unwrap();
        if let Ok(recv) = self.eval_path(prefix) {
            return self.call_method(recv, last, pos);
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
                let mut frame = Frame { scopes: c.env.clone(), defers: Vec::new() };
                frame.scopes.push(params);
                self.frames.push(frame);
                let r = self.eval_block(&c.body);
                self.frames.pop();
                r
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
        let params: HashMap<String, Value> = f
            .params
            .iter()
            .cloned()
            .zip(args)
            .map(|(p, v)| (p.name, v))
            .collect();
        let frame = Frame { scopes: vec![params], defers: Vec::new() };
        self.frames.push(frame);
        let r = self.eval_block(&f.body);
        // defer：LIFO 执行（return/Err/Exit 均触发）；defer 内控制流忽略
        while let Some(d) = self.frames.last_mut().unwrap().defers.pop() {
            let _ = self.eval_expr(&d);
        }
        self.frames.pop();
        // 函数边界：return / `?` 提前返回均成为函数返回值（不再向外传播）
        match r {
            Err(Flow::Return(v)) | Err(Flow::Err(v)) => Ok(v),
            other => other,
        }
    }

    // ── 方法分派 ────────────────────────────────────────────

    fn call_method(&mut self, recv: Value, name: &str, args: Vec<Value>) -> Eval {
        // 1) 内建方法
        match (&recv, name) {
            (Value::Str(_), "len") => {
                if !args.is_empty() {
                    return Err(Flow::Panic("len 不需要参数".into()));
                }
                if let Value::Str(s) = &recv {
                    return Ok(Value::Int(s.chars().count() as i64));
                }
            }
            (Value::List(_), "len") => {
                if let Value::List(l) = &recv {
                    return Ok(Value::Int(l.borrow().len() as i64));
                }
            }
            (Value::List(_), "push") => {
                if args.len() != 1 {
                    return Err(Flow::Panic("push 需要 1 个参数".into()));
                }
                if let Value::List(l) = &recv {
                    l.borrow_mut().push(args[0].clone());
                    return Ok(Value::Unit);
                }
            }
            (Value::List(_), "map") => {
                if args.len() != 1 {
                    return Err(Flow::Panic("map 需要 1 个参数".into()));
                }
                if let Value::List(l) = &recv {
                    let f = args[0].clone();
                    let items = l.borrow().clone();
                    let mut out = Vec::new();
                    for item in items {
                        out.push(self.call_value(f.clone(), vec![item], Vec::new())?);
                    }
                    return Ok(Value::List(Rc::new(RefCell::new(out))));
                }
            }
            (Value::List(_), "chunks") => {
                let n = match args.first() {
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
            (Value::Task(_), "join") | (Value::Task(_), "join_timeout") => {
                // 顺序语义：任务体结果直接呈现；Result 原样返回，否则包为 Ok
                let v = match &recv {
                    Value::Task(v) => (**v).clone(),
                    _ => unreachable!(),
                };
                if matches!(&v, Value::EnumVariant { enum_name, .. } if enum_name == "Result") {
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
            _ => {}
        }
        // 2) impl 方法（struct / enum）
        let type_name = match &recv {
            Value::Struct(n, _) => n.clone(),
            Value::EnumVariant { enum_name, .. } => enum_name.clone(),
            _ => String::new(),
        };
        if let Some(def) = self.methods.get(&type_name).and_then(|m| m.get(name)).cloned() {
            let mut vals = vec![recv];
            vals.extend(args);
            return self.call_fn_def(&def, vals);
        }
        Err(Flow::Panic(format!("{} 无方法 {name}", display(&recv))))
    }

    // ── 模式匹配 ────────────────────────────────────────────

    /// 返回绑定量；None = 不匹配
    fn match_pattern(
        &self,
        p: &Pattern,
        v: &Value,
    ) -> Result<Option<Vec<(String, Value)>>, Flow> {
        match p {
            Pattern::Wildcard => Ok(Some(vec![])),
            Pattern::Binding(name) => {
                // 裸 Ident 若与 scrutinee 枚举的无载荷变体同名 → 变体匹配（不绑定）
                if let Value::EnumVariant { variant, payload, .. } = v {
                    if payload.is_empty() && variant == name {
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
            Pattern::Variant { path, payloads } => match v {
                Value::EnumVariant { variant, payload, .. }
                    if variant == &path[path.len() - 1] =>
                {
                    match payloads {
                        None => {
                            if payload.is_empty() {
                                Ok(Some(vec![]))
                            } else {
                                Ok(None)
                            }
                        }
                        Some(ps) => {
                            if ps.len() != payload.len() {
                                return Ok(None);
                            }
                            let mut out = vec![];
                            for (pp, vv) in ps.iter().zip(payload) {
                                match self.match_pattern(pp, vv)? {
                                    Some(b) => out.extend(b),
                                    None => return Ok(None),
                                }
                            }
                            Ok(Some(out))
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
                out.push(Value::Str(if dir == "." { name } else { format!("{dir}/{name}") }));
            }
        }
        out.sort_by_key(|v| display(v));
        Ok(Value::List(Rc::new(RefCell::new(out))))
    }
}

// ── 自由函数 ────────────────────────────────────────────────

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

fn require_args(name: &str, pos: &[Value], named: &[(String, Value)], n: usize) -> Result<(), Flow> {
    if pos.len() + named.len() != n {
        return Err(Flow::Panic(format!(
            "{name} 参数个数不符：期望 {n}，实际 {}",
            pos.len() + named.len()
        )));
    }
    Ok(())
}

/// `*` 任意串、`?` 单字符 的文件名通配
fn wildcard_match(pat: &str, s: &str) -> bool {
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

/// 结构相等（用于 ==/!=）
fn value_eq(l: &Value, r: &Value) -> bool {
    match (l, r) {
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::Unit, Value::Unit) => true,
        (
            Value::EnumVariant { enum_name: ea, variant: va, payload: pa },
            Value::EnumVariant { enum_name: eb, variant: vb, payload: pb },
        ) => {
            ea == eb
                && va == vb
                && pa.len() == pb.len()
                && pa.iter().zip(pb).all(|(a, b)| value_eq(a, b))
        }
        _ => false,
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
