//! HM 风格类型推断原型（算法 W 的约束单化变体）
//!
//! 覆盖待办清单"类型系统"第一项的场景：
//! - `let` 推断（含注解检查、元组解构）
//! - 闭包参数推断（由函数体 + 泛型方法签名双路径）
//! - 泛型调用（List/Map/Result/Option/Task/JoinError 内建方案实例化）
//! - spawn/join 通道类型（`spawn e → Task[T, E]`，`join → Result[T, JoinError[E]]`）
//! - `?` 传播与 From 转换解析（impl From[E] for X）
//! - 闭包捕获规则（D0107：仅可捕获不可变绑定）与 join 一次性检查（D0108）
//!
//! 原型限制（刻意从宽，均记录在 `notes`）：
//! - 未知名称 / 外部方法不报 D0102，一律按"未知类型"参与推断（FFI、.dyi 未就绪）
//! - AST 尚无 span，诊断位置暂为 0:0，消息带 `[函数名]` 上下文
//! - join 一次性检查（D0108）仅跟踪简单变量接收者；spawn 后未 join 的提示待 CFG 就绪

use std::collections::HashMap;
use std::rc::Rc;

use dyad_diagnostics::Diagnostic;
use dyad_syntax::ast::*;
use dyad_syntax::Program;

use crate::types::*;

/// 内建枚举变体的无前缀构造器：名称 → (载荷个数, 结果枚举名)。
/// Ok/Err 已注册为具名内建函数，不在此列。
fn builtin_ctor(name: &str) -> Option<(usize, &'static str)> {
    match name {
        "Some" | "None" => Some((usize::from(name == "Some"), "Option")),
        "Failed" => Some((1, "JoinError")),
        "Elapsed" | "Cancelled" => Some((0, "JoinError")),
        _ => None,
    }
}

/// 带位置的 Expr 变体 → span；未接入 span 的变体（字面量/路径等）返回 ZERO_SPAN
fn expr_span(e: &Expr) -> Span {
    match e {
        Expr::Field { span, .. }
        | Expr::Method { span, .. }
        | Expr::Call { span, .. }
        | Expr::Index { span, .. }
        | Expr::Question { span, .. }
        | Expr::UnaryNeg { span, .. }
        | Expr::Binary { span, .. }
        | Expr::Range { span, .. }
        | Expr::Match { span, .. }
        | Expr::Closure { span, .. }
        | Expr::Spawn { span, .. }
        | Expr::Return { span, .. } => *span,
        _ => ZERO_SPAN,
    }
}

