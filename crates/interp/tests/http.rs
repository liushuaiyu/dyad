//! http server 端到端测试（docs/标准库_v1.md §4.1~4.3，v1 仅 interp 后端）。
//!
//! 单线程顺序处理（v1 决策）：interp 阻塞在 server.run()，Rust 侧起独立线程
//! 作 TCP 客户端按序发请求；测试钩子 http_bound_port（addr ":0" → OS 分配端口）
//! 与 http_request_limit（服务满 N 个请求后返回，生产 run() -> Never）。

use std::io::{Read, Write};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;

/// 发单请求（Connection: close），返回（状态码, 响应体）
fn http_req(port: u16, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect 失败");
    let b = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
        b.len()
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    let status: u16 = resp
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let body = resp.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

const SRC: &str = "\
enum Status:
    NotFound

impl Status:
    fn status(self) -> Status:
        return self

struct Counter:
    n: Int

struct NewUser:
    name: String
    age: Int must range(0..=150)

struct User:
    id: Int
    name: String

fn health() -> Result[Map[String, Int], String]:
    let m = json.parse(\"{{\\\"ok\\\": 1}}\")?
    return Ok(m)

## struct 响应序列化（2026-11-25，FastAPI 等价体验）：handler 直接返回 struct
## → JSON 对象（字段按名称序，HashMap 无序 → BTreeMap 稳定序）
fn find_user(state: Counter, id: Int) -> Result[User, String]:
    return Ok(User(id: id, name: \"u{id}\"))

fn get_user(state: Counter, id: Int, verbose: Bool = false) -> Result[String, String]:
    if verbose:
        return Ok(\"user-{id}-{state.n}-v\")
    return Ok(\"user-{id}-{state.n}\")

fn gone() -> Result[None, Status]:
    return Err(Status.NotFound)

fn create_user(u: NewUser) -> Result[String, Status]:
    return Ok(u.name)

fn main():
    let s = Server(addr: \":0\", state: Counter(n: 7))
    s.get(\"/health\", health)
    s.get(\"/users/:id\", get_user)
    s.get(\"/gone\", gone)
    s.post(\"/users\", create_user)
    s.get(\"/find/:id\", find_user)
    s.run()
";

#[test]
fn http_server_end_to_end() {
    let prog = dyad_syntax::parse(SRC).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    it.http_request_limit = Some(9);
    let port_slot: Arc<AtomicU16> = it.http_bound_port.clone();
    let (tx, rx) = std::sync::mpsc::channel();

    let client = std::thread::spawn(move || {
        // 等待 server.run() 完成绑定（":0" → OS 分配端口写入钩子）
        let mut port = 0u16;
        for _ in 0..500 {
            port = port_slot.load(Ordering::SeqCst);
            if port != 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_ne!(port, 0, "server 未在超时内绑定端口");
        // 按序 8 个请求（服务端单线程顺序处理，响应序 = 请求序）
        tx.send(http_req(port, "GET", "/health", None)).unwrap(); // 1: 200 JSON
        tx.send(http_req(port, "GET", "/users/3", None)).unwrap(); // 2: 路径参数 + state
        tx.send(http_req(port, "GET", "/users/3?verbose=true", None))
            .unwrap(); // 3: query
        tx.send(http_req(port, "GET", "/gone", None)).unwrap(); // 4: status() 接管 → 404
        tx.send(http_req(
            port,
            "POST",
            "/users",
            Some("{\"name\":\"Carol\",\"age\":30}"),
        ))
        .unwrap(); // 5: must struct body → 200
        tx.send(http_req(
            port,
            "POST",
            "/users",
            Some("{\"name\":\"Dave\"}"),
        ))
        .unwrap(); // 6: 缺字段 → 422
        tx.send(http_req(
            port,
            "POST",
            "/users",
            Some("{\"name\":\"Eve\",\"age\":900}"),
        ))
        .unwrap(); // 7: must range 失败 → 422
        tx.send(http_req(port, "PUT", "/users/3", None)).unwrap(); // 8: 方法不匹配 → 405
        tx.send(http_req(port, "GET", "/find/3", None)).unwrap(); // 9: struct 响应 → JSON 对象
    });

    let outcome = it.run().expect("interp 运行失败");
    client.join().unwrap();
    assert!(
        matches!(outcome, dyad_interp::RunOutcome::Done(_)),
        "{outcome:?}"
    );

    let mut r = Vec::new();
    for _ in 0..9 {
        r.push(rx.recv().unwrap());
    }
    assert_eq!(r[0], (200, "{\"ok\":1}".to_string()), "r0={:?}", r[0]);
    assert_eq!(r[1], (200, "\"user-3-7\"".to_string()), "r1={:?}", r[1]);
    assert_eq!(r[2], (200, "\"user-3-7-v\"".to_string()), "r2={:?}", r[2]);
    assert_eq!(
        r[3],
        (404, "{\"error\": \"NotFound\"}".to_string()),
        "r3={:?}",
        r[3]
    );
    assert_eq!(r[4], (200, "\"Carol\"".to_string()), "r4={:?}", r[4]);
    assert_eq!(
        r[5],
        (422, "{\"error\": \"缺少字段 age\"}".to_string()),
        "r5={:?}",
        r[5]
    );
    assert!(r[6].0 == 422 && r[6].1.contains("must"), "r6={:?}", r[6]);
    assert_eq!(r[7].0, 405, "r7={:?}", r[7]);
    // 9: struct 直接作为 handler 返回值 → JSON 对象（字段名称序）
    assert_eq!(
        r[8],
        (200, "{\"id\":3,\"name\":\"u3\"}".to_string()),
        "r8={:?}",
        r[8]
    );
}
