//! AST —— 对应 docs/语法规格_EBNF_v0.1.md §3~§7
//!
//! v0.1.1 修订（规格 §12）已并入：
//! - `for` 为保留字；let 支持可选类型标注
//! - 闭包体仅支持空体或单表达式体
//! - match 表达式臂允许 `return expr`（Expr::Return）

/// 源码位置（1 起始行列）。诊断定位用；line==0 表示未知（ZERO_SPAN）。
/// file = 源文件表下标（register_source_file；0 = 单文件/未知，C11 批多文件诊断定位）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub col: usize,
    pub file: u32,
}

/// 未知位置占位（checker cur_span 初始值等兜底场景；Expr 各变体现在均带 span）
pub const ZERO_SPAN: Span = Span {
    line: 0,
    col: 0,
    file: 0,
};

thread_local! {
    /// 源文件表（C11）：多文件项目（模块系统 v0 / 依赖拼接）下，
    /// 各单元独立解析、行列各自起始——诊断须带文件名才不误导（T-DM1-01）。
    /// 下标从 1 起（0 保留 = 单文件/未知）；单线程管线（parser/checker/CLI），
    /// thread_local 足够
    static FILE_TABLE: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 注册一个源文件名（CLI/模块层解析单元前调用），返回 span.file 用的表下标
pub fn register_source_file(name: &str) -> u32 {
    FILE_TABLE.with(|t| {
        let mut v = t.borrow_mut();
        v.push(name.to_string());
        v.len() as u32
    })
}

/// 表下标 → 文件名；0 或越界返回空串（渲染时不带文件前缀）
pub fn source_file_name(file: u32) -> String {
    if file == 0 {
        return String::new();
    }
    FILE_TABLE
        .with(|t| t.borrow().get(file as usize - 1).cloned())
        .unwrap_or_default()
}

/// 顶层程序：item 序列
#[derive(Debug, Clone)]
pub struct Program {
    pub items: Vec<Item>,
    /// 函数体内未被附着为声明的文档注释（C12）：
    /// Dyad `##` 仅声明前合法（Rust 同模型），体位置无处附着——parser 降级
    /// 记录 (源行号 1 起始, `#` 列 1 起始, "##" 后文本)，fmt 按原缩进插回，
    /// 不再静默丢失。多单元拼接程序由各单元 orphan_docs 合并
    pub orphan_docs: Vec<(usize, usize, String)>,
}

#[derive(Debug, Clone)]
pub enum Item {
    Use(UseDecl),
    Struct(StructDef),
    Enum(EnumDef),
    Impl(ImplDef),
    Fn(FnDef),
}

/// use 声明：`use std.http.{Server, Status}` / `use py.torch as torch`
#[derive(Debug, Clone)]
pub struct UseDecl {
    pub doc: Vec<String>,
    /// use 关键字起始位置（fmt 注释锚点用）
    pub span: Span,
    pub is_py: bool,
    /// 显式相对导入 `use ./x`：跳过内建前缀判定，强制按本地文件模块解析
    /// （D0119：本地文件与内建前缀同名时的显式逃生口）
    pub rel: bool,
    pub path: Vec<String>,
    pub alias: Option<String>,
    pub selective: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct StructDef {
    pub doc: Vec<String>,
    /// struct 关键字起始位置（跳转定义用）
    pub span: Span,
    /// 模块可见性（模块系统 v0）：pub 前缀 = 跨文件可导入
    pub is_pub: bool,
    pub name: String,
    /// 类型参数（RFC-0008）：`struct Box[T]`；空 = 非泛型
    pub type_params: Vec<String>,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub doc: Vec<String>,
    /// 字段名起始位置（跳转定义用）
    pub span: Span,
    pub name: String,
    pub ty: Type,
    /// must 子句（规格 §4.4）：可为纯路径（fs.exists）或带参调用
    pub constraints: Vec<Constraint>,
}

#[derive(Debug, Clone)]
pub struct Constraint {
    pub path: Vec<String>,
    pub args: Vec<Expr>,
}

#[derive(Debug, Clone)]
pub struct EnumDef {
    pub doc: Vec<String>,
    /// enum 关键字起始位置（跳转定义用）
    pub span: Span,
    /// 模块可见性（模块系统 v0）：pub 前缀 = 跨文件可导入
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<String>,
    pub variants: Vec<Variant>,
}

#[derive(Debug, Clone)]
pub struct Variant {
    pub name: String,
    /// 变体名起始位置（跳转定义用）
    pub span: Span,
    /// 位置载荷形态 `V(T1, T2)`（与 fields 互斥）
    pub payload: Vec<Type>,
    /// 命名载荷形态 `V(limit: Int, got: Int)`（RFC-0007；空 = 位置形态）
    pub fields: Vec<VariantField>,
    /// 文档注释（`##` 行，附着于变体；dyad doc 生成用）
    pub doc: Vec<String>,
}

/// enum 变体命名字段（RFC-0007）
#[derive(Debug, Clone)]
pub struct VariantField {
    pub name: String,
    /// 字段名起始位置（诊断用）
    pub span: Span,
    pub ty: Type,
}

#[derive(Debug, Clone)]
pub struct ImplDef {
    pub doc: Vec<String>,
    /// impl 关键字起始位置（fmt 注释锚点用）
    pub span: Span,
    /// 模块可见性（模块系统 v0）：pub 前缀 = 方法跨文件可用
    pub is_pub: bool,
    pub target: ImplTarget,
    pub fns: Vec<FnDef>,
}

#[derive(Debug, Clone)]
pub enum ImplTarget {
    /// impl ApiError: / impl Foo[T]:
    Inherent { name: String, type_args: Vec<Type> },
    /// impl From[PyError] for PipelineError:
    From { from: Type, for_name: String },
}

#[derive(Debug, Clone)]
pub struct FnDef {
    pub doc: Vec<String>,
    pub span: Span,
    /// 模块可见性（模块系统 v0）：pub 前缀 = 跨文件可导入
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<String>,
    pub params: Vec<Param>,
    pub ret: Option<Type>,
    /// 返回类型级 must 约束（RFC-0001 方案 A：后置条件，返回点执行）
    pub ret_musts: Vec<Constraint>,
    pub body: Block,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub self_: bool,
    /// 2026-12-19（D0121）：`mut` 参数标注——允许函数体内对参数做键/下标写入
    pub mutable: bool,
    pub name: String,
    pub ty: Type,
    pub default: Option<Expr>,
    /// 参数级 must 约束（RFC-0001 方案 A：前置条件，调用点执行）
    pub musts: Vec<Constraint>,
}

// ── 语句 ────────────────────────────────────────────────────

/// 语句块：stmts + 可选尾表达式（闭包单表达式体的隐式返回）
#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let {
        pat: Pattern,
        mutable: bool,
        ty: Option<Type>,
        value: Expr,
        span: Span,
    },
    Guard {
        pat: Option<Pattern>,
        expr: Expr,
        else_body: Block,
        span: Span,
    },
    If {
        cond: Expr,
        then: Block,
        else_: Option<ElseBranch>,
        span: Span,
    },
    For {
        pat: Pattern,
        iter: Expr,
        body: Block,
        span: Span,
    },
    /// while 语句（C4 批 2026-12-09）：条件循环，体可 break 跳出
    While {
        cond: Expr,
        body: Block,
        span: Span,
    },
    /// break 语句（C4 批 2026-12-09）：跳出一层循环（while/for 体）
    Break(Span),
    Return(Option<Box<Expr>>, Span),
    Defer(Box<Expr>, Span),
    Assign {
        target: Expr,
        op: AssignOp,
        value: Expr,
        span: Span,
    },
    /// select 语句（示例 4 / 决策 #12）：多路就绪等待，任一臂就绪即执行其臂体
    Select {
        arms: Vec<SelectArm>,
        span: Span,
    },
    Expr(Expr, Span),
}

