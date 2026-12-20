//! 词法分析器
//!
//! 规则来源：docs/语法规格_EBNF_v0.1.md §1~§2
//! - 缩进栈推导 INDENT/DEDENT（Python 式，规格 §1.1）
//! - `( ) [ ] { }` 内部换行与缩进被抑制
//! - `#` 行注释；`##` 文档注释（仅行首，token 化）
//! - 数字字面量含时长后缀（30s / 100ms / 1m / 0.5h）
//! - 字符串含插值占位，原始内容整体作为一个 Str token

use crate::token::{Tk, Token};

#[derive(Debug, Clone, PartialEq)]
pub struct LexError {
    /// 错误码（dyad-diagnostics 错误码表，如 "D0002"）
    pub code: &'static str,
    pub line: usize,
    pub col: usize,
    pub msg: String,
}

impl LexError {
    pub fn to_diagnostic(&self) -> dyad_diagnostics::Diagnostic {
        dyad_diagnostics::diagnostic(self.code, self.line, self.col, self.msg.clone())
    }
}

impl std::fmt::Display for LexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{}] 词法错误 {}:{}: {}",
            self.code, self.line, self.col, self.msg
        )
    }
}

pub type LexResult = Result<Vec<Token>, LexError>;

/// 行注释旁路表条目（fmt 注释保留用；`##` 文档注释走 token 流不在此表）
#[derive(Debug, Clone, PartialEq)]
pub struct Comment {
    /// `#` 所在行（1 起始）
    pub line: usize,
    /// `#` 所在列（1 起始）
    pub col: usize,
    /// 行首缩进宽度（全行注释 = `#` 前空格数；行尾注释 = 0）
    pub indent: usize,
    /// 行尾注释（跟在代码后）而非独立注释行
    pub trailing: bool,
    /// 原文（含 `#` 前缀，不含换行）
    pub text: String,
}

/// 词法结果 + 注释旁路表
pub struct LexTracked {
    pub tokens: Vec<Token>,
    /// 源码顺序排列的行注释（每行至多一条）
    pub comments: Vec<Comment>,
}

/// 词法分析入口
pub fn lex(src: &str) -> LexResult {
    let mut lx = Lexer::new(src);
    lx.run()
}

/// 词法分析入口（附带注释旁路表）
pub fn lex_tracked(src: &str) -> Result<LexTracked, LexError> {
    let mut lx = Lexer::new(src);
    let tokens = lx.run()?;
    Ok(LexTracked {
        tokens,
        comments: std::mem::take(&mut lx.comments),
    })
}

/// handle_bol 的分类结果
enum Bol {
    /// 空行或注释行：已消费换行，仍处于行首
    Blank,
    /// 代码行：缩进事件已发射，落到 token 匹配
    Code,
    /// 文件结束
    Eof,
}

