//! dyad-lsp：Dyad 语言服务器原型（待办清单 Phase 2 "LSP 原型"）
//!
//! 能力（v0，同文件）：
//! - 诊断推送：didOpen/didChange 全量重新分析 → publishDiagnostics（复用 dyad-syntax + dyad-check）
//! - 悬停：光标下标识符的推断类型（复用 dyad-check analyze 的 hover 表；
//!   悬停声明名时降级显示符号种类与定义位置）
//! - 跳转定义：fn / struct / enum / variant / field / impl method
//!
//! 已知限制（原型刻意从简）：
//! - 全量重分析，无增量；单文档（多文档打开互不影响，但分析彼此独立）
//! - 悬停表按"表达式起点"记录，方法名/字段名位置无独立类型条目
//!   （悬停接收者可得到其类型）
//! - LSP 列按字符数近似 UTF-16 单元（标识符场景均为 ASCII，不受影响）
//!
//! 纯函数（analyze_src / word_at / hover_text / definition_at / to_lsp_diags）
//! 与 tower-lsp 运行时解耦，可脱离 stdio 单测。

use std::collections::HashMap;

use dyad_check::{Analysis, Symbol, SymbolKind};
use dyad_diagnostics::Diagnostic;
use dyad_syntax::parse;
use tower_lsp::lsp_types::{self as lsp, Url};

// ── 文档分析 ────────────────────────────────────────────────

/// 单文档分析结果：源文本 + 诊断 + hover 类型表 + 符号表
#[derive(Debug, Clone)]
pub struct DocAnalysis {
    pub text: String,
    /// false = 语法错误（此时 types/symbols 为空）
    pub parse_ok: bool,
    pub diags: Vec<Diagnostic>,
    /// (1 起始行, 1 起始列) → 推断类型显示串
    pub types: HashMap<(usize, usize), String>,
    pub symbols: Vec<Symbol>,
}

/// 解析 + 类型检查 + 符号采集（语法错误时返回错误诊断，类型层跳过）
pub fn analyze_src(src: &str) -> DocAnalysis {
    match parse(src) {
        Ok(prog) => {
            let Analysis {
                diags,
                types,
                symbols,
            } = dyad_check::analyze(&prog);
            DocAnalysis {
                text: src.to_string(),
                parse_ok: true,
                diags,
                types,
                symbols,
            }
        }
        Err(e) => DocAnalysis {
            text: src.to_string(),
            parse_ok: false,
            diags: vec![e.to_diagnostic()],
            types: HashMap::new(),
            symbols: Vec::new(),
        },
    }
}

// ── 光标文本工具 ────────────────────────────────────────────

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}
fn is_ident_cont(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 光标下的标识符。入参 LSP 0 起始行列 → 返回 (词, 1 起始行, 1 起始列)。
/// 光标停在标识符内或紧邻其后一个字符都算命中（编辑器悬停的常见位置）。
pub fn word_at(src: &str, line0: usize, char0: usize) -> Option<(String, usize, usize)> {
    let line = src.lines().nth(line0)?;
    // LSP 列按字符（近似 UTF-16），此处按 char 索引
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return None;
    }
    // 光标列越界一行末尾时允许停在最后一个字符后
    // 光标不在标识符字符上时：仅当左侧紧邻标识符（词尾后一字符）才命中，
    // 且归入左侧词——避免向右扩张吞掉下一个词
    let mut cur = char0.min(chars.len() - 1);
    if !is_ident_start(chars[cur]) && !is_ident_cont(chars[cur]) {
        if cur == 0 || !(is_ident_start(chars[cur - 1]) || is_ident_cont(chars[cur - 1])) {
            return None;
        }
        cur -= 1;
    }
    let mut start = cur;
    while start > 0 && is_ident_cont(chars[start - 1]) {
        start -= 1;
    }
    let mut end = cur;
    while end + 1 < chars.len() && is_ident_cont(chars[end + 1]) {
        end += 1;
    }
    let word: String = chars[start..=end].iter().collect();
    Some((word, line0 + 1, start + 1))
}

/// 标识符宽度（列数），用于诊断/定义的 range 终点
fn ident_width(line: &str, col1: usize) -> usize {
    let chars: Vec<char> = line.chars().collect();
    let start = col1.saturating_sub(1);
    if start >= chars.len() || !is_ident_start(chars[start]) {
        return 1;
    }
    let mut w = 1;
    while start + w < chars.len() && is_ident_cont(chars[start + w]) {
        w += 1;
    }
    w
}

