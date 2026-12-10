//! CLI 端到端集成测试：启动真实 `dyad` 二进制，用仓库真实示例文件断言
//! 退出码与 stdout/stderr 输出。
//!
//! 运行机制：`env!("CARGO_BIN_EXE_dyad")` 由 cargo 注入 = 编译出的 dyad.exe 路径。

use std::process::{Command, Output};

/// 仓库 examples 目录绝对路径（与运行位置无关）
fn examples(name: &str) -> String {
    format!("{}/../../examples/{}", env!("CARGO_MANIFEST_DIR"), name)
}

/// 写临时 Dyad 源文件（测试结束由调用方负责删除）
fn temp_src(name: &str, src: &str) -> String {
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, src).expect("写临时文件失败");
    path.to_string_lossy().into_owned()
}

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

// ── version ─────────────────────────────────────────────────

#[test]
fn version_forms_print_cargo_pkg_version() {
    // 发布工程（release.yml/install.sh）安装后校验依赖此行为
    for form in ["--version", "-V", "version"] {
        let o = dyad(&[form]);
        let (out, err) = str_out(&o);
        assert_eq!(code(&o), 0, "stderr: {err}");
        assert_eq!(out.trim(), format!("dyad {}", env!("CARGO_PKG_VERSION")));
    }
}

// ── io.stdin_line（基础内建广度 P0）：stdin 管道 e2e ──

#[test]
fn run_reads_stdin_lines_via_pipe() {
    // echo "hello\nworld" | dyad run x.dyad → 两行各读一行（去尾部换行）
    let path = temp_src(
        "dyad_cli_stdin.dyad",
        r#"fn main():
    match io.stdin_line():
        case Some(s) => log.info(s)
        case None => log.info("EOF")
    match io.stdin_line():
        case Some(s) => log.info(s)
        case None => log.info("EOF")
"#,
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_dyad"))
        .args(["run", &path])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("启动 dyad run 失败");
    use std::io::Write;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"hello\nworld\n")
        .unwrap();
    let o = child.wait_with_output().unwrap();
    let _ = std::fs::remove_file(&path);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 0, "stderr: {err}");
    assert!(out.contains("[info] hello"), "stdout: {out}");
    assert!(out.contains("[info] world"), "stdout: {out}");
    assert!(!out.contains("EOF"), "stdout: {out}");
}

#[test]
fn run_stdin_eof_returns_none() {
    let path = temp_src(
        "dyad_cli_stdin_eof.dyad",
        r#"fn main():
    match io.stdin_line():
        case Some(s) => log.info(s)
        case None => log.info("EOF")
"#,
    );
    let o = Command::new(env!("CARGO_BIN_EXE_dyad"))
        .args(["run", &path])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("启动 dyad run 失败");
    let _ = std::fs::remove_file(&path);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 0, "stderr: {err}");
    assert!(out.contains("[info] EOF"), "stdout: {out}");
}

