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
pub mod token;

pub use ast::*;
pub use dyi::{
    parse_dyi, parse_type, DyiBlock, DyiError, DyiFile, DyiFn, DyiParam, DyiRegistry, DyiType,
};
pub use lexer::{lex, lex_tracked, Comment, LexError, LexResult, LexTracked};
pub use parser::{parse, parse_in_file, parse_tokens, parse_tokens_in, ParseError};
pub use token::{Tk, Token};
