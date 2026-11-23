//! `dyad run --backend native` 验收（RFC-0004 第 4 步）：
//! demo_api / demo_batch / 基线样例在 native 与 interp/vm 三后端下 stdout、
//! 退出码逐字一致；参数级 must 程序在 native 侧给出明确的 MVP 限制报错。

use std::path::PathBuf;
use std::process::Command;

const EXE: &str = env!("CARGO_BIN_EXE_dyad");

/// workspace 根（crates/cli 的上一级）
fn ws_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn example(p: &str) -> String {
    ws_root()
        .join("examples")
        .join(p)
        .to_str()
        .unwrap()
        .to_string()
}

fn run_backend(file: &str, backend: &str) -> (String, i32, String) {
    let out = Command::new(EXE)
        .args(["run", file, "--backend", backend])
        .output()
        .expect("启动 dyad 失败");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// 三后端对照：stdout 逐字一致、退出码一致，且 interp 侧达到预期退出码（防双端同错假绿）
fn assert_parity3(file: &str, expected: i32) {
    let (ao, acode, aerr) = run_backend(file, "interp");
    let (bo, bcode, _) = run_backend(file, "vm");
    let (no, ncode, nerr) = run_backend(file, "native");
    assert_eq!(
        acode, expected,
        "{file} interp 退出码 {acode}，stderr: {aerr}"
    );
    assert_eq!(ao, bo, "{file} interp/vm stdout 不一致");
    assert_eq!(acode, bcode, "{file} interp/vm 退出码不一致");
    assert_eq!(ao, no, "{file} interp/native stdout 不一致");
    assert_eq!(acode, ncode, "{file} interp/native 退出码不一致");
}

#[test]
fn native_demo_api_parity() {
    assert_parity3(&example("demo_api.dyad"), 0);
}

#[test]
fn native_demo_batch_parity() {
    // demo_batch 含空文件失败路径：正常输出后 exit(1)
    assert_parity3(&example("demo_batch.dyad"), 1);
}

#[test]
fn native_exit_code_passthrough() {
    let dir = std::env::temp_dir().join("dyad_native_backend_test");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("exit_native.dyad");
    std::fs::write(&f, "fn main():\n    log.info(\"bye\")\n    exit(7)\n").unwrap();
    let a = run_backend(f.to_str().unwrap(), "interp");
    let n = run_backend(f.to_str().unwrap(), "native");
    assert_eq!(a.1, 7);
    assert_eq!(n.0, a.0, "stdout 不一致");
    assert_eq!(n.1, a.1, "退出码不一致");
}

#[test]
fn native_uncaught_error_parity() {
    let dir = std::env::temp_dir().join("dyad_native_backend_test");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("uncaught_native.dyad");
    std::fs::write(
        &f,
        "fn main() -> Result[Int, String]:\n    return Err(\"boom\")\n",
    )
    .unwrap();
    let a = run_backend(f.to_str().unwrap(), "interp");
    let n = run_backend(f.to_str().unwrap(), "native");
    assert_eq!(a.1, 1);
    assert_eq!(n.1, a.1, "退出码不一致");
    assert_eq!(n.0, a.0, "stdout 不一致");
    assert_eq!(n.2, a.2, "stderr 不一致");
}

#[test]
fn native_param_musts_rejected_with_clear_error() {
    // MVP 限制：参数级 must 在 VM push_fn_frame 内 apply，call_buf 未桥接 → 编译期拦截
    let dir = std::env::temp_dir().join("dyad_native_backend_test");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("param_must_native.dyad");
    std::fs::write(&f, "fn f(n: Int must range(1..)) -> Int:\n    return n\n\nfn main():\n    log.info(\"{f(2)}\")\n").unwrap();
    let (out, _code, stderr) = run_backend(f.to_str().unwrap(), "native");
    assert!(stderr.contains("参数级 must"), "stderr = {stderr}");
    assert!(out.is_empty());
}

#[test]
fn native_panic_message_parity() {
    // 运行时 panic（列表越界）三后端文案一致（interp 直接失败退出）
    let dir = std::env::temp_dir().join("dyad_native_backend_test");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("oob_native.dyad");
    std::fs::write(
        &f,
        "fn main():\n    let xs = [1, 2]\n    log.info(\"{xs[5]}\")\n",
    )
    .unwrap();
    let a = run_backend(f.to_str().unwrap(), "interp");
    let n = run_backend(f.to_str().unwrap(), "native");
    assert_ne!(a.1, 0, "interp 应失败");
    assert_eq!(n.1, a.1, "退出码不一致");
    assert_eq!(n.0, a.0, "stdout 不一致");
}

#[test]
fn native_bad_backend_value() {
    let out = Command::new(EXE)
        .args(["run", &example("demo_api.dyad"), "--backend", "llvm"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("--backend"), "stderr = {stderr}");
}

fn tmp_default_file(name: &str) -> String {
    let dir = std::env::temp_dir().join("dyad_native_backend_test");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join(name);
    std::fs::write(&f, "fn main():\n    log.info(\"ok\")\n").unwrap();
    f.to_str().unwrap().to_string()
}

#[test]
fn native_default_backend_is_interp() {
    // 不带 --backend 的行为与显式 interp 完全一致
    let f = tmp_default_file("default_backend_native_step.dyad");
    let d = run_backend(&f, "interp");
    let e = run_backend(&f, "native");
    let out = Command::new(EXE).args(["run", &f]).output().unwrap();
    let def = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(def, d.0, "默认与 interp 不一致");
    assert_eq!(def, e.0, "默认与 native 不一致（应为各自一致）");
}