#[test]
fn run_stdin_line_backend_interp() {
    // vm 为默认后端（前两测已覆盖）；此处覆盖 interp 后端管道路径
    let path = temp_src(
        "dyad_cli_stdin_interp.dyad",
        r#"fn main():
    match io.stdin_line():
        case Some(s) => log.info(s)
        case None => log.info("EOF")
"#,
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_dyad"))
        .args(["run", &path, "--backend", "interp"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("启动 dyad run 失败");
    use std::io::Write;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all("你好\n".as_bytes())
        .unwrap();
    let o = child.wait_with_output().unwrap();
    let _ = std::fs::remove_file(&path);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 0, "stderr: {err}");
    assert!(out.contains("[info] 你好"), "stdout: {out}");
}

// ── doc ─────────────────────────────────────────────────────

#[test]
fn doc_generates_markdown_from_doc_comments() {
    // 文档生成器（补漏 P2）：## 文档注释 + fmt 同源签名 → markdown
    let outdir = std::env::temp_dir().join("dyad_doc_e2e");
    let _ = std::fs::remove_dir_all(&outdir);
    let o = dyad(&[
        "doc",
        &examples("doc_demo.dyad"),
        "-o",
        &outdir.to_string_lossy(),
    ]);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 0, "stderr: {err}");
    let md = std::fs::read_to_string(outdir.join("doc_demo.md")).expect("doc_demo.md 未生成");
    // 顶层声明 doc 作为正文
    assert!(md.contains("用户账户与契约校验示例"), "struct 级 doc 缺失");
    // 嵌套成员 doc 以 ## 行进签名块（字段/变体/方法；前导空格与 fmt 渲染一致）
    assert!(md.contains("## 用户名，1~50 字符"), "字段级 doc 缺失");
    assert!(md.contains("## 处理中，携带进度百分比"), "变体级 doc 缺失");
    assert!(md.contains("## 是否处于完成态"), "方法级 doc 缺失");
    // 签名与 fmt 同源（含 must 契约与 pub 标注）
    assert!(md.contains("pub fn clamp_pct(v: Int must range(0..=100)) -> Int must range(0..=100):"));
    assert!(md.contains("## enum Status"));
    // 解析失败 → 退出 1 且不产出半可信文档
    let broken = std::env::temp_dir().join("dyad_doc_broken.dyad");
    std::fs::write(&broken, "struct (:\n").unwrap();
    let o = dyad(&[
        "doc",
        &broken.to_string_lossy(),
        "-o",
        &outdir.to_string_lossy(),
    ]);
    assert_eq!(code(&o), 1, "解析失败应退出 1");
    let _ = std::fs::remove_dir_all(&outdir);
    let _ = std::fs::remove_file(&broken);
}

// ── check ───────────────────────────────────────────────────

#[test]
fn check_ok_on_real_example() {
    let o = dyad(&["check", &examples("demo_api.dyad")]);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 0, "stderr: {err}");
    assert!(out.contains("OK"), "stdout: {out}");
    assert!(out.contains("解析与类型检查通过"), "stdout: {out}");
    assert!(out.contains("demo_api.dyad"), "stdout: {out}");
}

#[test]
fn check_json_output_on_real_example() {
    let o = dyad(&["check", &examples("main.dyad"), "--json"]);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 0, "stderr: {err}");
    // 稳定信封：ok/file/items/diagnostics 四键齐备
    assert!(
        out.trim_start().starts_with("{\"ok\":true"),
        "stdout: {out}"
    );
    assert!(out.contains("\"file\""), "stdout: {out}");
    assert!(out.contains("\"items\""), "stdout: {out}");
    assert!(out.contains("\"diagnostics\":[]"), "stdout: {out}");
}

#[test]
fn check_reports_syntax_error_with_exit_1() {
    let path = temp_src("dyad_cli_syntax_err.dyad", "fn main(:\n    return 1\n");
    let o = dyad(&["check", &path]);
    let (out, err) = str_out(&o);
    let _ = std::fs::remove_file(&path);
    assert_eq!(code(&o), 1, "stdout: {out} stderr: {err}");
    // 人读诊断：带错误码与位置
    assert!(out.contains("D00"), "stdout: {out}");
}

#[test]
fn check_reports_type_error_d0101_with_exit_1() {
    // Some 是单载荷构造器，两实参触发 D0101
    let path = temp_src(
        "dyad_cli_type_err.dyad",
        "fn main():\n    let x = Some(1, 2)\n",
    );
    let o = dyad(&["check", &path]);
    let (out, err) = str_out(&o);
    let _ = std::fs::remove_file(&path);
    assert_eq!(code(&o), 1, "stdout: {out} stderr: {err}");
    assert!(out.contains("D0101"), "stdout: {out}");
}