/// 语句 span（check_stmt 采集点）
fn stmt_span(s: &Stmt) -> Span {
    match s {
        Stmt::Let { span, .. }
        | Stmt::Guard { span, .. }
        | Stmt::If { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Assign { span, .. } => *span,
        Stmt::Return(_, sp) | Stmt::Defer(_, sp) | Stmt::Expr(_, sp) => *sp,
    }
}

pub struct Checker {
    pub sub: Subst,
    var_counter: u32,
    /// 词法作用域栈（变量 → 类型）
    scopes: Vec<HashMap<String, TyRef>>,
    /// 与 scopes 平行的可变性标记栈（let mut 绑定 → true），供 D0107 捕获检查
    mut_scopes: Vec<HashMap<String, bool>>,
    /// D0107：闭包体推断时记录闭包进入前的 scope 层数，
    /// 引用更早（外层）且为 mut 的绑定即捕获违规
    capture_base: Option<usize>,
    /// D0107 去重：同一闭包内同一被捕获变量只报一次
    captured_reported: std::collections::HashSet<String>,
    /// D0108："{函数}.{变量}" → join/join_timeout 调用次数
    join_counts: HashMap<String, usize>,
    /// 具名函数与内建函数方案
    fns: HashMap<String, Scheme>,
    /// struct 字段表
    structs: HashMap<String, Vec<(String, TyRef)>>,
    /// 用户声明的 enum 变体表（内建 Result/Option/JoinError 在模式匹配中特判）
    enums: HashMap<String, Vec<(String, Vec<TyRef>)>>,
    /// 类型名 → 方法名 → 签名
    methods: HashMap<String, HashMap<String, MethodSig>>,
    /// 方法名 → 签名候选（接收者未定时按方法名搜索，保持注册顺序）
    method_index: HashMap<String, Vec<Scheme>>,
    cur_ret: Option<TyRef>,
    cur_fn: String,
    /// 当前诊断位置：语句级 span，infer_expr 内被更内层的带 span 表达式覆盖
    cur_span: Span,
    pub diags: Vec<Diagnostic>,
    /// 绑定日志："{函数}.{变量}" → 类型（测试与调试用，check 结束时统一解析）
    pub bindings: HashMap<String, TyRef>,
    /// 宽容降级的记录（非诊断）
    pub notes: Vec<String>,
    /// D0106 去重：原型无 span，声明收集与函数体检查会对同一类型 conv 两次，
    /// 按内层类型显示串去重避免重复报告
    stack_option_seen: std::collections::HashSet<String>,
}

impl Checker {
    pub fn new() -> Self {
        let mut c = Checker {
            sub: Subst::default(),
            var_counter: 0,
            scopes: Vec::new(),
            mut_scopes: Vec::new(),
            capture_base: None,
            captured_reported: std::collections::HashSet::new(),
            join_counts: HashMap::new(),
            fns: HashMap::new(),
            structs: HashMap::new(),
            enums: HashMap::new(),
            methods: HashMap::new(),
            method_index: HashMap::new(),
            cur_ret: None,
            cur_fn: String::new(),
            cur_span: ZERO_SPAN,
            diags: Vec::new(),
            bindings: HashMap::new(),
            notes: Vec::new(),
            stack_option_seen: std::collections::HashSet::new(),
        };
        c.add_builtins();
        c
    }

    // ── 基础工具 ────────────────────────────────────────────

    fn new_var_id(&mut self) -> u32 {
        self.var_counter += 1;
        self.var_counter - 1
    }

    fn fresh_var(&mut self) -> TyRef {
        Rc::new(Ty::Var(self.new_var_id()))
    }

    fn resolve(&self, t: &TyRef) -> TyRef {
        self.sub.resolve(t)
    }

    fn report(&mut self, code: &'static str, msg: impl Into<String>) {
        // span 来源：语句级 cur_span（check_stmt/infer_expr 维护）；
        // AST 未接入 span 的场景保持 0:0
        self.diags.push(dyad_diagnostics::diagnostic(
            code,
            self.cur_span.line,
            self.cur_span.col,
            format!("[{}] {}", self.cur_fn, msg.into()),
        ));
    }

    fn mismatch(&mut self, what: &str, expected: &TyRef, actual: &TyRef) {
        self.report(
            "D0101",
            format!(
                "{}：期望 {}，实际 {}",
                what,
                ty_display(&self.resolve(expected)),
                ty_display(actual)
            ),
        );
    }

    /// 定义带 n 个泛型参数的内建函数方案
    fn def_fn(
        &mut self,
        name: &str,
        n_gens: usize,
        f: impl FnOnce(&mut Checker, &[TyRef]) -> TyRef,
    ) {
        let gens: Vec<u32> = (0..n_gens).map(|_| self.new_var_id()).collect();
        let vars: Vec<TyRef> = gens.iter().map(|g| Rc::new(Ty::Var(*g))).collect();
        let ty = f(self, &vars);
        self.fns.insert(name.into(), Scheme { gens, ty });
    }

    fn def_method(
        &mut self,
        recv: &str,
        name: &str,
        n_gens: usize,
        has_self: bool,
        f: impl FnOnce(&mut Checker, &[TyRef]) -> TyRef,
    ) {
        let gens: Vec<u32> = (0..n_gens).map(|_| self.new_var_id()).collect();
        let vars: Vec<TyRef> = gens.iter().map(|g| Rc::new(Ty::Var(*g))).collect();
        let ty = f(self, &vars);
        let sch = Scheme { gens, ty };
        self.methods
            .entry(recv.into())
            .or_default()
            .insert(name.into(), MethodSig { scheme: sch.clone(), has_self });
        self.method_index
            .entry(name.into())
            .or_default()
            .push(sch);
    }

    /// 内建标准预导入（规格 §1.3）：覆盖三示例用到的部分
    fn add_builtins(&mut self) {
        // Ok / Err 构造器
        self.def_fn("Ok", 2, |_c, v| {
            fn_ty(vec![v[0].clone()], named("Result", vec![v[0].clone(), v[1].clone()]))
        });
        self.def_fn("Err", 2, |_c, v| {
            fn_ty(vec![v[1].clone()], named("Result", vec![v[0].clone(), v[1].clone()]))
        });
        // zip(List[A], List[B]) -> List[(A, B)]
        self.def_fn("zip", 2, |_c, v| {
            fn_ty(
                vec![named("List", vec![v[0].clone()]), named("List", vec![v[1].clone()])],
                named("List", vec![tuple_ty(vec![v[0].clone(), v[1].clone()])]),
            )
        });
        self.def_fn("exit", 0, |_c, _v| fn_ty(vec![tint()], tnever()));
        for m in ["log.info", "log.warn", "log.error"] {
            self.def_fn(m, 0, |_c, _v| fn_ty(vec![tstring()], tunit()));
        }
        self.def_fn("env.required", 0, |_c, _v| fn_ty(vec![tstring()], tstring()));
        self.def_fn("env.get", 0, |_c, _v| fn_ty(vec![tstring()], named("Option", vec![tstring()])));
        self.def_fn("fs.glob", 0, |_c, _v| fn_ty(vec![tstring()], named("List", vec![tstring()])));
        self.def_fn("csv.read", 1, |_c, v| {
            fn_ty(
                vec![tstring()],
                named("Result", vec![named("List", vec![named("Map", vec![tstring(), tstring()])]), v[0].clone()]),
            )
        });
        self.def_fn("Semaphore", 0, |_c, _v| fn_ty(vec![tint()], named("Semaphore", vec![])));

        // 方法表
        self.def_method("String", "len", 0, true, |_c, _v| fn_ty(vec![tstring()], tint()));
        self.def_method("List", "len", 1, true, |_c, v| fn_ty(vec![named("List", vec![v[0].clone()])], tint()));
        self.def_method("List", "push", 1, true, |_c, v| {
            fn_ty(vec![named("List", vec![v[0].clone()]), v[0].clone()], tunit())
        });
        self.def_method("List", "map", 2, true, |_c, v| {
            fn_ty(
                vec![
                    named("List", vec![v[0].clone()]),
                    fn_ty(vec![v[0].clone()], v[1].clone()),
                ],
                named("List", vec![v[1].clone()]),
            )
        });
        self.def_method("List", "chunks", 1, true, |_c, v| {
            fn_ty(
                vec![named("List", vec![v[0].clone()]), tint()],
                named("List", vec![named("List", vec![v[0].clone()])]),
            )
        });
        self.def_method("Task", "join", 2, true, |_c, v| {
            fn_ty(
                vec![named("Task", vec![v[0].clone(), v[1].clone()])],
                named("Result", vec![v[0].clone(), named("JoinError", vec![v[1].clone()])]),
            )
        });
        self.def_method("Task", "join_timeout", 2, true, |_c, v| {
            fn_ty(
                vec![named("Task", vec![v[0].clone(), v[1].clone()]), tduration()],
                named("Result", vec![v[0].clone(), named("JoinError", vec![v[1].clone()])]),
            )
        });
        self.def_method("Semaphore", "acquire", 0, true, |_c, _v| {
            fn_ty(vec![named("Semaphore", vec![])], named("Permit", vec![]))
        });
        self.def_method("Permit", "release", 0, true, |_c, _v| {
            fn_ty(vec![named("Permit", vec![])], tunit())
        });
    }

    /// 方案实例化：gens 替换为全新变量
    fn instantiate(&mut self, sch: &Scheme) -> TyRef {
        if sch.gens.is_empty() {
            return sch.ty.clone();
        }
        let map: HashMap<u32, TyRef> =
            sch.gens.iter().map(|g| (*g, self.fresh_var())).collect();
        self.rebuild(&sch.ty, &map)
    }

    fn rebuild(&self, t: &TyRef, map: &HashMap<u32, TyRef>) -> TyRef {
        match &**t {
            Ty::Var(id) => map.get(id).cloned().unwrap_or_else(|| t.clone()),
            Ty::Named { name, args } => named(
                name,
                args.iter().map(|a| self.rebuild(a, map)).collect(),
            ),
            Ty::Tuple(ts) => tuple_ty(ts.iter().map(|a| self.rebuild(a, map)).collect()),
            Ty::Fn { params, ret } => fn_ty(
                params.iter().map(|a| self.rebuild(a, map)).collect(),
                self.rebuild(ret, map),
            ),
            _ => t.clone(),
        }
    }

    /// AST 类型表达式 → Ty
    fn conv_type(&mut self, t: &Type) -> TyRef {
        match t {
            Type::Path { path, args } => {
                let args: Vec<TyRef> = args.iter().map(|a| self.conv_type(a)).collect();
                if path.len() == 1 && args.is_empty() {
                    match path[0].as_str() {
                        "Int" => return tint(),
                        "Float" => return tfloat(),
                        "Bool" => return tbool(),
                        "String" => return tstring(),
                        "Duration" => return tduration(),
                        "Py" => return tpy(),
                        _ => {}
                    }
                }
                // Option[X] 与 X? 等价，同样做叠用检查
                if path.len() == 1 && path[0].as_str() == "Option" && args.len() == 1 {
                    return self.conv_option(args.into_iter().next().unwrap());
                }
                named(&path.join("."), args)
            }
            Type::Option(inner) => {
                let it = self.conv_type(inner);
                self.conv_option(it)
            }
            Type::Tuple(ts) => tuple_ty(ts.iter().map(|t| self.conv_type(t)).collect()),
            Type::Fn { params, ret } => fn_ty(
                params.iter().map(|t| self.conv_type(t)).collect(),
                ret.as_ref().map_or_else(tunit, |r| self.conv_type(r)),
            ),
        }
    }

    /// 构造 Option[T]，禁止 T? 叠用（D0106）：Option[Option[T]] 无法表达
    fn conv_option(&mut self, inner: TyRef) -> TyRef {
        let resolved = self.resolve(&inner);
        if matches!(&*resolved, Ty::Named { name, .. } if name == "Option") {
            let key = ty_display(&resolved);
            if self.stack_option_seen.insert(key) {
                self.report(
                    "D0106",
                    "T? 不可叠用：Option[Option[T]] 无法表达，需要区分三层状态请定义 enum",
                );
            }
        }
        named("Option", vec![inner])
    }

    // ── 声明收集与函数检查 ──────────────────────────────────

    pub fn check_program(&mut self, prog: &Program) {
        // 第一遍：收集声明（函数互调、impl 方法表、struct/enum）
        for item in &prog.items {
            match item {
                Item::Struct(s) => {
                    let fields = s
                        .fields
                        .iter()
                        .map(|f| (f.name.clone(), self.conv_type(&f.ty)))
                        .collect();
                    self.structs.insert(s.name.clone(), fields);
                }
                Item::Enum(e) => {
                    let variants = e
                        .variants
                        .iter()
                        .map(|v| {
                            (
                                v.name.clone(),
                                v.payload.iter().map(|t| self.conv_type(t)).collect(),
                            )
                        })
                        .collect();
                    self.enums.insert(e.name.clone(), variants);
                }
                Item::Fn(f) => {
                    self.cur_span = f.span;
                    let sch = self.fn_scheme(f, None);
                    self.fns.insert(f.name.clone(), sch);
                }
                Item::Impl(im) => self.collect_impl(im),
                Item::Use(_) => {}
            }
        }
        // 第二遍：逐函数检查函数体
        for item in &prog.items {
            match item {
                Item::Fn(f) => self.check_fn(f, None),
                Item::Impl(im) => {
                    let self_ty = match &im.target {
                        ImplTarget::Inherent { name, .. } => Some(named(name, vec![])),
                        ImplTarget::From { .. } => None,
                    };
                    for f in &im.fns {
                        self.check_fn(f, self_ty.clone());
                    }
                }
                _ => {}
            }
        }
    }

    fn fn_scheme(&mut self, f: &FnDef, self_ty: Option<&TyRef>) -> Scheme {
        let params = f
            .params
            .iter()
            .map(|p| {
                if p.self_ {
                    self_ty.cloned().unwrap_or_else(|| self.fresh_var())
                } else {
                    self.conv_type(&p.ty)
                }
            })
            .collect();
        let ret = f.ret.as_ref().map_or_else(tunit, |t| self.conv_type(t));
        Scheme { gens: vec![], ty: fn_ty(params, ret) }
    }

    fn collect_impl(&mut self, im: &ImplDef) {
        let target = match &im.target {
            ImplTarget::Inherent { name, .. } => name.clone(),
            ImplTarget::From { for_name, .. } => for_name.clone(),
        };
        for f in &im.fns {
            let has_self = f.params.first().map_or(false, |p| p.self_);
            let sch = self.fn_scheme(f, Some(&named(&target, vec![])));
            self.methods
                .entry(target.clone())
                .or_default()
                .insert(f.name.clone(), MethodSig { scheme: sch, has_self });
        }
    }

    fn check_fn(&mut self, f: &FnDef, self_ty: Option<TyRef>) {
        self.cur_fn = f.name.clone();
        self.cur_span = f.span;
        self.scopes.push(HashMap::new());
        self.mut_scopes.push(HashMap::new());
        for p in &f.params {
            let ty = if p.self_ {
                self_ty.clone().unwrap_or_else(|| self.fresh_var())
            } else {
                self.conv_type(&p.ty)
            };
            self.bind_local(&p.name, ty, false);
        }
        self.cur_ret = Some(f.ret.as_ref().map_or_else(tunit, |t| self.conv_type(t)));
        self.infer_block(&f.body);
        self.cur_ret = None;
        self.scopes.pop();
        self.mut_scopes.pop();
    }

    fn bind_local(&mut self, name: &str, ty: TyRef, mutable: bool) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.into(), ty.clone());
        }
        if let Some(ms) = self.mut_scopes.last_mut() {
            ms.insert(name.into(), mutable);
        }
        self.bindings
            .insert(format!("{}.{}", self.cur_fn, name), ty);
    }

    fn lookup_var(&self, name: &str) -> Option<TyRef> {
        self.lookup_var_at(name).map(|(_, t)| t)
    }

    /// 查找变量并返回所在 scope 层号（供 D0107 判定是否来自闭包外层）
    fn lookup_var_at(&self, name: &str) -> Option<(usize, TyRef)> {
        for (i, s) in self.scopes.iter().enumerate().rev() {
            if let Some(t) = s.get(name) {
                return Some((i, t.clone()));
            }
        }
        None
    }

    /// D0107：闭包体内引用了外层 let mut 绑定 → 编译错误（v0.1 从严）
    fn note_capture(&mut self, name: &str, scope_idx: usize) {
        let Some(base) = self.capture_base else { return };
        if scope_idx >= base {
            return;
        }
        let is_mut = self
            .mut_scopes
            .get(scope_idx)
            .and_then(|m| m.get(name))
            .copied()
            .unwrap_or(false);
        if !is_mut {
            return;
        }
        if self.captured_reported.insert(name.to_string()) {
            self.report(
                "D0107",
                format!("闭包捕获了 let mut 绑定 {}（v0.1 闭包仅可捕获不可变绑定）", name),
            );
        }
    }

    /// D0108：同一 Task 变量的 join/join_timeout 只允许调用一次（结果一次性消费）
    fn note_join(&mut self, name: &str, recv_resolved: &TyRef, recv_var: Option<&str>) {
        if !matches!(name, "join" | "join_timeout") {
            return;
        }
        if !matches!(&**recv_resolved, Ty::Named { name: n, .. } if n == "Task") {
            return;
        }
        let Some(var) = recv_var else { return };
        let key = format!("{}.{}", self.cur_fn, var);
        let cnt = self.join_counts.entry(key).or_insert(0);
        *cnt += 1;
        if *cnt == 2 {
            self.report(
                "D0108",
                format!("Task 变量 {} 只能 join 一次：结果是一次性消费的，请保存第一次 join 的 Result 复用", var),
            );
        }
    }

    // ── 语句 ────────────────────────────────────────────────

    fn infer_block(&mut self, b: &Block) -> TyRef {
        self.scopes.push(HashMap::new());
        self.mut_scopes.push(HashMap::new());
        for s in &b.stmts {
            self.check_stmt(s);
        }
        let ty = b
            .tail
            .as_ref()
            .map_or_else(tunit, |e| self.infer_expr(e));
        self.scopes.pop();
        self.mut_scopes.pop();
        ty
    }

    fn check_stmt(&mut self, s: &Stmt) {
        self.cur_span = stmt_span(s);
        match s {
            Stmt::Let { pat, ty, value, mutable, .. } => {
                let vt = self.infer_expr(value);
                let vt = if let Some(t) = ty {
                    let at = self.conv_type(t);
                    if let Err((a, _)) = self.sub.unify(&vt, &at) {
                        self.mismatch("let 类型不匹配", &at, &a);
                        at
                    } else {
                        at
                    }
                } else {
                    vt
                };
                self.bind_pattern(pat, &vt, *mutable);
            }
            Stmt::Guard { pat, expr, else_body, .. } => {
                let et = self.infer_expr(expr);
                let etr = self.resolve(&et);
                if let Some(p) = pat {
                    let bt = match &*etr {
                        Ty::Named { name, args }
                            if name == "Option" && args.len() == 1 =>
                        {
                            args[0].clone()
                        }
                        Ty::Named { name, args }
                            if name == "Result" && args.len() == 2 =>
                        {
                            args[0].clone()
                        }
                        Ty::Var(_) | Ty::Unknown => self.fresh_var(),
                        _ => etr.clone(),
                    };
                    self.bind_pattern(p, &bt, false);
                } else if !matches!(&*etr, Ty::Bool | Ty::Var(_) | Ty::Unknown) {
                    self.report(
                        "D0104",
                        format!("guard 条件应为 Bool，实际是 {}", ty_display(&etr)),
                    );
                }
                self.infer_block(else_body);
            }
            Stmt::If { cond, then, else_, .. } => {
                let ct = self.infer_expr(cond);
                let ctr = self.resolve(&ct);
                if !matches!(&*ctr, Ty::Bool | Ty::Var(_) | Ty::Unknown) {
                    self.report(
                        "D0104",
                        format!("if 条件应为 Bool，实际是 {}", ty_display(&ctr)),
                    );
                }
                self.infer_block(then);
                match else_ {
                    Some(ElseBranch::If(inner)) => self.check_stmt(inner),
                    Some(ElseBranch::Block(b)) => {
                        self.infer_block(b);
                    }
                    None => {}
                }
            }
            Stmt::For { pat, iter, body, .. } => {
                let it = self.infer_expr(iter);
                let itr = self.resolve(&it);
                let elem = match &*itr {
                    Ty::Named { name, args }
                        if (name == "List" || name == "Range") && args.len() == 1 =>
                    {
                        args[0].clone()
                    }
                    Ty::Var(_) | Ty::Unknown => self.fresh_var(),
                    _ => itr.clone(),
                };
                self.bind_pattern(pat, &elem, false);
                self.infer_block(body);
            }
            Stmt::Return(v, _) => {
                self.check_return(v.as_deref());
            }
            Stmt::Defer(e, _) => {
                self.infer_expr(e);
            }
            Stmt::Assign { target, value, .. } => {
                let tt = self.infer_expr(target);
                let vt = self.infer_expr(value);
                if let Err((a, _)) = self.sub.unify(&vt, &tt) {
                    self.mismatch("赋值类型不匹配", &tt, &a);
                }
            }
            Stmt::Expr(e, _) => {
                self.infer_expr(e);
            }
        }
    }

    /// return 检查；返回 never（控制流不产生值）
    fn check_return(&mut self, v: Option<&Expr>) -> TyRef {
        let t = v.map_or_else(tunit, |e| self.infer_expr(e));
        if let Some(ret) = self.cur_ret.clone() {
            let rr = self.resolve(&ret);
            if let Err((a, _)) = self.sub.unify(&t, &rr) {
                self.mismatch("return 类型不匹配", &rr, &a);
            }
        }
        tnever()
    }

    // ── 模式 ────────────────────────────────────────────────

    fn bind_pattern(&mut self, p: &Pattern, ty: &TyRef, mutable: bool) {
        match p {
            Pattern::Wildcard => {}
            Pattern::Binding(name) => {
                // 规格约定：match 中裸 Ident 若为 scrutinee 枚举的无载荷变体
                // （如 JoinError 的 Cancelled），按变体匹配处理，不产生绑定
                if !self.is_empty_variant_name(ty, name) {
                    self.bind_local(name, ty.clone(), mutable);
                }
            }
            Pattern::Tuple(ps) => {
                let tr = self.resolve(ty);
                match &*tr {
                    Ty::Tuple(ts) if ts.len() == ps.len() => {
                        for (p2, t2) in ps.iter().zip(ts) {
                            self.bind_pattern(p2, t2, mutable);
                        }
                    }
                    Ty::Var(_) | Ty::Unknown => {
                        for p2 in ps {
                            let v = self.fresh_var();
                            self.bind_pattern(p2, &v, mutable);
                        }
                    }
                    _ => {
                        // 原型宽容：元组模式遇到非元组类型（如外部未解析返回值）
                        self.notes.push(format!(
                            "[{}] 元组解构作用于非元组类型 {}",
                            self.cur_fn,
                            ty_display(&tr)
                        ));
                        for p2 in ps {
                            let v = self.fresh_var();
                            self.bind_pattern(p2, &v, mutable);
                        }
                    }
                }
            }
            Pattern::Variant { path, payloads } => {
                self.bind_variant_pattern(path, payloads.as_deref(), ty, mutable);
            }
            Pattern::Literal(l) => {
                let lt = match l {
                    Lit::Int(_) => tint(),
                    Lit::Float(_) => tfloat(),
                    Lit::Str(_) => tstring(),
                    Lit::Bool(_) => tbool(),
                };
                if let Err((a, _)) = self.sub.unify(&lt, ty) {
                    self.mismatch("模式字面量类型不匹配", ty, &a);
                }
            }
        }
    }

    /// 变体模式：结合 scrutinee 类型解析变体 → 载荷类型 → 递归绑定
    fn bind_variant_pattern(
        &mut self,
        path: &[String],
        payloads: Option<&[Pattern]>,
        ty: &TyRef,
        mutable: bool,
    ) {
        let tr = self.resolve(ty);
        let (enum_name, args) = match &*tr {
            Ty::Named { name, args } => (name.clone(), args.clone()),
            Ty::Var(_) | Ty::Unknown => {
                // scrutinee 未知：载荷按未知变量绑定
                if let Some(ps) = payloads {
                    for p in ps {
                        let v = self.fresh_var();
                        self.bind_pattern(p, &v, mutable);
                    }
                }
                return;
            }
            _ => {
                self.report(
                    "D0101",
                    format!(
                        "对非枚举类型 {} 使用变体模式 {}",
                        ty_display(&tr),
                        path.join(".")
                    ),
                );
                return;
            }
        };
        let last = path.last().cloned().unwrap_or_default();
        // 变体 → 载荷类型（内建泛型枚举按 scrutinee 实参取；声明枚举查表）
        let payload: Vec<TyRef> = match (enum_name.as_str(), args.len()) {
            ("Result", 2) => match last.as_str() {
                "Ok" => vec![args[0].clone()],
                "Err" => vec![args[1].clone()],
                _ => vec![],
            },
            ("Option", 1) => match last.as_str() {
                "Some" => vec![args[0].clone()],
                _ => vec![],
            },
            ("JoinError", 1) => match last.as_str() {
                "Failed" => vec![args[0].clone()],
                _ => vec![],
            },
            _ => {
                let enum_key = if path.len() == 2 { &path[0] } else { &enum_name };
                let found: Option<Vec<TyRef>> = self
                    .enums
                    .get(enum_key)
                    .and_then(|vs| vs.iter().find(|(n, _)| *n == last))
                    .map(|(_, tys)| tys.clone());
                match found {
                    Some(tys) => tys,
                    None => {
                        // 未知变体（外部枚举）：宽容，载荷按未知变量绑定
                        if let Some(ps) = payloads {
                            for p in ps {
                                let v = self.fresh_var();
                                self.bind_pattern(p, &v, mutable);
                            }
                        }
                        return;
                    }
                }
            }
        };
        match payloads {
            Some(ps) => {
                if ps.len() != payload.len() {
                    self.report(
                        "D0101",
                        format!(
                            "变体 {} 载荷数量不匹配：期望 {} 个，实际 {} 个",
                            path.join("."),
                            payload.len(),
                            ps.len()
                        ),
                    );
                    for p in ps {
                        let v = self.fresh_var();
                        self.bind_pattern(p, &v, mutable);
                    }
                } else {
                    for (p, t) in ps.iter().zip(&payload) {
                        self.bind_pattern(p, t, mutable);
                    }
                }
            }
            None => {
                if !payload.is_empty() {
                    self.report(
                        "D0101",
                        format!("变体 {} 需要载荷模式，如 {}(...)", path.join("."), last),
                    );
                }
            }
        }
    }

    // ── match 穷尽性（D0105）───────────────────────────────

    /// 裸 Ident 是否为该类型的无载荷变体（内建枚举按 scrutinee 实参特判）
    fn is_empty_variant_name(&self, ty: &TyRef, name: &str) -> bool {
        match &*self.resolve(ty) {
            Ty::Named { name: en, args } => {
                let builtin_empty = match (en.as_str(), args.len()) {
                    ("JoinError", 1) => matches!(name, "Elapsed" | "Cancelled"),
                    ("Option", 1) => name == "None",
                    _ => false,
                };
                builtin_empty
                    || self
                        .enums
                        .get(en)
                        .and_then(|vs| vs.iter().find(|(n, _)| n == name))
                        .is_some_and(|(_, p)| p.is_empty())
            }
            _ => false,
        }
    }

    /// scrutinee 类型 → 变体列表（内建泛型枚举按实参展开，声明枚举查表）。
    /// 类型未知 / 非枚举时返回 None，穷尽性检查宽容跳过。
    fn variants_of(&self, ty: &TyRef) -> Option<Vec<(String, Vec<TyRef>)>> {
        match &*self.resolve(ty) {
            Ty::Named { name, args } => match (name.as_str(), args.len()) {
                ("Result", 2) => Some(vec![
                    ("Ok".into(), vec![args[0].clone()]),
                    ("Err".into(), vec![args[1].clone()]),
                ]),
                ("Option", 1) => Some(vec![
                    ("Some".into(), vec![args[0].clone()]),
                    ("None".into(), vec![]),
                ]),
                ("JoinError", 1) => Some(vec![
                    ("Elapsed".into(), vec![]),
                    ("Failed".into(), vec![args[0].clone()]),
                    ("Cancelled".into(), vec![]),
                ]),
                _ => self.enums.get(name).cloned(),
            },
            _ => None,
        }
    }

    /// 穷尽性检查：返回缺失变体名（嵌套子模式缺失带前缀，如 "Err.Failed"）。
    /// None = scrutinee 类型无法判定，宽容跳过（原型不做误报）。
    fn missing_variants(&self, ty: &TyRef, pats: &[&Pattern]) -> Option<Vec<String>> {
        let variants = self.variants_of(ty)?;
        let mut covered = vec![false; variants.len()];
        // 同一变体各臂的载荷子模式聚合后再递归检查（如 Err(Elapsed())/Err(Failed(e))
        // 共同穷尽 JoinError，单看某一臂会误报）
        let mut sub_pats: Vec<Vec<Vec<&Pattern>>> =
            variants.iter().map(|(_, tys)| vec![Vec::new(); tys.len()]).collect();
        let mut wildcard = false;

        for p in pats {
            match p {
                Pattern::Wildcard => wildcard = true,
                Pattern::Binding(name) => {
                    if self.is_empty_variant_name(ty, name) {
                        if let Some(i) = variants.iter().position(|(n, _)| n == name) {
                            covered[i] = true;
                        }
                    } else {
                        wildcard = true;
                    }
                }
                Pattern::Variant { path, payloads } => {
                    let last = path.last().cloned().unwrap_or_default();
                    if let Some(i) = variants.iter().position(|(n, _)| *n == last) {
                        covered[i] = true;
                        let tys = &variants[i].1;
                        if let Some(ps) = payloads {
                            if ps.len() == tys.len() {
                                for (j, sp) in ps.iter().enumerate() {
                                    sub_pats[i][j].push(sp);
                                }
                            }
                        }
                    }
                    // 未命中任何变体：类型不符已在 bind_variant_pattern 报过，这里宽容跳过
                }
                // 字面量 / 元组模式的穷尽性无法静态判定，按通配处理
                Pattern::Literal(_) | Pattern::Tuple(_) => wildcard = true,
            }
        }

        if wildcard {
            return Some(vec![]);
        }

        let mut missing: Vec<String> = Vec::new();
        for (i, (vn, tys)) in variants.iter().enumerate() {
            if !covered[i] {
                missing.push(vn.clone());
                continue;
            }
            // 已覆盖变体：递归检查载荷子模式的穷尽性
            for (j, t) in tys.iter().enumerate() {
                let subs: Vec<&Pattern> = sub_pats[i][j].clone();
                if subs.is_empty() {
                    continue;
                }
                let general = subs.iter().any(|p| match p {
                    Pattern::Wildcard | Pattern::Literal(_) | Pattern::Tuple(_) => true,
                    Pattern::Binding(n) => !self.is_empty_variant_name(t, n),
                    Pattern::Variant { .. } => false,
                });
                if general {
                    continue;
                }
                if let Some(m) = self.missing_variants(t, &subs) {
                    for item in m {
                        missing.push(format!("{}.{}", vn, item));
                    }
                }
            }
        }
        Some(missing)
    }

    // ── 表达式 ──────────────────────────────────────────────

    fn infer_expr(&mut self, e: &Expr) -> TyRef {
        // 表达式级 span：带位置的变体提升 cur_span，让嵌套结构的诊断落在自身行
        let saved = self.cur_span;
        let sp = expr_span(e);
        if sp.line != 0 {
            self.cur_span = sp;
        }
        let t = self.infer_expr_inner(e);
        self.cur_span = saved;
        t
    }

    fn infer_expr_inner(&mut self, e: &Expr) -> TyRef {
        match e {
            Expr::Int(_) => tint(),
            Expr::Float(_) => tfloat(),
            Expr::Bool(_) => tbool(),
            Expr::Duration(_) => tduration(),
            Expr::NoneLit => named("Option", vec![self.fresh_var()]),
            Expr::Str(parts) => {
                for p in parts {
                    if let StrPart::Interp(x) = p {
                        self.infer_expr(x);
                    }
                }
                tstring()
            }
            Expr::List(items) => {
                let mut elem: Option<TyRef> = None;
                for it in items {
                    let t = self.infer_expr(it);
                    elem = Some(match elem {
                        None => t,
                        Some(prev) => {
                            if let Err(_) = self.sub.unify(&prev, &t) {
                                self.report(
                                    "D0101",
                                    format!(
                                        "列表元素类型不一致：{} 与 {}",
                                        ty_display(&self.resolve(&prev)),
                                        ty_display(&t)
                                    ),
                                );
                            }
                            prev
                        }
                    });
                }
                named("List", vec![elem.unwrap_or_else(|| self.fresh_var())])
            }
            Expr::Tuple(items) => {
                tuple_ty(items.iter().map(|x| self.infer_expr(x)).collect())
            }
            Expr::Path(segs) => self.infer_path(segs),
            Expr::Field { recv, name, .. } => {
                let rt = self.infer_expr(recv);
                let rtr = self.resolve(&rt);
                let field: Option<TyRef> = match &*rtr {
                    Ty::Named { name: n, .. } => self
                        .structs
                        .get(n)
                        .and_then(|fs| fs.iter().find(|(fn_, _)| fn_ == name))
                        .map(|(_, t)| t.clone()),
                    _ => None,
                };
                match field {
                    Some(t) => t,
                    None => {
                        if matches!(&*rtr, Ty::Named { .. }) {
                            let sname = match &*rtr {
                                Ty::Named { name, .. } => name.clone(),
                                _ => String::new(),
                            };
                            self.report(
                                "D0101",
                                format!("struct {} 没有字段 {}", sname, name),
                            );
                        }
                        self.fresh_var()
                    }
                }
            }
            Expr::Method { recv, name, type_args, args, .. } => {
                let rt = self.infer_expr(recv);
                // Py 句柄显式下转：enc.as[Tensor]() → Result[Tensor, PyError]
                if name == "as" && !type_args.is_empty() {
                    let rtr = self.resolve(&rt);
                    if matches!(&*rtr, Ty::Py) {
                        return named(
                            "Result",
                            vec![
                                self.conv_type(&type_args[0]),
                                named("PyError", vec![]),
                            ],
                        );
                    }
                }
                let recv_var = match &**recv {
                    Expr::Path(segs) if segs.len() == 1 => Some(segs[0].as_str()),
                    _ => None,
                };
                self.infer_method_call(&rt, name, args, recv_var)
            }
            Expr::Call { callee, args, .. } => match &**callee {
                Expr::Path(segs) => self.infer_call_path(segs, args),
                other => {
                    let ct = self.infer_expr(other);
                    let ctr = self.resolve(&ct);
                    let sig = match &*ctr {
                        Ty::Fn { params, ret } => Some((params.clone(), ret.clone())),
                        _ => None,
                    };
                    match sig {
                        Some((params, ret)) => {
                            self.check_call_args(args, &params);
                            ret
                        }
                        None => {
                            for a in args {
                                self.infer_expr(&a.value);
                            }
                            self.fresh_var()
                        }
                    }
                }
            },
            Expr::Index { recv, idx, .. } => {
                let rt = self.infer_expr(recv);
                let it = self.infer_expr(idx);
                let rtr = self.resolve(&rt);
                match &*rtr {
                    Ty::Named { name, args }
                        if name == "List" && args.len() == 1 =>
                    {
                        if let Err((a, _)) = self.sub.unify(&it, &tint()) {
                            self.mismatch("列表下标应为 Int", &tint(), &a);
                        }
                        args[0].clone()
                    }
                    Ty::Named { name, args }
                        if name == "Map" && args.len() == 2 =>
                    {
                        if let Err((a, _)) = self.sub.unify(&it, &args[0]) {
                            self.mismatch("Map 下标类型不匹配", &args[0], &a);
                        }
                        args[1].clone()
                    }
                    _ => self.fresh_var(),
                }
            }
            Expr::Question { inner, .. } => {
                let t = self.infer_expr(inner);
                let tr = self.resolve(&t);
                match &*tr {
                    Ty::Named { name, args }
                        if name == "Result" && args.len() == 2 =>
                    {
                        self.check_q_err(&args[1]);
                        args[0].clone()
                    }
                    Ty::Var(_) | Ty::Unknown => self.fresh_var(),
                    _ => {
                        self.report(
                            "D0103",
                            format!("? 仅作用于 Result，此处是 {}", ty_display(&tr)),
                        );
                        self.fresh_var()
                    }
                }
            }
            Expr::UnaryNeg { inner, .. } => {
                let t = self.infer_expr(inner);
                let tr = self.resolve(&t);
                match &*tr {
                    Ty::Int | Ty::Float => tr,
                    Ty::Var(_) | Ty::Unknown => {
                        self.sub.unify(&t, &tint()).ok();
                        tint()
                    }
                    _ => {
                        self.report(
                            "D0101",
                            format!("- 运算要求数值类型，实际是 {}", ty_display(&tr)),
                        );
                        self.fresh_var()
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => self.infer_binary(*op, lhs, rhs),
            Expr::Range { from, to, .. } => {
                let f = self.infer_expr(from);
                if let Err((a, _)) = self.sub.unify(&f, &tint()) {
                    self.mismatch("区间端点应为 Int", &tint(), &a);
                }
                if let Some(to) = to {
                    let t = self.infer_expr(to);
                    if let Err((a, _)) = self.sub.unify(&t, &tint()) {
                        self.mismatch("区间端点应为 Int", &tint(), &a);
                    }
                }
                named("Range", vec![tint()])
            }
            Expr::Match { scrutinee, arms, .. } => {
                let st = self.infer_expr(scrutinee);
                // 穷尽性检查（D0105）：类型可判定时要求覆盖全部变体
                let pats: Vec<&Pattern> = arms.iter().map(|a| &a.pat).collect();
                if let Some(missing) = self.missing_variants(&st, &pats) {
                    if !missing.is_empty() {
                        self.report(
                            "D0105",
                            format!("match 不穷尽：缺少变体 {}", missing.join("、")),
                        );
                    }
                }
                let mut acc: Option<TyRef> = None;
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    self.mut_scopes.push(HashMap::new());
                    self.bind_pattern(&arm.pat, &st, false);
                    let bt = match &arm.body {
                        MatchBody::Expr(x) => self.infer_expr(x),
                        MatchBody::Block(b) => self.infer_block(b),
                    };
                    self.scopes.pop();
                    self.mut_scopes.pop();
                    acc = Some(match acc {
                        None => bt,
                        Some(prev) => {
                            if let Err(_) = self.sub.unify(&prev, &bt) {
                                self.report(
                                    "D0101",
                                    format!(
                                        "match 各分支类型不一致：{} 与 {}",
                                        ty_display(&self.resolve(&prev)),
                                        ty_display(&bt)
                                    ),
                                );
                            }
                            prev
                        }
                    });
                }
                acc.unwrap_or_else(tunit)
            }
            Expr::Closure { params, body, .. } => {
                let ps: Vec<TyRef> =
                    params.iter().map(|_| self.fresh_var()).collect();
                // D0107：记录闭包边界，体内引用边界之外（外层）的 mut 绑定即捕获违规
                let prev_base = self.capture_base;
                self.capture_base = Some(self.scopes.len());
                self.captured_reported.clear();
                self.scopes.push(HashMap::new());
                self.mut_scopes.push(HashMap::new());
                for (n, t) in params.iter().zip(&ps) {
                    self.bind_local(n, t.clone(), false);
                }
                let ret = self.infer_block(body);
                self.scopes.pop();
                self.mut_scopes.pop();
                self.capture_base = prev_base;
                fn_ty(ps, ret)
            }
            Expr::Spawn { inner, .. } => {
                let t = self.infer_expr(inner);
                let tr = self.resolve(&t);
                // 任务体返回 Result[T, E] → Task[T, E]（错误交给 JoinError 承载）
                let (val, err) = match &*tr {
                    Ty::Named { name, args }
                        if name == "Result" && args.len() == 2 =>
                    {
                        (args[0].clone(), args[1].clone())
                    }
                    // 闭包体：看其返回类型
                    Ty::Fn { ret, .. } => {
                        let rr = self.resolve(ret);
                        match &*rr {
                            Ty::Named { name, args }
                                if name == "Result" && args.len() == 2 =>
                            {
                                (args[0].clone(), args[1].clone())
                            }
                            _ => (rr.clone(), self.fresh_var()),
                        }
                    }
                    Ty::Var(_) | Ty::Unknown => (self.fresh_var(), self.fresh_var()),
                    _ => (tr.clone(), self.fresh_var()),
                };
                named("Task", vec![val, err])
            }
            Expr::Return { value, .. } => self.check_return(value.as_deref()),
        }
    }

    /// 字段访问（struct 字段；未知类型宽容）
    fn field_access(&mut self, ty: &TyRef, name: &str) -> TyRef {
        let tr = self.resolve(ty);
        let field: Option<TyRef> = match &*tr {
            Ty::Named { name: n, .. } => self
                .structs
                .get(n)
                .and_then(|fs| fs.iter().find(|(fn_, _)| fn_ == name))
                .map(|(_, t)| t.clone()),
            _ => None,
        };
        match field {
            Some(t) => t,
            None => {
                if let Ty::Named { name: n, .. } = &*tr {
                    if self.structs.contains_key(n) {
                        self.report("D0101", format!("struct {} 没有字段 {}", n, name));
                    }
                }
                self.fresh_var()
            }
        }
    }

    /// 路径求值。注意 AST 形态：`state.repo` 这类点链由 parse_primary
    /// 收成单条 Path；首段为变量时按字段链解析，否则按枚举变体/未知处理。
    fn infer_path(&mut self, segs: &[String]) -> TyRef {
        if segs.len() == 1 {
            let name = &segs[0];
            if let Some((idx, t)) = self.lookup_var_at(name) {
                self.note_capture(name, idx);
                return t;
            }
            let sch = self.fns.get(name).cloned();
            if let Some(sch) = sch {
                return self.instantiate(&sch);
            }
            // 内建枚举空载荷变体的裸引用（如 Err(Cancelled) 的实参）
            match name.as_str() {
                "None" => return named("Option", vec![self.fresh_var()]),
                "Elapsed" | "Cancelled" => {
                    return named("JoinError", vec![self.fresh_var()])
                }
                _ => {}
            }
            // 未知名称：宽容按未知类型处理（v0 不触发 D0102，见模块文档）
            return self.fresh_var();
        }
        // 变量前缀 + 字段链（state.repo / summary.ok）
        let first = self.lookup_var_at(&segs[0]);
        if let Some((idx, mut ty)) = first {
            self.note_capture(&segs[0], idx);
            for name in &segs[1..] {
                ty = self.field_access(&ty, name);
            }
            return ty;
        }
        if segs.len() == 2 {
            // 无调用括号的枚举变体引用（空载荷变体）
            let vs = self.enums.get(&segs[0]).cloned();
            if let Some(vs) = vs {
                if let Some((_, payload)) = vs.iter().find(|(n, _)| *n == segs[1]) {
                    if payload.is_empty() {
                        return named(&segs[0], vec![]);
                    }
                }
            }
        }
        self.fresh_var()
    }

    /// 调用求值。AST 形态注意：裸接收者的 `xs.len()` 也被解析为
    /// Call{callee: Path}（点链并入 Path），因此这里依次尝试：
    /// 枚举变体构造 → 内建点分函数 → 方法分派。
    fn infer_call_path(&mut self, segs: &[String], args: &[Arg]) -> TyRef {
        if segs.len() == 1 {
            let name = &segs[0];
            // struct 字面量
            let fields = self.structs.get(name).cloned();
            if let Some(fields) = fields {
                return self.check_struct_lit(name, &fields, args);
            }
            // Py 句柄调用（FFI，声明 throws）→ Result[T, PyError]
            if let Some(t) = self.lookup_var(name) {
                if matches!(&*self.resolve(&t), Ty::Py) {
                    for a in args {
                        self.infer_expr(&a.value);
                    }
                    return named("Result", vec![self.fresh_var(), named("PyError", vec![])]);
                }
            }
            // 具名函数 / 内建函数
            let sch = self.fns.get(name).cloned();
            if let Some(sch) = sch {
                let sig = self.instantiate(&sch);
                let parts = match &*sig {
                    Ty::Fn { params, ret } => Some((params.clone(), ret.clone())),
                    _ => None,
                };
                if let Some((params, ret)) = parts {
                    self.check_call_args(args, &params);
                    return ret;
                }
            }
            // 内建枚举变体构造（无 Enum. 前缀形式）：Some/None/Failed/Elapsed/Cancelled
            if let Some((n_payload, enum_kind)) = builtin_ctor(name) {
                if args.len() != n_payload {
                    self.report(
                        "D0101",
                        format!(
                            "变体 {} 构造参数个数不匹配：期望 {} 个，实际 {} 个",
                            name,
                            n_payload,
                            args.len()
                        ),
                    );
                }
                let mut payload: Option<TyRef> = None;
                for (i, a) in args.iter().enumerate() {
                    let t = self.infer_expr(&a.value);
                    if i == 0 && n_payload == 1 {
                        payload = Some(t);
                    }
                }
                return match enum_kind {
                    "Option" => named("Option", vec![payload.unwrap_or_else(|| self.fresh_var())]),
                    _ => named("JoinError", vec![payload.unwrap_or_else(|| self.fresh_var())]),
                };
            }
            // 未知调用目标：推断参数，返回未知
            for a in args {
                self.infer_expr(&a.value);
            }
            return self.fresh_var();
        }
        // 枚举变体构造 Enum.Variant(payload...)
        if segs.len() == 2 {
            let vs = self.enums.get(&segs[0]).cloned();
            if let Some(vs) = vs {
                if let Some((_, payload)) = vs.iter().find(|(n, _)| *n == segs[1]) {
                    let payload = payload.clone();
                    self.check_call_args(args, &payload);
                    return named(&segs[0], vec![]);
                }
            }
        }
        // 内建点分函数（log.info / env.get / fs.glob / csv.read）
        let dotted = segs.join(".");
        let sch = self.fns.get(&dotted).cloned();
        if let Some(sch) = sch {
            let sig = self.instantiate(&sch);
            let parts = match &*sig {
                Ty::Fn { params, ret } => Some((params.clone(), ret.clone())),
                _ => None,
            };
            if let Some((params, ret)) = parts {
                self.check_call_args(args, &params);
                return ret;
            }
        }
        // 方法分派：接收者 = 路径前缀，末段 = 方法名
        let recv = self.infer_path(&segs[..segs.len() - 1]);
        let name = segs.last().cloned().unwrap_or_default();
        // `t.join()` 这类简单变量接收者：供 D0108 按绑定名跟踪 join 次数
        let recv_var = if segs.len() == 2 { Some(segs[0].as_str()) } else { None };
        self.infer_method_call(&recv, &name, args, recv_var)
    }

    fn check_struct_lit(&mut self, sname: &str, fields: &[(String, TyRef)], args: &[Arg]) -> TyRef {
        for (i, a) in args.iter().enumerate() {
            let t = self.infer_expr(&a.value);
            let fty = match &a.name {
                Some(n) => fields.iter().find(|(f, _)| f == n).map(|(_, t)| t.clone()),
                None => fields.get(i).map(|(_, t)| t.clone()),
            };
            match fty {
                Some(f) => {
                    if let Err((x, _)) = self.sub.unify(&t, &f) {
                        self.report(
                            "D0101",
                            format!(
                                "字段 {} 类型不匹配：期望 {}，实际 {}",
                                a.name.as_deref().unwrap_or("(位置)"),
                                ty_display(&self.resolve(&f)),
                                ty_display(&x)
                            ),
                        );
                    }
                }
                None => self.report(
                    "D0101",
                    format!(
                        "struct {} 没有字段 {}",
                        sname,
                        a.name.as_deref().unwrap_or("(位置越界)")
                    ),
                ),
            }
        }
        named(sname, vec![])
    }

    fn infer_method_call(
        &mut self,
        recv: &TyRef,
        name: &str,
        args: &[Arg],
        recv_var: Option<&str>,
    ) -> TyRef {
        let rtr = self.resolve(recv);
        // D0108：Task 变量的 join/join_timeout 次数跟踪（仅简单变量接收者）
        self.note_join(name, &rtr, recv_var);
        // 1) 接收者类型已知：精确查方法表
        let exact = ty_key(&rtr)
            .and_then(|k| self.methods.get(&k))
            .and_then(|m| m.get(name))
            .map(|m| m.clone());
        if let Some(m) = exact {
            if let Some(t) = self.dispatch_method(m, recv, args) {
                return t;
            }
        }
        // 2) 接收者未定 / 类型未知方法：按方法名候选搜索，与接收者单化成功者胜出
        let cands = self.method_index.get(name).cloned().unwrap_or_default();
        for sch in &cands {
            let sig = self.instantiate(sch);
            let parts = match &*sig {
                Ty::Fn { params, ret } => Some((params.clone(), ret.clone())),
                _ => None,
            };
            if let Some((params, ret)) = parts {
                if params.is_empty() {
                    continue;
                }
                if self.sub.unify(recv, &params[0]).is_ok() {
                    self.check_call_args(args, &params[1..]);
                    return ret;
                }
            }
        }
        // 3) 未命中（外部类型 / FFI / 未实现的分派）：推断参数，返回未知
        for a in args {
            self.infer_expr(&a.value);
        }
        self.fresh_var()
    }

    /// 精确分派：统一接收者与 self 参数，检查实参，返回 ret；失败返回 None
    fn dispatch_method(&mut self, m: MethodSig, recv: &TyRef, args: &[Arg]) -> Option<TyRef> {
        let sig = self.instantiate(&m.scheme);
        let parts = match &*sig {
            Ty::Fn { params, ret } => Some((params.clone(), ret.clone())),
            _ => None,
        };
        let (params, ret) = parts?;
        if m.has_self && !params.is_empty() {
            if self.sub.unify(recv, &params[0]).is_err() {
                return None;
            }
            self.check_call_args(args, &params[1..]);
        } else {
            self.check_call_args(args, &params);
        }
        Some(ret)
    }

    /// 实参检查：命名参数 v0 按声明顺序位置对应；个数不符报错
    fn check_call_args(&mut self, args: &[Arg], params: &[TyRef]) {
        if args.len() != params.len() {
            self.report(
                "D0101",
                format!("调用参数个数不匹配：期望 {} 个，实际 {} 个", params.len(), args.len()),
            );
        }
        for (i, a) in args.iter().enumerate() {
            let t = self.infer_expr(&a.value);
            if let Some(p) = params.get(i) {
                if let Err((x, _)) = self.sub.unify(&t, p) {
                    self.mismatch("实参类型不匹配", p, &x);
                }
            }
        }
    }

    /// `?` 的错误通道检查：与当前函数返回类型的 E 单化；不行则解析 From 转换
    fn check_q_err(&mut self, err: &TyRef) {
        let Some(ret) = self.cur_ret.clone() else { return };
        let rr = self.resolve(&ret);
        let ok_target = match &*rr {
            Ty::Named { name, args } if name == "Result" && args.len() == 2 => {
                Some(args[1].clone())
            }
            _ => None,
        };
        let Some(re) = ok_target else {
            self.report(
                "D0103",
                format!(
                    "? 需要当前函数返回 Result，但返回类型是 {}",
                    ty_display(&rr)
                ),
            );
            return;
        };
        if self.sub.unify(err, &re).is_ok() {
            return;
        }
        if !self.has_from(err, &re) {
            self.report(
                "D0101",
                format!(
                    "? 的错误类型 {} 无法转换为 {}（缺少 impl From）",
                    ty_display(&self.resolve(err)),
                    ty_display(&re)
                ),
            );
        }
    }

    /// From 转换解析：impl From[E] for X 的 from(e: E) -> X
    fn has_from(&mut self, err: &TyRef, re: &TyRef) -> bool {
        let rer = self.resolve(re);
        let name = match &*rer {
            Ty::Named { name, .. } => name.clone(),
            _ => return false,
        };
        let sig = self
            .methods
            .get(&name)
            .and_then(|m| m.get("from"))
            .map(|m| m.scheme.clone());
        let Some(sch) = sig else { return false };
        let s = self.instantiate(&sch);
        match &*s {
            Ty::Fn { params, .. } if !params.is_empty() => {
                self.sub.unify(err, &params[0]).is_ok()
            }
            _ => false,
        }
    }

    fn infer_binary(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr) -> TyRef {
        match op {
            BinOp::Or => {
                let lt = self.infer_expr(lhs);
                let ltr = self.resolve(&lt);
                match &*ltr {
                    Ty::Bool => {
                        let rt = self.infer_expr(rhs);
                        if let Err((a, _)) = self.sub.unify(&rt, &tbool()) {
                            self.mismatch("or 右侧应为 Bool", &tbool(), &a);
                        }
                        tbool()
                    }
                    // Option 回退默认值：opt or default → T
                    Ty::Named { name, args }
                        if name == "Option" && args.len() == 1 =>
                    {
                        let rt = self.infer_expr(rhs);
                        if let Err((a, _)) = self.sub.unify(&rt, &args[0]) {
                            self.mismatch("or 默认值类型不匹配", &args[0], &a);
                        }
                        args[0].clone()
                    }
                    _ => {
                        self.infer_expr(rhs);
                        self.fresh_var()
                    }
                }
            }
            BinOp::And => {
                let lt = self.infer_expr(lhs);
                let ltr = self.resolve(&lt);
                if matches!(&*ltr, Ty::Bool) {
                    let rt = self.infer_expr(rhs);
                    if let Err((a, _)) = self.sub.unify(&rt, &tbool()) {
                        self.mismatch("and 右侧应为 Bool", &tbool(), &a);
                    }
                } else {
                    self.infer_expr(rhs);
                }
                tbool()
            }
            BinOp::Eq | BinOp::Ne => {
                let lt = self.infer_expr(lhs);
                let rt = self.infer_expr(rhs);
                if let Err(_) = self.sub.unify(&lt, &rt) {
                    self.report(
                        "D0101",
                        format!(
                            "比较两侧类型不一致：{} 与 {}",
                            ty_display(&self.resolve(&lt)),
                            ty_display(&self.resolve(&rt))
                        ),
                    );
                }
                tbool()
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let lt = self.infer_expr(lhs);
                let rt = self.infer_expr(rhs);
                let ltr = self.resolve(&lt);
                let rtr = self.resolve(&rt);
                let ok = matches!(
                    (&*ltr, &*rtr),
                    (Ty::Int, Ty::Int)
                        | (Ty::Float, Ty::Float)
                        | (Ty::Int, Ty::Float)
                        | (Ty::Float, Ty::Int)
                        | (Ty::String, Ty::String)
                        | (Ty::Var(_), _)
                        | (_, Ty::Var(_))
                        | (Ty::Unknown, _)
                        | (_, Ty::Unknown)
                );
                if !ok {
                    self.report(
                        "D0101",
                        format!(
                            "比较不支持 {} 与 {}",
                            ty_display(&ltr),
                            ty_display(&rtr)
                        ),
                    );
                }
                tbool()
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                let lt = self.infer_expr(lhs);
                let rt = self.infer_expr(rhs);
                let ltr = self.resolve(&lt);
                let rtr = self.resolve(&rt);
                match (&*ltr, &*rtr) {
                    (Ty::Int, Ty::Int) => tint(),
                    (Ty::Float, Ty::Float)
                    | (Ty::Int, Ty::Float)
                    | (Ty::Float, Ty::Int) => tfloat(),
                    // 未定变量：向另一侧的数值类型收敛（无注解时默认 Int）
                    (Ty::Var(_) | Ty::Unknown, Ty::Int) | (Ty::Int, Ty::Var(_) | Ty::Unknown) => {
                        self.sub.unify(&ltr, &tint()).ok();
                        self.sub.unify(&rtr, &tint()).ok();
                        tint()
                    }
                    (Ty::Var(_) | Ty::Unknown, Ty::Float)
                    | (Ty::Float, Ty::Var(_) | Ty::Unknown) => {
                        self.sub.unify(&ltr, &tfloat()).ok();
                        self.sub.unify(&rtr, &tfloat()).ok();
                        tfloat()
                    }
                    (Ty::Var(_) | Ty::Unknown, _) | (_, Ty::Var(_) | Ty::Unknown) => {
                        self.sub.unify(&ltr, &tint()).ok();
                        self.sub.unify(&rtr, &tint()).ok();
                        tint()
                    }
                    (Ty::String, Ty::String) if op == BinOp::Add => tstring(),
                    _ => {
                        self.report(
                            "D0101",
                            format!(
                                "运算符不支持 {} 与 {}",
                                ty_display(&ltr),
                                ty_display(&rtr)
                            ),
                        );
                        self.fresh_var()
                    }
                }
            }
        }
    }
}
