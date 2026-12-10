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
    http_req_with_headers(port, method, path, &[], body)
}

/// 发单请求并附加自定义请求头（RFC-0010 测试用；头按给定顺序追加，
/// 因此重复头与 names() 的首次出现顺序可控）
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

// ── RFC-0010：handler 读取请求头（Headers 形参） ──

const HEADERS_SRC: &str = "\
struct App:
    tag: String

fn probe(headers: Headers, state: App) -> Result[String, String]:
    let auth = match headers.get(\"Authorization\"):
        case Some(v) => v
        case None() => \"none\"
    let has = headers.has(\"x-test\")
    let all = headers.all(\"x-multi\")
    let names = headers.names()
    let absent_has = headers.has(\"X-Absent\")
    let absent_all = headers.all(\"X-Absent\")
    return Ok(\"{auth}|{has}|{all}|{names}|{absent_has}|{absent_all}|{state.tag}\")

fn main():
    let s = Server(addr: \":0\", state: App(tag: \"t\"))
    s.get(\"/probe\", probe)
    s.run()
";

#[test]
fn http_server_reads_headers() {
    let prog = dyad_syntax::parse(HEADERS_SRC).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    it.http_request_limit = Some(1);
    let port_slot: Arc<AtomicU16> = it.http_bound_port.clone();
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
        tx.send(http_req_with_headers(
            port,
            "GET",
            "/probe",
            &[
                ("Authorization", "Bearer abc"),
                ("X-Test", "1"),
                ("X-Multi", "a"),
                ("X-Multi", "b"),
            ],
            None,
        ))
        .unwrap();
    });

    let outcome = it.run().expect("interp 运行失败");
    client.join().unwrap();
    assert!(
        matches!(outcome, dyad_interp::RunOutcome::Done(_)),
        "{outcome:?}"
    );

    let (status, body) = rx.recv().unwrap();
    assert_eq!(status, 200, "body={body:?}");
    // get 大小写不敏感取首个；has/all 大小写不敏感；all 保序保留重复；
    // names 按首次出现去重并保留原始大小写；缺头 has=false / all=[]
    assert_eq!(
        body,
        "\"Bearer abc|true|[a, b]|[Host, Content-Length, Connection, Authorization, X-Test, X-Multi]|false|[]|t\"",
        "body={body:?}"
    );
}

// ── RFC-0011：路由段内「参数 + 字面后缀」 ──

const SUFFIX_SRC: &str = "\
struct App:
    tag: String

fn pin(id: Int) -> Result[String, String]:
    return Ok(\"pin-{id}\")

fn file(name: String) -> Result[String, String]:
    return Ok(\"file-{name}\")

fn action(id: String) -> Result[String, String]:
    return Ok(\"act-{id}\")

fn main():
    let s = Server(addr: \":0\", state: App(tag: \"t\"))
    s.post(\"/v1/memories/:id:pin\", pin)
    s.get(\"/files/:name.json\", file)
    s.post(\"/v2/memories/:id:actions:pin\", action)
    s.run()
";

#[test]
fn http_server_route_segment_suffix() {
    let prog = dyad_syntax::parse(SUFFIX_SRC).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    it.http_request_limit = Some(5);
    let port_slot: Arc<AtomicU16> = it.http_bound_port.clone();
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
        // 1: :id:pin，捕获 42 并转 Int
        tx.send(http_req(port, "POST", "/v1/memories/42:pin", None))
            .unwrap();
        // 2: :name.json，URL 解码后再切后缀（%20 → 空格）
        tx.send(http_req(port, "GET", "/files/report%20a.json", None))
            .unwrap();
        // 3: 后缀前前缀为空（.json）→ 不匹配 → 404
        tx.send(http_req(port, "GET", "/files/.json", None))
            .unwrap();
        // 4: 多段后缀 :actions:pin（后缀为 :actions:pin）
        tx.send(http_req(port, "POST", "/v2/memories/x:actions:pin", None))
            .unwrap();
        // 5: 去掉 :pin 后前缀为空 → 不匹配 → 404
        tx.send(http_req(port, "POST", "/v1/memories/:pin", None))
            .unwrap();
    });

    let outcome = it.run().expect("interp 运行失败");
    client.join().unwrap();
    assert!(
        matches!(outcome, dyad_interp::RunOutcome::Done(_)),
        "{outcome:?}"
    );

    let mut r = Vec::new();
    for _ in 0..5 {
        r.push(rx.recv().unwrap());
    }
    assert_eq!(r[0], (200, "\"pin-42\"".to_string()), "r0={:?}", r[0]);
    assert_eq!(
        r[1],
        (200, "\"file-report a\"".to_string()),
        "r1={:?}",
        r[1]
    );
    assert_eq!(r[2].0, 404, "r2={:?}", r[2]);
    assert_eq!(r[3], (200, "\"act-x\"".to_string()), "r3={:?}", r[3]);
    assert_eq!(r[4].0, 404, "r4={:?}", r[4]);
}

// ── RFC-0012：错误体序列化（enum 字段逐字段降级） ──

const ERROR_SRC: &str = "\
enum Status:
    Unauthorized

enum ErrorCode:
    Unauthorized
    NotFound(id: String)

struct ApiError:
    code: ErrorCode
    message: String
    field: String

impl ApiError:
    fn status(self) -> Status:
        return Status.Unauthorized

struct Nested:
    err: ApiError
    note: Option[String]
    tags: List[String]

struct App:
    x: Int

fn fail_struct() -> Result[None, ApiError]:
    return Err(ApiError(code: ErrorCode.Unauthorized, message: \"missing token\", field: \"token\"))

fn fail_enum() -> Result[None, ErrorCode]:
    return Err(ErrorCode.NotFound(id: \"m1\"))

fn fail_list() -> Result[None, List[ErrorCode]]:
    return Err([ErrorCode.Unauthorized, ErrorCode.NotFound(id: \"m1\")])

fn fail_nested() -> Result[None, Nested]:
    let e = ApiError(code: ErrorCode.Unauthorized, message: \"missing token\", field: \"token\")
    return Err(Nested(err: e, note: None, tags: [\"a\", \"b\"]))

fn show() -> Result[String, String]:
    let e = ApiError(code: ErrorCode.Unauthorized, message: \"missing token\", field: \"token\")
    return Ok(\"{e}\")

fn main():
    let s = Server(addr: \":0\", state: App(x: 1))
    s.get(\"/struct\", fail_struct)
    s.get(\"/enum\", fail_enum)
    s.get(\"/list\", fail_list)
    s.get(\"/nested\", fail_nested)
    s.get(\"/show\", show)
    s.run()
";

#[test]
fn http_server_error_body_serialization() {
    let prog = dyad_syntax::parse(ERROR_SRC).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    it.http_request_limit = Some(5);
    let port_slot: Arc<AtomicU16> = it.http_bound_port.clone();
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
        for p in ["/struct", "/enum", "/list", "/nested", "/show"] {
            tx.send(http_req(port, "GET", p, None)).unwrap();
        }
    });

    let outcome = it.run().expect("interp 运行失败");
    client.join().unwrap();
    assert!(
        matches!(outcome, dyad_interp::RunOutcome::Done(_)),
        "{outcome:?}"
    );

    let mut r = Vec::new();
    for _ in 0..5 {
        r.push(rx.recv().unwrap());
    }
    // 1: struct 错误（status() → 401）保留全部字段，enum 字段 → Display 字符串，键按名称序
    assert_eq!(
        r[0],
        (
            401,
            "{\"error\": {\"code\":\"Unauthorized\",\"field\":\"token\",\"message\":\"missing token\"}}"
                .to_string()
        ),
        "r0={:?}",
        r[0]
    );
    // 2: 裸 enum 错误 → 外层字符串（与现状一致），500
    assert_eq!(
        r[1],
        (500, "{\"error\": \"NotFound(id: m1)\"}".to_string()),
        "r1={:?}",
        r[1]
    );
    // 3: List[enum] → 数组，元素逐个降级
    assert_eq!(
        r[2],
        (
            500,
            "{\"error\": [\"Unauthorized\",\"NotFound(id: m1)\"]}".to_string()
        ),
        "r2={:?}",
        r[2]
    );
    // 4: 嵌套 struct + Option None → null；内层字段同样名称序
    assert_eq!(
        r[3],
        (
            500,
            "{\"error\": {\"err\":{\"code\":\"Unauthorized\",\"field\":\"token\",\"message\":\"missing token\"},\"note\":null,\"tags\":[\"a\",\"b\"]}}"
                .to_string()
        ),
        "r3={:?}",
        r[3]
    );
    // 5: struct Display 稳定（字段按名称序，HashMap 迭代序被消除）
    assert_eq!(
        r[4],
        (
            200,
            "\"ApiError(code: Unauthorized, field: token, message: missing token)\"".to_string()
        ),
        "r4={:?}",
        r[4]
    );
}