/// select 臂操作分解（示例 4 / 决策 #12，规格 §10.8）：
/// `ch.recv()` / `task.join()` → (接收者表达式, 方法名)。
/// 兼容两种解析形态：`Method{recv,...}` 与 `Call{callee: Path[接收者…, 方法名]}`
/// （裸路径接收者的方法调用解析为两段路径 Call，如 `a.recv()`）
pub fn select_op_parts(op: &Expr) -> Option<(Expr, String)> {
    match op {
        Expr::Method { recv, name, .. } => Some(((**recv).clone(), name.clone())),
        Expr::Call { callee, .. } => match &**callee {
            Expr::Path { segs, .. } if segs.len() >= 2 => Some((
                Expr::Path {
                    segs: segs[..segs.len() - 1].to_vec(),
                    span: op.span(),
                },
                segs.last().unwrap().clone(),
            )),
            _ => None,
        },
        _ => None,
    }
}

/// select 臂操作的无实参校验（recv()/join() 均不携带实参与显式实例化）
pub fn select_op_no_args(op: &Expr) -> bool {
    match op {
        Expr::Method {
            args, type_args, ..
        } => args.is_empty() && type_args.is_empty(),
        Expr::Call { args, .. } => args.is_empty(),
        _ => false,
    }
}

/// select 臂（规格 §10.8 / 决策 #12）：
/// `case r = ch.recv() => ...`（绑定完整 Result）/ `case ch.recv() => ...`（不绑定）
/// / `case _ => ...`（default 兜底，无就绪臂时立即执行）
#[derive(Debug, Clone)]
pub struct SelectArm {
    /// 绑定名（`case r = ...`）；None = 不绑定；default 臂恒 None
    pub bind: Option<String>,
    /// 就绪操作：Channel.recv() / Task.join() 方法调用（default 臂为占位 None）
    pub op: Option<Expr>,
    /// `case _ =>` 兜底臂
    pub default_: bool,
    pub body: MatchBody,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ElseBranch {
    If(Box<Stmt>),
    Block(Block),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Eq,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
}

// ── 模式 ────────────────────────────────────────────────────

/// `allow_variant` 语境差异：match 中裸 Ident 存为 Binding，
/// 是否为枚举变体由类型检查器结合枚举定义判定（parser 不做语义判断）
#[derive(Debug, Clone)]
pub enum Pattern {
    Wildcard,
    Binding(String),
    Tuple(Vec<Pattern>),
    /// NotFound(_) / Elapsed() / Cancelled(经 checker 判定)
    Variant {
        path: Vec<String>,
        payloads: Option<Vec<Pattern>>,
        /// 命名载荷模式 `V(limit: n, got: g)`（RFC-0007；与 payloads 互斥）
        named: Option<Vec<(String, Pattern)>>,
    },
    Literal(Lit),
}

#[derive(Debug, Clone)]
pub enum Lit {
    Int(String),
    Float(String),
    Str(String),
    Bool(bool),
}

// ── 表达式 ──────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum Expr {
    Int {
        text: String,
        span: Span,
    },
    Float {
        text: String,
        span: Span,
    },
    Duration {
        text: String,
        span: Span,
    },
    Bool {
        value: bool,
        span: Span,
    },
    NoneLit {
        span: Span,
    },
    /// 字符串（插值已切分）
    Str {
        parts: Vec<StrPart>,
        span: Span,
    },
    List {
        items: Vec<Expr>,
        span: Span,
    },
    Tuple {
        items: Vec<Expr>,
        span: Span,
    },
    /// Map 字面量（RFC-0015）：键/值均为任意表达式（键运行期限 String/Int/Bool/Float）。
    /// 空表 `{}` 需类型上下文推断键/值类型；重复键保留源序，运行期后写覆盖
    Map {
        entries: Vec<(Expr, Expr)>,
        span: Span,
    },
    /// 路径：a.b.c（无调用的点链；span 起点为首段 Ident）
    Path {
        segs: Vec<String>,
        span: Span,
    },
    Field {
        recv: Box<Expr>,
        name: String,
        span: Span,
    },
    /// recv.name / recv.name[T](args)
    Method {
        recv: Box<Expr>,
        name: String,
        type_args: Vec<Type>,
        args: Vec<Arg>,
        span: Span,
    },
    Call {
        callee: Box<Expr>,
        /// 显式类型实参 `Channel[Int](1)`；空 = 常规调用
        type_args: Vec<Type>,
        args: Vec<Arg>,
        span: Span,
    },
    Index {
        recv: Box<Expr>,
        idx: Box<Expr>,
        span: Span,
    },
    /// 后缀 ?（Result/Option 传播）
    Question {
        inner: Box<Expr>,
        span: Span,
    },
    /// 前缀 -（C5 批新增前缀 not / ! 共用 UnaryNot）
    UnaryNeg {
        inner: Box<Expr>,
        span: Span,
    },
    /// 前缀 not / !（C5 批 2026-12-09：逻辑非，两形态同 AST，fmt 规范化为 not）
    UnaryNot {
        inner: Box<Expr>,
        span: Span,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    Range {
        from: Box<Expr>,
        to: Option<Box<Expr>>,
        inclusive: bool,
        span: Span,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
        span: Span,
    },
    /// fn(p) { expr }（v0.1：空体或单表达式体）
    Closure {
        params: Vec<String>,
        body: Block,
        span: Span,
    },
    /// spawn 调用 / spawn 闭包 / spawn 命名任务（决策 #15）
    Spawn {
        inner: Box<Expr>,
        /// 可选任务名：spawn(f, name: "producer")；仅观测用途，不传入任务体
        name: Option<Box<Expr>>,
        span: Span,
    },
    /// match 表达式臂内的 return（规格修订 #4）
    Return {
        value: Option<Box<Expr>>,
        span: Span,
    },
}

impl Expr {
    /// 表达式自身 span（起点为节点首个 token；所有变体均已接入 span）
    pub fn span(&self) -> Span {
        match self {
            Expr::Int { span, .. }
            | Expr::Float { span, .. }
            | Expr::Duration { span, .. }
            | Expr::Bool { span, .. }
            | Expr::NoneLit { span, .. }
            | Expr::Str { span, .. }
            | Expr::List { span, .. }
            | Expr::Tuple { span, .. }
            | Expr::Map { span, .. }
            | Expr::Path { span, .. }
            | Expr::Field { span, .. }
            | Expr::Method { span, .. }
            | Expr::Call { span, .. }
            | Expr::Index { span, .. }
            | Expr::Question { span, .. }
            | Expr::UnaryNeg { span, .. }
            | Expr::UnaryNot { span, .. }
            | Expr::Binary { span, .. }
            | Expr::Range { span, .. }
            | Expr::Match { span, .. }
            | Expr::Closure { span, .. }
            | Expr::Spawn { span, .. }
            | Expr::Return { span, .. } => *span,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Arg {
    pub name: Option<String>,
    pub value: Expr,
}

#[derive(Debug, Clone)]
pub enum StrPart {
    Lit(String),
    Interp(Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Or,
    /// orelse（决策 #4）：Option 回退专用，`opt orelse default`
    OrElse,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    /// %（C5 批 2026-12-09：取模；Int 截断取余 / Float f64 rem，对齐 Rust）
    Rem,
    /// 位运算（RFC-0013）：Int 64 位二补数语义
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Debug, Clone)]
pub struct MatchArm {
    pub pat: Pattern,
    pub body: MatchBody,
}

#[derive(Debug, Clone)]
pub enum MatchBody {
    Expr(Expr),
    Block(Block),
}

// ── 类型表达式 ──────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum Type {
    Path {
        path: Vec<String>,
        args: Vec<Type>,
    },
    /// T?
    Option(Box<Type>),
    /// (A, B, ...)；2 元及以上（1 元括号为透明分组）
    Tuple(Vec<Type>),
    /// fn(T) -> R
    Fn {
        params: Vec<Type>,
        ret: Option<Box<Type>>,
    },
}

/// 表达式是否以 match 缩进块收尾（决定语句终止符是否可省略）
pub fn expr_ends_block(e: &Expr) -> bool {
    matches!(e, Expr::Match { .. })
}