#[test]
fn check_json_on_type_error() {
    let path = temp_src(
        "dyad_cli_type_err_json.dyad",
        "fn main():\n    let x = Some(1, 2)\n",
    );
    let o = dyad(&["check", &path, "--json"]);
    let (out, _) = str_out(&o);
    let _ = std::fs::remove_file(&path);
    assert_eq!(code(&o), 1);
    // 信封 + 诊断字段齐备（含稳定 notes 数组）
    assert!(out.contains("\"ok\":false"), "stdout: {out}");
    assert!(out.contains("\"code\":\"D0101\""), "stdout: {out}");
    assert!(out.contains("\"hint\""), "stdout: {out}");
    assert!(out.contains("\"notes\":[]"), "stdout: {out}");
}

#[test]
fn check_json_d0105_notes_point_to_enum_def() {
    // match 不穷尽 → notes 指向 enum 定义位置（1 起始 1 行）
    let src = "enum E:\n    A\n    B\n\nfn pick(e: E) -> Int:\n    return match e:\n        case A:\n            1\n";
    let path = temp_src("dyad_cli_d0105_notes.dyad", src);
    let o = dyad(&["check", &path, "--json"]);
    let (out, _) = str_out(&o);
    let _ = std::fs::remove_file(&path);
    assert_eq!(code(&o), 1);
    assert!(out.contains("\"code\":\"D0105\""), "stdout: {out}");
    assert!(
        out.contains("\"notes\":[{\"line\":1,\"col\":1,\"message\":\"enum E 定义于此\"}]"),
        "notes 应指向 enum E 定义处: {out}"
    );
}

#[test]
fn check_usage_error_on_missing_file() {
    let o = dyad(&["check", "no_such_file.dyad"]);
    let (_, err) = str_out(&o);
    assert_eq!(code(&o), 2, "用法错误应退出 2");
    assert!(err.contains("无法读取"), "stderr: {err}");
}

// ── run ─────────────────────────────────────────────────────

#[test]
fn run_demo_api_prints_and_exits_0() {
    let o = dyad(&["run", &examples("demo_api.dyad")]);
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 0, "stderr: {err}");
    // log.info → stdout（含 defer 输出）；log.error → stderr
    assert!(out.contains("hello, Ada"), "stdout: {out}");
    assert!(out.contains("hello, Grace"), "stdout: {out}");
    assert!(
        out.contains("served user 2"),
        "defer 应在返回前执行: stdout {out}"
    );
    assert!(err.contains("user 3 not found"), "stderr: {err}");
    assert!(
        err.contains("bad data: id must be positive"),
        "stderr: {err}"
    );
}

#[test]
fn run_demo_batch_exit_1_on_failure() {
    // demo_batch 含一个空路径文件 → failed=1 → guard 不满足 → exit(1)
    let o = dyad(&["run", &examples("demo_batch.dyad")]);
    let (out, _) = str_out(&o);
    assert_eq!(code(&o), 1);
    assert!(out.contains("batch done:"), "stdout: {out}");
}

#[test]
fn run_propagates_exit_code() {
    let path = temp_src(
        "dyad_cli_exit.dyad",
        "fn main():\n    log.info(\"bye\")\n    exit(7)\n",
    );
    let o = dyad(&["run", &path]);
    let (out, _) = str_out(&o);
    let _ = std::fs::remove_file(&path);
    assert_eq!(code(&o), 7);
    assert!(out.contains("bye"), "stdout: {out}");
}

#[test]
fn run_reports_uncaught_err_with_exit_1() {
    let path = temp_src(
        "dyad_cli_uncaught.dyad",
        "fn main() -> Result[Int, String]:\n    return Err(\"boom\")\n",
    );
    let o = dyad(&["run", &path]);
    let (_, err) = str_out(&o);
    let _ = std::fs::remove_file(&path);
    assert_eq!(code(&o), 1);
    assert!(err.contains("未捕获错误"), "stderr: {err}");
    assert!(err.contains("boom"), "stderr: {err}");
}

