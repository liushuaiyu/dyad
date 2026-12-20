//! 错误用例集：规格 §9 "不支持/非法"清单一一对应错误码断言
//!
//! 每条非法写法 → 期望 D 码。诊断码表见 crates/diagnostics/src/lib.rs。

use dyad_syntax::{lex, parse, parse_tokens, Tk, Token};

/// 词法错误码
fn lex_code(src: &str) -> String {
    lex(src).unwrap_err().code.to_string()
}

/// 解析错误码
fn parse_code(src: &str) -> String {
    parse(src).unwrap_err().code.to_string()
}

/// 解析成功（无语法错误）
fn assert_ok(src: &str) {
    parse(src).expect("应解析成功");
}

#[test]
fn d0001_illegal_char() {
    // 装饰器 @ 是明确不支持的语法（规格 §9）
    assert_eq!(lex_code("fn f():\n    return @x\n"), "D0001");
}

#[test]
fn d0002_unterminated_string() {
    assert_eq!(lex_code("let s = \"abc\n"), "D0002");
}

#[test]
fn d0002_illegal_escape() {
    // \q 转义不支持（v0.2 支持 \" \\ \n \t \r，C7 批扩展后仍拒绝未知转义）
    assert_eq!(lex_code("let s = \"a\\qb\"\n"), "D0002");
}

#[test]
fn d0003_tab_indent() {
    assert_eq!(lex_code("fn f():\n\treturn 1\n"), "D0003");
}

#[test]
fn d0004_inconsistent_indent() {
    assert_eq!(lex_code("fn f():\n    return 1\n  return 2\n"), "D0004");
}

#[test]
fn d0005_unmatched_bracket() {
    assert_eq!(lex_code("fn f():\n    return 1)\n"), "D0005");
}

#[test]
fn d0005_unclosed_bracket_at_eof() {
    assert_eq!(lex_code("fn f():\n    return f(1\n"), "D0005");
}

#[test]
fn d0006_default_syntax_error() {
    // struct 声明缺冒号：词法正常，parse 阶段默认码
    assert_eq!(parse_code("struct User\n    name: String\n"), "D0006");
}

#[test]
fn d0007_chained_comparison() {
    assert_eq!(
        parse_code("fn f():\n    if a < b < c:\n        return 1\n"),
        "D0007"
    );
}

#[test]
fn d0007_arithmetic_then_comparison_ok() {
    // 算术后接比较不是链（2026-12-03 修复：D0007 此前误拒 `1 + 1 == 2`）
    assert_ok("fn f():\n    let a = 1 + 1 == 2\n    let b = a - 1 < 3\n");
}

#[test]
fn d0008_positional_after_named() {
    assert_eq!(parse_code("fn f():\n    log.info(a, b: 1, c)\n"), "D0008");
}

#[test]
fn d0009_closure_multi_statement() {
    // 闭包体内出现语句（return）即拒绝（规格修订 #3）
    assert_eq!(
        parse_code("fn f():\n    let g = fn(x) { return x }\n"),
        "D0009"
    );
}

#[test]
fn d0010_block_unclosed_via_tokens() {
    // 正常词法下 finish() 会补齐 DEDENT，此错误只在 token 流异常时出现；
    // 用手构造的 token 流验证 parser 防御性检查：块内有 Indent 无 Dedent
    let toks = vec![
        tok(Tk::Fn, "fn", 1, 1),
        tok(Tk::Ident, "f", 1, 4),
        tok(Tk::LParen, "(", 1, 5),
        tok(Tk::RParen, ")", 1, 6),
        tok(Tk::Colon, ":", 1, 7),
        tok(Tk::Newline, "\n", 1, 8),
        tok(Tk::Indent, "", 2, 1),
        tok(Tk::Return, "return", 2, 5),
        tok(Tk::Int, "1", 2, 12),
        tok(Tk::Newline, "\n", 2, 13),
        tok(Tk::Eof, "", 3, 1),
    ];
    let err = parse_tokens(toks).unwrap_err();
    assert_eq!(err.code, "D0010");
}

#[test]
fn d0011_missing_newline_after_stmt() {
    assert_eq!(parse_code("fn f():\n    let x = 1 let y = 2\n"), "D0011");
}

#[test]
fn d0012_generic_method_without_call() {
    assert_eq!(
        parse_code("fn f(self):\n    return self.as[Tensor]\n"),
        "D0012"
    );
}

#[test]
fn d0013_interp_unclosed() {
    assert_eq!(parse_code("fn f():\n    log.info(\"{a\")\n"), "D0013");
}

#[test]
fn d0013_interp_nested_brace() {
    assert_eq!(parse_code("fn f():\n    log.info(\"{a{b}\")\n"), "D0013");
}

/// 诊断转换冒烟：错误 → Diagnostic → 人读渲染带码与 hint
#[test]
fn error_to_diagnostic_render() {
    let err = parse("fn f():\n    if a < b < c:\n        return 1\n").unwrap_err();
    let d = err.to_diagnostic();
    assert_eq!(d.code, "D0007");
    let s = d.render();
    assert!(s.starts_with("D0007 [error] 2:"));
    assert!(s.contains("→ 拆成两个比较"));
    // JSON 输出可解析性冒烟
    let j = d.to_json();
    assert!(j.starts_with("{\"code\":\"D0007\""));
    assert!(j.ends_with("}"));
}

fn tok(kind: Tk, text: &str, line: usize, col: usize) -> Token {
    Token {
        kind,
        text: text.into(),
        line,
        col,
    }
}

#[test]
fn generic_angle_bracket_reports_actual_token() {
    // 2026-12-19（解析定位精度）：尖括号误写定位到实际 '<' 列并附期望 token '[' 与提示
    let src =
        "struct Entity:\n    name: String\n\nfn main():\n    let mut victims: List<Entity> = []\n";
    let e = parse(src).unwrap_err();
    assert_eq!(e.code, "D0006");
    assert_eq!(
        (e.line, e.col),
        (5, 26),
        "应指向实际 '<' 列：{}:{}",
        e.line,
        e.col
    );
    assert!(e.msg.contains("实际是 '<'"), "{}", e.msg);
    assert!(e.msg.contains("此处应为 '['"), "{}", e.msg);
    assert!(e.msg.contains("方括号"), "{}", e.msg);
}

#[test]
fn generic_angle_bracket_close_reports_hint() {
    // 词法括号平衡前提下的 '>' 误写（如 List[Int>]）：解析期定位到 '>' 并提示应写 ']'
    let src = "fn f(xs: List[Int>]) -> Int:\n    return 1\n";
    let e = parse(src).unwrap_err();
    assert_eq!(e.code, "D0006");
    assert!(e.msg.contains("实际是 '>'"), "{}", e.msg);
    assert!(e.msg.contains("此处应为 ']'"), "{}", e.msg);
}

#[test]
fn mut_param_parses() {
    assert_ok("fn f(mut xs: List[Int]):\n    xs[0] = 1\n");
}
