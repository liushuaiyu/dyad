//! http server 端到端测试（vm 后端，docs/标准库_v1.md §4.1~4.3）
//!
//! 与 interp 测试同场景（crates/interp/tests/http.rs）：vm 单线程顺序处理，
//! Rust 侧起独立线程作 TCP 客户端按序发请求；测试钩子 http_bound_port /
//! http_request_limit 与 interp 对齐。

use std::io::{Read, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;

fn http_req(port: u16, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    http_req_with_headers(port, method, path, &[], body)
}

fn http_req_with_headers(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect 失败");
    let b = body.unwrap_or("");
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nConnection: close\r\n",
        b.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(b);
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

fn probe(headers: Headers, state: Counter) -> Result[String, String]:
    let auth = match headers.get(\"Authorization\"):
        case Some(v) => v
        case None() => \"none\"
    return Ok(\"{auth}|{state.n}\")

fn main():
    let s = Server(addr: \":0\", state: Counter(n: 7))
    s.get(\"/health\", health)
    s.get(\"/users/:id\", get_user)
    s.get(\"/gone\", gone)
    s.post(\"/users\", create_user)
    s.get(\"/find/:id\", find_user)
    s.get(\"/probe\", probe)
    s.run()
";

#[test]
fn http_server_end_to_end_on_vm() {
    let prog = dyad_syntax::parse(SRC).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let mut vm = dyad_vm::Vm::new(Rc::new(compiled));
    vm.http_request_limit = Some(10);
    let port_slot: Arc<AtomicU16> = vm.http_bound_port.clone();
    let (tx, rx) = std::sync::mpsc::channel();

    let client = std::thread::spawn(move || {
        let mut port = 0u16;
        for _ in 0..500 {
            port = port_slot.load(Ordering::SeqCst);
            if port != 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_ne!(port, 0, "server 未在超时内绑定端口");
        tx.send(http_req(port, "GET", "/health", None)).unwrap();
        tx.send(http_req(port, "GET", "/users/3", None)).unwrap();
        tx.send(http_req(port, "GET", "/users/3?verbose=true", None))
            .unwrap();
        tx.send(http_req(port, "GET", "/gone", None)).unwrap();
        tx.send(http_req(
            port,
            "POST",
            "/users",
            Some("{\"name\":\"Carol\",\"age\":30}"),
        ))
        .unwrap();
        tx.send(http_req(
            port,
            "POST",
            "/users",
            Some("{\"name\":\"Dave\"}"),
        ))
        .unwrap();
        tx.send(http_req(
            port,
            "POST",
            "/users",
            Some("{\"name\":\"Eve\",\"age\":900}"),
        ))
        .unwrap();
        tx.send(http_req(port, "PUT", "/users/3", None)).unwrap();
        tx.send(http_req(port, "GET", "/find/3", None)).unwrap();
        tx.send(http_req_with_headers(
            port,
            "GET",
            "/probe",
            &[("Authorization", "Bearer tok")],
            None,
        ))
        .unwrap();
    });

    let outcome = vm.run().expect("vm 运行失败");
    client.join().unwrap();
    assert!(
        matches!(outcome, dyad_interp::RunOutcome::Done(_)),
        "{outcome:?}"
    );

    let mut r = Vec::new();
    for _ in 0..10 {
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
    assert_eq!(
        r[8],
        (200, "{\"id\":3,\"name\":\"u3\"}".to_string()),
        "r8={:?}",
        r[8]
    );
    assert_eq!(r[9], (200, "\"Bearer tok|7\"".to_string()), "r9={:?}", r[9]);
}