#[test]
fn run_reports_missing_main_with_exit_1() {
    let path = temp_src(
        "dyad_cli_no_main.dyad",
        "fn not_main():\n    log.info(\"x\")\n",
    );
    let o = dyad(&["run", &path]);
    let (out, err) = str_out(&o);
    let _ = std::fs::remove_file(&path);
    assert_eq!(code(&o), 1, "stdout: {out} stderr: {err}");
    assert!(err.contains("缺少 main()"), "stderr: {err}");
}

#[test]
fn run_type_error_blocks_execution() {
    // 类型诊断错误时不应执行（无 log 输出）且退出 1
    let path = temp_src(
        "dyad_cli_blocked.dyad",
        "fn main():\n    log.info(\"should not run\")\n    let x = Some(1, 2)\n",
    );
    let o = dyad(&["run", &path]);
    let (out, _) = str_out(&o);
    let _ = std::fs::remove_file(&path);
    assert_eq!(code(&o), 1);
    assert!(!out.contains("should not run"), "带类型错误不应执行: {out}");
}

// ── repl（非交互管道冒烟） ──────────────────────────────────

#[test]
fn repl_evaluates_piped_input_and_quits() {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_dyad"))
        .arg("repl")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("启动 dyad repl 失败");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"1 + 2 * 3\nlet x = 10\nx * 2\nfn sq(n: Int) -> Int:\n    return n * n\n\nsq(x)\nnope_xx\n:quit\n")
        .unwrap();
    let o = child.wait_with_output().unwrap();
    let (out, err) = str_out(&o);
    assert_eq!(code(&o), 0, "stderr: {err}");
    assert!(out.contains("= 7"), "stdout: {out}");
    assert!(out.contains("= 20"), "let 应跨输入持久: stdout {out}");
    assert!(out.contains("已定义：fn sq"), "多行块定义: stdout {out}");
    assert!(out.contains("= 100"), "注册后调用: stdout {out}");
    assert!(out.contains("未知名称：nope_xx"), "错误提示: stdout {out}");
}

#[test]
fn repl_reset_clears_bindings() {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_dyad"))
        .arg("repl")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("启动 dyad repl 失败");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"let v = 3\n:reset\nv\n:quit\n")
        .unwrap();
    let o = child.wait_with_output().unwrap();
    let (out, _) = str_out(&o);
    assert_eq!(code(&o), 0);
    assert!(out.contains("会话已重置"), "stdout: {out}");
    // 重置后 v 不可见 → 错误提示
    assert!(
        out.contains("未知名称：v"),
        "reset 应清空绑定: stdout {out}"
    );
}

// ── lsp ─────────────────────────────────────────────────────

/// LSP JSON-RPC 消息收发（Content-Length 框架，无 serde 手写解析）
mod lsp_io {
    use std::io::{Read, Write};
    use std::process::Child;

    pub fn send(child: &mut Child, msg: &str) {
        let w = child.stdin.as_mut().unwrap();
        write!(w, "Content-Length: {}\r\n\r\n{}", msg.len(), msg).unwrap();
        w.flush().unwrap();
    }

    pub fn recv(child: &mut Child) -> String {
        let r = child.stdout.as_mut().unwrap();
        let mut header = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            r.read_exact(&mut byte).unwrap();
            header.push(byte[0]);
            if header.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let hs = String::from_utf8_lossy(&header).into_owned();
        let len: usize = hs
            .split("Content-Length:")
            .nth(1)
            .unwrap()
            .trim()
            .split('\r')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let mut buf = vec![0u8; len];
        r.read_exact(&mut buf).unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    }
}

const LSP_SRC: &str =
    "fn helper(x: Int) -> Int:\n    return x + 1\n\nfn main():\n    let y = helper(2)\n";