struct Lexer<'a> {
    b: &'a [u8],
    i: usize,
    line: usize,
    col: usize,
    indents: Vec<usize>,
    depth: usize,
    at_bol: bool,
    eof: bool,
    out: Vec<Token>,
    comments: Vec<Comment>,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Lexer {
            b: src.as_bytes(),
            i: 0,
            line: 1,
            col: 1,
            indents: vec![0],
            depth: 0,
            at_bol: true,
            eof: false,
            out: Vec::new(),
            comments: Vec::new(),
        }
    }

    // ── 基础工具 ────────────────────────────────────────────

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn peek2(&self) -> Option<u8> {
        self.b.get(self.i + 1).copied()
    }

    fn bump(&mut self) -> u8 {
        let c = self.b[self.i];
        self.i += 1;
        if c == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        c
    }

    /// 消费一个换行（兼容 CRLF）
    fn bump_newline(&mut self) {
        if self.peek() == Some(b'\r') {
            self.bump();
        }
        if self.peek() == Some(b'\n') {
            self.bump();
        }
    }

    fn text_from(&self, s: usize) -> String {
        String::from_utf8_lossy(&self.b[s..self.i]).into_owned()
    }

    fn emit(&mut self, kind: Tk, text: impl Into<String>, line: usize, col: usize) {
        self.out.push(Token {
            kind,
            text: text.into(),
            line,
            col,
        });
    }

    fn err(&self, code: &'static str, msg: impl Into<String>) -> LexError {
        LexError {
            code,
            line: self.line,
            col: self.col,
            msg: msg.into(),
        }
    }

    // ── 主循环 ──────────────────────────────────────────────

    fn run(&mut self) -> LexResult {
        loop {
            if self.at_bol && self.depth == 0 {
                match self.handle_bol()? {
                    Bol::Blank => continue,
                    Bol::Eof => break,
                    Bol::Code => self.at_bol = false,
                }
            }
            self.token()?;
            if self.eof {
                break;
            }
        }
        self.finish()?;
        Ok(std::mem::take(&mut self.out))
    }

    /// 行首处理：测量缩进 / 跳过空行与注释 / 发射 INDENT-DEDENT
    fn handle_bol(&mut self) -> Result<Bol, LexError> {
        let mut w = 0usize;
        while self.peek() == Some(b' ') {
            self.bump();
            w += 1;
        }
        if self.peek() == Some(b'\t') {
            return Err(self.err("D0003", "缩进只允许空格，不允许制表符"));
        }

        match self.peek() {
            None => Ok(Bol::Eof),

            // 空行
            Some(b'\n') | Some(b'\r') => {
                self.bump_newline();
                Ok(Bol::Blank)
            }

            // 注释行（## 文档注释 token 化，# 行注释跳过）
            Some(b'#') => {
                let doc = self.peek2() == Some(b'#');
                if doc {
                    // 文档注释行按代码行处理缩进事件：
                    // 保证 DEDENT 先于 DOC_COMMENT 发射，parser 才能把
                    // 文档注释正确附着到下一个 item（而非上一块的内部）
                    self.adjust_indent(w)?;
                }
                let (l, c) = (self.line, self.col);
                self.bump();
                if doc {
                    self.bump();
                }
                let s = self.i;
                while let Some(ch) = self.peek() {
                    if ch == b'\n' || ch == b'\r' {
                        break;
                    }
                    self.bump();
                }
                if doc {
                    let text = self.text_from(s);
                    self.emit(Tk::DocComment, text, l, c);
                } else {
                    // 行注释旁路表（fmt 注释保留用）
                    let text = format!("#{}", self.text_from(s));
                    self.comments.push(Comment {
                        line: l,
                        col: c,
                        indent: w,
                        trailing: false,
                        text,
                    });
                }
                if self.peek().is_some() {
                    self.bump_newline();
                }
                Ok(Bol::Blank)
            }

            // 代码行：缩进事件
            Some(_) => {
                self.adjust_indent(w)?;
                Ok(Bol::Code)
            }
        }
    }

    /// 缩进层级调整：发射 INDENT / DEDENT
    fn adjust_indent(&mut self, w: usize) -> Result<(), LexError> {
        let top = *self.indents.last().unwrap();
        if w > top {
            self.indents.push(w);
            self.emit(Tk::Indent, "", self.line, 1);
        } else if w < top {
            while *self.indents.last().unwrap() > w {
                self.indents.pop();
                self.emit(Tk::Dedent, "", self.line, 1);
            }
            if *self.indents.last().unwrap() != w {
                return Err(self.err(
                    "D0004",
                    format!("不一致的缩进：当前 {w} 空格，不匹配任何上级缩进层级"),
                ));
            }
        }
        Ok(())
    }

    /// 单个 token 的词法
    fn token(&mut self) -> Result<(), LexError> {
        let c = match self.peek() {
            Some(c) => c,
            None => {
                self.eof = true;
                return Ok(());
            }
        };
        let start = (self.line, self.col);

        match c {
            b'\n' | b'\r' => {
                self.bump_newline();
                // 括号内换行被抑制（规格 §1.1）：不发射 NEWLINE
                if self.depth == 0 {
                    self.emit(Tk::Newline, "\n", start.0, start.1);
                    self.at_bol = true;
                }
            }

            b' ' => {
                self.bump();
            }

            b'\t' => return Err(self.err("D0003", "行内不允许制表符")),

            // 行中注释（文档注释只在行首由 handle_bol 处理）
            b'#' => {
                let s = self.i;
                while let Some(ch) = self.peek() {
                    if ch == b'\n' || ch == b'\r' {
                        break;
                    }
                    self.bump();
                }
                // 行尾注释旁路表（fmt 注释保留用）
                let text = self.text_from(s);
                self.comments.push(Comment {
                    line: start.0,
                    col: start.1,
                    indent: 0,
                    trailing: true,
                    text,
                });
            }

            b'"' => self.string(start)?,

            b'0'..=b'9' => self.number(start)?,

            c if c == b'_' || c.is_ascii_alphabetic() => self.ident(start),

            _ => self.punct(start)?,
        }
        Ok(())
    }

    // ── 各类字面量与符号 ────────────────────────────────────

    /// 数字：INT / FLOAT（digit.digit）/ DURATION（ms|s|m|h 后缀）
    fn number(&mut self, start: (usize, usize)) -> Result<(), LexError> {
        let s = self.i;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || c == b'_' {
                self.bump();
            } else {
                break;
            }
        }
        let mut kind = Tk::Int;
        // 注意：`1..=50` 中 '.' 后不是数字，避免误判为 FLOAT
        if self.peek() == Some(b'.') && self.peek2().map_or(false, |c| c.is_ascii_digit()) {
            kind = Tk::Float;
            self.bump();
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() || c == b'_' {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        let n = match (self.peek(), self.peek2()) {
            (Some(b'm'), Some(b's')) => 2,
            (Some(b's'), _) | (Some(b'm'), _) | (Some(b'h'), _) => 1,
            _ => 0,
        };
        if n > 0 {
            for _ in 0..n {
                self.bump();
            }
            kind = Tk::Duration;
        }
        let text = self.text_from(s);
        self.emit(kind, text, start.0, start.1);
        Ok(())
    }

    /// 字符串：原始内容（不含引号）；插值 `{expr}` 留给 parser 切分
    fn string(&mut self, start: (usize, usize)) -> Result<(), LexError> {
        self.bump(); // 开引号
        let s = self.i;
        loop {
            match self.peek() {
                None | Some(b'\n') | Some(b'\r') => return Err(self.err("D0002", "字符串未闭合")),
                Some(b'"') => {
                    let text = self.text_from(s);
                    self.bump(); // 闭引号
                    self.emit(Tk::Str, text, start.0, start.1);
                    return Ok(());
                }
                Some(b'\\') => {
                    self.bump();
                    match self.peek() {
                        Some(b'"') | Some(b'\\') => {
                            self.bump();
                        }
                        // C7 批：\n / \t / \r 语言级控制字符转义（反转义在 parser unescape_lit）
                        Some(b'n') | Some(b't') | Some(b'r') => {
                            self.bump();
                        }
                        _ => {
                            return Err(self.err("D0002", "非法转义（支持 \\\" \\\\ \\n \\t \\r）"))
                        }
                    }
                }
                Some(_) => {
                    self.bump();
                }
            }
        }
    }

    /// 标识符 / 保留字
    fn ident(&mut self, start: (usize, usize)) {
        let s = self.i;
        while let Some(c) = self.peek() {
            if c == b'_' || c.is_ascii_alphanumeric() {
                self.bump();
            } else {
                break;
            }
        }
        let text = self.text_from(s);
        let kind = keyword(&text).unwrap_or(Tk::Ident);
        self.emit(kind, text, start.0, start.1);
    }

    /// 符号（最长匹配），括号维护 bracket depth
    fn punct(&mut self, start: (usize, usize)) -> Result<(), LexError> {
        let s = self.i;
        let (k, n) = match (self.peek(), self.peek2()) {
            (Some(b'-'), Some(b'>')) => (Tk::Arrow, 2),
            (Some(b'='), Some(b'>')) => (Tk::FatArrow, 2),
            (Some(b'.'), Some(b'.')) => match self.b.get(self.i + 2) {
                Some(b'=') => (Tk::DotDotEq, 3),
                _ => (Tk::DotDot, 2),
            },
            (Some(b'='), Some(b'=')) => (Tk::EqEq, 2),
            (Some(b'!'), Some(b'=')) => (Tk::Ne, 2),
            (Some(b'!'), _) => (Tk::Bang, 1),
            (Some(b'%'), _) => (Tk::Percent, 1),
            (Some(b'<'), Some(b'<')) => (Tk::Shl, 2),
            (Some(b'>'), Some(b'>')) => (Tk::Shr, 2),
            (Some(b'&'), _) => (Tk::Amp, 1),
            (Some(b'|'), _) => (Tk::Pipe, 1),
            (Some(b'^'), _) => (Tk::Caret, 1),
            (Some(b'<'), Some(b'=')) => (Tk::Le, 2),
            (Some(b'>'), Some(b'=')) => (Tk::Ge, 2),
            (Some(b'+'), Some(b'=')) => (Tk::PlusEq, 2),
            (Some(b'-'), Some(b'=')) => (Tk::MinusEq, 2),
            (Some(b'*'), Some(b'=')) => (Tk::StarEq, 2),
            (Some(b'/'), Some(b'=')) => (Tk::SlashEq, 2),

            (Some(b'?'), _) => (Tk::Question, 1),
            (Some(b'='), _) => (Tk::Eq, 1),
            (Some(b'<'), _) => (Tk::Lt, 1),
            (Some(b'>'), _) => (Tk::Gt, 1),
            (Some(b'+'), _) => (Tk::Plus, 1),
            (Some(b'-'), _) => (Tk::Minus, 1),
            (Some(b'*'), _) => (Tk::Star, 1),
            (Some(b'/'), _) => (Tk::Slash, 1),

            (Some(b'('), _) => {
                self.depth += 1;
                (Tk::LParen, 1)
            }
            (Some(b')'), _) => {
                if self.depth == 0 {
                    return Err(self.err("D0005", "未匹配的 ')'"));
                }
                self.depth -= 1;
                (Tk::RParen, 1)
            }
            (Some(b'['), _) => {
                self.depth += 1;
                (Tk::LBracket, 1)
            }
            (Some(b']'), _) => {
                if self.depth == 0 {
                    return Err(self.err("D0005", "未匹配的 ']'"));
                }
                self.depth -= 1;
                (Tk::RBracket, 1)
            }
            (Some(b'{'), _) => {
                self.depth += 1;
                (Tk::LBrace, 1)
            }
            (Some(b'}'), _) => {
                if self.depth == 0 {
                    return Err(self.err("D0005", "未匹配的 '}'"));
                }
                self.depth -= 1;
                (Tk::RBrace, 1)
            }

            (Some(b':'), _) => (Tk::Colon, 1),
            (Some(b','), _) => (Tk::Comma, 1),
            (Some(b'.'), _) => (Tk::Dot, 1),

            (Some(ch), _) => return Err(self.err("D0001", format!("非法字符 '{}'", ch as char))),
            (None, _) => unreachable!(),
        };
        for _ in 0..n {
            self.bump();
        }
        let text = self.text_from(s);
        self.emit(k, text, start.0, start.1);
        Ok(())
    }

    /// EOF 收尾：补 NEWLINE、逐级 DEDENT、发射 EOF
    fn finish(&mut self) -> Result<(), LexError> {
        if self.depth != 0 {
            return Err(self.err("D0005", "存在未闭合的括号"));
        }
        if !self.at_bol && self.peek().is_none() {
            let (l, c) = (self.line, self.col);
            self.emit(Tk::Newline, "", l, c);
        }
        while self.indents.len() > 1 {
            self.indents.pop();
            self.emit(Tk::Dedent, "", self.line, 1);
        }
        let (l, c) = (self.line, self.col);
        self.emit(Tk::Eof, "", l, c);
        Ok(())
    }
}

