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

    // ── 保留字（26 个，规格 §1.3 v0.1.4） ──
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
    /// not（C5 批 2026-12-09：逻辑非，与 `!` 双形态）
    Not,
    /// while（C4 批 2026-12-09：§6 while_stmt，条件循环）
    While,
    /// break（C4 批 2026-12-09：跳出一层循环，仅 while/for 体合法）
    Break,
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
    /// !（C5 批 2026-12-09：逻辑非符号形态；!= 由最长匹配先判 Ne）
    Bang,
    /// %（C5 批 2026-12-09：取模运算符）
    Percent,
    /// 位运算（RFC-0013）：& | ^ << >>
    Amp,
    Pipe,
    Caret,
    Shl,
    Shr,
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