#[test]
fn lsp_stdio_handshake_hover_definition() {
    use lsp_io::{recv, send};
    let mut child = Command::new(env!("CARGO_BIN_EXE_dyad"))
        .arg("lsp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("启动 dyad lsp 失败");

    let uri = "file:///F:/down/code/lsp_test.dyad";
    send(
        &mut child,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#,
    );
    let init = recv(&mut child);
    assert!(
        init.contains("\"dyad-lsp\""),
        "initialize 应返回服务器名: {init}"
    );
    send(
        &mut child,
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
    );
    let open = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{uri}","languageId":"dyad","version":1,"text":{:?}}}}}}}"#,
        LSP_SRC
    );
    send(&mut child, &open);

    // didOpen 先触发一次 publishDiagnostics（干净源码 → 空诊断）
    let note = recv(&mut child);
    assert!(
        note.contains("\"method\":\"textDocument/publishDiagnostics\""),
        "didOpen 应推送诊断: {note}"
    );

    // hover：helper 调用处（0 起始 4:12）→ 函数类型
    send(
        &mut child,
        r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///F:/down/code/lsp_test.dyad"},"position":{"line":4,"character":12}}}"#,
    );
    let hover = recv(&mut child);
    assert!(
        hover.contains("fn(Int) -> Int"),
        "hover 应显示推断类型: {hover}"
    );

    // gotoDefinition：helper 调用处 → 声明（0 起始 0:3）
    send(
        &mut child,
        r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/definition","params":{"textDocument":{"uri":"file:///F:/down/code/lsp_test.dyad"},"position":{"line":4,"character":12}}}"#,
    );
    let def = recv(&mut child);
    assert!(
        def.contains("\"uri\":\"file:///F:/down/code/lsp_test.dyad\""),
        "应返回同文件 Location: {def}"
    );
    assert!(def.contains("\"line\":0"), "应跳到 fn helper 声明行: {def}");

    send(
        &mut child,
        r#"{"jsonrpc":"2.0","id":4,"method":"shutdown"}"#,
    );
    let _ = recv(&mut child);
    send(&mut child, r#"{"jsonrpc":"2.0","method":"exit"}"#);
    let status = child.wait().unwrap();
    assert!(status.success(), "shutdown+exit 后应正常退出");
}

#[test]
fn lsp_publishes_diagnostics_on_open() {
    use lsp_io::{recv, send};
    let mut child = Command::new(env!("CARGO_BIN_EXE_dyad"))
        .arg("lsp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("启动 dyad lsp 失败");

    let uri = "file:///F:/down/code/lsp_bad.dyad";
    send(
        &mut child,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#,
    );
    let _ = recv(&mut child);
    send(
        &mut child,
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
    );
    let text = "fn main(:\n    return 1";
    let open = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{uri}","languageId":"dyad","version":1,"text":{:?}}}}}}}"#,
        text
    );
    send(&mut child, &open);
    let note = recv(&mut child);
    assert!(
        note.contains("\"method\":\"textDocument/publishDiagnostics\""),
        "didOpen 应推送诊断: {note}"
    );
    assert!(
        note.contains("\"source\":\"dyad\""),
        "诊断应带 dyad 来源: {note}"
    );
    assert!(note.contains("\"code\""), "诊断应带错误码: {note}");
    // 1 起始行列 → 0 起始
    assert!(!note.contains("\"line\":-1"), "行列不应为负: {note}");

    send(
        &mut child,
        r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#,
    );
    let _ = recv(&mut child);
    send(&mut child, r#"{"jsonrpc":"2.0","method":"exit"}"#);
    child.wait().unwrap();
}

#[test]
fn explicit_call_type_args_pin_generic() {
    // Channel[Int](1) 的类型实参必须钉住 T：随后 send(String) 应报 D0101
    let path = temp_src(
        "dyad_type_args_pin.dyad",
        "fn main():\n    let q = Channel[Int](1)\n    q.send(\"x\")\n",
    );
    let o = dyad(&["check", &path]);
    let (out, err) = str_out(&o);
    let _ = std::fs::remove_file(&path);
    assert_eq!(code(&o), 1, "{out}{err}");
    let combined = format!("{out}{err}");
    assert!(combined.contains("D0101"), "{combined}");
}