/// 保留字表（规格 §1.3，共 24 个）
fn keyword(t: &str) -> Option<Tk> {
    Some(match t {
        "use" => Tk::Use,
        "struct" => Tk::Struct,
        "must" => Tk::Must,
        "enum" => Tk::Enum,
        "impl" => Tk::Impl,
        "fn" => Tk::Fn,
        "self" => Tk::SelfKw,
        "let" => Tk::Let,
        "mut" => Tk::Mut,
        "guard" => Tk::Guard,
        "else" => Tk::Else,
        "if" => Tk::If,
        "return" => Tk::Return,
        "match" => Tk::Match,
        "case" => Tk::Case,
        "in" => Tk::In,
        "and" => Tk::And,
        "or" => Tk::Or,
        "orelse" => Tk::OrElse,
        "not" => Tk::Not,
        "as" => Tk::As,
        "defer" => Tk::Defer,
        "spawn" => Tk::Spawn,
        "for" => Tk::For,
        "while" => Tk::While,
        "break" => Tk::Break,
        "select" => Tk::Select,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::Tk;

    fn kinds(src: &str) -> Vec<Tk> {
        lex(src)
            .expect("lex failed")
            .into_iter()
            .map(|t| t.kind)
            .collect()
    }

    #[test]
    fn simple_block() {
        let ks = kinds("fn main():\n    let x = 1\n");
        assert_eq!(
            ks,
            vec![
                Tk::Fn,
                Tk::Ident,
                Tk::LParen,
                Tk::RParen,
                Tk::Colon,
                Tk::Newline,
                Tk::Indent,
                Tk::Let,
                Tk::Ident,
                Tk::Eq,
                Tk::Int,
                Tk::Newline,
                Tk::Dedent,
                Tk::Eof,
            ]
        );
    }

    #[test]
    fn nested_indent_and_multi_dedent() {
        let ks = kinds("if a:\n    if b:\n        return 1\n    return 2\n");
        assert_eq!(
            ks,
            vec![
                Tk::If,
                Tk::Ident,
                Tk::Colon,
                Tk::Newline,
                Tk::Indent,
                Tk::If,
                Tk::Ident,
                Tk::Colon,
                Tk::Newline,
                Tk::Indent,
                Tk::Return,
                Tk::Int,
                Tk::Newline,
                Tk::Dedent,
                Tk::Return,
                Tk::Int,
                Tk::Newline,
                Tk::Dedent,
                Tk::Eof,
            ]
        );
    }

    /// 括号内换行被抑制，不产生 NEWLINE / INDENT
    #[test]
    fn bracket_suppression() {
        let ks = kinds("let a = f(1,\n        2)\n");
        assert_eq!(
            ks,
            vec![
                Tk::Let,
                Tk::Ident,
                Tk::Eq,
                Tk::Ident,
                Tk::LParen,
                Tk::Int,
                Tk::Comma,
                Tk::Int,
                Tk::RParen,
                Tk::Newline,
                Tk::Eof,
            ]
        );
    }

    #[test]
    fn comments_and_doc_comments() {
        let ks = kinds("## 文档注释\n# 行注释\nfn f():\n    return 1\n");
        assert_eq!(
            ks,
            vec![
                Tk::DocComment,
                Tk::Fn,
                Tk::Ident,
                Tk::LParen,
                Tk::RParen,
                Tk::Colon,
                Tk::Newline,
                Tk::Indent,
                Tk::Return,
                Tk::Int,
                Tk::Newline,
                Tk::Dedent,
                Tk::Eof,
            ]
        );
    }

    /// 数字 / 时长 / 范围运算符
    #[test]
    fn literals() {
        let ks = kinds("let d = 30s\nlet r = 1..=50\nlet f = 0.5h\n");
        assert_eq!(
            ks,
            vec![
                Tk::Let,
                Tk::Ident,
                Tk::Eq,
                Tk::Duration,
                Tk::Newline,
                Tk::Let,
                Tk::Ident,
                Tk::Eq,
                Tk::Int,
                Tk::DotDotEq,
                Tk::Int,
                Tk::Newline,
                Tk::Let,
                Tk::Ident,
                Tk::Eq,
                Tk::Duration,
                Tk::Newline,
                Tk::Eof,
            ]
        );
    }

    #[test]
    fn string_interpolation_raw() {
        let toks = lex("log.info(\"user {id} done\")\n").unwrap();
        let s = toks.iter().find(|t| t.kind == Tk::Str).unwrap();
        assert_eq!(s.text, "user {id} done");
    }

    #[test]
    fn bad_dedent_is_error() {
        assert!(lex("fn f():\n    return 1\n  return 2\n").is_err());
    }

    #[test]
    fn unterminated_string_is_error() {
        assert!(lex("let s = \"abc\n").is_err());
    }

    #[test]
    fn tab_indent_is_error() {
        assert!(lex("fn f():\n\treturn 1\n").is_err());
    }
}
