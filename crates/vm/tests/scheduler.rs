//! 绿色线程调度器测试（VM 专属，无 interp 对照——interp 为顺序语义，
//! spawn 即刻求值；VM 为延迟执行 + join 调度）。
//! 覆盖：spawn 延迟执行、join_timeout 的 Elapsed 路径、取消传播、
//! 结构化并发硬保证 #1~#4 的运行时落地。

use std::rc::Rc;

use dyad_interp::{display, RunOutcome};
use dyad_vm::Vm;

fn vm_run(src: &str) -> Result<(RunOutcome, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let mut vm = Vm::new(Rc::new(compiled));
    let r = vm.run()?;
    Ok((r, vm.logs.clone()))
}

// ── 延迟执行语义 ──

#[test]
fn spawn_defers_execution_until_join() {
    // interp：spawn 点立即执行 → [run A, run B, joined A]
    // VM：延迟执行 → spawn 无输出，t1.join 跑 A，main 退出 join-all 跑 B
    let src = "\
fn noisy(tag: String) -> String:
    log.info(\"run {tag}\")
    return tag

fn main():
    let t1 = spawn noisy(\"A\")
    let t2 = spawn noisy(\"B\")
    match t1.join():
        case Ok(v) => log.info(\"joined {v}\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    // VM 调度顺序：join 先跑 A，main 收尾 join-all 再跑 B
    assert_eq!(
        logs,
        vec!["[info] run A", "[info] joined A", "[info] run B"]
    );
}

#[test]
fn join_all_runs_in_scope_exit_order() {
    // 多任务未 join：作用域退出时按声明顺序跑完
    let src = "\
fn noisy(tag: String):
    log.info(\"run {tag}\")

fn f():
    let a = spawn noisy(\"1\")
    let b = spawn noisy(\"2\")
    return

fn main():
    f()
    log.info(\"after f\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] run 1", "[info] run 2", "[info] after f"]);
}

#[test]
fn join_all_skips_already_joined() {
    // 已 join 的任务在作用域退出时不重复执行
    let src = "\
fn noisy(tag: String):
    log.info(\"run {tag}\")

fn main():
    let t = spawn noisy(\"X\")
    match t.join():
        case Ok(_) => log.info(\"joined\")
    log.info(\"end\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] run X", "[info] joined", "[info] end"]);
}

// ── join_timeout / Elapsed / 取消传播 ──

#[test]
fn join_timeout_elapsed_on_slow_task() {
    // 慢任务（20 万次迭代 >> 1ms=1000 步配额）→ Elapsed
    let src = "\
fn slow() -> Int:
    let mut n = 0
    for i in 0..200000:
        n += i
    return n

fn main():
    let t = spawn slow()
    match t.join_timeout(1ms):
        case Ok(n) => log.info(\"done {n}\")
        case Err(e) => log.info(\"elapsed: {e}\")
        case Cancelled => log.info(\"cancelled\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] elapsed: Elapsed"]);
}

#[test]
fn join_timeout_completes_on_fast_task() {
    // 快任务在配额内完成 → 与 join 等效
    let src = "\
fn fast() -> Int:
    return 7

fn main():
    let t = spawn fast()
    match t.join_timeout(50ms):
        case Ok(n) => log.info(\"done {n}\")
        case Err(e) => log.info(\"elapsed: {e}\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] done 7"]);
}

#[test]
fn cancelled_task_join_returns_cancelled() {
    // 取消传播：join_timeout 超时后任务被取消，再次 join 返回 JoinError.Cancelled
    let src = "\
fn slow() -> Int:
    let mut n = 0
    for i in 0..200000:
        n += i
    return n

fn main():
    let t = spawn slow()
    match t.join_timeout(1ms):
        case Err(e) => log.info(\"elapsed: {e}\")
    match t.join():
        case Ok(n) => log.info(\"done {n}\")
        case Err(e) => log.info(\"cancelled: {e}\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(
        logs,
        vec!["[info] elapsed: Elapsed", "[info] cancelled: Cancelled"]
    );
}

#[test]
fn non_duration_timeout_arg_ignored() {
    // 非 Duration 实参对齐 interp：忽略（等同 join）
    let src = "\
fn fast() -> Int:
    return 3

fn main():
    let t = spawn fast()
    match t.join_timeout(5):
        case Ok(n) => log.info(\"{n}\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] 3"]);
}

// ── 结构化并发硬保证 ──

#[test]
fn structured_guarantee_3_unjoined_error_task_panics() {
    // 保证 #3 错误不丢：未 join 任务返回 err 侧结果 → 作用域退出时 Panic
    let src = "\
fn failing() -> Result[Int, String]:
    return Err(\"task failed\")

fn f():
    let t = spawn failing()
    return

fn main():
    f()
    log.info(\"after f\")
";
    let r = vm_run(src);
    match r {
        Err(msg) => assert!(
            msg.contains("未 join") && msg.contains("task failed"),
            "msg = {msg}"
        ),
        Ok((o, _)) => panic!("预期 Panic，实际 {o:?}"),
    }
}

#[test]
fn structured_guarantee_4_cancelled_task_no_error_leak() {
    // 取消传播（保证 #4）：超时取消的任务在作用域退出时不视为错误泄漏
    let src = "\
fn slow() -> Int:
    let mut n = 0
    for i in 0..200000:
        n += i
    return n

fn f():
    let t = spawn slow()
    match t.join_timeout(1ms):
        case Err(e) => log.info(\"elapsed: {e}\")
    return

fn main():
    f()
    log.info(\"after f\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] elapsed: Elapsed", "[info] after f"]);
}

#[test]
fn task_body_panic_propagates_to_main() {
    // 任务体 Panic → 传播主流程（对齐 interp 顺序语义）
    let src = "\
fn boom():
    let xs = [1]
    log.info(\"{xs[5]}\")

fn main():
    let t = spawn boom()
    match t.join():
        case Ok(_) => log.info(\"ok\")
    log.info(\"unreachable\")
";
    let r = vm_run(src);
    match r {
        Err(msg) => assert!(msg.contains("下标越界"), "msg = {msg}"),
        Ok((o, _)) => panic!("预期 Panic，实际 {o:?}"),
    }
}

#[test]
fn nested_spawn_inside_task_body() {
    // 任务体内 spawn 子任务：子任务 join 正常调度；父任务退出 join-all 子任务
    let src = "\
fn leaf(n: Int) -> Int:
    return n * 10

fn parent() -> Int:
    let t = spawn leaf(4)
    match t.join():
        case Ok(v) => return v
    return 0

fn main():
    let t = spawn parent()
    match t.join():
        case Ok(v) => log.info(\"{v}\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] 40"]);
}

#[test]
fn task_handle_survives_via_return_value() {
    // TaskHandle 通过返回值移交：调用者 join 正常；不触发 join-all 误报
    let src = "\
fn make() -> Task[Int, String]:
    return spawn worker()

fn worker() -> Int:
    return 99

fn main():
    let t = make()
    match t.join():
        case Ok(v) => log.info(\"{v}\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] 99"]);
}

#[test]
fn unjoined_success_task_completed_silently() {
    // 未 join 的成功任务：作用域退出时跑完（结果丢弃），不 Panic
    let src = "\
fn quiet() -> Int:
    return 123

fn main():
    let t = spawn quiet()
    log.info(\"never joined\")
";
    let (out, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    // main 退出 join-all 跑完 quiet（无副作用）；之后 logs 只有这一条
    assert_eq!(logs, vec!["[info] never joined"]);
}

#[test]
fn display_of_task_handle_is_internal() {
    // TaskHandle 是 VM 内部编码：join 前不暴露给用户语义（不打印验证）
    // 此测试仅确认运行不崩溃
    let src = "\
fn worker() -> Int:
    return 1

fn main():
    let t = spawn worker()
    match t.join():
        case Ok(v) => log.info(\"{v}\")
";
    let (out, _) = vm_run(src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    let _ = display(&dyad_interp::Value::Unit);
}

// ── http server：interp/vm 双后端 parity（docs/标准库_v1.md §4）──

#[test]
fn http_server_constructs_on_vm() {
    // Server 构造与路由注册在 vm 可用；端到端服务循环见 tests/http.rs
    let src = "\
fn main():
    let s = Server(\":8000\", 1)
    s.get(\"/x\", helper)

fn helper() -> Result[String, String]:
    return Ok(\"ok\")
";
    let (out, _) = vm_run(src).expect("vm 应支持 http server");
    assert!(matches!(out, RunOutcome::Done(_)));
}

// ── http client（docs/标准库_v1.md §4.4）：有界阻塞调用，vm 复用 interp
// helper，与 interp 双后端一致 ──

/// mock 服务器：对每个连接返回预设 (状态码, 响应体)
fn mock_http(responses: Vec<(u16, &str)>) -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("mock 绑定失败");
    let port = listener.local_addr().unwrap().port();
    let responses: Vec<(u16, String)> = responses
        .into_iter()
        .map(|(c, b)| (c, b.to_string()))
        .collect();
    std::thread::spawn(move || {
        for (code, body) in responses {
            let (mut stream, _) = listener.accept().expect("mock accept 失败");
            let mut buf = vec![0u8; 4096];
            let _ = stream.read(&mut buf);
            let reason = if code == 200 { "OK" } else { "Not Found" };
            let resp = format!(
                "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    port
}

#[test]
fn http_client_on_vm_matches_interp() {
    // 非 2xx 不是错误：404 → Ok(Response)，status() 反向映射 NotFound
    let port = mock_http(vec![
        (200, "{\"n\": 41}"),
        (200, "{\"n\": 41}"),
        (404, "gone"),
    ]);
    let src = format!(
        "\
enum Status:
    Ok
    NotFound
    Other(Int)

fn status_name(s: Status) -> String:
    match s:
        case Status.Ok => return \"Ok\"
        case Status.NotFound => return \"gone\"
        case Status.Other(n) => return \"O{{n}}\"

fn stat_line(url: String) -> Result[String, String]:
    let r = http.get(url)?
    let s = r.status()
    let b = r.body()
    return Ok(status_name(s) + \"|\" + b)

fn json_line(url: String) -> Result[String, String]:
    let r = http.get(url)?
    let m = r.json()?
    return Ok(\"J \" + json.stringify(m))

fn main():
    match stat_line(\"http://127.0.0.1:{port}/json\"):
        case Ok(v) => log.info(v)
        case Err(e) => log.info(\"ERR {{e}}\")
    match json_line(\"http://127.0.0.1:{port}/json\"):
        case Ok(v) => log.info(v)
        case Err(e) => log.info(\"JERR {{e}}\")
    match stat_line(\"http://127.0.0.1:{port}/missing\"):
        case Ok(v) => log.info(v)
        case Err(e) => log.info(\"ERR {{e}}\")
"
    );
    let (out, logs) = vm_run(&src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(
        logs,
        vec![
            "[info] Ok|{\"n\": 41}",
            "[info] J {\"n\":41}",
            "[info] gone|gone"
        ]
    );
}

#[test]
fn http_client_connect_error_is_err_on_vm() {
    // 连接失败 → Err(String)，沿 match 分支呈现（对齐 interp 错误文案前缀）
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("探针绑定失败");
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let src = format!(
        "\
fn main():
    match http.get(\"http://127.0.0.1:{port}/x\"):
        case Ok(_) => log.info(\"unexpected\")
        case Err(e) => log.info(\"ERR {{e}}\")
"
    );
    let (out, logs) = vm_run(&src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs.len(), 1);
    assert!(
        logs[0].starts_with("[info] ERR 连接 127.0.0.1:") && logs[0].contains("失败"),
        "logs={logs:?}"
    );
}

/// 按请求头应答的 mock：请求含 `needle` → (200, hit)，否则 (404, miss)
fn mock_http_conditional(needle: &str, hit: &str, miss: &str) -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("mock 绑定失败");
    let port = listener.local_addr().unwrap().port();
    let needle = needle.to_string();
    let hit = hit.to_string();
    let miss = miss.to_string();
    std::thread::spawn(move || loop {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut buf = vec![0u8; 4096];
        let n = stream.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let (code, body) = if req.contains(&needle) {
            (200, hit.as_str())
        } else {
            (404, miss.as_str())
        };
        let resp = format!(
            "HTTP/1.1 {code} {r}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
            r = if code == 200 { "OK" } else { "Not Found" }
        );
        let _ = stream.write_all(resp.as_bytes());
    });
    port
}

#[test]
fn http_client_headers_on_vm() {
    // 可选尾参 headers（待办 #21）：vm 分派传参对齐 interp（共享 helper 发送）
    let port = mock_http_conditional("X-Token: abc", "auth-ok", "denied");
    let src = format!(
        "\
fn main() -> Result[String, String]:
    let hs = json.parse(\"{{{{\\\"X-Token\\\": \\\"abc\\\"}}}}\")?
    match http.get(\"http://127.0.0.1:{port}/auth\", hs):
        case Ok(r) => log.info(r.body())
        case Err(e) => log.info(\"ERR {{e}}\")
    match http.get(\"http://127.0.0.1:{port}/plain\"):
        case Ok(r) => log.info(r.body())
        case Err(e) => log.info(\"ERR {{e}}\")
    return Ok(\"done\")
"
    );
    let (out, logs) = vm_run(&src).expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] auth-ok", "[info] denied"]);
}
