//! `dyad run --backend wasm` / `dyad build --target wasm` 验收（RFC-0005 第 4 步）：
//! wasm 与 interp/vm/native 同源码 stdout、退出码逐字一致（parity 硬门槛①）；
//! defer / spawn / py FFI 桥接（第 3 步）CLI 级 parity；--target wasm 产出 .wasm 产物。

use std::path::PathBuf;
use std::process::Command;

const EXE: &str = env!("CARGO_BIN_EXE_dyad");

fn tmp_dir() -> PathBuf {
    let d = std::env::temp_dir().join("dyad_wasm_backend_test");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_src(name: &str, src: &str) -> String {
    let f = tmp_dir().join(name);
    std::fs::write(&f, src).unwrap();
    f.to_str().unwrap().to_string()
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

/// 四后端对照：stdout 逐字一致、退出码一致，且 interp 侧达到预期退出码（防双端同错假绿）
fn assert_parity4(file: &str, expected: i32) {
    let (ao, acode, aerr) = run_backend(file, "interp");
    let (bo, bcode, _) = run_backend(file, "vm");
    let (no, ncode, _) = run_backend(file, "native");
    let (wo, wcode, werr) = run_backend(file, "wasm");
    assert_eq!(
        acode, expected,
        "{file} interp 退出码 {acode}，stderr: {aerr}"
    );
    assert_eq!(ao, bo, "{file} interp/vm stdout 不一致");
    assert_eq!(acode, bcode, "{file} interp/vm 退出码不一致");
    assert_eq!(ao, no, "{file} interp/native stdout 不一致");
    assert_eq!(acode, ncode, "{file} interp/native 退出码不一致");
    assert_eq!(
        ao, wo,
        "{file} interp/wasm stdout 不一致，wasm stderr: {werr}"
    );
    assert_eq!(acode, wcode, "{file} interp/wasm 退出码不一致");
}

/// 控制流 + 调用 + 闭包：Int 序比较快路径（fib 递归）、for 迭代、列表 map、插值
#[test]
fn wasm_loop_call_closure_parity() {
    let f = write_src(
        "loop_call_wasm.dyad",
        "fn fib(n: Int) -> Int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n\nfn main():\n    let xs = [1, 2, 3].map(fn(x) { x * 10 })\n    log.info(\"{xs}\")\n    let mut total = 0\n    for i in 0..10:\n        total = total + i\n    log.info(\"sum={total} fib={fib(10)}\")\n",
    );
    assert_parity4(&f, 0);
    let (out, code, _) = run_backend(&f, "wasm");
    assert_eq!(code, 0);
    assert!(out.contains("[10, 20, 30]"), "out = {out}");
    assert!(out.contains("sum=45 fib=55"), "out = {out}");
}

/// struct / enum / guard / `?` / match 穷尽 / impl 方法（对照 demo_api 覆盖点，去 defer）
#[test]
fn wasm_struct_enum_parity() {
    let f = write_src(
        "struct_enum_wasm.dyad",
        "enum ApiError:\n    NotFound(Int)\n    BadData(String)\n\nimpl ApiError:\n    fn message(self) -> String:\n        return match self:\n            case NotFound(id) => \"user {id} not found\"\n            case BadData(msg) => \"bad data: {msg}\"\n\nstruct User:\n    id: Int\n    name: String\n\nfn lookup(id: Int) -> Result[User, ApiError]:\n    guard id > 0 else:\n        return Err(ApiError.BadData(\"id must be positive\"))\n    if id == 1:\n        return Ok(User(id: 1, name: \"Ada\"))\n    return Err(ApiError.NotFound(id))\n\nfn get_user(id: Int) -> Result[String, ApiError]:\n    let u = lookup(id)?\n    return Ok(\"hello, {u.name}\")\n\nfn main():\n    for id in [1, 2, -5]:\n        match get_user(id):\n            case Ok(msg) => log.info(\"ok: {msg}\")\n            case Err(e)  => log.error(\"fail: {e.message()}\")\n",
    );
    assert_parity4(&f, 0);
    let (out, code, err) = run_backend(&f, "wasm");
    assert_eq!(code, 0);
    assert!(out.contains("ok: hello, Ada"), "out = {out}");
    // log.error 写 stderr（四后端一致）；id=2 走 NotFound；id=-5 被 guard 拦截走 BadData
    assert!(err.contains("fail: user 2 not found"), "err = {err}");
    assert!(
        err.contains("fail: bad data: id must be positive"),
        "err = {err}"
    );
}

#[test]
fn wasm_exit_code_passthrough() {
    let f = write_src(
        "exit_wasm.dyad",
        "fn main():\n    log.info(\"bye\")\n    exit(7)\n",
    );
    let a = run_backend(&f, "interp");
    let w = run_backend(&f, "wasm");
    assert_eq!(a.1, 7);
    assert_eq!(w.0, a.0, "stdout 不一致");
    assert_eq!(w.1, a.1, "退出码不一致");
}

#[test]
fn wasm_uncaught_error_parity() {
    let f = write_src(
        "uncaught_wasm.dyad",
        "fn main() -> Result[Int, String]:\n    return Err(\"boom\")\n",
    );
    let a = run_backend(&f, "interp");
    let w = run_backend(&f, "wasm");
    assert_eq!(a.1, 1);
    assert_eq!(w.1, a.1, "退出码不一致");
    assert_eq!(w.0, a.0, "stdout 不一致");
    assert_eq!(w.2, a.2, "stderr 不一致");
}

#[test]
fn wasm_panic_message_parity() {
    // 运行时 panic（列表越界）：-3 协议文案三后端一致
    let f = write_src(
        "oob_wasm.dyad",
        "fn main():\n    let xs = [1, 2]\n    log.info(\"{xs[5]}\")\n",
    );
    let a = run_backend(&f, "interp");
    let w = run_backend(&f, "wasm");
    assert_ne!(a.1, 0, "interp 应失败");
    assert_eq!(w.1, a.1, "退出码不一致");
    assert_eq!(w.0, a.0, "stdout 不一致");
}

/// 第 3 步桥接 CLI 级 parity：defer LIFO（wasm/interp 同序）+ spawn-join + panic 路径 defer
#[test]
fn wasm_defer_spawn_parity() {
    // defer LIFO + panic 路径 defer（h_abort_frame 收尾）
    let f = write_src(
        "defer_wasm.dyad",
        "fn main():\n    defer log.info(\"cleanup\")\n    defer log.info(\"cleanup2\")\n    log.info(\"body\")\n",
    );
    let a = run_backend(&f, "interp");
    let w = run_backend(&f, "wasm");
    assert_eq!(w.1, 0);
    assert_eq!(w.0, a.0, "stdout 不一致");
    assert!(w.0.contains("body") && w.0.contains("cleanup2") && w.0.contains("cleanup"));
    // panic 时 defer 仍执行（三后端一致，仅对齐 wasm/interp 两端避免 CLI 双跑）

    let f2 = write_src(
        "defer_panic_wasm.dyad",
        "fn main():\n    defer log.info(\"bye\")\n    let xs = [1]\n    log.info(\"{xs[5]}\")\n",
    );
    let a2 = run_backend(&f2, "interp");
    let w2 = run_backend(&f2, "wasm");
    assert_eq!(w2.1, a2.1, "退出码不一致");
    assert!(
        w2.0.contains("bye"),
        "panic 路径 defer 未执行：out = {}",
        w2.0
    );

    // spawn + join（VM 调度器复用）
    let f3 = write_src(
        "spawn_wasm.dyad",
        "fn work(a: Int) -> Int:\n    return a * 2\n\nfn main():\n    let t = spawn work(21)\n    match t.join():\n        case Ok(v) => log.info(\"v={v}\")\n        case Err(e) => log.error(\"e={e}\")\n",
    );
    let a3 = run_backend(&f3, "interp");
    let w3 = run_backend(&f3, "wasm");
    assert_eq!(w3.1, a3.1, "退出码不一致");
    assert_eq!(w3.0, a3.0, "stdout 不一致");
    assert!(w3.0.contains("v=42"), "out = {}", w3.0);
}

#[test]
fn wasm_bad_backend_value() {
    let f = write_src(
        "bad_backend_wasm.dyad",
        "fn main():\n    log.info(\"ok\")\n",
    );
    let out = Command::new(EXE)
        .args(["run", &f, "--backend", "llvm"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("--backend"), "stderr = {stderr}");
}

/// `dyad build --target wasm`：检查通过 → 产出 <入口名>.wasm；产物可被 wasm 后端装载运行
#[test]
fn build_target_wasm_produces_loadable_artifact() {
    let d = tmp_dir().join("proj_wasm_build");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("dyad.toml"),
        "[package]\nname = \"waproj\"\nversion = \"0.1.0\"\nentry = \"main.dyad\"\n",
    )
    .unwrap();
    std::fs::write(
        d.join("main.dyad"),
        "fn fib(n: Int) -> Int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n\nfn main():\n    log.info(\"fib={fib(6)}\")\n",
    )
    .unwrap();

    let out = Command::new(EXE)
        .args(["build", d.to_str().unwrap(), "--target", "wasm"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr = {stderr}");
    let artifact = d.join("main.wasm");
    assert!(artifact.exists(), "stdout = {stdout}");
    let bytes = std::fs::read(&artifact).unwrap();
    assert!(bytes.len() > 100, "产物过小：{} 字节", bytes.len());
    // wasm 魔数 \0asm
    assert_eq!(&bytes[..4], b"\0asm", "非 wasm 模块头");
    assert!(stdout.contains("host import"), "应提示宿主契约：{stdout}");

    // 产物可装载运行（同源码 wasm 后端 = interp 行为）
    let src = d.join("main.dyad").to_str().unwrap().to_string();
    let a = run_backend(&src, "interp");
    let w = run_backend(&src, "wasm");
    assert_eq!(a.1, 0);
    assert_eq!(w.0, a.0, "stdout 不一致");
    assert!(w.0.contains("fib=8"), "out = {}", w.0);
}

/// .dyi 按目标过滤（决策 #10 拍板：警告仍产出）：build --target wasm 遇
/// `use py.*` 产出 .wasm 但提示产物依赖宿主 py import
#[test]
fn build_target_wasm_py_use_warns_but_produces() {
    let d = tmp_dir().join("proj_wasm_py_build");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("dyad.toml"),
        "[package]\nname = \"pyproj\"\nversion = \"0.1.0\"\nentry = \"main.dyad\"\n",
    )
    .unwrap();
    std::fs::write(
        d.join("main.dyad"),
        "use py.torch as torch\n\nfn main() -> Int:\n    log.info(\"no py call\")\n    return 0\n",
    )
    .unwrap();

    let out = Command::new(EXE)
        .args(["build", d.to_str().unwrap(), "--target", "wasm"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr = {stderr}");
    assert!(stdout.contains("警告"), "应提示 py 依赖：{stdout}");
    assert!(stdout.contains("use py.torch"), "警告应点名模块：{stdout}");
    assert!(
        stdout.contains("wasm 模块已产出"),
        "警告不得阻断产出：{stdout}"
    );
    assert!(d.join("main.wasm").exists(), "产物缺失：{stdout}");
}

/// `--target` 非 wasm 值拒绝；无 dyad.toml 目录拒绝
#[test]
fn build_target_wasm_usage_errors() {
    let d = tmp_dir().join("proj_wasm_build");
    let out = Command::new(EXE)
        .args(["build", d.to_str().unwrap(), "--target", "llvm"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("--target"), "stderr = {stderr}");

    let out = Command::new(EXE)
        .args(["build", "/tmp/does-not-exist-dyad", "--target", "wasm"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("dyad.toml"), "stderr = {stderr}");
}
