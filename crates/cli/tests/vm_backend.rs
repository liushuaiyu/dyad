//! `dyad run --backend vm|interp` 对照验收：
//! demo_api / demo_batch / 基线任务样例在两个后端下 stdout 与退出码逐字一致
//! （docs/字节码指令集_v0.md §5 的验收标准）。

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

/// 同一文件两后端：stdout 逐字一致、退出码一致，且 interp 侧达到预期退出码（防双端同错假绿）
fn assert_parity(file: &str, expected: i32) {
    let a = run_backend(file, "interp");
    let b = run_backend(file, "vm");
    let (ao, acode, aerr) = (&a.0, a.1, &a.2);
    let (bo, bcode, berr) = (&b.0, b.1, &b.2);
    assert_eq!(
        acode, expected,
        "{file} interp 退出码 {acode}，stderr: {aerr}"
    );
    assert_eq!(ao, bo, "{file} stdout 不一致");
    assert_eq!(acode, bcode, "{file} 退出码不一致");
    assert_eq!(aerr, berr, "{file} stderr 不一致");
}

#[test]
fn demo_api_parity() {
    assert_parity(&example("demo_api.dyad"), 0);
}

#[test]
fn demo_batch_parity() {
    // demo_batch 含空文件失败路径：正常输出后 exit(1)
    assert_parity(&example("demo_batch.dyad"), 1);
}

#[test]
fn vm_backend_produces_expected_output() {
    // vm 后端自身输出正确（interp 基准对照上一测试已覆盖）
    // 注意 log.error 走 stderr（对齐 interp）
    let (stdout, code, stderr) = run_backend(&example("demo_api.dyad"), "vm");
    assert_eq!(code, 0);
    assert!(
        stdout.contains("[info] ok: hello, Ada"),
        "stdout = {stdout}"
    );
    assert!(
        stderr.contains("[error] fail: user 3 not found"),
        "stderr = {stderr}"
    );
}

#[test]
fn vm_backend_exit_code_passthrough() {
    // 写一个临时文件测 exit 透传（demo_batch 正常路径退出 0）
    let dir = std::env::temp_dir().join("dyad_vm_backend_test");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("exit_vm.dyad");
    std::fs::write(&f, "fn main():\n    log.info(\"bye\")\n    exit(7)\n").unwrap();
    let a = run_backend(f.to_str().unwrap(), "interp");
    let b = run_backend(f.to_str().unwrap(), "vm");
    assert_eq!(a.1, 7);
    assert_eq!(b.1, 7);
    assert_eq!(a.0, b.0);
    let _ = std::fs::remove_file(&f);
}

#[test]
fn vm_backend_uncaught_error_parity() {
    let dir = std::env::temp_dir().join("dyad_vm_backend_test");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("uncaught_vm.dyad");
    std::fs::write(
        &f,
        "fn main() -> Result[Int, String]:\n    return Err(\"boom\")\n",
    )
    .unwrap();
    let a = run_backend(f.to_str().unwrap(), "interp");
    let b = run_backend(f.to_str().unwrap(), "vm");
    assert_eq!(a.1, 1);
    assert_eq!(b.1, 1);
    assert_eq!(a.0, b.0);
    assert!(b.2.contains("未捕获错误: boom"), "stderr = {}", b.2);
    let _ = std::fs::remove_file(&f);
}

#[test]
fn vm_backend_bad_backend_value() {
    let out = Command::new(EXE)
        .args(["run", &example("demo_api.dyad"), "--backend", "llvm"])
        .output()
        .expect("启动 dyad 失败");
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--backend"), "stderr = {stderr}");
}

#[test]
fn default_backend_is_interp() {
    // 不带 --backend 的行为与显式 interp 完全一致
    let f = example("demo_batch.dyad");
    let d = run_backend(&f, "interp");
    let out = Command::new(EXE)
        .args(["run", &f])
        .output()
        .expect("启动 dyad 失败");
    assert_eq!(
        d.0,
        String::from_utf8_lossy(&out.stdout),
        "默认后端应为 interp"
    );
    assert_eq!(d.1, out.status.code().unwrap_or(-1));
}
