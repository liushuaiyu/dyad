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
//! 严格性（2026-11-11 收紧，销号 D0102 预留）：
//! - 未知名称 / 未知类型名报 D0102；完全已知类型上的未知方法 / 字段 / 下标 / 调用报 D0101
//! - FFI 句柄（Py / .dyi 类）方法集只见 .dyi 声明：未声明报 D0111；无注册表时保持宽容
//! - 接收者类型未知（推断变量）时方法 / 字段 / 下标保持宽容，避免误报级联
//! - 诊断位置来自 AST span（Expr 各变体均已接入）；消息带 `[函数名]` 上下文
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
        // Channel.recv 关闭侧错误（示例 4 / 决策 #12）
        "ChannelClosed" => Some((0, "ChannelClosed")),
        _ => None,
    }
}

/// 语句 span（check_stmt 采集点）
fn stmt_span(s: &Stmt) -> Span {
    match s {
        Stmt::Let { span, .. }
        | Stmt::Guard { span, .. }
        | Stmt::If { span, .. }
        | Stmt::For { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Assign { span, .. } => *span,
        Stmt::Return(_, sp) | Stmt::Defer(_, sp) | Stmt::Expr(_, sp) => *sp,
        Stmt::Break(sp) => *sp,
        Stmt::Select { span, .. } => *span,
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
    /// D0110：spawn 直接绑定到简单变量的任务（源序；key = "{函数}.{变量}"）
    spawn_binds: Vec<(String, String, dyad_syntax::Span)>,
    /// D0110：绑定后以非 join 方式使用（别名/传参/返回/观察）→ 视为逃逸，不提示
    spawn_escaped: std::collections::HashSet<String>,
    /// D0114：已提示过的帧依赖 FFI 符号（每符号一次，去重）
    frame_dep_warned: std::collections::HashSet<String>,
    /// 具名函数与内建函数方案
    fns: HashMap<String, Vec<Scheme>>,
    /// struct 定义表（RFC-0008：泛型参数 + AST 字段类型，按类型实参惰性实例化）
    structs: HashMap<String, StructInfo>,
    /// 用户声明的 enum 变体表（内建 Result/Option/JoinError 在模式匹配中特判）
    enums: HashMap<String, Vec<(String, Vec<TyRef>)>>,
    /// enum 名 → 变体名 → 命名字段（RFC-0007；空 = 位置载荷变体）
    enum_fields: HashMap<String, HashMap<String, Vec<String>>>,
    /// 用户 fn / impl 方法的泛型参数作用域栈（决策 #9 无界定案）：
    /// type_params 名 → 类型变量；conv_type 遇到这些名 → 变量（可实例化统一）
    gen_scopes: Vec<HashMap<String, TyRef>>,
    /// 声明枚举的定义位置（D0105 诊断 notes 指向定义处）
    enum_spans: HashMap<String, dyad_syntax::Span>,
    /// 类型名 → 方法名 → 签名
    methods: HashMap<String, HashMap<String, MethodSig>>,
    /// 方法名 → 签名候选（接收者未定时按方法名搜索，保持注册顺序）
    method_index: HashMap<String, Vec<Scheme>>,
    /// From 收敛候选池（待办 #20）：E → impl From 的 from 方案池；
    /// 多个 impl From[X] for E 共存（methods[E]["from"] 单槽会被后写覆盖）
    from_pool: HashMap<String, Vec<Scheme>>,
    cur_ret: Option<TyRef>,
    cur_fn: String,
    /// 循环深度（C4 批）：while/for 体 +1，出体 -1；break 仅在 >0 时合法（D0118）
    loop_depth: usize,
    /// 当前诊断位置：语句级 span，infer_expr 内被更内层的带 span 表达式覆盖
    cur_span: Span,
    pub diags: Vec<Diagnostic>,
    /// hover 表：(行, 列) → 推断类型（未解析，check 结束后统一 resolve）
    /// 由 infer_expr 采集，供 LSP 悬停显示
    pub hover: HashMap<(usize, usize), TyRef>,
    /// 绑定日志："{函数}.{变量}" → 类型（测试与调试用，check 结束时统一解析）
    pub bindings: HashMap<String, TyRef>,
    /// 宽容降级的记录（非诊断）
    pub notes: Vec<String>,
    /// RFC-0015：空 Map 字面量 `{}` 的待判键/值类型变量（span, 键变量, 值变量, 所在函数）——
    /// check_program 收尾时任一仍未绑定 → 无类型上下文，报 D0122
    empty_maps: Vec<(dyad_syntax::Span, TyRef, TyRef, String)>,
    /// D0106 去重：原型无 span，声明收集与函数体检查会对同一类型 conv 两次，
    /// 按内层类型显示串去重避免重复报告
    stack_option_seen: std::collections::HashSet<String>,
    /// FFI：.dyi 接口注册表（v0 默认空 → 全部退化为宽容路径）
    dyi: std::rc::Rc<dyad_syntax::dyi::DyiRegistry>,
    /// std.dyi 内建契约（随编译器分发，docs/标准库_v1.md §6）：
    /// LSP 悬停/补全、文档生成与契约一致性测试用；不并入 FFI 注册表
    std_dyi: std::rc::Rc<dyad_syntax::dyi::DyiRegistry>,
    /// FFI：use py.<模块> 的绑定别名 → 模块点分名（torch → "torch"）
    py_modules: HashMap<String, String>,
    /// FFI：.dyi 声明的类名集合（短名与全名都收录，供方法分派判定）
    dyi_classes: std::collections::HashSet<String>,
    /// 非 py `use` 行登记的外部符号（std/appdb/infer 等，v0 无模块系统：
    /// use 行作为外部依赖标注；外部符号按未知类型宽容，不触发 D0102/D0101）
    externals: std::collections::HashSet<String>,
    /// 本文件声明的类型名（struct/enum）：未知类型名 D0102 与"类型即值"判定用
    declared_types: std::collections::HashSet<String>,
    /// http server 装配校验（D0112）：顶层函数名 → 形参（名, 声明类型, 有默认值）
    fn_params: HashMap<String, Vec<(String, Type, bool)>>,
    /// http server 装配校验（D0112）：带 must 约束的 struct 名集合（body 装配判据）
    must_structs: std::collections::HashSet<String>,
    /// 诊断抑制开关（hover 等只取类型的预步骤临时置 true）
    quiet: bool,
    /// 模块作用域过滤器（模块系统 v0）：顶层函数最终名 → 该文件可见符号集。
    /// None = 非模块化检查（单文件 / LSP），行为与 v0.1 完全一致；
    /// Some 时集合外的自由名称一律 D0102（内建/外部/FFI 符号自行放行）
    module_scope: Option<Rc<ModuleScope>>,
    /// 内建标识符清单（函数 + 内建类型名 + 变体构造名），模块过滤器放行用
    builtin_idents: std::collections::HashSet<String>,
    /// 解析 struct 字段声明类型时临时关闭模块作用域过滤：字段类型归属定义方模块，
    /// 不应要求调用方也显式导入（如 `use api.Context` 不必再导 `MemoryId`）
    scope_check_off: bool,
}

/// 模块作用域表：顶层函数最终名（含 impl 方法）→ 该文件可见符号集合
pub type ModuleScope = HashMap<String, Rc<std::collections::HashSet<String>>>;

/// struct 定义摘要（RFC-0008）：泛型参数 + AST 形式的字段类型。
/// 字段类型在每次使用时按具体类型实参实例化（conv_type + gen_scope），
/// 因此同一份定义可产出 `Box[Int]` / `Box[Float]` 等不同实例。
#[derive(Debug, Clone)]
struct StructInfo {
    type_params: Vec<String>,
    fields: Vec<(String, Type)>,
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
            spawn_binds: Vec::new(),
            spawn_escaped: std::collections::HashSet::new(),
            frame_dep_warned: std::collections::HashSet::new(),
            fns: HashMap::new(),
            structs: HashMap::new(),
            enums: HashMap::new(),
            enum_fields: HashMap::new(),
            enum_spans: HashMap::new(),
            gen_scopes: Vec::new(),
            methods: HashMap::new(),
            method_index: HashMap::new(),
            from_pool: HashMap::new(),
            cur_ret: None,
            cur_fn: String::new(),
            loop_depth: 0,
            cur_span: ZERO_SPAN,
            diags: Vec::new(),
            hover: HashMap::new(),
            bindings: HashMap::new(),
            notes: Vec::new(),
            empty_maps: Vec::new(),
            stack_option_seen: std::collections::HashSet::new(),
            dyi: std::rc::Rc::new(dyad_syntax::dyi::DyiRegistry::default()),
            std_dyi: std::rc::Rc::new(dyad_syntax::dyi::DyiRegistry::stdlib().clone()),
            py_modules: HashMap::new(),
            dyi_classes: std::collections::HashSet::new(),
            externals: std::collections::HashSet::new(),
            declared_types: std::collections::HashSet::new(),
            fn_params: HashMap::new(),
            must_structs: std::collections::HashSet::new(),
            quiet: false,
            module_scope: None,
            builtin_idents: std::collections::HashSet::new(),
            scope_check_off: false,
        };
        c.add_builtins();
        // 内建标识符清单：函数名 + 内建类型名 + 变体构造名（模块过滤器放行用）
        c.builtin_idents.extend(c.fns.keys().cloned());
        for n in [
            "Int",
            "Float",
            "Bool",
            "String",
            "Duration",
            "Py",
            "List",
            "Map",
            "Task",
            "Option",
            "Result",
            "Range",
            "JoinError",
            "Semaphore",
            "Permit",
            "Channel",
            "ChannelClosed",
            "Mutex",
            "MutexGuard",
            "TaskStatus",
            "JsonValue",
            "PyError",
            "Server",
            "Response",
            "Headers",
            "None",
            "Failed",
            "Elapsed",
            "Cancelled",
            "Some",
        ] {
            c.builtin_idents.insert(n.into());
        }
        c
    }

    /// 挂载模块作用域过滤器（check_detailed_scoped 调用；模块系统 v0）
    pub fn set_module_scope(&mut self, scope: ModuleScope) {
        self.module_scope = Some(Rc::new(scope));
    }

    /// 自由名称是否在当前函数的模块作用域内：
    /// 无过滤器 / 函数未登记（REPL 片段等）→ 放行；
    /// 否则须命中本文件符号集，或为内建 / 外部 use / py 模块 / FFI 类名
    fn name_in_scope(&self, name: &str) -> bool {
        if self.scope_check_off {
            return true;
        }
        match &self.module_scope {
            None => true,
            Some(m) => match m.get(&self.cur_fn) {
                None => true,
                Some(set) => {
                    set.contains(name)
                        || self.builtin_idents.contains(name)
                        || self.externals.contains(name)
                        || self.py_modules.contains_key(name)
                        || self.dyi_classes.contains(name)
                }
            },
        }
    }

    /// 携带 .dyi 接口注册表构造（FFI 检查用）
    pub fn with_dyi(dyi: std::rc::Rc<dyad_syntax::dyi::DyiRegistry>) -> Self {
        let mut c = Self::new();
        c.dyi = dyi;
        c.dyi_classes = c
            .dyi
            .files
            .iter()
            .flat_map(|(_, f)| &f.blocks)
            .filter_map(|b| match b {
                dyad_syntax::dyi::DyiBlock::Class { full_name, .. } => {
                    let short = full_name.rsplit('.').next().unwrap_or(full_name);
                    Some((full_name.clone(), short.to_string()))
                }
                _ => None,
            })
            .flat_map(|(full, short)| [full, short])
            .collect();
        c
    }

    /// std.dyi 内建契约注册表（LSP 悬停/补全与文档生成的数据源）
    pub fn std_dyi(&self) -> &std::rc::Rc<dyad_syntax::dyi::DyiRegistry> {
        &self.std_dyi
    }

    /// 内建函数名清单（std.dyi 契约一致性测试用，docs/标准库_v1.md §6）
    pub fn builtin_fn_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.fns.keys().cloned().collect();
        v.sort();
        v
    }

    /// 内建方法清单：(接收者类型名, 方法名)（契约一致性测试用）
    pub fn builtin_method_names(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = self
            .methods
            .iter()
            .flat_map(|(recv, ms)| ms.keys().map(move |m| (recv.clone(), m.clone())))
            .collect();
        v.sort();
        v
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
        if self.quiet {
            return;
        }
        // span 来源：语句级 cur_span（check_stmt/infer_expr 维护）；
        // AST 未接入 span 的场景保持 0:0
        let mut d = dyad_diagnostics::diagnostic(
            code,
            self.cur_span.line,
            self.cur_span.col,
            format!("[{}] {}", self.cur_fn, msg.into()),
        );
        // C11：多文件项目（模块系统/依赖拼接）下 span.file 指向源文件表，
        // 诊断带文件名定位（T-DM1-01：报错误导到 entry 文件）
        if self.cur_span.file != 0 {
            d.file = dyad_syntax::source_file_name(self.cur_span.file);
        }
        self.diags.push(d);
    }

    /// 带相关位置的报告（notes 指向定义处等源头）
    fn report_with_notes(
        &mut self,
        code: &'static str,
        msg: impl Into<String>,
        notes: Vec<dyad_diagnostics::Note>,
    ) {
        if self.quiet {
            return;
        }
        let mut d = dyad_diagnostics::diagnostic(
            code,
            self.cur_span.line,
            self.cur_span.col,
            format!("[{}] {}", self.cur_fn, msg.into()),
        );
        if self.cur_span.file != 0 {
            d.file = dyad_syntax::source_file_name(self.cur_span.file);
        }
        self.diags.push(d.with_notes(notes));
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
        // 同名多形态并存（如 http.get 的可选尾参 headers）；用户 fn 重注册用
        // insert 整表覆盖（REPL 重定义语义）
        self.fns
            .entry(name.into())
            .or_default()
            .push(Scheme { gens, ty });
    }

    fn def_method(
        &mut self,
        recv: &str,
        name: &str,
        n_gens: usize,
        has_self: bool,
        f: impl FnOnce(&mut Checker, &[TyRef]) -> TyRef,
    ) {
        self.def_method_reg(recv, name, n_gens, has_self, true, f);
    }

    /// 仅注册精确类型分派（不进入 method_index 候选池）：用于不透明注入类型。
    /// 自由 Var 接收者按方法名 + 元数在候选池搜索（C2），若把该类方法放进去，
    /// 会与同名同元数的通用方法争抢（如 `Headers.get` 与 `Map.get` 均为 1 元，
    /// `json.parse` 结果上的 `m.get(k)` 会被错误物化为 Headers）。
    fn def_method_exact(
        &mut self,
        recv: &str,
        name: &str,
        n_gens: usize,
        has_self: bool,
        f: impl FnOnce(&mut Checker, &[TyRef]) -> TyRef,
    ) {
        self.def_method_reg(recv, name, n_gens, has_self, false, f);
    }

    fn def_method_reg(
        &mut self,
        recv: &str,
        name: &str,
        n_gens: usize,
        has_self: bool,
        index: bool,
        f: impl FnOnce(&mut Checker, &[TyRef]) -> TyRef,
    ) {
        let gens: Vec<u32> = (0..n_gens).map(|_| self.new_var_id()).collect();
        let vars: Vec<TyRef> = gens.iter().map(|g| Rc::new(Ty::Var(*g))).collect();
        let ty = f(self, &vars);
        let sch = Scheme { gens, ty };
        self.methods.entry(recv.into()).or_default().insert(
            name.into(),
            MethodSig {
                scheme: sch.clone(),
                has_self,
            },
        );
        if index {
            self.method_index.entry(name.into()).or_default().push(sch);
        }
    }

    /// 内建标准预导入（规格 §1.3）：覆盖三示例用到的部分
    fn add_builtins(&mut self) {
        // Ok / Err 构造器
        self.def_fn("Ok", 2, |_c, v| {
            fn_ty(
                vec![v[0].clone()],
                named("Result", vec![v[0].clone(), v[1].clone()]),
            )
        });
        self.def_fn("Err", 2, |_c, v| {
            fn_ty(
                vec![v[1].clone()],
                named("Result", vec![v[0].clone(), v[1].clone()]),
            )
        });
        // zip(List[A], List[B]) -> List[(A, B)]
        self.def_fn("zip", 2, |_c, v| {
            fn_ty(
                vec![
                    named("List", vec![v[0].clone()]),
                    named("List", vec![v[1].clone()]),
                ],
                named("List", vec![tuple_ty(vec![v[0].clone(), v[1].clone()])]),
            )
        });
        self.def_fn("exit", 0, |_c, _v| fn_ty(vec![tint()], tnever()));
        // 测试脚手架（主张 #4 收尾）：断言失败一律 Panic（程序员 bug 契约）；
        // assert_eq 两参数统一为同一类型
        self.def_fn("assert", 0, |_c, _v| fn_ty(vec![tbool()], tunit()));
        self.def_fn("assert_eq", 1, |_c, v| {
            fn_ty(vec![v[0].clone(), v[0].clone()], tunit())
        });
        // 2026-12-19（DM3/DM4 缺口 P1）：值深拷贝（泛型恒等返回；运行时递归复制）
        self.def_fn("deep_clone", 1, |_c, v| {
            fn_ty(vec![v[0].clone()], v[0].clone())
        });
        // 2026-12-19（DM3/DM4 缺口 P1）：请求级 Panic 隔离边界
        self.def_fn("catch_panic", 1, |_c, v| {
            fn_ty(
                vec![fn_ty(vec![], v[0].clone())],
                named("Result", vec![v[0].clone(), tstring()]),
            )
        });
        // range(区间) → 区间（interp 单段内建恒等；for-in 是主要用法）
        self.def_fn("range", 0, |_c, _v| {
            fn_ty(
                vec![named("Range", vec![tint()])],
                named("Range", vec![tint()]),
            )
        });
        for m in ["log.info", "log.warn", "log.error"] {
            self.def_fn(m, 0, |_c, _v| fn_ty(vec![tstring()], tunit()));
        }
        // P1（2026-12-18）：调试输出 print / println（stdout，不写日志缓冲）
        for m in ["print", "println"] {
            self.def_fn(m, 0, |_c, _v| fn_ty(vec![tstring()], tunit()));
        }
        self.def_fn("env.required", 0, |_c, _v| {
            fn_ty(vec![tstring()], tstring())
        });
        self.def_fn("env.get", 0, |_c, _v| {
            fn_ty(vec![tstring()], named("Option", vec![tstring()]))
        });
        self.def_fn("fs.glob", 0, |_c, _v| {
            fn_ty(vec![tstring()], named("List", vec![tstring()]))
        });
        // 谓词语义，不失败（docs/标准库_v1.md §1.2）；must 约束同名（D0109 清单）
        self.def_fn("fs.exists", 0, |_c, _v| fn_ty(vec![tstring()], tbool()));
        self.def_fn("csv.read", 1, |_c, v| {
            fn_ty(
                vec![tstring()],
                named(
                    "Result",
                    vec![
                        named("List", vec![named("Map", vec![tstring(), tstring()])]),
                        v[0].clone(),
                    ],
                ),
            )
        });
        // json（签名契约 docs/标准库_v1.md §2）：值类型 JsonValue 联合别名挂 #9 未落地，
        // v0 以泛型值类型 V 过渡——**C2 批（2026-12-09）改为 V 完全自由、按使用点绑定**：
        // Map 用法（下标/get/keys/insert…）与 List 迭代在使用点物化对应形态，
        // 标量 return 直接 unify（替代 T-DM1-06 期间的"独立小函数+包层提取"规避模式）；
        // stringify 收 V、返回 String，约束（仅收 JsonValue）由运行时执行
        self.def_fn("json.parse", 1, |_c, v| {
            fn_ty(
                vec![tstring()],
                named("Result", vec![v[0].clone(), tstring()]),
            )
        });
        self.def_fn("json.stringify", 1, |_c, v| {
            fn_ty(vec![v[0].clone()], tstring())
        });
        self.def_fn("fs.read", 0, |_c, _v| {
            fn_ty(vec![tstring()], named("Result", vec![tstring(), tstring()]))
        });
        for m in ["fs.write", "fs.append"] {
            self.def_fn(m, 0, |_c, _v| {
                fn_ty(
                    vec![tstring(), tstring()],
                    named("Result", vec![tunit(), tstring()]),
                )
            });
        }
        for m in ["fs.mkdir", "fs.mkdir_all", "fs.remove", "fs.remove_all"] {
            self.def_fn(m, 0, |_c, _v| {
                fn_ty(vec![tstring()], named("Result", vec![tunit(), tstring()]))
            });
        }
        self.def_fn("fs.list", 0, |_c, _v| {
            fn_ty(
                vec![tstring()],
                named("Result", vec![named("List", vec![tstring()]), tstring()]),
            )
        });
        // T-DM1-12：文件字节数（元数据，不读内容）
        self.def_fn("fs.size", 0, |_c, _v| {
            fn_ty(vec![tstring()], named("Result", vec![tint(), tstring()]))
        });
        // fs.rename（P0）：文件/目录重命名/移动；跟随 fs 家族 Err(String) 风格
        self.def_fn("fs.rename", 0, |_c, _v| {
            fn_ty(
                vec![tstring(), tstring()],
                named("Result", vec![tunit(), tstring()]),
            )
        });
        // 2026-12-19（DM3/DM4 缺口 P1）：JsonValue 统一值模型 + 动态访问/遍历 API
        let tjv = || named("JsonValue", vec![]);
        self.def_fn("json.parse_value", 0, |_c, _v| {
            fn_ty(vec![tstring()], named("Result", vec![tjv(), tstring()]))
        });
        self.def_fn("json.kind", 0, |_c, _v| fn_ty(vec![tjv()], tstring()));
        self.def_fn("json.is_null", 0, |_c, _v| fn_ty(vec![tjv()], tbool()));
        self.def_fn("json.get", 0, |_c, _v| {
            fn_ty(vec![tjv(), tstring()], named("Option", vec![tjv()]))
        });
        self.def_fn("json.at", 0, |_c, _v| {
            fn_ty(vec![tjv(), tint()], named("Option", vec![tjv()]))
        });
        self.def_fn("json.has", 0, |_c, _v| {
            fn_ty(vec![tjv(), tstring()], tbool())
        });
        self.def_fn("json.keys", 0, |_c, _v| {
            fn_ty(vec![tjv()], named("List", vec![tstring()]))
        });
        self.def_fn("json.size", 0, |_c, _v| fn_ty(vec![tjv()], tint()));
        self.def_fn("json.as_str", 0, |_c, _v| {
            fn_ty(vec![tjv()], named("Option", vec![tstring()]))
        });
        self.def_fn("json.as_int", 0, |_c, _v| {
            fn_ty(vec![tjv()], named("Option", vec![tint()]))
        });
        self.def_fn("json.as_float", 0, |_c, _v| {
            fn_ty(vec![tjv()], named("Option", vec![tfloat()]))
        });
        self.def_fn("json.as_bool", 0, |_c, _v| {
            fn_ty(vec![tjv()], named("Option", vec![tbool()]))
        });
        self.def_fn("json.as_array", 0, |_c, _v| {
            fn_ty(
                vec![tjv()],
                named(
                    "Option",
                    vec![named("List", vec![named("JsonValue", vec![])])],
                ),
            )
        });
        self.def_fn("json.as_object", 0, |_c, _v| {
            fn_ty(
                vec![tjv()],
                named(
                    "Option",
                    vec![named("Map", vec![tstring(), named("JsonValue", vec![])])],
                ),
            )
        });

        // 2026-12-19（DM3/DM4 缺口 P2）：递归遍历目录下全部文件
        self.def_fn("fs.walk", 0, |_c, _v| {
            fn_ty(
                vec![tstring()],
                named("Result", vec![named("List", vec![tstring()]), tstring()]),
            )
        });
        // 2026-12-19（T-DM4-03）：最小正则/字符串扫描原语
        self.def_fn("regex.is_match", 0, |_c, _v| {
            fn_ty(vec![tstring(), tstring()], tbool())
        });
        self.def_fn("regex.find", 0, |_c, _v| {
            fn_ty(vec![tstring(), tstring()], named("Option", vec![tstring()]))
        });
        self.def_fn("regex.find_all", 0, |_c, _v| {
            fn_ty(vec![tstring(), tstring()], named("List", vec![tstring()]))
        });
        // time 模块（基础内建广度 P0）：mono_ms 为进程内单调毫秒（起点为进程内
        // 首次调用，仅用于差值测量）；unix_ms 为 Unix epoch 毫秒。
        // 时钟值两后端各自读取（时间不可 parity 等值），类型/单调性由 parity 测
        self.def_fn("time.mono_ms", 0, |_c, _v| fn_ty(vec![], tint()));
        self.def_fn("time.unix_ms", 0, |_c, _v| fn_ty(vec![], tint()));
        // P2（2026-12-18）：跨平台当前进程常驻内存（kB；不可用返回 -1）
        self.def_fn("process.rss_kb", 0, |_c, _v| fn_ty(vec![], tint()));
        // T-DM1-12：微秒分辨率（<1 ms 性能门禁）；语义同毫秒版，仅单位不同
        self.def_fn("time.mono_us", 0, |_c, _v| fn_ty(vec![], tint()));
        self.def_fn("time.unix_us", 0, |_c, _v| fn_ty(vec![], tint()));
        // 2026-12-19（DM3/DM4 缺口 P1）：阻塞休眠（Duration → Unit）
        self.def_fn("time.sleep", 0, |_c, _v| fn_ty(vec![tduration()], tunit()));
        // math 模块（P0）：除 pow/min/max 双参外全部 Float→Float；ln x≤0 / sqrt x<0
        // 运行时 Panic（文案两后端逐字一致 → parity 锁）
        for m in [
            "math.exp",
            "math.ln",
            "math.sqrt",
            "math.abs",
            "math.floor",
            "math.ceil",
        ] {
            self.def_fn(m, 0, |_c, _v| fn_ty(vec![tfloat()], tfloat()));
        }
        self.def_fn("math.pow", 0, |_c, _v| {
            fn_ty(vec![tfloat(), tfloat()], tfloat())
        });
        self.def_fn("math.min", 0, |_c, _v| {
            fn_ty(vec![tfloat(), tfloat()], tfloat())
        });
        self.def_fn("math.max", 0, |_c, _v| {
            fn_ty(vec![tfloat(), tfloat()], tfloat())
        });
        // 2026-12-19（DM3/DM4 缺口 P1）：Float 向量点积/余弦
        for m in ["math.dot", "math.cosine"] {
            self.def_fn(m, 0, |_c, _v| {
                fn_ty(
                    vec![named("List", vec![tfloat()]), named("List", vec![tfloat()])],
                    tfloat(),
                )
            });
        }
        // 2026-12-19（RFC-0014）：f32/typed array/axpy 数值热路径原语
        self.def_fn("math.f32", 0, |_c, _v| fn_ty(vec![tfloat()], tfloat()));
        self.def_fn("math.axpy", 0, |_c, _v| {
            fn_ty(
                vec![
                    named("List", vec![tfloat()]),
                    named("List", vec![tfloat()]),
                    tfloat(),
                ],
                named("List", vec![tfloat()]),
            )
        });
        for m in ["math.dot_f32", "math.cosine_f32"] {
            self.def_fn(m, 0, |_c, _v| {
                fn_ty(
                    vec![named("Float32Array", vec![]), named("Float32Array", vec![])],
                    tfloat(),
                )
            });
        }
        self.def_fn("Float32Array", 0, |_c, _v| {
            fn_ty(
                vec![named("List", vec![tfloat()])],
                named("Float32Array", vec![]),
            )
        });
        self.def_method_exact("Float32Array", "len", 0, true, |_c, _v| {
            fn_ty(vec![named("Float32Array", vec![])], tint())
        });
        self.def_method_exact("Float32Array", "get", 0, true, |_c, _v| {
            fn_ty(vec![named("Float32Array", vec![]), tint()], tfloat())
        });
        self.def_method_exact("Float32Array", "set", 0, true, |_c, _v| {
            fn_ty(
                vec![named("Float32Array", vec![]), tint(), tfloat()],
                tunit(),
            )
        });
        self.def_method_exact("Float32Array", "push", 0, true, |_c, _v| {
            fn_ty(vec![named("Float32Array", vec![]), tfloat()], tunit())
        });
        self.def_method_exact("Float32Array", "to_list", 0, true, |_c, _v| {
            fn_ty(
                vec![named("Float32Array", vec![])],
                named("List", vec![tfloat()]),
            )
        });
        self.def_method_exact("Float32Array", "axpy", 0, true, |_c, _v| {
            fn_ty(
                vec![
                    named("Float32Array", vec![]),
                    named("Float32Array", vec![]),
                    tfloat(),
                ],
                tunit(),
            )
        });
        // 2026-12-19（RFC-0017）：Bytes 字节序列 + CRC32/varint/位域原语
        self.def_fn("Bytes", 0, |_c, _v| {
            fn_ty(vec![named("List", vec![tint()])], named("Bytes", vec![]))
        });
        let tb = || named("Bytes", vec![]);
        self.def_method_exact("Bytes", "len", 0, true, |_c, _v| fn_ty(vec![tb()], tint()));
        self.def_method_exact("Bytes", "get", 0, true, |_c, _v| {
            fn_ty(vec![tb(), tint()], tint())
        });
        self.def_method_exact("Bytes", "set", 0, true, |_c, _v| {
            fn_ty(vec![tb(), tint(), tint()], tunit())
        });
        self.def_method_exact("Bytes", "push", 0, true, |_c, _v| {
            fn_ty(vec![tb(), tint()], tunit())
        });
        self.def_method_exact("Bytes", "to_list", 0, true, |_c, _v| {
            fn_ty(vec![tb()], named("List", vec![tint()]))
        });
        self.def_method_exact("Bytes", "slice", 0, true, |_c, _v| {
            fn_ty(vec![tb(), tint(), tint()], tb())
        });
        self.def_fn("bytes.crc32", 0, |_c, _v| fn_ty(vec![tb()], tint()));
        self.def_fn("bytes.varint_encode", 0, |_c, _v| fn_ty(vec![tint()], tb()));
        self.def_fn("bytes.varint_decode", 0, |_c, _v| {
            fn_ty(
                vec![tb(), tint()],
                named("Result", vec![tuple_ty(vec![tint(), tint()]), tstring()]),
            )
        });
        self.def_fn("bytes.get_bits", 0, |_c, _v| {
            fn_ty(vec![tb(), tint(), tint()], tint())
        });
        self.def_fn("bytes.set_bits", 0, |_c, _v| {
            fn_ty(vec![tb(), tint(), tint(), tint()], tunit())
        });
        // io 模块（P0）：stdin 一行（去尾部换行）；EOF → None。
        // 输入流进程级共享，不进 parity 等值（CLI e2e 管道测试覆盖）
        self.def_fn("io.stdin_line", 0, |_c, _v| {
            fn_ty(vec![], named("Option", vec![tstring()]))
        });
        self.def_fn("Semaphore", 0, |_c, _v| {
            fn_ty(vec![tint()], named("Semaphore", vec![]))
        });

        // Channel[T]（示例 4 / 决策 #12，docs/标准库_v1.md §5.1）：
        // Channel[T](cap: Int) -> Channel[T]；cap=0 rendezvous / cap≥1 缓冲
        self.def_fn("Channel", 1, |_c, v| {
            fn_ty(vec![tint()], named("Channel", vec![v[0].clone()]))
        });
        self.def_method("Channel", "send", 1, true, |_c, v| {
            fn_ty(
                vec![named("Channel", vec![v[0].clone()]), v[0].clone()],
                tunit(),
            )
        });
        self.def_method("Channel", "recv", 1, true, |_c, v| {
            fn_ty(
                vec![named("Channel", vec![v[0].clone()])],
                named("Result", vec![v[0].clone(), named("ChannelClosed", vec![])]),
            )
        });
        self.def_method("Channel", "close", 1, true, |_c, v| {
            fn_ty(vec![named("Channel", vec![v[0].clone()])], tunit())
        });
        // T-DM1-07：非阻塞发送尝试（满/无就绪接收方 → false；已关闭 → Panic）
        self.def_method("Channel", "try_send", 1, true, |_c, v| {
            fn_ty(
                vec![named("Channel", vec![v[0].clone()]), v[0].clone()],
                tbool(),
            )
        });

        // Mutex[T]（决策 #13，docs/标准库_v1.md §5.2）：guard 模式——
        // lock → MutexGuard（defer guard.unlock() 成对）；guard.v 直取内值
        self.def_fn("Mutex", 1, |_c, v| {
            fn_ty(vec![v[0].clone()], named("Mutex", vec![v[0].clone()]))
        });
        self.def_method("Mutex", "lock", 1, true, |_c, v| {
            fn_ty(
                vec![named("Mutex", vec![v[0].clone()])],
                named("MutexGuard", vec![v[0].clone()]),
            )
        });
        self.def_method("MutexGuard", "unlock", 1, true, |_c, v| {
            fn_ty(vec![named("MutexGuard", vec![v[0].clone()])], tunit())
        });

        // 2026-12-19（DM3/DM4 缺口 P1）：JsonValue 内建枚举（统一 JSON 值模型）
        // 挂入 enums 表：match 穷尽性/变体模式/变体表达式三路复用
        self.enums.insert(
            "JsonValue".into(),
            vec![
                ("Null".into(), vec![]),
                ("Bool".into(), vec![tbool()]),
                ("Int".into(), vec![tint()]),
                ("Float".into(), vec![tfloat()]),
                ("Str".into(), vec![tstring()]),
                (
                    "Array".into(),
                    vec![named("List", vec![named("JsonValue", vec![])])],
                ),
                (
                    "Object".into(),
                    vec![named("Map", vec![tstring(), named("JsonValue", vec![])])],
                ),
            ],
        );
        // 任务树观测（决策 #15，docs/标准库_v1.md §5.3）：TaskStatus 内建枚举
        // （挂入 enums 表：match 穷尽性/变体模式/变体表达式三路复用）
        self.enums.insert(
            "TaskStatus".into(),
            vec![
                ("Running".into(), vec![]),
                ("Blocked".into(), vec![]),
                ("Done".into(), vec![]),
                ("Failed".into(), vec![]),
                ("Cancelled".into(), vec![]),
            ],
        );
        self.def_method("Task", "status", 2, true, |_c, v| {
            fn_ty(
                vec![named("Task", vec![v[0].clone(), v[1].clone()])],
                named("TaskStatus", vec![]),
            )
        });
        self.def_fn("concurrent.dump", 0, |_c, _v| fn_ty(vec![], tstring()));

        // http server（docs/标准库_v1.md §4.1~4.3，v1 仅 interp 后端）：
        // Server[S](addr: String, state: S) -> Server[S]；run -> Never。
        // handler 形参不做具体签名（装配按形参类型驱动），声明为泛型 var 与实参单化
        self.def_fn("Server", 1, |_c, v| {
            fn_ty(
                vec![tstring(), v[0].clone()],
                named("Server", vec![v[0].clone()]),
            )
        });
        for m in ["get", "post", "put", "delete"] {
            self.def_method("Server", m, 2, true, |_c, v| {
                fn_ty(
                    vec![named("Server", vec![v[0].clone()]), tstring(), v[1].clone()],
                    tunit(),
                )
            });
        }
        self.def_method("Server", "run", 1, true, |_c, v| {
            fn_ty(vec![named("Server", vec![v[0].clone()])], tnever())
        });
        // RFC-0010：请求头不透明视图（handler 形参类型）。get 大小写不敏感，
        // 重复头返回首个；all 保序返回全部同名值；names 按首次出现去重。
        // 仅精确分派：Headers 只能由装配注入，不参与自由 Var 候选搜索（见 def_method_exact）
        self.def_method_exact("Headers", "get", 0, true, |_c, _v| {
            fn_ty(
                vec![named("Headers", vec![]), tstring()],
                named("Option", vec![tstring()]),
            )
        });
        self.def_method_exact("Headers", "has", 0, true, |_c, _v| {
            fn_ty(vec![named("Headers", vec![]), tstring()], tbool())
        });
        self.def_method_exact("Headers", "all", 0, true, |_c, _v| {
            fn_ty(
                vec![named("Headers", vec![]), tstring()],
                named("List", vec![tstring()]),
            )
        });
        self.def_method_exact("Headers", "names", 0, true, |_c, _v| {
            fn_ty(
                vec![named("Headers", vec![])],
                named("List", vec![tstring()]),
            )
        });

        // http client（docs/标准库_v1.md §4.4）：连接失败/DNS → Err(String)；
        // 非 2xx 不是错误（status() 是数据）。Status 枚举本体由用户程序声明（§4.3）。
        // 可选尾参 headers（待办 #21）：Map[String, String]，双形态并存按实参
        // 个数选形（fns 表 Vec 化）
        for m in ["http.get", "http.delete"] {
            self.def_fn(m, 0, |_c, _v| {
                fn_ty(
                    vec![tstring()],
                    named("Result", vec![named("Response", vec![]), tstring()]),
                )
            });
            self.def_fn(m, 0, |_c, _v| {
                fn_ty(
                    vec![tstring(), named("Map", vec![tstring(), tstring()])],
                    named("Result", vec![named("Response", vec![]), tstring()]),
                )
            });
        }
        for m in ["http.post", "http.put"] {
            self.def_fn(m, 0, |_c, _v| {
                fn_ty(
                    vec![tstring(), tstring()],
                    named("Result", vec![named("Response", vec![]), tstring()]),
                )
            });
            self.def_fn(m, 0, |_c, _v| {
                fn_ty(
                    vec![
                        tstring(),
                        tstring(),
                        named("Map", vec![tstring(), tstring()]),
                    ],
                    named("Result", vec![named("Response", vec![]), tstring()]),
                )
            });
        }
        self.def_method("Response", "status", 0, true, |_c, _v| {
            fn_ty(vec![named("Response", vec![])], named("Status", vec![]))
        });
        self.def_method("Response", "body", 0, true, |_c, _v| {
            fn_ty(vec![named("Response", vec![])], tstring())
        });
        // json() = json.parse 的便捷入口（§2 顶层限定同：C2 批 V 自由、按使用点绑定）
        self.def_method("Response", "json", 1, true, |_c, v| {
            fn_ty(
                vec![named("Response", vec![])],
                named("Result", vec![v[0].clone(), tstring()]),
            )
        });

        // 方法表
        self.def_method("String", "len", 0, true, |_c, _v| {
            fn_ty(vec![tstring()], tint())
        });
        // Float.to_int（2026-12-10）：截断向零（对齐 Rust `as i64`；NaN → 0，
        // 溢出饱和），不引入新语法，故按无争议小项直接定案
        self.def_method("Float", "to_int", 0, true, |_c, _v| {
            fn_ty(vec![tfloat()], tint())
        });
        // T-DM1-12：UTF-8 字节数（len 为字符数）
        self.def_method("String", "byte_len", 0, true, |_c, _v| {
            fn_ty(vec![tstring()], tint())
        });
        // String 方法广度（待办 #22，2026-12-02）：find 下标为字符语义（同 len）
        self.def_method("String", "contains", 1, true, |_c, _v| {
            fn_ty(vec![tstring(), tstring()], tbool())
        });
        self.def_method("String", "find", 1, true, |_c, _v| {
            fn_ty(vec![tstring(), tstring()], named("Option", vec![tint()]))
        });
        self.def_method("String", "trim", 0, true, |_c, _v| {
            fn_ty(vec![tstring()], tstring())
        });
        self.def_method("String", "split", 1, true, |_c, _v| {
            fn_ty(vec![tstring(), tstring()], named("List", vec![tstring()]))
        });
        self.def_method("String", "replace", 2, true, |_c, _v| {
            fn_ty(vec![tstring(), tstring(), tstring()], tstring())
        });
        // String.codepoints（P0）：按 Unicode 码点拆分（"中" → [20013]）
        self.def_method("String", "codepoints", 0, true, |_c, _v| {
            fn_ty(vec![tstring()], named("List", vec![tint()]))
        });
        // String.parse_float（C5 批）：字符串解析为 Float（先 trim 再按 f64 严格解析）；
        // 非法 → Err(String)（替代 T-DM1-06 逐段 json.parse 绕行）
        self.def_method("String", "parse_float", 0, true, |_c, _v| {
            fn_ty(vec![tstring()], named("Result", vec![tfloat(), tstring()]))
        });
        // P1（2026-12-18）：String.parse_int / starts_with / ends_with / slice + Int.chr
        self.def_method("String", "parse_int", 0, true, |_c, _v| {
            fn_ty(vec![tstring()], named("Result", vec![tint(), tstring()]))
        });
        self.def_method("String", "starts_with", 1, true, |_c, _v| {
            fn_ty(vec![tstring(), tstring()], tbool())
        });
        self.def_method("String", "ends_with", 1, true, |_c, _v| {
            fn_ty(vec![tstring(), tstring()], tbool())
        });
        self.def_method("String", "slice", 2, true, |_c, _v| {
            fn_ty(vec![tstring(), tint(), tint()], tstring())
        });
        self.def_method("Int", "chr", 0, true, |_c, _v| {
            fn_ty(vec![tint()], tstring())
        });
        self.def_method("List", "len", 1, true, |_c, v| {
            fn_ty(vec![named("List", vec![v[0].clone()])], tint())
        });
        self.def_method("List", "push", 1, true, |_c, v| {
            fn_ty(
                vec![named("List", vec![v[0].clone()]), v[0].clone()],
                tunit(),
            )
        });
        // List.pop / remove（C3 批 2026-12-09）：就地移除并返回元素（引用语义）；
        // 空表/越界 → 运行时 Panic（程序员 bug 契约，同 Map 裸索引缺键）
        self.def_method("List", "pop", 1, true, |_c, v| {
            fn_ty(vec![named("List", vec![v[0].clone()])], v[0].clone())
        });
        self.def_method("List", "remove", 1, true, |_c, v| {
            fn_ty(
                vec![named("List", vec![v[0].clone()]), tint()],
                v[0].clone(),
            )
        });
        // List.insert（C3 批 2026-12-09）：下标 i 处插入（右侧右移，就地更新）；
        // i == len 合法即尾部追加；越界/负数 → 运行时 Panic（同 remove 口径）
        self.def_method("List", "insert", 1, true, |_c, v| {
            fn_ty(
                vec![named("List", vec![v[0].clone()]), tint(), v[0].clone()],
                tunit(),
            )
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
        // List.fold / sum（2026-12-10，无争议小项）：fold 泛型累加器 U；
        // sum 仅 Int/Float 元素（混合按 Float，空表 → Int 0，非数值 → Panic）
        self.def_method("List", "fold", 2, true, |_c, v| {
            fn_ty(
                vec![
                    named("List", vec![v[0].clone()]),
                    v[1].clone(),
                    fn_ty(vec![v[1].clone(), v[0].clone()], v[1].clone()),
                ],
                v[1].clone(),
            )
        });
        self.def_method("List", "sum", 1, true, |_c, v| {
            fn_ty(vec![named("List", vec![v[0].clone()])], v[0].clone())
        });
        // List.sort / sort_by（P0）：就地升序稳定排序（Int/Float/String/Bool 元素，
        // 混合不可比较 → 运行时 Panic，文案 parity 锁）；cmp 返回负数 → a 在前
        self.def_method("List", "sort", 1, true, |_c, v| {
            fn_ty(vec![named("List", vec![v[0].clone()])], tunit())
        });
        self.def_method("List", "sort_by", 1, true, |_c, v| {
            fn_ty(
                vec![
                    named("List", vec![v[0].clone()]),
                    fn_ty(vec![v[0].clone(), v[0].clone()], tint()),
                ],
                tunit(),
            )
        });
        // Map[K, V].get(k: K) -> Option[V]（缺键 None；m[key] 索引缺键仍 Panic）
        self.def_method("Map", "get", 2, true, |_c, v| {
            fn_ty(
                vec![named("Map", vec![v[0].clone(), v[1].clone()]), v[0].clone()],
                named("Option", vec![v[1].clone()]),
            )
        });
        // Map 迭代访问器（P0）：底层 BTreeMap，keys/values/items 同为按键升序
        // （确定性序，契约注明）；RFC-0015 起泛型键 K 随接收者类型推导
        self.def_method("Map", "keys", 2, true, |_c, v| {
            fn_ty(
                vec![named("Map", vec![v[0].clone(), v[1].clone()])],
                named("List", vec![v[0].clone()]),
            )
        });
        self.def_method("Map", "values", 2, true, |_c, v| {
            fn_ty(
                vec![named("Map", vec![v[0].clone(), v[1].clone()])],
                named("List", vec![v[1].clone()]),
            )
        });
        self.def_method("Map", "items", 2, true, |_c, v| {
            fn_ty(
                vec![named("Map", vec![v[0].clone(), v[1].clone()])],
                named("List", vec![tuple_ty(vec![v[0].clone(), v[1].clone()])]),
            )
        });
        self.def_method("Map", "size", 2, true, |_c, v| {
            fn_ty(vec![named("Map", vec![v[0].clone(), v[1].clone()])], tint())
        });
        // Map.insert(k, v) -> Bool（C1 批）：插入或覆盖（引用语义，就地更新），
        // 返回是否新增键（已有键覆盖返回 false）；与 keys/items 同为按键升序确定性
        self.def_method("Map", "insert", 3, true, |_c, v| {
            fn_ty(
                vec![
                    named("Map", vec![v[0].clone(), v[1].clone()]),
                    v[0].clone(),
                    v[1].clone(),
                ],
                tbool(),
            )
        });
        // Map.remove(k) -> Bool（C1 批）：删除键，返回是否存在（不存在返回 false 不报错）
        self.def_method("Map", "remove", 2, true, |_c, v| {
            fn_ty(
                vec![named("Map", vec![v[0].clone(), v[1].clone()]), v[0].clone()],
                tbool(),
            )
        });
        self.def_method("Task", "join", 2, true, |_c, v| {
            fn_ty(
                vec![named("Task", vec![v[0].clone(), v[1].clone()])],
                named(
                    "Result",
                    vec![v[0].clone(), named("JoinError", vec![v[1].clone()])],
                ),
            )
        });
        self.def_method("Task", "join_timeout", 2, true, |_c, v| {
            fn_ty(
                vec![named("Task", vec![v[0].clone(), v[1].clone()]), tduration()],
                named(
                    "Result",
                    vec![v[0].clone(), named("JoinError", vec![v[1].clone()])],
                ),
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
        let map: HashMap<u32, TyRef> = sch.gens.iter().map(|g| (*g, self.fresh_var())).collect();
        self.rebuild(&sch.ty, &map)
    }

    fn rebuild(&self, t: &TyRef, map: &HashMap<u32, TyRef>) -> TyRef {
        match &**t {
            Ty::Var(id) => map.get(id).cloned().unwrap_or_else(|| t.clone()),
            Ty::Named { name, args } => {
                named(name, args.iter().map(|a| self.rebuild(a, map)).collect())
            }
            Ty::Tuple(ts) => tuple_ty(ts.iter().map(|a| self.rebuild(a, map)).collect()),
            Ty::Fn { params, ret } => fn_ty(
                params.iter().map(|a| self.rebuild(a, map)).collect(),
                self.rebuild(ret, map),
            ),
            _ => t.clone(),
        }
    }

    /// AST 类型表达式 → Ty
    /// 显式类型实参：与调用结果中同名类型的参数逐位统一（如 `Channel[Int](1)`）。
    /// 仅当结果为具名类型且实参数量吻合时生效；否则保持既有推断行为。
    fn apply_explicit_type_args(&mut self, t: TyRef, type_args: &[Type]) -> TyRef {
        if type_args.is_empty() {
            return t;
        }
        let tr = self.resolve(&t);
        if let Ty::Named { args: targs, .. } = &*tr {
            if targs.len() == type_args.len() {
                for (a, ta) in targs.iter().zip(type_args) {
                    let want = self.conv_type(ta);
                    if let Err((got, exp)) = self.sub.unify(a, &want) {
                        self.mismatch("显式类型实参与推断结果不一致", &exp, &got);
                    }
                }
            }
        }
        t
    }

    fn check_map_key_ty(&mut self, ty: &TyRef) {
        let r = self.resolve(ty);
        match &*r {
            Ty::String | Ty::Int | Ty::Bool | Ty::Float | Ty::Var(_) | Ty::Unknown => {}
            _ => self.report(
                "D0101",
                format!(
                    "Map 键类型仅支持 String/Int/Bool/Float，得到 {}",
                    ty_display(&r)
                ),
            ),
        }
    }

    fn conv_type(&mut self, t: &Type) -> TyRef {
        match t {
            Type::Path { path, args } => {
                let args: Vec<TyRef> = args.iter().map(|a| self.conv_type(a)).collect();
                if path.len() == 1 && path[0] == "Map" && args.len() == 2 {
                    self.check_map_key_ty(&args[0]);
                }
                if path.len() == 1 && args.is_empty() {
                    // 泛型参数名（决策 #9 无界 / RFC-0008 impl 级）：由内向外查找，
                    // 方法级 type_params 可遮蔽 impl / struct 的类型参数
                    if let Some(v) = self
                        .gen_scopes
                        .iter()
                        .rev()
                        .find_map(|s| s.get(&path[0]).cloned())
                    {
                        return v;
                    }
                    match path[0].as_str() {
                        "Int" => return tint(),
                        "Float" => return tfloat(),
                        "Bool" => return tbool(),
                        "String" => return tstring(),
                        "Duration" => return tduration(),
                        "Py" => return tpy(),
                        // C14：Unit 类型注解（T-DM1-02：`()` 归一 Unit 后，
                        // `Result[Unit, E]` 写路径成立；此前 Unit 落 Named 宽容
                        // 与推断的 Ty::Unit 不 unify）
                        "Unit" => return tunit(),
                        _ => {}
                    }
                }
                // Option[X] 与 X? 等价，同样做叠用检查
                if path.len() == 1 && path[0].as_str() == "Option" && args.len() == 1 {
                    return self.conv_option(args.into_iter().next().unwrap());
                }
                // 未知类型名 D0102（2026-11-11 收紧）：单段名参与判定，
                // 无 .dyi 注册表时保持宽容（FFI 环境类型名如 Tensor 无法静态识别）；
                // 模块作用域（模块系统 v0）追加专查：跨文件声明的类型名须在过滤集内
                // （堵私有类型泄漏；FFI 类型不在 declared_types，不受影响）
                if path.len() == 1 && !self.dyi.is_empty() {
                    let n = &path[0];
                    let known = matches!(
                        n.as_str(),
                        "Int"
                            | "Float"
                            | "Bool"
                            | "String"
                            | "Duration"
                            | "Py"
                            | "List"
                            | "Map"
                            | "Task"
                            | "Option"
                            | "Result"
                            | "Range"
                            | "JoinError"
                            | "Semaphore"
                            | "Permit"
                            | "Channel"
                            | "Float32Array"
                            | "Bytes"
                            | "ChannelClosed"
                            | "Mutex"
                            | "MutexGuard"
                            | "TaskStatus"
                            | "JsonValue"
                            | "PyError"
                            | "Server"
                            | "Response"
                            | "Headers"
                            | "Unit"
                    ) || self.declared_types.contains(n)
                        || self.externals.contains(n)
                        || self.dyi_classes.contains(n);
                    if !known || !self.name_in_scope(n) {
                        self.report("D0102", format!("未知类型名 `{n}`"));
                    }
                } else if path.len() == 1
                    && self.declared_types.contains(&path[0])
                    && !self.name_in_scope(&path[0])
                {
                    self.report("D0102", format!("未知类型名 `{}`", path[0]));
                } else if path.len() > 1 && !self.name_in_scope(&path[0]) {
                    // 模块作用域（模块系统 v0）：多段类型路径首段须可见
                    self.report("D0102", format!("未知类型名 `{}`", path[0]));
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

    /// must 约束定义校验（D0109）：内建清单 + 参数个数 + format 格式名。
    /// 约束的运行时执行在 interp（struct 构造与字段赋值时触发）。
    fn check_must_def(&mut self, sname: &str, fname: &str, c: &dyad_syntax::Constraint) {
        use dyad_syntax::Expr as E;
        // 内建约束清单（决策 #5 定案）：(名, 最少参数, 最多参数)
        const BUILTIN: &[(&str, usize, usize)] = &[
            ("len", 1, 1),
            ("range", 1, 1),
            ("min", 1, 1),
            ("max", 1, 1),
            ("one_of", 1, usize::MAX),
            ("format", 1, 1),
            ("fs.exists", 0, 0),
        ];
        let op = c.path.join(".");
        let Some((_, lo, hi)) = BUILTIN.iter().find(|(n, _, _)| *n == op) else {
            self.report(
                "D0109",
                format!("struct {sname} 字段 {fname}：未知 must 约束 {op}"),
            );
            return;
        };
        if c.args.len() < *lo || c.args.len() > *hi {
            let range = if lo == hi {
                lo.to_string()
            } else {
                format!("{lo}..={hi}")
            };
            self.report(
                "D0109",
                format!(
                    "struct {sname} 字段 {fname}：must {op} 参数个数应为 {range}，得到 {}",
                    c.args.len()
                ),
            );
            return;
        }
        if op == "format" {
            // 格式名：裸标识符 format(Email)（Path）或字符串字面量 format("Email")
            let name = match c.args.first() {
                Some(E::Path { segs, .. }) if segs.len() == 1 => Some(segs[0].clone()),
                Some(E::Str { parts, .. })
                    if matches!(parts.as_slice(), [dyad_syntax::StrPart::Lit(_)]) =>
                {
                    match &parts[0] {
                        dyad_syntax::StrPart::Lit(s) => Some(s.clone()),
                        _ => None,
                    }
                }
                _ => None,
            };
            match name {
                Some(n) if n == "Email" || n == "Url" => {}
                Some(n) => self.report(
                    "D0109",
                    format!("未知格式约束 format({n})：内建格式仅 Email / Url"),
                ),
                None => self.report(
                    "D0109",
                    format!(
                        "struct {sname} 字段 {fname}：format 参数应为格式名（如 format(Email)）"
                    ),
                ),
            }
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
        // 第零遍：收集本文件声明的类型名（struct/enum），供未知类型名 D0102 判定；
        // 先于第一遍——struct 字段可引用文件后部声明的类型
        for item in &prog.items {
            match item {
                Item::Struct(s) => {
                    self.declared_types.insert(s.name.clone());
                }
                Item::Enum(e) => {
                    self.declared_types.insert(e.name.clone());
                }
                _ => {}
            }
        }
        // 第一遍：收集声明（函数互调、impl 方法表、struct/enum）
        for item in &prog.items {
            match item {
                Item::Struct(s) => {
                    self.structs.insert(
                        s.name.clone(),
                        StructInfo {
                            type_params: s.type_params.clone(),
                            fields: s
                                .fields
                                .iter()
                                .map(|f| (f.name.clone(), f.ty.clone()))
                                .collect(),
                        },
                    );
                    // 字段类型静态校验（D0102 等）：类型参数入作用域，避免误报未知类型
                    let _ = self.push_gen_scope(&s.type_params);
                    for f in &s.fields {
                        self.conv_type(&f.ty);
                    }
                    self.gen_scopes.pop();
                    // must 约束定义校验（D0109）：名字与参数个数、format 格式名；
                    // 有约束的 struct 记入 must_structs（http 装配的 body 判据）
                    let saved_fn = self.cur_fn.clone();
                    self.cur_fn = s.name.clone();
                    let saved_span = self.cur_span;
                    self.cur_span = s.span;
                    for f in &s.fields {
                        for c in &f.constraints {
                            self.check_must_def(&s.name, &f.name, c);
                        }
                    }
                    self.cur_fn = saved_fn;
                    self.cur_span = saved_span;
                    if s.fields.iter().any(|f| !f.constraints.is_empty()) {
                        self.must_structs.insert(s.name.clone());
                    }
                }
                Item::Enum(e) => {
                    let variants = e
                        .variants
                        .iter()
                        .map(|v| {
                            let tys = if v.fields.is_empty() {
                                v.payload.iter().map(|t| self.conv_type(t)).collect()
                            } else {
                                v.fields.iter().map(|f| self.conv_type(&f.ty)).collect()
                            };
                            (v.name.clone(), tys)
                        })
                        .collect();
                    self.enums.insert(e.name.clone(), variants);
                    self.enum_spans.insert(e.name.clone(), e.span);
                    // RFC-0007：登记命名字段；检重复字段名（D0101）
                    let saved_span = self.cur_span;
                    self.cur_span = e.span;
                    let mut field_map = HashMap::new();
                    for v in &e.variants {
                        if !v.fields.is_empty() {
                            let mut names = Vec::new();
                            for f in &v.fields {
                                if names.iter().any(|n| n == &f.name) {
                                    self.report(
                                        "D0101",
                                        format!(
                                            "enum {} 变体 {} 字段名重复：{}",
                                            e.name, v.name, f.name
                                        ),
                                    );
                                }
                                names.push(f.name.clone());
                            }
                            field_map.insert(v.name.clone(), names);
                        }
                    }
                    self.cur_span = saved_span;
                    self.enum_fields.insert(e.name.clone(), field_map);
                }
                Item::Fn(f) => {
                    self.cur_span = f.span;
                    // D0116：test_ 前缀函数是测试入口（dyad test 以无参调用发现
                    // 并逐个隔离运行），带参数无法被测试运行器调用
                    if f.name.starts_with("test_") && !f.params.is_empty() {
                        self.cur_fn = f.name.clone();
                        self.report_with_notes(
                            "D0116",
                            "测试函数不应声明参数（dyad test 以无参方式调用 test_ 前缀函数）",
                            vec![dyad_diagnostics::Note {
                                line: f.span.line,
                                col: f.span.col,
                                message: "去掉参数列表；测试需要的外部状态在函数体内自行构造（每个测试用全新运行时实例隔离运行）"
                                    .into(),
                            }],
                        );
                        self.cur_fn = String::new();
                    }
                    let sch = self.fn_scheme(f, None, None, &[]);
                    // 用户 fn 重定义覆盖（REPL 语义）：整表 insert
                    self.fns.insert(f.name.clone(), vec![sch]);
                    // http server 装配校验（D0112）需要形参名/类型/默认值（Ty 不保名）
                    self.fn_params.insert(
                        f.name.clone(),
                        f.params
                            .iter()
                            .filter(|p| !p.self_)
                            .map(|p| (p.name.clone(), p.ty.clone(), p.default.is_some()))
                            .collect(),
                    );
                }
                Item::Impl(im) => self.collect_impl(im),
                Item::Use(u) => {
                    // FFI：use py.<模块> [as 别名] → 注册 py 模块绑定（决策 #16）
                    if u.is_py && u.path.len() >= 2 {
                        let alias = u
                            .alias
                            .clone()
                            .unwrap_or_else(|| u.path.last().cloned().unwrap_or_default());
                        let module = u.path[1..].join(".");
                        self.py_modules.insert(alias, module);
                    } else if !u.is_py {
                        // 非 py use：登记外部符号（v0 无模块系统，use 行作为
                        // 外部依赖标注；外部符号按未知类型宽容，不触发 D0102）
                        match &u.selective {
                            Some(names) => {
                                for n in names {
                                    self.externals.insert(n.clone());
                                }
                            }
                            None => {
                                if let Some(last) = u.path.last() {
                                    self.externals.insert(last.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        // 第二遍：逐函数检查函数体
        for item in &prog.items {
            match item {
                Item::Fn(f) => self.check_fn(f, None, None),
                Item::Impl(im) => {
                    let (self_ty, scope) = match &im.target {
                        ImplTarget::Inherent { name, type_args } => {
                            let (t, s, _) = self.impl_self_ty(name, type_args);
                            (Some(t), Some(s))
                        }
                        ImplTarget::From { .. } => (None, None),
                    };
                    for f in &im.fns {
                        self.check_fn(f, self_ty.clone(), scope.as_ref());
                    }
                }
                _ => {}
            }
        }
        // RFC-0015：空 Map 字面量 `{}` 的键/值类型变量在收尾时任一仍未绑定
        // → 缺类型上下文（注解/实参/返回类型），报 D0122 并给出改写建议
        for (sp, k, v, fname) in std::mem::take(&mut self.empty_maps) {
            let kr = self.resolve(&k);
            let vr = self.resolve(&v);
            if matches!(&*kr, Ty::Var(_)) || matches!(&*vr, Ty::Var(_)) {
                let saved_span = self.cur_span;
                let saved_fn = self.cur_fn.clone();
                self.cur_span = sp;
                self.cur_fn = fname;
                self.report(
                    "D0122",
                    "空 Map 字面量 `{}` 缺少类型上下文：请写 `let m: Map[K, V] = {}`（K 为 String/Int/Bool/Float），或作为带 Map 参数的实参/返回值",
                );
                self.cur_span = saved_span;
                self.cur_fn = saved_fn;
            } else {
                self.check_map_key_ty(&kr);
            }
        }
    }

    fn fn_scheme(
        &mut self,
        f: &FnDef,
        self_ty: Option<&TyRef>,
        impl_scope: Option<&HashMap<String, TyRef>>,
        impl_gens: &[u32],
    ) -> Scheme {
        // impl 级类型参数（RFC-0008）：`impl Box[T]` 的 T 在方法签名中可见
        if let Some(sc) = impl_scope {
            self.gen_scopes.push(sc.clone());
        }
        // 用户 fn 泛型（决策 #9 无界定案）：type_params → 类型变量，签名实例化统一
        let mut gens = self.push_gen_scope(&f.type_params);
        // impl 隐式泛型变量并入 gens：每次调用实例化出新变量
        gens.extend_from_slice(impl_gens);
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
        self.gen_scopes.pop();
        if impl_scope.is_some() {
            self.gen_scopes.pop();
        }
        Scheme {
            gens,
            ty: fn_ty(params, ret),
        }
    }

    /// impl 自类型与隐式泛型作用域（RFC-0008）：
    /// `impl Box[T]` 中与 struct 类型参数同名的裸类型名视为隐式泛型变量；
    /// `impl Box[Int]` 等具体实参照常转换。返回 (自类型, 类型参数作用域, 隐式泛型变量 id)，
    /// 后者须并入方法方案 gens，调用点每次实例化才会换成新变量（多实例复用同一方法）。
    fn impl_self_ty(
        &mut self,
        name: &str,
        type_args: &[Type],
    ) -> (TyRef, HashMap<String, TyRef>, Vec<u32>) {
        let params = self
            .structs
            .get(name)
            .map(|i| i.type_params.clone())
            .unwrap_or_default();
        let mut scope = HashMap::new();
        let mut args = Vec::new();
        let mut impl_gens = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let ty = match type_args.get(i) {
                Some(Type::Path { path, args: ta })
                    if ta.is_empty() && path.len() == 1 && &path[0] == p =>
                {
                    let v = self.fresh_var();
                    if let Ty::Var(id) = &*v {
                        impl_gens.push(*id);
                    }
                    scope.insert(p.clone(), v.clone());
                    v
                }
                Some(ta) => self.conv_type(ta),
                None => {
                    let v = self.fresh_var();
                    if let Ty::Var(id) = &*v {
                        impl_gens.push(*id);
                    }
                    scope.insert(p.clone(), v.clone());
                    v
                }
            };
            args.push(ty);
        }
        // 多余实参：照常转换以产生诊断
        for ta in type_args.iter().skip(params.len()) {
            let _ = self.conv_type(ta);
        }
        (named(name, args), scope, impl_gens)
    }

    /// 建立泛型名作用域：每个 type_param 一个新变量；返回变量 id（供实例化）
    fn push_gen_scope(&mut self, type_params: &[String]) -> Vec<u32> {
        let mut scope = HashMap::new();
        let gens = type_params
            .iter()
            .map(|n| {
                let v = self.fresh_var();
                let id = match &*v {
                    Ty::Var(id) => *id,
                    _ => unreachable!("fresh_var 恒为 Var"),
                };
                scope.insert(n.clone(), v);
                id
            })
            .collect();
        self.gen_scopes.push(scope);
        gens
    }

    fn collect_impl(&mut self, im: &ImplDef) {
        let (target, self_ty, scope, impl_gens, is_from) = match &im.target {
            ImplTarget::Inherent { name, type_args } => {
                let (t, s, g) = self.impl_self_ty(name, type_args);
                (name.clone(), Some(t), Some(s), g, false)
            }
            ImplTarget::From { for_name, .. } => (for_name.clone(), None, None, vec![], true),
        };
        for f in &im.fns {
            let has_self = f.params.first().map_or(false, |p| p.self_);
            let sch = self.fn_scheme(f, self_ty.as_ref(), scope.as_ref(), &impl_gens);
            self.methods.entry(target.clone()).or_default().insert(
                f.name.clone(),
                MethodSig {
                    scheme: sch.clone(),
                    has_self,
                },
            );
            if is_from {
                self.from_pool.entry(target.clone()).or_default().push(sch);
            }
        }
    }

    fn check_fn(
        &mut self,
        f: &FnDef,
        self_ty: Option<TyRef>,
        impl_scope: Option<&HashMap<String, TyRef>>,
    ) {
        self.cur_fn = f.name.clone();
        self.cur_span = f.span;
        // impl 级类型参数（RFC-0008）：方法体内可引用 T（按实例化检查）
        if let Some(sc) = impl_scope {
            self.gen_scopes.push(sc.clone());
        }
        // 泛型名作用域：函数体检查时 type_params 名 → 变量（与 fn_scheme 一致，
        // 单态化检查：T 作为未知类型变量参与统一，不做界约束——决策 #9 无界定案）
        let _gens = self.push_gen_scope(&f.type_params);
        self.scopes.push(HashMap::new());
        self.mut_scopes.push(HashMap::new());
        // fn 参数/返回约束定义校验（D0109，RFC-0001 方案 A：前置/后置条件）
        for p in &f.params {
            for c in &p.musts {
                self.check_must_def(&f.name, &p.name, c);
            }
        }
        for c in &f.ret_musts {
            self.check_must_def(&f.name, "返回值", c);
        }
        for p in &f.params {
            let ty = if p.self_ {
                self_ty.clone().unwrap_or_else(|| self.fresh_var())
            } else {
                self.conv_type(&p.ty)
            };
            // 2026-12-19（D0121）：`mut` 参数绑定为可变根，允许键/下标写入
            self.bind_local(&p.name, ty, p.mutable);
        }
        self.cur_ret = Some(f.ret.as_ref().map_or_else(tunit, |t| self.conv_type(t)));
        self.infer_block(&f.body);
        // D0110：函数体检查收尾，spawn 绑定未消费的提示（span 取登记处）
        self.report_unjoined_spawns();
        self.cur_ret = None;
        self.scopes.pop();
        self.mut_scopes.pop();
        self.gen_scopes.pop();
        if impl_scope.is_some() {
            self.gen_scopes.pop();
        }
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

    /// RFC-0009：赋值目标的根绑定名（`a` / `a.b[k]` / `a[i][j]` → `a`）；
    /// 非绑定接收者（调用结果等）返回 None
    fn assign_root_name(target: &Expr) -> Option<&str> {
        match target {
            Expr::Path { segs, .. } => segs.first().map(|s| s.as_str()),
            Expr::Field { recv, .. } => Self::assign_root_name(recv),
            Expr::Index { recv, .. } => Self::assign_root_name(recv),
            _ => None,
        }
    }

    /// 根绑定是否可变；None = 非局部绑定（宽容放行）
    fn root_mutability(&self, name: &str) -> Option<bool> {
        for (i, s) in self.scopes.iter().enumerate().rev() {
            if s.contains_key(name) {
                return Some(
                    self.mut_scopes
                        .get(i)
                        .and_then(|m| m.get(name))
                        .copied()
                        .unwrap_or(false),
                );
            }
        }
        None
    }

    /// D0107：闭包体内引用了外层 let mut 绑定 → 编译错误（v0.1 从严）
    fn note_capture(&mut self, name: &str, scope_idx: usize) {
        let Some(base) = self.capture_base else {
            return;
        };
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
                format!(
                    "闭包捕获了 let mut 绑定 {}（v0.1 闭包仅可捕获不可变绑定）",
                    name
                ),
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

    /// D0110：spawn 直接绑定简单变量 → 登记跟踪（重绑定覆盖原登记与逃逸标记）
    fn note_spawn(&mut self, var: &str, span: dyad_syntax::Span) {
        let key = format!("{}.{}", self.cur_fn, var);
        if let Some(e) = self.spawn_binds.iter_mut().find(|(k, _, _)| *k == key) {
            e.2 = span;
        } else {
            self.spawn_binds.push((key.clone(), var.to_string(), span));
        }
        self.spawn_escaped.remove(&key);
    }

    /// D0110：spawn 绑定变量以非 join 方式被引用（别名/传参/返回/观察）→ 逃逸
    fn note_spawn_escape(&mut self, name: &str) {
        let key = format!("{}.{}", self.cur_fn, name);
        if self.spawn_binds.iter().any(|(k, _, _)| *k == key) {
            self.spawn_escaped.insert(key);
        }
    }

    /// 告警级报告（Severity::Warning，不阻断 check/build/publish）
    fn report_warning(&mut self, code: &'static str, msg: impl Into<String>) {
        if self.quiet {
            return;
        }
        let mut d = dyad_diagnostics::diagnostic(
            code,
            self.cur_span.line,
            self.cur_span.col,
            format!("[{}] {}", self.cur_fn, msg.into()),
        )
        .with_severity(dyad_diagnostics::Severity::Warning);
        if self.cur_span.file != 0 {
            d.file = dyad_syntax::source_file_name(self.cur_span.file);
        }
        self.diags.push(d);
    }

    /// 提示级报告（Severity::Hint，不阻断 check/build/publish）
    fn report_hint(&mut self, code: &'static str, msg: impl Into<String>) {
        if self.quiet {
            return;
        }
        let mut d = dyad_diagnostics::diagnostic(
            code,
            self.cur_span.line,
            self.cur_span.col,
            format!("[{}] {}", self.cur_fn, msg.into()),
        )
        .with_severity(dyad_diagnostics::Severity::Hint);
        if self.cur_span.file != 0 {
            d.file = dyad_syntax::source_file_name(self.cur_span.file);
        }
        self.diags.push(d);
    }

    /// D0110：函数体检查收尾——spawn 绑定且未 join、未逃逸的 Task 提示
    fn report_unjoined_spawns(&mut self) {
        for (key, var, sp) in std::mem::take(&mut self.spawn_binds) {
            if self.spawn_escaped.remove(&key) {
                continue;
            }
            if self.join_counts.get(&key).copied().unwrap_or(0) > 0 {
                continue;
            }
            self.cur_span = sp;
            self.report_hint(
                "D0110",
                format!("Task 变量 {var} spawn 后未 join：任务结果与错误将被丢弃"),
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
        let ty = b.tail.as_ref().map_or_else(tunit, |e| self.infer_expr(e));
        self.scopes.pop();
        self.mut_scopes.pop();
        ty
    }

    fn check_stmt(&mut self, s: &Stmt) {
        self.cur_span = stmt_span(s);
        match s {
            Stmt::Let {
                pat,
                ty,
                value,
                mutable,
                span,
            } => {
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
                // D0110：spawn 直接绑定简单变量 → 登记跟踪
                if let (Pattern::Binding(n), Expr::Spawn { .. }) = (pat, value) {
                    self.note_spawn(n, *span);
                }
            }
            Stmt::Guard {
                pat,
                expr,
                else_body,
                ..
            } => {
                let et = self.infer_expr(expr);
                let etr = self.resolve(&et);
                if let Some(p) = pat {
                    let bt = match &*etr {
                        Ty::Named { name, args } if name == "Option" && args.len() == 1 => {
                            args[0].clone()
                        }
                        Ty::Named { name, args } if name == "Result" && args.len() == 2 => {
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
            Stmt::If {
                cond, then, else_, ..
            } => {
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
            Stmt::For {
                pat, iter, body, ..
            } => {
                let it = self.infer_expr(iter);
                let itr = self.resolve(&it);
                let elem = match &*itr {
                    Ty::Named { name, args }
                        if (name == "List" || name == "Range") && args.len() == 1 =>
                    {
                        args[0].clone()
                    }
                    // C2 批：未绑定 V 的迭代 = List 用法的使用点（json.parse 数组形态）
                    // → 物化为 List[fresh]；Unknown 保持宽容不物化（Channel.close 回归教训）
                    Ty::Var(_) => {
                        let elem = self.fresh_var();
                        let _ = self.sub.unify(&itr, &named("List", vec![elem.clone()]));
                        elem
                    }
                    Ty::Named { name, .. } if name == "Map" => {
                        // Map 无直接迭代语义：给出明确指引而非把 Map 当元素类型（旧 fallback 的次生缺陷）
                        self.report(
                            "D0101",
                            "Map 不可直接迭代：用 .items() 取键值对列表（List[(K, V)]）",
                        );
                        self.fresh_var()
                    }
                    Ty::Unknown => self.fresh_var(),
                    _ => itr.clone(),
                };
                self.bind_pattern(pat, &elem, false);
                self.loop_depth += 1;
                self.infer_block(body);
                self.loop_depth -= 1;
            }
            Stmt::While { cond, body, .. } => {
                // C4 批：while 条件循环——条件 Bool（D0104 同 if），体可 break
                let ct = self.infer_expr(cond);
                let ctr = self.resolve(&ct);
                if !matches!(&*ctr, Ty::Bool | Ty::Var(_) | Ty::Unknown) {
                    self.report(
                        "D0104",
                        format!("while 条件应为 Bool，实际是 {}", ty_display(&ctr)),
                    );
                }
                self.loop_depth += 1;
                self.infer_block(body);
                self.loop_depth -= 1;
            }
            Stmt::Break(_) => {
                // C4 批：break 仅在 while/for 体内合法（D0118）
                if self.loop_depth == 0 {
                    self.report("D0118", "break 只能出现在 while/for 循环体内");
                }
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
                // RFC-0009：键/下标赋值要求根绑定可变（写入与 `m = ...` 口径一致）。
                // 非局部绑定（外部/未知）宽容放行
                if matches!(target, Expr::Index { .. }) {
                    if let Some(root) = Self::assign_root_name(target) {
                        if self.root_mutability(root) == Some(false) {
                            self.report(
                                "D0121",
                                format!(
                                    "不能写入不可变绑定 {root}：键/下标赋值需要 `let mut {root}`"
                                ),
                            );
                        }
                    }
                }
                // D0110：spawn 赋给简单变量 → 登记跟踪（覆盖旧绑定）
                if let (Expr::Path { segs, .. }, Expr::Spawn { .. }) = (target, value) {
                    if segs.len() == 1 {
                        let sp = self.cur_span;
                        self.note_spawn(&segs[0], sp);
                    }
                }
            }
            Stmt::Select { arms, .. } => {
                // select 臂检查（示例 4 / 决策 #12）：op 须为无实参方法调用
                // Channel.recv() / Task.join()；绑定名（完整 Result 类型）作用域限臂体
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    self.mut_scopes.push(HashMap::new());
                    if !arm.default_ {
                        let op = arm.op.as_ref().expect("非 default 臂必有 op");
                        // 形态校验（D0113）：无实参 recv()/join() 方法调用
                        let shape_ok = dyad_syntax::select_op_no_args(op)
                            && matches!(
                                dyad_syntax::select_op_parts(op),
                                Some((_, n)) if n == "recv" || n == "join"
                            );
                        if !shape_ok {
                            let what = match dyad_syntax::select_op_parts(op) {
                                Some((_, n)) => format!("`.{n}(...)`"),
                                None => "非方法调用表达式".into(),
                            };
                            self.report(
                                "D0113",
                                format!(
                                    "select 臂操作仅支持 `ch.recv()` 或 `task.join()`，实际是 {what}"
                                ),
                            );
                        }
                        let t = self.infer_expr(op);
                        if let Some(b) = &arm.bind {
                            self.bind_local(b, t, false);
                        }
                    }
                    match &arm.body {
                        MatchBody::Expr(e) => {
                            self.infer_expr(e);
                        }
                        MatchBody::Block(b) => {
                            self.infer_block(b);
                        }
                    }
                    self.scopes.pop();
                    self.mut_scopes.pop();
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
            Pattern::Variant {
                path,
                payloads,
                named,
            } => {
                self.bind_variant_pattern(path, payloads.as_deref(), named.as_deref(), ty, mutable);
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

    /// 载荷未知时按未知变量绑定子模式（避免级联误报）
    fn bind_unknown_payload(
        &mut self,
        payloads: Option<&[Pattern]>,
        named: Option<&[(String, Pattern)]>,
        mutable: bool,
    ) {
        if let Some(ps) = payloads {
            for p in ps {
                let v = self.fresh_var();
                self.bind_pattern(p, &v, mutable);
            }
        }
        if let Some(ns) = named {
            for (_, p) in ns {
                let v = self.fresh_var();
                self.bind_pattern(p, &v, mutable);
            }
        }
    }

    /// 变体模式：结合 scrutinee 类型解析变体 → 载荷类型 → 递归绑定
    fn bind_variant_pattern(
        &mut self,
        path: &[String],
        payloads: Option<&[Pattern]>,
        named: Option<&[(String, Pattern)]>,
        ty: &TyRef,
        mutable: bool,
    ) {
        let tr = self.resolve(ty);
        let (enum_name, args) = match &*tr {
            Ty::Named { name, args } => (name.clone(), args.clone()),
            Ty::Var(_) | Ty::Unknown => {
                // scrutinee 未知：载荷按未知变量绑定
                self.bind_unknown_payload(payloads, named, mutable);
                return;
            }
            _ => {
                // 特异化 hint（真实 Agent 回路 t07 案例）：对解包后的普通值（Int/String/…）
                // 误用变体模式，多半是外层 match 已解包又嵌套了一层
                self.report(
                    "D0101",
                    format!(
                        "对非枚举类型 {} 使用变体模式 {}；{} 已是普通值（它来自外层 match/guard \
                         对 Result/Option 的解包绑定），直接使用即可，不要再对它 match",
                        ty_display(&tr),
                        path.join("."),
                        path.last().cloned().unwrap_or_default()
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
                _ => {
                    if path.len() == 1 {
                        self.report("D0101", format!("枚举 Result 没有变体 {last}"));
                        self.bind_unknown_payload(payloads, named, mutable);
                        return;
                    }
                    vec![]
                }
            },
            ("Option", 1) => match last.as_str() {
                "Some" => vec![args[0].clone()],
                "None" => vec![],
                _ => {
                    if path.len() == 1 {
                        self.report("D0101", format!("枚举 Option 没有变体 {last}"));
                        self.bind_unknown_payload(payloads, named, mutable);
                        return;
                    }
                    vec![]
                }
            },
            ("JoinError", 1) => match last.as_str() {
                "Failed" => vec![args[0].clone()],
                "Elapsed" | "Cancelled" => vec![],
                _ => {
                    if path.len() == 1 {
                        self.report("D0101", format!("枚举 JoinError 没有变体 {last}"));
                        self.bind_unknown_payload(payloads, named, mutable);
                        return;
                    }
                    vec![]
                }
            },
            _ => {
                let enum_key = if path.len() == 2 {
                    &path[0]
                } else {
                    &enum_name
                };
                let found: Option<Vec<TyRef>> = self
                    .enums
                    .get(enum_key)
                    .and_then(|vs| vs.iter().find(|(n, _)| *n == last))
                    .map(|(_, tys)| tys.clone());
                match found {
                    Some(tys) => tys,
                    None => {
                        // 收紧：模式变体必须属于该枚举（scrutinee 声明枚举 / 显式前缀）
                        let owner = if path.len() == 2 && self.enums.contains_key(&path[0]) {
                            Some(path[0].clone())
                        } else if self.enums.contains_key(&enum_name) {
                            Some(enum_name.clone())
                        } else {
                            None
                        };
                        if let Some(en) = owner {
                            self.report("D0101", format!("枚举 {en} 没有变体 {last}"));
                        }
                        // 外部枚举 / FFI：宽容，载荷按未知变量绑定
                        self.bind_unknown_payload(payloads, named, mutable);
                        return;
                    }
                }
            }
        };
        let field_key = if path.len() == 2 {
            path[0].clone()
        } else {
            enum_name.clone()
        };
        let field_names = self
            .enum_fields
            .get(&field_key)
            .and_then(|m| m.get(&last))
            .cloned()
            .unwrap_or_default();
        if let Some(ns) = named {
            // RFC-0007 命名载荷模式
            if field_names.is_empty() {
                if !payload.is_empty() {
                    self.report(
                        "D0101",
                        format!("变体 {} 使用位置载荷，请按位置解构", path.join(".")),
                    );
                }
                for (_, p) in ns {
                    let v = self.fresh_var();
                    self.bind_pattern(p, &v, mutable);
                }
            } else {
                let mut seen = vec![false; field_names.len()];
                for (fname, p) in ns {
                    match field_names.iter().position(|f| f == fname) {
                        Some(i) => {
                            if seen[i] {
                                self.report(
                                    "D0101",
                                    format!("变体 {} 字段 {} 重复绑定", path.join("."), fname),
                                );
                            }
                            seen[i] = true;
                            if let Some(t) = payload.get(i) {
                                self.bind_pattern(p, t, mutable);
                            } else {
                                let v = self.fresh_var();
                                self.bind_pattern(p, &v, mutable);
                            }
                        }
                        None => {
                            self.report(
                                "D0101",
                                format!("变体 {} 没有字段 {}", path.join("."), fname),
                            );
                            let v = self.fresh_var();
                            self.bind_pattern(p, &v, mutable);
                        }
                    }
                }
                for (i, f) in field_names.iter().enumerate() {
                    if !seen[i] {
                        self.report("D0101", format!("变体 {} 缺少字段 {}", path.join("."), f));
                    }
                }
            }
        } else if !field_names.is_empty() {
            self.report(
                "D0101",
                format!(
                    "变体 {} 使用命名字段，请按字段名解构，如 {}({}: ...)",
                    path.join("."),
                    last,
                    field_names[0]
                ),
            );
            if let Some(ps) = payloads {
                for p in ps {
                    let v = self.fresh_var();
                    self.bind_pattern(p, &v, mutable);
                }
            }
        } else {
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
        let mut sub_pats: Vec<Vec<Vec<&Pattern>>> = variants
            .iter()
            .map(|(_, tys)| vec![Vec::new(); tys.len()])
            .collect();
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
                Pattern::Variant {
                    path,
                    payloads,
                    named,
                } => {
                    let last = path.last().cloned().unwrap_or_default();
                    if let Some(i) = variants.iter().position(|(n, _)| *n == last) {
                        covered[i] = true;
                        let tys = &variants[i].1;
                        if let Some(ns) = named {
                            let enum_key = match &*self.resolve(ty) {
                                Ty::Named { name, .. } => Some(name.clone()),
                                _ => None,
                            };
                            let field_names = enum_key
                                .and_then(|en| self.enum_fields.get(&en).cloned())
                                .and_then(|m| m.get(&last).cloned())
                                .unwrap_or_default();
                            for (fname, sp) in ns {
                                if let Some(j) = field_names.iter().position(|f| f == fname) {
                                    if j < tys.len() {
                                        sub_pats[i][j].push(sp);
                                    }
                                }
                            }
                        } else if let Some(ps) = payloads {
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
        // 表达式级 span：提升 cur_span，让嵌套结构的诊断落在自身行
        let saved = self.cur_span;
        let sp = e.span();
        if sp.line != 0 {
            self.cur_span = sp;
        }
        let t = self.infer_expr_inner(e);
        self.cur_span = saved;
        // hover 表：(行, 列) → 类型。递归先记录内层节点，or_insert 保留
        // 最内层（同起点时接收者/被调者优先于外层调用），供 LSP 悬停查询
        if sp.line != 0 {
            self.hover.entry((sp.line, sp.col)).or_insert(t.clone());
        }
        t
    }

    fn infer_expr_inner(&mut self, e: &Expr) -> TyRef {
        match e {
            Expr::Int { .. } => tint(),
            Expr::Float { .. } => tfloat(),
            Expr::Bool { .. } => tbool(),
            Expr::Duration { .. } => tduration(),
            Expr::NoneLit { .. } => named("Option", vec![self.fresh_var()]),
            Expr::Str { parts, .. } => {
                for p in parts {
                    if let StrPart::Interp(x) = p {
                        self.infer_expr(x);
                    }
                }
                tstring()
            }
            Expr::List { items, .. } => {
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
            Expr::Tuple { items, .. } => {
                // C14（T-DM1-02）：`()` 即 Unit 字面量（Rust 同模型）——空元组
                // 类型无独立使用场景，归一 Unit；`Ok(())` 在 Result[Unit, E]
                // 注解上下文下可推断（E 由注解统一）
                if items.is_empty() {
                    Rc::new(Ty::Unit)
                } else {
                    tuple_ty(items.iter().map(|x| self.infer_expr(x)).collect())
                }
            }
            Expr::Map { entries, .. } => {
                // RFC-0015：键/值分别推断并统一（异型 D0101）；空字面量键/值均建 fresh 变量，
                // 待注解/实参/返回值上下文绑定，收尾仍未绑定 → D0122
                let mut kty: Option<TyRef> = None;
                let mut vty: Option<TyRef> = None;
                for (ke, ve) in entries {
                    let kt = self.infer_expr(ke);
                    kty = Some(match kty {
                        None => kt,
                        Some(prev) => {
                            if self.sub.unify(&prev, &kt).is_err() {
                                self.report(
                                    "D0101",
                                    format!(
                                        "Map 字面量键类型不一致：{} 与 {}",
                                        ty_display(&self.resolve(&prev)),
                                        ty_display(&kt)
                                    ),
                                );
                            }
                            prev
                        }
                    });
                    let t = self.infer_expr(ve);
                    vty = Some(match vty {
                        None => t,
                        Some(prev) => {
                            if self.sub.unify(&prev, &t).is_err() {
                                self.report(
                                    "D0101",
                                    format!(
                                        "Map 字面量值类型不一致：{} 与 {}",
                                        ty_display(&self.resolve(&prev)),
                                        ty_display(&t)
                                    ),
                                );
                            }
                            prev
                        }
                    });
                }
                match (kty, vty) {
                    (Some(k), Some(v)) => {
                        self.check_map_key_ty(&k);
                        named("Map", vec![k, v])
                    }
                    (None, None) => {
                        let k = self.fresh_var();
                        let v = self.fresh_var();
                        self.empty_maps.push((
                            self.cur_span,
                            k.clone(),
                            v.clone(),
                            self.cur_fn.clone(),
                        ));
                        named("Map", vec![k, v])
                    }
                    _ => unreachable!(),
                }
            }
            Expr::Path { segs, .. } => self.infer_path(segs),
            Expr::Field { recv, name, .. } => {
                let rt = self.infer_expr(recv);
                self.field_access(&rt, name)
            }
            Expr::Method {
                recv,
                name,
                type_args,
                args,
                ..
            } => {
                let rt = self.infer_expr(recv);
                // Py 句柄显式下转：enc.as[Tensor]() → Option[Tensor]（决策 #18，可失败 → guard 组合）
                if name == "as" && !type_args.is_empty() {
                    let rtr = self.resolve(&rt);
                    if matches!(&*rtr, Ty::Py) {
                        return named("Option", vec![self.conv_type(&type_args[0])]);
                    }
                }
                let recv_var = match &**recv {
                    Expr::Path { segs, .. } if segs.len() == 1 => Some(segs[0].as_str()),
                    _ => None,
                };
                self.infer_method_call(&rt, name, args, recv_var)
            }
            Expr::Call {
                callee,
                type_args,
                args,
                ..
            } => match &**callee {
                Expr::Path { segs, span: psp } => {
                    // hover：首段（接收者/被调函数名）类型记在首段列；
                    // 多段路径的调用结果类型记在末段列（段列 = 前段长 + 1 逐段推算）
                    if psp.line != 0 {
                        // hover 预步骤只取类型不产诊断（如 `log.info` 首段 `log`
                        // 是点分内建的宿主名，单独出现不构成错误）
                        self.quiet = true;
                        let first = self.infer_path(&segs[..1]);
                        self.quiet = false;
                        self.hover.entry((psp.line, psp.col)).or_insert(first);
                    }
                    let t = self.infer_call_path(segs, args);
                    // 显式类型实参（Channel[Int](1)）：与调用结果中的类型参数统一，
                    // 用于在无绑定注解时钉住泛型（如 `let q = Channel[Int](1)`）
                    let t = self.apply_explicit_type_args(t, type_args);
                    if psp.line != 0 && segs.len() >= 2 {
                        let last_col = psp.col
                            + segs[..segs.len() - 1]
                                .iter()
                                .map(|s| s.len() + 1)
                                .sum::<usize>();
                        self.hover.insert((psp.line, last_col), t.clone());
                    }
                    t
                }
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
                            // FFI：Py 句柄调用 → Result[Py, PyError]（运行时 CallIndirect 契约）
                            if matches!(&*ctr, Ty::Py) {
                                return named("Result", vec![tpy(), named("PyError", vec![])]);
                            }
                            // 收紧：完全已知且非函数的值不可调用
                            if self.is_fully_known(&ctr) {
                                self.report("D0101", format!("类型 {} 不可调用", ty_display(&ctr)));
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
                    Ty::Named { name, args } if name == "List" && args.len() == 1 => {
                        if let Err((a, _)) = self.sub.unify(&it, &tint()) {
                            self.mismatch("列表下标应为 Int", &tint(), &a);
                        }
                        args[0].clone()
                    }
                    Ty::Named { name, args } if name == "Map" && args.len() == 2 => {
                        if let Err((a, _)) = self.sub.unify(&it, &args[0]) {
                            self.mismatch("Map 下标类型不匹配", &args[0], &a);
                        }
                        args[1].clone()
                    }
                    // C2 批：未绑定 V 的下标访问 = Map 用法的使用点（json.parse 的 V
                    // 签名已放松为自由 V）→ 就地物化为 Map[String, fresh] 并返回值类型
                    Ty::Var(_) => {
                        let vv = self.fresh_var();
                        if let Err((a, _)) = self
                            .sub
                            .unify(&rtr, &named("Map", vec![tstring(), vv.clone()]))
                        {
                            self.mismatch("Map 下标类型不匹配", &tstring(), &a);
                        }
                        if let Err((a, _)) = self.sub.unify(&it, &tstring()) {
                            self.mismatch("Map 下标键应为 String", &tstring(), &a);
                        }
                        vv
                    }
                    // FFI：Py 句柄 / .dyi 类值下标 → 仍为不透明 Py（决策 #18）
                    _ if self.is_ffi_handle(&rtr) => tpy(),
                    // 收紧：完全已知类型仅 List/Map 支持下标（Result 需先解包）
                    _ if self.is_fully_known(&rtr) => {
                        let hint = if matches!(&*rtr, Ty::Named { name, .. } if name == "Result") {
                            "（Result 需先 `?` 或 match 解包再取值）"
                        } else {
                            ""
                        };
                        self.report(
                            "D0101",
                            format!("类型 {} 不支持下标访问{}", ty_display(&rtr), hint),
                        );
                        self.fresh_var()
                    }
                    _ => self.fresh_var(),
                }
            }
            Expr::Question { inner, .. } => {
                let t = self.infer_expr(inner);
                let tr = self.resolve(&t);
                match &*tr {
                    Ty::Named { name, args } if name == "Result" && args.len() == 2 => {
                        self.check_q_err(&args[1]);
                        args[0].clone()
                    }
                    // Unknown 保持 Unknown：宽容占位不产生可绑定的新推断变量
                    //（否则 defer tok.close() 等后续方法调用会把局部变量错误定型，
                    // 示例 4 Channel.close 注册引发的回归）
                    Ty::Unknown => tr,
                    Ty::Var(_) => self.fresh_var(),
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
            Expr::UnaryNot { inner, .. } => {
                // C5 批：逻辑非（not / !），操作数须 Bool → Bool
                let t = self.infer_expr(inner);
                let tr = self.resolve(&t);
                match &*tr {
                    Ty::Bool => tbool(),
                    Ty::Var(_) | Ty::Unknown => {
                        self.sub.unify(&t, &tbool()).ok();
                        tbool()
                    }
                    _ => {
                        self.report(
                            "D0101",
                            format!("not 操作数应为 Bool，实际是 {}", ty_display(&tr)),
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
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let st = self.infer_expr(scrutinee);
                // 穷尽性检查（D0105）：类型可判定时要求覆盖全部变体
                let pats: Vec<&Pattern> = arms.iter().map(|a| &a.pat).collect();
                if let Some(missing) = self.missing_variants(&st, &pats) {
                    if !missing.is_empty() {
                        // notes 指向枚举定义处（声明枚举）；内建类型指回 match 位置说明来源
                        let ename = match &*self.resolve(&st) {
                            Ty::Named { name, .. } => name.clone(),
                            _ => String::new(),
                        };
                        let notes = match self.enum_spans.get(&ename) {
                            Some(sp) => vec![dyad_diagnostics::Note {
                                line: sp.line,
                                col: sp.col,
                                message: format!("enum {ename} 定义于此"),
                            }],
                            None if !ename.is_empty() => vec![dyad_diagnostics::Note {
                                line: self.cur_span.line,
                                col: self.cur_span.col,
                                message: format!("内建类型 {ename}，变体集合由标准库定义"),
                            }],
                            None => Vec::new(),
                        };
                        self.report_with_notes(
                            "D0105",
                            format!("match 不穷尽：缺少变体 {}", missing.join("、")),
                            notes,
                        );
                    }
                }
                // D0117（告警级，不阻断）：裸标识符模式与 scrutinee 枚举变体同名——
                // 语义是绑定模式（匹配一切值并绑定该名），不是变体匹配（T-DM1-01
                // 两个 FAIL 的根因，Rust 同场景为编译错）；空载荷变体应写 `case X()`
                if let Some(vs) = self.variants_of(&st) {
                    for arm in arms {
                        if let Pattern::Binding(n) = &arm.pat {
                            if vs.iter().any(|(vn, _)| vn == n) {
                                self.report_warning(
                                    "D0117",
                                    format!(
                                        "裸标识符模式 `{n}` 与 enum 变体同名：这是绑定模式（匹配一切值并绑定 {n}），不是变体匹配"
                                    ),
                                );
                            }
                        }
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
                let ps: Vec<TyRef> = params.iter().map(|_| self.fresh_var()).collect();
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
            Expr::Spawn { inner, name, .. } => {
                // 决策 #15：可选任务名 name 须为 String（观测用途，不传入任务体）
                if let Some(n) = name {
                    let nt = self.infer_expr(n);
                    let nr = self.resolve(&nt);
                    if !matches!(&*nr, Ty::String | Ty::Unknown | Ty::Var(_)) {
                        self.report(
                            "D0101",
                            format!(
                                "spawn 的 name 实参须为 String，得到 {}",
                                crate::types::ty_display(&nr)
                            ),
                        );
                    }
                }
                let t = self.infer_expr(inner);
                let tr = self.resolve(&t);
                // 任务体返回 Result[T, E] → Task[T, E]（错误交给 JoinError 承载）
                let (val, err) = match &*tr {
                    Ty::Named { name, args } if name == "Result" && args.len() == 2 => {
                        (args[0].clone(), args[1].clone())
                    }
                    // 闭包体：看其返回类型
                    Ty::Fn { ret, .. } => {
                        let rr = self.resolve(ret);
                        match &*rr {
                            Ty::Named { name, args } if name == "Result" && args.len() == 2 => {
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

    /// 泛型参数 → 类型实参作用域；实参不足时补推断变量（RFC-0008）
    fn struct_scope(&mut self, params: &[String], targs: &[TyRef]) -> HashMap<String, TyRef> {
        let mut scope = HashMap::new();
        for (i, p) in params.iter().enumerate() {
            let t = match targs.get(i) {
                Some(t) => t.clone(),
                None => self.fresh_var(),
            };
            scope.insert(p.clone(), t);
        }
        scope
    }

    /// 取 struct 字段类型并按类型实参实例化（RFC-0008：运行时擦除，仅检查层替换）
    fn struct_field_ty(&mut self, sname: &str, targs: &[TyRef], field: &str) -> Option<TyRef> {
        let info = self.structs.get(sname)?.clone();
        let fty = info.fields.iter().find(|(n, _)| n == field)?.1.clone();
        let scope = self.struct_scope(&info.type_params, targs);
        self.gen_scopes.push(scope);
        let saved_off = self.scope_check_off;
        self.scope_check_off = true;
        let out = self.conv_type(&fty);
        self.scope_check_off = saved_off;
        self.gen_scopes.pop();
        Some(out)
    }

    /// 字段访问（struct 字段；未知类型宽容，FFI 句柄属性 → Py）
    fn field_access(&mut self, ty: &TyRef, name: &str) -> TyRef {
        let tr = self.resolve(ty);
        // FFI：Py 句柄 / .dyi 类实例的属性访问 → 不透明 Py（运行时 getattr）
        if self.is_ffi_handle(&tr) {
            return tpy();
        }
        // MutexGuard.v（决策 #13）：guard 直取内值（唯一合法字段）
        if let Ty::Named { name: n, args } = &*tr {
            if n == "MutexGuard" && name == "v" {
                return args.first().cloned().unwrap_or_else(|| self.fresh_var());
            }
        }
        // C8 批：元组下标字段 .0/.1/…（T-DM1-03：List[(A, B)] 消费不再限于 for-in 解构）
        if let Ty::Tuple(items) = &*tr {
            if let Ok(idx) = name.parse::<usize>() {
                return match items.get(idx) {
                    Some(t) => t.clone(),
                    None => {
                        self.report(
                            "D0101",
                            format!("下标越界：{idx}（元组长度 {}）", items.len()),
                        );
                        self.fresh_var()
                    }
                };
            }
            self.report("D0101", format!("元组字段须为非负整数下标：{name}"));
            return self.fresh_var();
        }
        let field: Option<TyRef> = match &*tr {
            Ty::Named { name: n, args } => self.struct_field_ty(n, args, name),
            _ => None,
        };
        match field {
            Some(t) => t,
            None => {
                // 收紧：完全已知类型上字段必属于 struct（enum 用 match 解构变体）
                if self.is_fully_known(&tr) {
                    let sname = match &*tr {
                        Ty::Named { name, .. } => name.clone(),
                        _ => String::new(),
                    };
                    if self.structs.contains_key(&sname) {
                        self.report("D0101", format!("struct {sname} 没有字段 {name}"));
                    } else if !sname.is_empty() {
                        self.report(
                            "D0101",
                            format!("类型 {sname} 没有字段 `{name}`（enum 请用 match 解构变体）"),
                        );
                    } else {
                        self.report(
                            "D0101",
                            format!("类型 {} 没有字段 `{}`", ty_display(&tr), name),
                        );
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
                // D0110：spawn 绑定变量被引用（非方法接收者路径由此推断）→ 逃逸
                self.note_spawn_escape(name);
                return t;
            }
            // 模块作用域（模块系统 v0）：集合外自由名称直接 D0102，
            // 堵住「跨文件私有符号全局唯一时经符号表泄漏」的口子
            if !self.name_in_scope(name) {
                self.report("D0102", format!("未知名称 `{name}`"));
                return self.fresh_var();
            }
            let sch = self.fns.get(name).and_then(|l| self.pick_fn(l, None));
            if let Some(sch) = sch {
                return self.instantiate(&sch);
            }
            // 内建枚举空载荷变体的裸引用（如 Err(Cancelled) 的实参）
            match name.as_str() {
                "None" => return named("Option", vec![self.fresh_var()]),
                "Elapsed" | "Cancelled" => return named("JoinError", vec![self.fresh_var()]),
                _ => {}
            }
            // FFI：use py.<模块> 的模块别名引用（模块/函数句柄作值传递）
            if self.py_modules.contains_key(name) {
                return tpy();
            }
            // 非 py use 登记的外部符号（未知内部结构，按未知类型宽容）
            if self.externals.contains(name) {
                return self.fresh_var();
            }
            // 本文件声明的 struct/enum 类型名（类型即值：变体前缀等场景）
            if self.declared_types.contains(name) {
                return named(name, vec![]);
            }
            // 未知名称：D0102（2026-11-11 收紧，销号预留）；按未知类型继续推断避免级联
            self.report("D0102", format!("未知名称 `{name}`"));
            return self.fresh_var();
        }
        // 变量前缀 + 字段链（state.repo / summary.ok）
        let first = self.lookup_var_at(&segs[0]);
        if let Some((idx, mut ty)) = first {
            self.note_capture(&segs[0], idx);
            self.note_spawn_escape(&segs[0]);
            for name in &segs[1..] {
                ty = self.field_access(&ty, name);
            }
            return ty;
        }
        if segs.len() == 2 && self.name_in_scope(&segs[0]) {
            // 无调用括号的枚举变体引用（空载荷变体）
            if let Some(vs) = self.enums.get(&segs[0]).cloned() {
                match vs.iter().find(|(n, _)| *n == segs[1]) {
                    Some((_, payload)) if payload.is_empty() => {
                        return named(&segs[0], vec![]);
                    }
                    Some((_, _)) => {
                        self.report(
                            "D0101",
                            format!(
                                "变体 {}.{} 带载荷，须以调用形式构造：{}(...)",
                                segs[0], segs[1], segs[1]
                            ),
                        );
                        return self.fresh_var();
                    }
                    None => {
                        self.report("D0101", format!("枚举 {} 没有变体 {}", segs[0], segs[1]));
                        return self.fresh_var();
                    }
                }
            }
        }
        // FFI：use py.<模块> 的模块别名前缀（属性链取句柄，如 torch.load 作值传递）
        if self.py_modules.contains_key(&segs[0]) {
            return tpy();
        }
        // 非 py use 登记的外部符号（Status.NotFound 等前缀路径 → 未知宽容）
        if self.externals.contains(&segs[0]) {
            return self.fresh_var();
        }
        // 本文件声明的类型名作值使用（静态访问非法）；模块过滤器排除外部同名
        if self.declared_types.contains(&segs[0]) && self.name_in_scope(&segs[0]) {
            self.report(
                "D0101",
                format!(
                    "类型名 {} 不能作为值使用（构造实例：{}(...)）",
                    segs[0], segs[0]
                ),
            );
            return self.fresh_var();
        }
        // 未知名称：D0102（收紧后不再宽容）
        self.report("D0102", format!("未知名称 `{}`", segs[0]));
        self.fresh_var()
    }

    /// 调用求值。AST 形态注意：裸接收者的 `xs.len()` 也被解析为
    /// Call{callee: Path}（点链并入 Path），因此这里依次尝试：
    /// 枚举变体构造 → 内建点分函数 → 方法分派。
    fn infer_call_path(&mut self, segs: &[String], args: &[Arg]) -> TyRef {
        // FFI：use py.<模块> 的模块调用（torch.load / transformers.AutoTokenizer.from_pretrained）
        if let Some(module) = self.py_modules.get(&segs[0]).cloned() {
            if segs.len() >= 2 {
                return self.infer_py_module_call(&module, &segs[1..], args);
            }
            for a in args {
                self.infer_expr(&a.value);
            }
            // 宽容占位用 Unknown（不绑定）：Var 会被后续方法调用的候选搜索错误定型
            return tunknown();
        }
        if segs.len() == 1 {
            let name = &segs[0];
            // struct 字面量（RFC-0008：泛型按字段实参推断类型实参）
            if self.structs.contains_key(name) {
                return self.check_struct_lit(name, args);
            }
            // 变量被调用：Py 句柄 / .dyi 类值（FFI，声明 throws）→ Result[Py, PyError]；
            // 函数值按签名检查实参；其余完全已知类型不可调用
            if let Some(t) = self.lookup_var(name) {
                let tr = self.resolve(&t);
                if self.is_ffi_handle(&tr) {
                    for a in args {
                        self.infer_expr(&a.value);
                    }
                    return named("Result", vec![tpy(), named("PyError", vec![])]);
                }
                if let Ty::Fn { params, ret } = &*tr {
                    self.check_call_args(args, params);
                    return ret.clone();
                }
                // 收紧：完全已知且非函数的值不可调用
                if self.is_fully_known(&tr) {
                    self.report("D0101", format!("类型 {} 不可调用", ty_display(&tr)));
                    for a in args {
                        self.infer_expr(&a.value);
                    }
                    return self.fresh_var();
                }
            }
            // 具名函数 / 内建函数（模块作用域 v0：无变量遮蔽时先过过滤器，堵私有符号泄漏）
            if self.lookup_var(name).is_none() && !self.name_in_scope(name) {
                self.report("D0102", format!("未知函数 `{name}`"));
                return self.fresh_var();
            }
            let sch = self
                .fns
                .get(name)
                .and_then(|l| self.pick_fn(l, Some(args.len())));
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
                    _ => named(
                        "JoinError",
                        vec![payload.unwrap_or_else(|| self.fresh_var())],
                    ),
                };
            }
            // 非 py use 登记的外部符号：按未知宽容（推断参数，返回未知）
            if self.externals.contains(name) {
                for a in args {
                    self.infer_expr(&a.value);
                }
                return self.fresh_var();
            }
            // 未知调用目标：D0102（收紧后不再宽容）；仍推断参数避免级联
            for a in args {
                self.infer_expr(&a.value);
            }
            self.report("D0102", format!("未知函数 `{name}`"));
            return self.fresh_var();
        }
        // 枚举变体构造 Enum.Variant(payload...)（模块过滤器排除外部同名前缀）
        if segs.len() == 2 && self.name_in_scope(&segs[0]) {
            if let Some(vs) = self.enums.get(&segs[0]).cloned() {
                match vs.iter().find(|(n, _)| *n == segs[1]) {
                    Some((_, payload)) => {
                        let payload = payload.clone();
                        let fields = self
                            .enum_fields
                            .get(&segs[0])
                            .and_then(|m| m.get(&segs[1]))
                            .cloned()
                            .unwrap_or_default();
                        if fields.is_empty() {
                            if args.iter().any(|a| a.name.is_some()) {
                                self.report(
                                    "D0101",
                                    format!(
                                        "变体 {} 使用位置载荷，构造不支持命名实参",
                                        segs.join(".")
                                    ),
                                );
                            }
                            self.check_call_args(args, &payload);
                        } else {
                            self.check_named_variant_args(&segs, &fields, args, &payload);
                        }
                        return named(&segs[0], vec![]);
                    }
                    None => {
                        self.report("D0101", format!("枚举 {} 没有变体 {}", segs[0], segs[1]));
                        for a in args {
                            self.infer_expr(&a.value);
                        }
                        return self.fresh_var();
                    }
                }
            }
        }
        // 内建点分函数（log.info / env.get / fs.glob / csv.read / concurrent.dump）
        let dotted = segs.join(".");
        let sch = self
            .fns
            .get(&dotted)
            .and_then(|l| self.pick_fn(l, Some(args.len())));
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
        let recv_var = if segs.len() == 2 {
            Some(segs[0].as_str())
        } else {
            None
        };
        self.infer_method_call(&recv, &name, args, recv_var)
    }

    /// 多形态内建按实参个数选形（fns 表 Vec 化，待办 #21）；单条直通；
    /// 裸引用（无实参信息）取首个
    fn pick_fn(&self, list: &[Scheme], nargs: Option<usize>) -> Option<Scheme> {
        if list.len() == 1 {
            return Some(list[0].clone());
        }
        match nargs {
            None => list.first().cloned(),
            Some(n) => list
                .iter()
                .find(|s| match &*self.resolve(&s.ty) {
                    Ty::Fn { params, .. } => params.len() == n,
                    _ => true,
                })
                .cloned(),
        }
    }

    /// struct 字面量构造（RFC-0008）：每个类型参数一个推断变量，字段实参按
    /// 实例化后的字段类型统一；显式 `Box[Int](...)` 由 apply_explicit_type_args 钉住
    fn check_struct_lit(&mut self, sname: &str, args: &[Arg]) -> TyRef {
        let (type_params, field_defs) = self
            .structs
            .get(sname)
            .cloned()
            .map(|i| (i.type_params, i.fields))
            .unwrap_or_default();
        let targs: Vec<TyRef> = type_params.iter().map(|_| self.fresh_var()).collect();
        let scope = self.struct_scope(&type_params, &targs);
        self.gen_scopes.push(scope);
        let saved_off = self.scope_check_off;
        self.scope_check_off = true;
        let fields: Vec<(String, TyRef)> = field_defs
            .iter()
            .map(|(n, t)| (n.clone(), self.conv_type(t)))
            .collect();
        self.scope_check_off = saved_off;
        self.gen_scopes.pop();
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
        named(sname, targs)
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
        // http server 装配校验（D0112，docs/标准库_v1.md §4.1）：路由 :name 与
        // handler 形参按名对应且类型可解析；非路由形参须有默认值（query）或唯一 state
        if matches!(&*rtr, Ty::Named { name, .. } if name == "Server")
            && matches!(name, "get" | "post" | "put" | "delete")
            && args.len() >= 2
        {
            self.check_http_assembly(&rtr, args);
        }
        // 1) 接收者类型已知：精确查方法表
        let exact = ty_key(&rtr)
            .and_then(|k| self.methods.get(&k))
            .and_then(|m| m.get(name))
            .map(|m| m.clone());
        let exact_exists = exact.is_some();
        if let Some(m) = exact {
            if let Some(t) = self.dispatch_method(m, recv, args) {
                return t;
            }
        }
        // 1.2) C10（T-DM1-05）：fn 类型字段直调回退——struct 字段为 fn 类型时，
        // 方法调用语法按字段函数签名检查（运行时同序：impl 方法优先，字段回退）；
        // 字段非 fn 值则落回原 D0101 路径，文案不变
        if !exact_exists {
            if let Ty::Named {
                name: tn,
                args: targs,
            } = &*rtr
            {
                let ft = self
                    .struct_field_ty(tn, targs, name)
                    .map(|t| self.resolve(&t));
                if let Some(Ty::Fn { params, ret }) = ft.map(|t| (*t).clone()) {
                    self.check_call_args(args, &params);
                    return ret;
                }
            }
        }
        // 1.5) FFI：不透明 Py 句柄 / .dyi 类值 → 方法须在 .dyi 接口声明（决策 #18）
        // 无 .dyi 注册表时保持宽容（Phase 1 行为）：落入候选搜索按未知处理
        if self.is_ffi_handle(&rtr) && !self.dyi.is_empty() {
            let df = match &*rtr {
                Ty::Py => {
                    // 不透明句柄：跨类方法池（同名取首个声明，v0 约定）
                    self.dyi.method_pool(name).first().map(|f| (*f).clone())
                }
                Ty::Named { name: cls, .. } => self.dyi.class_method(cls, name).cloned(),
                _ => None,
            };
            if let Some(df) = df {
                return self.call_dyi_fn(&df, args);
            }
            self.report(
                "D0111",
                format!(
                    "Py 方法未在 .dyi 接口声明：`{name}`（决策 #18：仅可调用 .dyi 声明过的方法）"
                ),
            );
            for a in args {
                self.infer_expr(&a.value);
            }
            return self.fresh_var();
        }
        // 2) 接收者未定 / 类型未知方法：按方法名候选搜索，与接收者单化成功者胜出。
        // C2 教训（2026-12-09）：自由 Var 接收者与任何 self 类型都能单化成功，
        // "首个单化成功者胜出"会把它物化成搜索序首个候选（如 json.parse 结果
        // m.get(key) 被定成 Server[?]）——须按元数过滤后再单化接收者。
        let recv_free = matches!(&*rtr, Ty::Var(_));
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
                if recv_free && params.len() - 1 != args.len() {
                    continue;
                }
                if self.sub.unify(recv, &params[0]).is_ok() {
                    self.check_call_args(args, &params[1..]);
                    return ret;
                }
            }
        }
        // 3) 未命中。三种情形：
        //    a) 方法表命中但接收者/实参不匹配 → D0101 签名不匹配
        //    b) 接收者完全已知但无此方法 → D0101 没有方法
        //    c) 接收者未知（推断变量）或 FFI 句柄 → 宽容（FFI 走上方 D0111）
        for a in args {
            self.infer_expr(&a.value);
        }
        if exact_exists {
            self.report(
                "D0101",
                format!(
                    "方法 `{}.{}` 调用与签名不匹配（接收者或实参类型不符）",
                    ty_display(&rtr),
                    name
                ),
            );
        } else if self.is_fully_known(&rtr) {
            self.report(
                "D0101",
                format!("类型 {} 没有方法 `{}`", ty_display(&rtr), name),
            );
        }
        self.fresh_var()
    }

    /// http server 装配校验（D0112，docs/标准库_v1.md §4.1 装配表）：
    /// - 路由须为字符串字面量、handler 须为具名函数引用，否则跳过深度校验（v1 限制）
    /// - 路由 `:name` 在 handler 形参中按名存在，类型可解析 Int/Float/String
    /// - 非 :name 且无默认值的形参 → state 形参，至多一个，且与 Server[S] 的 S 单化
    fn check_http_assembly(&mut self, recv: &TyRef, args: &[Arg]) {
        let route = match &args[0].value {
            Expr::Str { parts, .. } if parts.len() == 1 => match &parts[0] {
                StrPart::Lit(s) => s.clone(),
                _ => return,
            },
            _ => return,
        };
        let Expr::Path { segs, .. } = &args[1].value else {
            return;
        };
        if segs.len() != 1 {
            return;
        }
        let handler_name = segs[0].clone();
        let Some(params) = self.fn_params.get(&handler_name).cloned() else {
            return; // 未知名/内建由常规调用检查报错
        };
        // RFC-0011：段内「参数名 + 字面后缀」（`:id:pin` / `:file.json`）按同一解析函数
        // 提取参数名；后缀不进入形参名。`:` 开头但参数名非法或尾冒号后缀 → D0112
        let mut route_params: Vec<String> = Vec::new();
        for seg in route.split('/') {
            if let Some((name, suffix)) = dyad_syntax::parse_route_segment(seg) {
                if suffix == ":" {
                    self.report(
                        "D0112",
                        format!(
                            "路由段 `{seg}` 的尾冒号后缀无意义：请写 `:name` 或 `:name:suffix`"
                        ),
                    );
                }
                route_params.push(name.to_string());
            } else if seg.starts_with(':') {
                self.report(
                    "D0112",
                    format!("路由段 `{seg}` 的参数名非法：须为 `[A-Za-z_][A-Za-z0-9_]*`"),
                );
            }
        }
        for rp in &route_params {
            let Some((_, ty, _)) = params.iter().find(|(n, _, _)| n == rp) else {
                self.report(
                    "D0112",
                    format!("路由参数 :{rp} 在 handler `{handler_name}` 形参中不存在（路径参数按名绑定）"),
                );
                continue;
            };
            let ct = self.conv_type(ty);
            let tr = self.resolve(&ct);
            if !matches!(&*tr, Ty::Int | Ty::Float | Ty::String) {
                self.report(
                    "D0112",
                    format!(
                        "路由参数 :{rp} 类型应为 Int/Float/String，实际 {}（docs/标准库_v1.md §4.1）",
                        ty_display(&tr)
                    ),
                );
            }
        }
        // 非 :name 且无默认值的形参分类：must struct → body（§4.1 第 4 行）、
        // Headers → 请求头（RFC-0010，至多一个），其余 → state
        let mut body_names: Vec<String> = Vec::new();
        let mut header_names: Vec<String> = Vec::new();
        let mut state_names: Vec<String> = Vec::new();
        let mut state_tys: Vec<Type> = Vec::new();
        for (n, ty, d) in &params {
            if route_params.contains(n) || *d {
                continue;
            }
            if let Type::Path { path, args } = ty {
                if args.is_empty() && path.len() == 1 && self.must_structs.contains(&path[0]) {
                    body_names.push(n.clone());
                    continue;
                }
                if args.is_empty() && path.len() == 1 && path[0] == "Headers" {
                    header_names.push(n.clone());
                    continue;
                }
            }
            state_names.push(n.clone());
            state_tys.push(ty.clone());
        }
        if body_names.len() > 1 {
            self.report(
                "D0112",
                format!(
                    "handler `{handler_name}` 有多个 must struct 形参（{}）：JSON body 至多装配一个（docs/标准库_v1.md §4.1）",
                    body_names.join(", ")
                ),
            );
        }
        if header_names.len() > 1 {
            self.report(
                "D0112",
                format!(
                    "handler `{handler_name}` 有多个 Headers 形参（{}）：请求头至多装配一个（docs/标准库_v1.md §4.1）",
                    header_names.join(", ")
                ),
            );
        }
        if state_names.len() > 1 {
            self.report(
                "D0112",
                format!(
                    "handler `{handler_name}` 有多个无法装配的形参（{}）：至多一个 state 形参，其余须为路径参数、must struct（body）、Headers（请求头）或有默认值（query）",
                    state_names.join(", ")
                ),
            );
        }
        // state 形参与 Server[S] 的 S 单化（S 未定则跳过）
        if let Some(sty) = state_tys.first() {
            let rr = self.resolve(recv);
            if let Ty::Named {
                name: rn,
                args: rargs,
            } = &*rr
            {
                if rn == "Server" && rargs.len() == 1 {
                    let st = self.conv_type(sty);
                    if let Err((x, _)) = self.sub.unify(&st, &rargs[0]) {
                        self.mismatch("handler state 形参类型与 Server state", &rargs[0], &x);
                    }
                }
            }
        }
    }

    /// 类型是否"完全已知"：内建类型 / 元组 / 函数 / 本文件声明的 struct / enum。
    /// FFI 句柄（Py / .dyi 类）方法集只见接口声明，不算完全已知。
    fn is_fully_known(&self, t: &TyRef) -> bool {
        match &**t {
            Ty::Int | Ty::Float | Ty::Bool | Ty::String | Ty::Duration | Ty::Unit => true,
            Ty::Tuple(_) | Ty::Fn { .. } => true,
            Ty::Named { name, .. } => {
                matches!(
                    name.as_str(),
                    "List"
                        | "Map"
                        | "Task"
                        | "Option"
                        | "Result"
                        | "Range"
                        | "JoinError"
                        | "Semaphore"
                        | "Permit"
                        | "Channel"
                        | "Mutex"
                        | "MutexGuard"
                        | "PyError"
                        | "Server"
                        | "Response"
                        | "Headers"
                ) || self.structs.contains_key(name)
                    || self.enums.contains_key(name)
            }
            _ => false,
        }
    }

    // ── FFI：.dyi 接口检查（决策 #17/#18/#19） ─────────────────

    /// 值是否为 FFI 句柄：不透明 Py，或 .dyi 声明过的类实例
    fn is_ffi_handle(&self, t: &TyRef) -> bool {
        match &**t {
            Ty::Py => true,
            Ty::Named { name, .. } => self.dyi_classes.contains(name),
            _ => false,
        }
    }

    /// DyiType → Ty
    fn dyi_to_ty(&self, t: &dyad_syntax::dyi::DyiType) -> TyRef {
        use dyad_syntax::dyi::DyiType as D;
        match t {
            D::Int => tint(),
            D::Float => tfloat(),
            D::Bool => tbool(),
            D::String => tstring(),
            D::Unit => tunit(),
            D::List(e) => named("List", vec![self.dyi_to_ty(e)]),
            D::Map(k, v) => named("Map", vec![self.dyi_to_ty(k), self.dyi_to_ty(v)]),
            D::Option(e) => named("Option", vec![self.dyi_to_ty(e)]),
            D::Tuple(ts) => tuple_ty(ts.iter().map(|t| self.dyi_to_ty(t)).collect()),
            D::Fn { params, ret } => fn_ty(
                params.iter().map(|t| self.dyi_to_ty(t)).collect(),
                self.dyi_to_ty(ret),
            ),
            D::Generic { name, args } => {
                named(name, args.iter().map(|t| self.dyi_to_ty(t)).collect())
            }
            D::Named(n) => named(n, vec![]),
            D::Py => tpy(),
        }
    }

    /// 模块级 / 类级 FFI 调用（torch.load / transformers.AutoTokenizer.from_pretrained）
    fn infer_py_module_call(&mut self, module: &str, fn_path: &[String], args: &[Arg]) -> TyRef {
        // 模块函数（含点分名 cuda.is_available）
        if let Some(df) = self.dyi.module_fn(module, fn_path).cloned() {
            self.hint_frame_dep(&df.full);
            return self.call_dyi_fn(&df, args);
        }
        // 类级接口（classmethod / staticmethod）：AutoTokenizer.from_pretrained
        if fn_path.len() >= 2 {
            let cls = fn_path[..fn_path.len() - 1].join(".");
            let method = fn_path.last().unwrap();
            if let Some(df) = self
                .dyi
                .class_method(&cls, method)
                .or_else(|| self.dyi.class_method(&format!("{module}.{cls}"), method))
                .cloned()
            {
                return self.call_dyi_fn(&df, args);
            }
        }
        // 未声明：D0111（决策 #18：FFI 调用必须经 .dyi 接口）；无注册表时宽容
        // （宽容占位用 Unknown：Var 会被后续方法调用的候选搜索错误定型，
        // 示例 4 回归：`defer tok.close()` 曾把 Py 句柄绑成 Channel[T]）
        if self.dyi.is_empty() {
            for a in args {
                self.infer_expr(&a.value);
            }
            return tunknown();
        }
        self.report(
            "D0111",
            format!("FFI 调用未在 .dyi 接口声明：{module}.{}", fn_path.join(".")),
        );
        for a in args {
            self.infer_expr(&a.value);
        }
        tunknown()
    }

    /// D0114（提示级，不阻断）：帧依赖 Python 内建的 .dyi 声明调用点，每符号一次。
    /// 嵌入解释器（pyo3）直调报 SystemError: frame does not exist，须在 Python
    /// helper 函数体内包装（如 tutorial_react/react_llm.py 的 calc 内部 eval）。
    /// 仅 py 模块函数路径触发（infer_py_module_call）；类实例方法是对象方法，
    /// 不依赖调用者帧，不在名单语义内
    const FRAME_DEPENDENT_BUILTINS: [&'static str; 7] = [
        "eval", "exec", "compile", "input", "locals", "globals", "vars",
    ];

    fn hint_frame_dep(&mut self, full: &str) {
        let bare = full.rsplit('.').next().unwrap_or("");
        if Self::FRAME_DEPENDENT_BUILTINS.contains(&bare)
            && self.frame_dep_warned.insert(full.to_string())
        {
            self.report_hint(
                "D0114",
                format!(
                    "FFI 无帧调用边界：{full} 依赖 Python 调用者帧，嵌入解释器直调报 SystemError: frame does not exist——须在 Python helper 函数体内包装（如 py.calc(expr) 内部 eval，见 tutorial_react/react_llm.py 的 calc）"
                ),
            );
        }
    }

    fn call_dyi_fn(&mut self, df: &dyad_syntax::dyi::DyiFn, args: &[Arg]) -> TyRef {
        let non_self: Vec<_> = df
            .params
            .iter()
            .filter(|p| !(p.name == "self" && p.ty.is_none()))
            .collect();
        let mut filled = vec![false; non_self.len()];
        let mut pos_next = 0usize;
        for a in args {
            let at = self.infer_expr(&a.value);
            match &a.name {
                Some(n) => match non_self.iter().position(|p| &p.name == n) {
                    Some(i) => {
                        let pt = self.dyi_to_ty(non_self[i].ty.as_ref().unwrap());
                        self.check_ffi_arg(&at, &pt, &df.full, n);
                        filled[i] = true;
                    }
                    None => self.report("D0101", format!("FFI 调用 {} 无命名参数 `{n}`", df.full)),
                },
                None => {
                    if pos_next < non_self.len() {
                        let p = &non_self[pos_next];
                        let pt = self.dyi_to_ty(p.ty.as_ref().unwrap());
                        self.check_ffi_arg(&at, &pt, &df.full, &p.name);
                        filled[pos_next] = true;
                    } else {
                        self.report(
                            "D0101",
                            format!(
                                "FFI 调用 {} 位置实参过多（期望 {} 个）",
                                df.full,
                                non_self.len()
                            ),
                        );
                    }
                    pos_next += 1;
                }
            }
        }
        // 未覆盖且无默认值 → 缺参
        for (i, p) in non_self.iter().enumerate() {
            if !filled[i] && p.default.is_none() {
                self.report(
                    "D0101",
                    format!("FFI 调用 {} 缺少参数 `{}`", df.full, p.name),
                );
            }
        }
        let ret = self.dyi_to_ty(&df.ret);
        if df.throws {
            // 决策 #19：throws → 调用返回 Result[T, PyError]
            named("Result", vec![ret, named("PyError", vec![])])
        } else {
            ret
        }
    }

    /// FFI 实参类型校验（.dyi 类实例与不透明 Py 可互换）
    fn check_ffi_arg(&mut self, arg: &TyRef, param: &TyRef, full: &str, pname: &str) {
        if let Err((a, _)) = self.sub.unify(arg, param) {
            let ar = self.resolve(arg);
            let pr = self.resolve(param);
            let compat = (matches!(&*pr, Ty::Py) && self.is_ffi_handle(&ar))
                || (matches!(&*ar, Ty::Py) && self.is_ffi_handle(&pr));
            if !compat {
                self.mismatch(
                    &format!("FFI 调用 {full} 参数 `{pname}` 类型不匹配"),
                    param,
                    &a,
                );
            }
        }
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
                format!(
                    "调用参数个数不匹配：期望 {} 个，实际 {} 个",
                    params.len(),
                    args.len()
                ),
            );
        }
        for (i, a) in args.iter().enumerate() {
            let t = self.infer_expr(&a.value);
            if let Some(p) = params.get(i) {
                if let Err((x, _)) = self.sub.unify(&t, p) {
                    // Py 兼容：.dyi 类实例与不透明 Py 句柄可互换（决策 #18）
                    let tr = self.resolve(&t);
                    let pr = self.resolve(p);
                    let compat = (matches!(&*pr, Ty::Py) && self.is_ffi_handle(&tr))
                        || (matches!(&*tr, Ty::Py) && self.is_ffi_handle(&pr));
                    if !compat {
                        self.mismatch("实参类型不匹配", p, &x);
                    }
                }
            }
        }
    }

    /// 命名载荷变体构造（RFC-0007）：按字段名对位、查缺失/重复/未知字段
    fn check_named_variant_args(
        &mut self,
        path: &[String],
        fields: &[String],
        args: &[Arg],
        payload: &[TyRef],
    ) {
        let mut provided = vec![false; fields.len()];
        if args.iter().any(|a| a.name.is_none()) {
            self.report(
                "D0101",
                format!("变体 {} 使用命名字段，构造请写字段名", path.join(".")),
            );
            for a in args {
                self.infer_expr(&a.value);
            }
            return;
        }
        for a in args {
            let Some(name) = &a.name else {
                unreachable!("上面已处理位置实参");
            };
            match fields.iter().position(|f| f == name) {
                Some(i) => {
                    if provided[i] {
                        self.report(
                            "D0101",
                            format!("变体 {} 字段 {} 重复赋值", path.join("."), name),
                        );
                    }
                    provided[i] = true;
                    let t = self.infer_expr(&a.value);
                    if let Some(p) = payload.get(i) {
                        if let Err((x, _)) = self.sub.unify(&t, p) {
                            self.mismatch("变体字段类型不匹配", p, &x);
                        }
                    }
                }
                None => {
                    self.report(
                        "D0101",
                        format!("变体 {} 没有字段 {}", path.join("."), name),
                    );
                    self.infer_expr(&a.value);
                }
            }
        }
        for (i, f) in fields.iter().enumerate() {
            if !provided[i] {
                self.report("D0101", format!("变体 {} 缺少字段 {}", path.join("."), f));
            }
        }
    }

    /// `?` 的错误通道检查：与当前函数返回类型的 E 单化；不行则解析 From 转换
    fn check_q_err(&mut self, err: &TyRef) {
        let Some(ret) = self.cur_ret.clone() else {
            return;
        };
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

    /// From 转换解析：impl From[E] for X 的 from(e: E) -> X；
    /// 遍历 from_pool[X]（待办 #20：多 impl 共存，任一载荷类型单化成功即有转换）
    fn has_from(&mut self, err: &TyRef, re: &TyRef) -> bool {
        let rer = self.resolve(re);
        let name = match &*rer {
            Ty::Named { name, .. } => name.clone(),
            _ => return false,
        };
        let Some(schemes) = self.from_pool.get(&name).cloned() else {
            return false;
        };
        for sch in schemes {
            let s = self.instantiate(&sch);
            if let Ty::Fn { params, .. } = &*s {
                if let Some(p) = params.first() {
                    if self.sub.unify(err, p).is_ok() {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn infer_binary(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr) -> TyRef {
        match op {
            // 决策 #4：or 仅 Bool 逻辑或；Option 回退改用 orelse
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
                    Ty::Named { name, .. } if name == "Option" => {
                        self.infer_expr(rhs);
                        self.report(
                            "D0101",
                            "or 左侧应为 Bool，Option 回退请改用 orelse（决策 #4：or 与 Option 回退拆分）",
                        );
                        self.fresh_var()
                    }
                    _ => {
                        self.infer_expr(rhs);
                        self.fresh_var()
                    }
                }
            }
            // orelse：Option 回退默认值 `opt orelse default` → T
            BinOp::OrElse => {
                let lt = self.infer_expr(lhs);
                let ltr = self.resolve(&lt);
                match &*ltr {
                    Ty::Named { name, args } if name == "Option" && args.len() == 1 => {
                        let rt = self.infer_expr(rhs);
                        if let Err((a, _)) = self.sub.unify(&rt, &args[0]) {
                            self.mismatch("orelse 默认值类型不匹配", &args[0], &a);
                        }
                        args[0].clone()
                    }
                    Ty::Bool => {
                        self.infer_expr(rhs);
                        self.report(
                            "D0101",
                            "orelse 左侧应为 Option，布尔逻辑请改用 or（决策 #4：or 与 Option 回退拆分）",
                        );
                        self.fresh_var()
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
                        format!("比较不支持 {} 与 {}", ty_display(&ltr), ty_display(&rtr)),
                    );
                }
                tbool()
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                let lt = self.infer_expr(lhs);
                let rt = self.infer_expr(rhs);
                let ltr = self.resolve(&lt);
                let rtr = self.resolve(&rt);
                match (&*ltr, &*rtr) {
                    (Ty::Int, Ty::Int) => tint(),
                    (Ty::Var(_) | Ty::Unknown, _) => {
                        self.sub.unify(&ltr, &tint()).ok();
                        if !matches!(&*rtr, Ty::Int | Ty::Var(_) | Ty::Unknown) {
                            self.report(
                                "D0101",
                                format!(
                                    "位运算仅支持 Int，得到 {} 与 {}",
                                    ty_display(&ltr),
                                    ty_display(&rtr)
                                ),
                            );
                        } else {
                            self.sub.unify(&rtr, &tint()).ok();
                        }
                        tint()
                    }
                    (_, Ty::Var(_) | Ty::Unknown) => {
                        self.sub.unify(&rtr, &tint()).ok();
                        if !matches!(&*ltr, Ty::Int) {
                            self.report(
                                "D0101",
                                format!(
                                    "位运算仅支持 Int，得到 {} 与 {}",
                                    ty_display(&ltr),
                                    ty_display(&rtr)
                                ),
                            );
                        }
                        tint()
                    }
                    _ => {
                        self.report(
                            "D0101",
                            format!(
                                "位运算仅支持 Int，得到 {} 与 {}",
                                ty_display(&ltr),
                                ty_display(&rtr)
                            ),
                        );
                        tint()
                    }
                }
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                let lt = self.infer_expr(lhs);
                let rt = self.infer_expr(rhs);
                let ltr = self.resolve(&lt);
                let rtr = self.resolve(&rt);
                match (&*ltr, &*rtr) {
                    (Ty::Int, Ty::Int) => tint(),
                    (Ty::Float, Ty::Float) | (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int) => {
                        tfloat()
                    }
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
                            format!("运算符不支持 {} 与 {}", ty_display(&ltr), ty_display(&rtr)),
                        );
                        self.fresh_var()
                    }
                }
            }
        }
    }
}
