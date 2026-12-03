//! `dyad test` 端到端集成测试：测试发现 / 隔离运行 / 汇总 / 退出码 / D0116

use std::process::{Command, Output};

fn dyad(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dyad"))
        .args(args)
        .output()
        .expect("启动 dyad 失败")
}

fn str_out(o: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn temp_src(name: &str, src: &str) -> String {
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, src).expect("写临时文件失败");
    path.to_string_lossy().into_owned()
}

const MIXED_SRC: &str = "\
fn add(a: Int, b: Int) -> Int:
    return a + b

fn test_add_ok():
    assert_eq(add(1, 2), 3)

fn test_add_fail():
    assert_eq(add(1, 1), 3)

fn helper():
    log.info(\"not a test\")

fn main():
    log.info(\"main\")
";

#[test]
fn test_mixed_pass_and_fail() {
    let p = temp_src("dyad_test_mixed.dyad", MIXED_SRC);
    let o = dyad(&["test", &p]);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 1, "stderr: {err}");
    assert!(out.contains("PASS test_add_ok"), "stdout: {out}");
    assert!(
        out.contains("FAIL test_add_fail: 断言失败：2 != 3"),
        "stdout: {out}"
    );
    // 汇总行
    assert!(out.contains("1 通过，1 失败（共 2 项"), "stdout: {out}");
    // helper/main 不是测试
    assert!(!out.contains("PASS helper"), "stdout: {out}");
    assert!(!out.contains("PASS main"), "stdout: {out}");
}

#[test]
fn test_all_pass_exit_zero() {
    let p = temp_src(
        "dyad_test_all_pass.dyad",
        "fn test_a():\n    assert(true)\n\nfn test_b():\n    assert_eq(1, 1)\n",
    );
    let o = dyad(&["test", &p]);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 0, "stderr: {err}");
    assert!(out.contains("PASS test_a"), "stdout: {out}");
    assert!(out.contains("2 通过，0 失败"), "stdout: {out}");
}

#[test]
fn test_backend_interp_matches_vm() {
    let p = temp_src("dyad_test_backend.dyad", MIXED_SRC);
    let o = dyad(&["test", &p, "--backend", "interp"]);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 1, "stderr: {err}");
    assert!(out.contains("PASS test_add_ok"), "stdout: {out}");
    assert!(out.contains("断言失败：2 != 3"), "stdout: {out}");
    assert!(out.contains("后端 interp"), "stdout: {out}");
}

#[test]
fn test_no_tests_found() {
    let p = temp_src("dyad_test_empty.dyad", "fn main():\n    log.info(\"hi\")\n");
    let o = dyad(&["test", &p]);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 0, "stderr: {err}");
    assert!(out.contains("未发现测试"), "stdout: {out}");
}

#[test]
fn test_fn_with_params_rejected_d0116() {
    let p = temp_src(
        "dyad_test_d0116.dyad",
        "fn test_bad(x: Int):\n    assert(x == 1)\n\nfn main():\n    log.info(\"x\")\n",
    );
    let o = dyad(&["test", &p]);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 1, "stderr: {err}");
    assert!(out.contains("D0116"), "stdout: {out}");
    assert!(out.contains("test_bad"), "stdout: {out}");
}

#[test]
fn test_rejects_native_and_wasm_backends() {
    let p = temp_src("dyad_test_backend_reject.dyad", MIXED_SRC);
    let o = dyad(&["test", &p, "--backend", "native"]);
    let (_, err) = str_out(&o);
    assert_eq!(code(&o), 2, "stderr: {err}");
    assert!(
        err.contains("仅支持 --backend vm 或 interp"),
        "stderr: {err}"
    );
}

#[test]
fn test_missing_file_is_usage_error() {
    let o = dyad(&["test", "no_such_file.dyad"]);
    assert_eq!(code(&o), 2);
}
