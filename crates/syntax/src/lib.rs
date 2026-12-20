//! dyad-syntax：Dyad 语言前端
//!
//! 模块划分：
//! - `token`：token 类型定义（对应 EBNF 规格 §1~§2）
//! - `lexer`：词法分析器（缩进栈 + 全部 token）
//!
//! 验收标准：三个 Phase 0 示例（examples/*.dyad）必须零错误词法解析。

pub mod ast;
pub mod dyi;
pub mod lexer;
pub mod parser;
pub mod std_registry;
pub mod token;

pub use ast::*;
pub use dyi::{
    parse_dyi, parse_type, DyiBlock, DyiError, DyiFile, DyiFn, DyiParam, DyiRegistry, DyiType,
};
pub use lexer::{lex, lex_tracked, Comment, LexError, LexResult, LexTracked};
pub use parser::{parse, parse_in_file, parse_tokens, parse_tokens_in, ParseError};
pub use token::{Tk, Token};

/// 路由段解析（RFC-0011）：段以 `:` 开头时拆为「参数名 + 字面后缀」。
///
/// 参数名取最长的 `[A-Za-z_][A-Za-z0-9_]*` 前缀；其后全部字符为字面后缀（可为空）。
/// 例：`:id:pin` → (`id`, `:pin`)、`:file.json` → (`file`, `.json`)、`:id` → (`id`, "")。
/// 非参数段（不以 `:` 开头）、空参数名或非法首字符 → `None`。
/// checker 与 interp 共用，保证静态校验与运行时匹配同源。
pub fn parse_route_segment(seg: &str) -> Option<(&str, &str)> {
    let rest = seg.strip_prefix(':')?;
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    let mut end = first.len_utf8();
    for (i, c) in chars {
        if c.is_ascii_alphanumeric() || c == '_' {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    Some((&rest[..end], &rest[end..]))
}