// ── 悬停 ────────────────────────────────────────────────────

/// 悬停内容：光标处推断类型的 Markdown；无类型条目时降级为符号说明
pub fn hover_text(a: &DocAnalysis, line0: usize, char0: usize) -> Option<String> {
    let (word, line1, col1) = word_at(&a.text, line0, char0)?;
    if let Some(ty) = a.types.get(&(line1, col1)) {
        return Some(format!("`{ty}`"));
    }
    // 降级：悬停声明名（def 站点无类型条目）→ 显示符号种类
    let sym = a.symbols.iter().find(|s| {
        s.name == word && s.line == line1 && (col1..col1 + word.chars().count()).contains(&s.col)
    })?;
    let kind = sym.kind.as_str();
    match &sym.container {
        Some(c) => Some(format!("`{c}.{word}` —— {kind} 声明")),
        None => Some(format!("`{word}` —— {kind} 声明")),
    }
}

// ── 跳转定义 ────────────────────────────────────────────────

/// 跳转定义目标：(1 起始行, 1 起始列, 名称宽度)。v0 同文件。
/// 光标词前带 `.` 时优先匹配方法（impl），否则按名称首次匹配。
pub fn definition_at(a: &DocAnalysis, line0: usize, char0: usize) -> Option<(usize, usize, usize)> {
    let (word, line1, col1) = word_at(&a.text, line0, char0)?;
    let before_dot = line_text_at(&a.text, line1, col1)
        .map(|t| t.ends_with('.'))
        .unwrap_or(false);
    let name_w = word.chars().count();
    let mut hit: Option<&Symbol> = None;
    for s in &a.symbols {
        if s.name != word {
            continue;
        }
        if before_dot && s.kind == SymbolKind::Method {
            hit = Some(s);
            break;
        }
        if hit.is_none() {
            hit = Some(s);
        }
    }
    let s = hit?;
    Some((s.line, s.col, name_w))
}

/// 取 (1 起始行, 1 起始列) 前一个字符所在的文本片段（判定 `.` 前缀）
fn line_text_at(src: &str, line1: usize, col1: usize) -> Option<String> {
    let line = src.lines().nth(line1 - 1)?;
    let chars: Vec<char> = line.chars().collect();
    let end = col1.saturating_sub(1);
    if end == 0 || end > chars.len() {
        return None;
    }
    Some(chars[end - 1..end].iter().collect())
}

// ── 诊断转换 ────────────────────────────────────────────────

/// Dyad 诊断（1 起始行列）→ LSP 诊断（0 起始）；range 覆盖光标处标识符宽度
pub fn to_lsp_diags(diags: &[Diagnostic], src: &str) -> Vec<lsp::Diagnostic> {
    diags
        .iter()
        .map(|d| {
            let line0 = d.line.saturating_sub(1);
            let char0 = d.col.saturating_sub(1);
            let width = src
                .lines()
                .nth(line0)
                .map(|l| ident_width(l, d.col))
                .unwrap_or(1);
            let severity = match d.severity {
                dyad_diagnostics::Severity::Error => lsp::DiagnosticSeverity::ERROR,
                dyad_diagnostics::Severity::Warning => lsp::DiagnosticSeverity::WARNING,
                dyad_diagnostics::Severity::Hint => lsp::DiagnosticSeverity::HINT,
            };
            let mut message = d.message.clone();
            if !d.hint.is_empty() {
                message.push_str("\n\n→ ");
                message.push_str(d.hint);
            }
            lsp::Diagnostic {
                range: lsp::Range {
                    start: lsp::Position {
                        line: line0 as u32,
                        character: char0 as u32,
                    },
                    end: lsp::Position {
                        line: line0 as u32,
                        character: (char0 + width) as u32,
                    },
                },
                severity: Some(severity),
                code: Some(lsp::NumberOrString::String(d.code.to_string())),
                code_description: None,
                source: Some("dyad".into()),
                message,
                related_information: None,
                tags: None,
                data: None,
            }
        })
        .collect()
}

// ── 语言服务器 ──────────────────────────────────────────────

use std::sync::Arc;
use tokio::sync::RwLock;

struct Backend {
    client: tower_lsp::Client,
    docs: RwLock<HashMap<Url, Arc<DocAnalysis>>>,
}

impl Backend {
    fn new(client: tower_lsp::Client) -> Self {
        Backend {
            client,
            docs: RwLock::new(HashMap::new()),
        }
    }

