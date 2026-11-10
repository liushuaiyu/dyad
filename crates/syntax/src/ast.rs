//! AST —— 对应 docs/语法规格_EBNF_v0.1.md §3~§7
//!
//! v0.1.1 修订（规格 §12）已并入：
//! - `for` 为保留字；let 支持可选类型标注
//! - 闭包体仅支持空体或单表达式体
//! - match 表达式臂允许 `return expr`（Expr::Return）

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
    pub name: String,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub doc: Vec<String>,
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
    pub name: String,
    pub type_params: Vec<String>,
    pub variants: Vec<Variant>,
}

#[derive(Debug, Clone)]
pub struct Variant {
    pub name: String,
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
    pub name: String,
    pub type_params: Vec<String>,
    pub params: Vec<Param>,
    pub ret: Option<Type>,
    pub body: Block,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub self_: bool,
    pub name: String,
    pub ty: Type,
    pub default: Option<Expr>,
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
    },
    Guard {
        pat: Option<Pattern>,
        expr: Expr,
        else_body: Block,
    },
    If {
        cond: Expr,
        then: Block,
        else_: Option<ElseBranch>,
    },
    For {
        pat: Pattern,
        iter: Expr,
        body: Block,
    },
    Return(Option<Box<Expr>>),
    Defer(Box<Expr>),
    Assign {
        target: Expr,
        op: AssignOp,
        value: Expr,
    },
    Expr(Expr),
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
    Variant { path: Vec<String>, payloads: Option<Vec<Pattern>> },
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
    Int(String),
    Float(String),
    Duration(String),
    Bool(bool),
    NoneLit,
    /// 字符串（插值已切分）
    Str(Vec<StrPart>),
    List(Vec<Expr>),
    Tuple(Vec<Expr>),
    /// 路径：a.b.c（无调用的点链）
    Path(Vec<String>),
    Field { recv: Box<Expr>, name: String },
    /// recv.name / recv.name[T](args)
    Method { recv: Box<Expr>, name: String, type_args: Vec<Type>, args: Vec<Arg> },
    Call { callee: Box<Expr>, args: Vec<Arg> },
    Index { recv: Box<Expr>, idx: Box<Expr> },
    /// 后缀 ?（Result/Option 传播）
    Question(Box<Expr>),
    /// 前缀 -
    UnaryNeg(Box<Expr>),
    Binary { op: BinOp, lhs: Box<Expr>, rhs: Box<Expr> },
    Range { from: Box<Expr>, to: Option<Box<Expr>>, inclusive: bool },
    Match { scrutinee: Box<Expr>, arms: Vec<MatchArm> },
    /// fn(p) { expr }（v0.1：空体或单表达式体）
    Closure { params: Vec<String>, body: Block },
    /// spawn 调用 / spawn 闭包
    Spawn(Box<Expr>),
    /// match 表达式臂内的 return（规格修订 #4）
    Return(Option<Box<Expr>>),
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
    Path { path: Vec<String>, args: Vec<Type> },
    /// T?
    Option(Box<Type>),
    /// (A, B, ...)；2 元及以上（1 元括号为透明分组）
    Tuple(Vec<Type>),
    /// fn(T) -> R
    Fn { params: Vec<Type>, ret: Option<Box<Type>> },
}

/// 表达式是否以 match 缩进块收尾（决定语句终止符是否可省略）
pub fn expr_ends_block(e: &Expr) -> bool {
    matches!(e, Expr::Match { .. })
}
