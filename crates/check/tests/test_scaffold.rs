//! 测试脚手架类型检查（主张 #4 收尾）：assert/assert_eq 契约 + D0116

use dyad_check::check_detailed;

/// 解析 + 检查，返回诊断码序列
fn codes(src: &str) -> Vec<String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    check_detailed(&prog)
        .0
        .iter()
        .map(|d| d.code.to_string())
        .collect()
}

#[test]
fn assert_signatures_check_clean() {
    let src = "fn main():\n    assert(true)\n    let n = 3\n    assert_eq(n, 3)\n    assert_eq(\"a\" + \"b\", \"ab\")\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
}

#[test]
fn assert_requires_bool() {
    let (diags, _, _) = dyad_check::check_detailed(
        &dyad_syntax::parse("fn main():\n    assert(1)\n").expect("解析失败"),
    );
    assert_eq!(
        diags.iter().map(|d| d.code).collect::<Vec<_>>(),
        vec!["D0101"]
    );
}

#[test]
fn assert_eq_unifies_arg_types() {
    let (diags, _, _) = dyad_check::check_detailed(
        &dyad_syntax::parse("fn main():\n    assert_eq(1, \"a\")\n").expect("解析失败"),
    );
    assert_eq!(
        diags.iter().map(|d| d.code).collect::<Vec<_>>(),
        vec!["D0101"]
    );
}

#[test]
fn assert_eq_result_side_ok() {
    // Result 值可直接断言（Ok(1) == Ok(1) 语义）
    let src = "fn main():\n    assert_eq(Ok(1), Ok(1))\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
}

#[test]
fn test_fn_with_params_is_d0116() {
    let (diags, _, _) = dyad_check::check_detailed(
        &dyad_syntax::parse("fn test_add(x: Int):\n    assert(x == 1)\n").expect("解析失败"),
    );
    assert_eq!(
        diags.iter().map(|d| d.code).collect::<Vec<_>>(),
        vec!["D0116"]
    );
    let d = &diags[0];
    assert!(d.message.contains("test_add"), "{}", d.message);
    assert!(!d.hint.is_empty());
    assert_eq!(d.notes.len(), 1);
}

#[test]
fn non_test_fn_with_params_ok() {
    let src =
        "fn helper(x: Int) -> Int:\n    return x\n\nfn main():\n    log.info(\"{helper(1)}\")\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
}

#[test]
fn test_fn_zero_params_ok() {
    let src = "fn test_ok():\n    assert(true)\n";
    assert!(codes(src).is_empty(), "{:?}", codes(src));
}
