//! Token 定义 —— 与 docs/语法规格_EBNF_v0.1.md §1~§2 一一对应

/// token 种类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tk {
    // ── 结构 ──
    Newline,
    Indent,
    Dedent,
    Eof,

    // ── 字面量 ──
    Int,
    Float,
    Duration,
    /// 字符串原始内容（含插值占位 `{expr}`，插值切分由 parser 处理）
    Str,
    /// `##` 文档注释（附着于下一个 item）
    DocComment,

    // ── 保留字（21 个，规格 §1.3） ──
    Use,
    Struct,
    Must,
    Enum,
    Impl,
    Fn,
    /// self
    SelfKw,
    Let,
    Mut,
    Guard,
    Else,
    If,
    Return,
    Match,
    Case,
    In,
    And,
    Or,
    /// orelse（决策 #4：Option 回退专用运算符，or 收窄为 Bool 逻辑或）
    OrElse,
    As,
    Defer,
    Spawn,
    /// for（v0.1.1 修订：规格 §1.3 原漏列，§6 for_stmt 需要）
    For,
    /// select（示例 4 / 决策 #12：多路就绪等待语句；规格 §12 修订 #10 转正）
    Select,

    // ── 标识符 ──
    Ident,

    // ── 符号 ──
    /// ->
    Arrow,
    /// =>
    FatArrow,
    /// ?（Result 传播）
    Question,
    /// ..
    DotDot,
    /// ..=
    DotDotEq,
    Eq,
    EqEq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Plus,
    Minus,
    Star,
    Slash,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Colon,
    Comma,
    Dot,
}

/// 单个 token：种类 + 原文 + 位置（1-based 行列）
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: Tk,
    pub text: String,
    pub line: usize,
    pub col: usize,
}
