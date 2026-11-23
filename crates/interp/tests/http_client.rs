//! http client 端到端测试（docs/标准库_v1.md §4.4）。
//!
//! interp 阻塞在阻塞调用上，Rust 侧起独立线程作 mock HTTP 服务器按序应答；
//! 覆盖：200 → Ok(Response) + status()/body()/json()、非 2xx 不是错误（status()
//! 是数据）、连接失败 → Err(String)、post 以 application/json 发送请求体。

use std::sync::{Arc, Mutex};

/// mock 服务器：按序对每个连接返回预设 (状态码, 响应体)，并记录收到的原始请求
fn mock_server(responses: Vec<(u16, &str)>) -> (u16, Arc<Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("mock 绑定失败");
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let reqs = requests.clone();
    let responses: Vec<(u16, String)> = responses
        .into_iter()
        .map(|(c, b)| (c, b.to_string()))
        .collect();
    std::thread::spawn(move || {
        for (code, body) in responses {
            let (mut stream, _) = listener.accept().expect("mock accept 失败");
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            reqs.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf[..n]).to_string());
            let reason = if code == 200 { "OK" } else { "Not Found" };
            let resp = format!(
                "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    (port, requests)
}

/// 取一个当前未监听的端口（连接 → 拒绝）
fn refused_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("探针绑定失败");
    let p = l.local_addr().unwrap().port();
    drop(l);
    p
}

#[test]
fn http_client_end_to_end() {
    let (port, requests) = mock_server(vec![
        (200, "hi dyad"),
        (404, "gone"),
        (200, "{\"n\": 41}"),
        (200, "{\"done\": 1}"),
    ]);
    let refused = refused_port();
    let src = format!(
        "\
enum Status:
    Ok
    NotFound
    Other(Int)

fn handle(r: Response) -> String:
    let s = r.status()
    let b = r.body()
    match s:
        case Status.Ok => return \"OK {{b}}\"
        case Status.NotFound => return \"NF {{b}}\"
        case Status.Other(n) => return \"O{{n}} {{b}}\"

fn jprobe(url: String) -> Result[String, String]:
    let r = http.get(url)?
    let m = r.json()?
    return Ok(json.stringify(m))

fn main():
    let a = match http.get(\"http://127.0.0.1:{port}/hello\"):
        case Ok(r) => handle(r)
        case Err(e) => \"ERR {{e}}\"
    log.info(a)
    let b = match http.get(\"http://127.0.0.1:{port}/missing\"):
        case Ok(r) => handle(r)
        case Err(e) => \"ERR {{e}}\"
    log.info(b)
    let c = match http.get(\"http://127.0.0.1:{refused}/x\"):
        case Ok(_) => \"unexpected\"
        case Err(e) => \"ERR {{e}}\"
    log.info(c)
    let d = match jprobe(\"http://127.0.0.1:{port}/json\"):
        case Ok(v) => \"J {{v}}\"
        case Err(e) => \"JERR {{e}}\"
    log.info(d)
    let e = match http.post(\"http://127.0.0.1:{port}/echo\", __POST_BODY__):
        case Ok(r) => \"P {{r.body()}}\"
        case Err(e) => \"PERR {{e}}\"
    log.info(e)
"
    )
    // format! 模板会消化一层 {{ 转义，JSON 字面量的 Dyad 转义（{{\"a\": 1}}）
    // 经占位符注入
    .replace("__POST_BODY__", "\"{{\\\"a\\\": 1}}\"");

    let prog = dyad_syntax::parse(&src).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    let outcome = it.run().expect("interp 运行失败");
    assert!(
        matches!(outcome, dyad_interp::RunOutcome::Done(_)),
        "{outcome:?}"
    );

    let logs = it.logs.clone();
    assert_eq!(logs.len(), 5, "logs={logs:?}");
    assert_eq!(logs[0], "[info] OK hi dyad", "logs={logs:?}");
    assert_eq!(logs[1], "[info] NF gone", "logs={logs:?}");
    assert!(
        logs[2].starts_with("[info] ERR 连接 127.0.0.1:") && logs[2].contains("失败"),
        "logs={logs:?}"
    );
    assert_eq!(logs[3], "[info] J {\"n\":41}", "logs={logs:?}");
    assert_eq!(logs[4], "[info] P {\"done\": 1}", "logs={logs:?}");

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 4, "reqs={reqs:?}");
    assert!(reqs[0].starts_with("GET /hello HTTP/1.1"), "reqs={reqs:?}");
    assert!(
        reqs[1].starts_with("GET /missing HTTP/1.1"),
        "reqs={reqs:?}"
    );
    assert!(reqs[2].starts_with("GET /json HTTP/1.1"), "reqs={reqs:?}");
    // post：请求体 + application/json + 精确 Content-Length
    assert!(reqs[3].starts_with("POST /echo HTTP/1.1"), "reqs={reqs:?}");
    assert!(
        reqs[3].contains("Content-Type: application/json"),
        "reqs={reqs:?}"
    );
    assert!(reqs[3].contains("Content-Length: 8"), "reqs={reqs:?}");
    assert!(reqs[3].ends_with("{\"a\": 1}"), "reqs={reqs:?}");
}

#[test]
fn http_client_rejects_non_http_url() {
    let src = "\
fn main():
    match http.get(\"https://example.com/x\"):
        case Ok(_) => log.info(\"ok\")
        case Err(e) => log.info(\"ERR {e}\")
";
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    let _ = it.run().expect("interp 运行失败");
    let logs = it.logs.clone();
    assert_eq!(logs.len(), 1, "logs={logs:?}");
    assert!(logs[0].contains("仅支持 http://"), "logs={logs:?}");
}