    /// 更新文档并全量推送诊断
    async fn update_and_publish(&self, uri: Url, text: &str) {
        let a = Arc::new(analyze_src(text));
        let lsp_diags = to_lsp_diags(&a.diags, text);
        self.docs.write().await.insert(uri.clone(), a);
        self.client.publish_diagnostics(uri, lsp_diags, None).await;
    }
}

#[tower_lsp::async_trait]
impl tower_lsp::LanguageServer for Backend {
    async fn initialize(
        &self,
        _: lsp::InitializeParams,
    ) -> tower_lsp::jsonrpc::Result<lsp::InitializeResult> {
        Ok(lsp::InitializeResult {
            capabilities: lsp::ServerCapabilities {
                text_document_sync: Some(lsp::TextDocumentSyncCapability::Kind(
                    lsp::TextDocumentSyncKind::FULL,
                )),
                hover_provider: Some(lsp::HoverProviderCapability::Simple(true)),
                definition_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            server_info: Some(lsp::ServerInfo {
                name: "dyad-lsp".into(),
                version: Some("0.1.0".into()),
            }),
        })
    }

    async fn did_open(&self, p: lsp::DidOpenTextDocumentParams) {
        let item = p.text_document;
        self.update_and_publish(item.uri, &item.text).await;
    }

    async fn did_change(&self, p: lsp::DidChangeTextDocumentParams) {
        // 全量同步：取最后一个无 range 的变更内容
        if let Some(last) = p.content_changes.last() {
            self.update_and_publish(p.text_document.uri, &last.text)
                .await;
        }
    }

    async fn did_close(&self, p: lsp::DidCloseTextDocumentParams) {
        // 关闭时清空诊断
        self.client
            .publish_diagnostics(p.text_document.uri.clone(), vec![], None)
            .await;
        self.docs.write().await.remove(&p.text_document.uri);
    }

    async fn shutdown(&self) -> tower_lsp::jsonrpc::Result<()> {
        Ok(())
    }

    async fn hover(&self, p: lsp::HoverParams) -> tower_lsp::jsonrpc::Result<Option<lsp::Hover>> {
        let pos = p.text_document_position_params;
        let a = { self.docs.read().await.get(&pos.text_document.uri).cloned() };
        let Some(a) = a else { return Ok(None) };
        let line0 = pos.position.line as usize;
        let char0 = pos.position.character as usize;
        let Some(text) = hover_text(&a, line0, char0) else {
            return Ok(None);
        };
        Ok(Some(lsp::Hover {
            contents: lsp::HoverContents::Markup(lsp::MarkupContent {
                kind: lsp::MarkupKind::Markdown,
                value: text,
            }),
            range: None,
        }))
    }

    async fn goto_definition(
        &self,
        p: lsp::GotoDefinitionParams,
    ) -> tower_lsp::jsonrpc::Result<Option<lsp::GotoDefinitionResponse>> {
        let pos = p.text_document_position_params;
        let a = { self.docs.read().await.get(&pos.text_document.uri).cloned() };
        let Some(a) = a else { return Ok(None) };
        let line0 = pos.position.line as usize;
        let char0 = pos.position.character as usize;
        let Some((line1, col1, width)) = definition_at(&a, line0, char0) else {
            return Ok(None);
        };
        let range = lsp::Range {
            start: lsp::Position {
                line: (line1 - 1) as u32,
                character: (col1 - 1) as u32,
            },
            end: lsp::Position {
                line: (line1 - 1) as u32,
                character: (col1 - 1 + width) as u32,
            },
        };
        Ok(Some(lsp::GotoDefinitionResponse::Scalar(lsp::Location {
            uri: pos.text_document.uri,
            range,
        })))
    }
}

/// 启动 stdio 语言服务器（`dyad lsp` 子命令入口）
pub fn run_stdio() {
    let rt = tokio::runtime::Runtime::new().expect("无法创建 tokio runtime");
    rt.block_on(async {
        let (service, socket) = tower_lsp::LspService::new(Backend::new);
        tower_lsp::Server::new(tokio::io::stdin(), tokio::io::stdout(), socket)
            .serve(service)
            .await;
    });
}

// ── 测试 ────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
enum E:
    A
    B

fn helper(x: Int) -> Int:
    return x + 1

fn main():
    let xs = [1, 2, 3]
    let y = helper(2)
    let n = xs.len()
    if y > 2:
        log.info(\"n={n}\")
";

    #[test]
    fn word_at_mid_word_and_boundary() {
        let line = "let n = xs.len()\n";
        let src = format!("fn main():\n    {line}");
        // 光标在 xs 中间（0 起始列 13 = 's'）→ 词起于 1 起始列 13
        let (w, l, c) = word_at(&src, 1, 13).unwrap();
        assert_eq!((w.as_str(), l, c), ("xs", 2, 13));
        // 光标在词尾后的 '.' 处（0 起始列 14）→ 仍命中 xs
        let (w, _, c) = word_at(&src, 1, 14).unwrap();
        assert_eq!((w.as_str(), c), ("xs", 13));
        // 光标在 '=' 与 'xs' 之间的空格上（0 起始列 11）→ None
        assert!(word_at(&src, 1, 11).is_none());
    }

    #[test]
    fn analyze_src_collects_symbols_and_types() {
        let a = analyze_src(SAMPLE);
        assert!(a.parse_ok);
        assert!(a.diags.is_empty(), "示例应零诊断：{:?}", a.diags);
        // 符号表：fn / enum / variant（SAMPLE 中 helper 在第 5 行）
        let find = |name: &str| a.symbols.iter().find(|s| s.name == name).unwrap();
        let helper = find("helper");
        assert_eq!(
            (helper.kind, helper.line, helper.col),
            (SymbolKind::Fn, 5, 4)
        );
        let variant = find("A");
        assert_eq!(variant.kind, SymbolKind::Variant);
        assert_eq!(variant.container.as_deref(), Some("E"));
        // hover 表：xs.len() 的接收者（第 11 行，xs 起于列 13）
        let ty = a.types.get(&(11, 13)).expect("xs 使用处应有类型条目");
        assert_eq!(ty, "List[Int]");
        // helper(2) 调用点 → 函数类型（内层被调者优先于外层调用）
        let ty = a.types.get(&(10, 13)).expect("helper 调用点应有类型条目");
        assert_eq!(ty, "fn(Int) -> Int");
    }

    #[test]
    fn hover_shows_type_then_symbol_fallback() {
        let a = analyze_src(SAMPLE);
        // 悬停 xs 使用处（0 起始行 10、列 13）→ List[Int]
        let h = hover_text(&a, 10, 13).unwrap();
        assert_eq!(h, "`List[Int]`");
        // 悬停声明名 helper（0 起始行 4、列 3）→ 降级为符号说明
        let h = hover_text(&a, 4, 3).unwrap();
        assert!(h.contains("fn 声明"), "实际：{h}");
        // 悬停空白处 → None
        assert!(hover_text(&a, 8, 7).is_none());
    }

    #[test]
    fn definition_jumps_to_decl() {
        let a = analyze_src(SAMPLE);
        // helper(2) 调用处（0 起始行 9、列 12）→ fn 声明（5 行 4 列）
        let (l, c, w) = definition_at(&a, 9, 12).unwrap();
        assert_eq!((l, c, w), (5, 4, 6));
        // 枚举变体使用：case A（块形臂）→ 变体声明（2 行 5 列）
        let src = "enum E:\n    A\n    B\n\nfn pick(e: E) -> Int:\n    return match e:\n        case A:\n            1\n        case B:\n            2\n";
        let a2 = analyze_src(src);
        assert!(a2.parse_ok, "块形臂应可解析");
        let (l, c, _) = definition_at(&a2, 6, 13).unwrap();
        assert_eq!((l, c), (2, 5));
    }

    #[test]
    fn parse_error_yields_diagnostic() {
        let a = analyze_src("fn main(:\n    return 1");
        assert!(!a.parse_ok);
        assert_eq!(a.diags.len(), 1);
        assert!(!a.diags[0].code.is_empty());
    }

    #[test]
    fn lsp_diag_is_zero_based_and_covers_word() {
        let src = "fn main():\n    let x: Str = 1\n";
        let prog = parse(src).unwrap();
        let diags = dyad_check::check(&prog);
        assert!(!diags.is_empty());
        let out = to_lsp_diags(&diags, src);
        let d = &out[0];
        // 1 起始 → 0 起始
        assert_eq!(d.range.start.line, 1);
        assert!(
            d.range.end.character > d.range.start.character,
            "range 必须非空（否则 VS Code 无波浪线）"
        );
        assert_eq!(d.source.as_deref(), Some("dyad"));
        assert!(d.message.contains('→'), "hint 应并入 message");
    }
}
