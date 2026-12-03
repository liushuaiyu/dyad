//! 测试脚手架运行时（主张 #4 收尾）：assert/assert_eq 语义 + Interp::run_fn 入口

use dyad_interp::{display, Interp, RunOutcome};

fn run(src: &str) -> Result<RunOutcome, String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    Interp::new(&prog).run()
}

#[test]
fn assert_pass_and_fail() {
    let r = run("fn main():\n    assert(true)\n").expect("运行失败");
    assert!(matches!(r, RunOutcome::Done(v) if display(&v) == "()"));
    let msg = run("fn main():\n    assert(false)\n").unwrap_err();
    assert_eq!(msg, "断言失败");
}

#[test]
fn assert_non_bool_panics() {
    let msg = run("fn main():\n    assert(1)\n").unwrap_err();
    assert!(msg.contains("assert 参数应为 Bool"), "{msg}");
}

#[test]
fn assert_eq_pass_and_fail_message() {
    let r = run("fn main():\n    assert_eq(2, 2)\n").expect("运行失败");
    assert!(matches!(r, RunOutcome::Done(_)));
    let msg = run("fn main():\n    assert_eq(1 + 1, 3)\n").unwrap_err();
    assert_eq!(msg, "断言失败：2 != 3");
    let msg = run("fn main():\n    assert_eq(\"a\", \"b\")\n").unwrap_err();
    assert_eq!(msg, "断言失败：a != b");
}

// ── Interp::run_fn：dyad test 的测试入口 ─────────────────────

const TESTS_SRC: &str = "\
fn add(a: Int, b: Int) -> Int:
    return a + b

fn test_ok():
    assert_eq(add(1, 2), 3)

fn test_fail():
    assert_eq(add(1, 1), 3)

fn test_exit():
    exit(3)

fn test_uncaught():
    let r = Err(\"boom\")
    return r
";

#[test]
fn run_fn_pass() {
    let prog = dyad_syntax::parse(TESTS_SRC).expect("解析失败");
    let mut it = Interp::new(&prog);
    let r = it.run_fn("test_ok").expect("运行失败");
    assert!(matches!(r, RunOutcome::Done(_)));
}

#[test]
fn run_fn_panic_is_err() {
    let prog = dyad_syntax::parse(TESTS_SRC).expect("解析失败");
    let mut it = Interp::new(&prog);
    let msg = it.run_fn("test_fail").unwrap_err();
    assert_eq!(msg, "断言失败：2 != 3");
}

#[test]
fn run_fn_exit_is_outcome() {
    let prog = dyad_syntax::parse(TESTS_SRC).expect("解析失败");
    let mut it = Interp::new(&prog);
    let r = it.run_fn("test_exit").expect("运行失败");
    assert!(matches!(r, RunOutcome::Exit(3)));
}

#[test]
fn run_fn_err_side_value_is_uncaught() {
    let prog = dyad_syntax::parse(TESTS_SRC).expect("解析失败");
    let mut it = Interp::new(&prog);
    let r = it.run_fn("test_uncaught").expect("运行失败");
    assert!(matches!(r, RunOutcome::Uncaught(v) if display(&v) == "boom"));
}

#[test]
fn run_fn_missing_fn() {
    let prog = dyad_syntax::parse("fn main():\n    log.info(\"x\")\n").expect("解析失败");
    let mut it = Interp::new(&prog);
    let msg = it.run_fn("test_missing").unwrap_err();
    assert!(msg.contains("缺少函数 test_missing"), "{msg}");
}

#[test]
fn run_fn_isolation_between_tests() {
    // 每个测试全新实例：前一测试的全局副作用不泄漏到下一测试
    let prog = dyad_syntax::parse(TESTS_SRC).expect("解析失败");
    let mut a = Interp::new(&prog);
    let _ = a.run_fn("test_fail");
    let mut b = Interp::new(&prog);
    assert!(b.run_fn("test_ok").is_ok());
}
