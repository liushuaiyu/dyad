//! AST —— 对应 docs/语法规格_EBNF_v0.1.md §3~§7
//!
//! v0.1.1 修订（规格 §12）已并入：
//! - `for` 为保留字；let 支持可选类型标注
//! - 闭包体仅支持空体或单表达式体
//! - match 表达式臂允许 `return expr`（Expr::Return）

/// 源码位置（1 起始行列）。诊断定位用；line==0 表示未知（ZERO_SPAN）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub col: usize,
}

/// 未知位置占位（checker cur_span 初始值等兜底场景；Expr 各变体现在均带 span）
pub const ZERO_SPAN: Span = Span { line: 0, col: 0 };

/// 顶层程序：item 序列
#[derive(Debug, Clone)]
pub struct Program {
    pub items: Vec<Item>,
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
    pub is_py: bool,
    pub path: Vec<String>,
    pub alias: Option<String>,
    pub selective: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct StructDef {
    pub doc: Vec<String>,
    /// struct 关键字起始位置（跳转定义用）
    pub span: Span,
    pub name: String,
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
    pub name: String,
    pub type_params: Vec<String>,
    pub variants: Vec<Variant>,
}

#[derive(Debug, Clone)]
pub struct Variant {
    pub name: String,
    /// 变体名起始位置（跳转定义用）
    pub span: Span,
    pub payload: Vec<Type>,
}

#[derive(Debug, Clone)]
pub struct ImplDef {
    pub doc: Vec<String>,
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
    Return(Option<Box<Expr>>, Span),
    Defer(Box<Expr>, Span),
    Assign {
        target: Expr,
        op: AssignOp,
        value: Expr,
        span: Span,
    },
    Expr(Expr, Span),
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
    /// 前缀 -
    UnaryNeg {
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
    /// spawn 调用 / spawn 闭包
    Spawn {
        inner: Box<Expr>,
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
            | Expr::Path { span, .. }
            | Expr::Field { span, .. }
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
