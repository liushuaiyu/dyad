//! interp / vm 对照测试：同一源码分别跑树遍历解释器与字节码 VM，
//! 断言运行结果（Done 值显示串 / Exit 码 / Uncaught 值 / Panic 文案）与 logs 逐字一致。
//! 验收标准：docs/字节码指令集_v0.md §5。

use std::rc::Rc;

use dyad_interp::{display, Interp, RunOutcome};
use dyad_vm::Vm;

/// 统一结果摘要：两后端各自产出后必须相等
#[derive(Debug)]
enum Out {
    Done(String),
    Exit(i32),
    Uncaught(String),
}

fn interp_run(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = Interp::new(&prog);
    let r = it.run()?;
    let logs = it.logs.clone();
    let out = match r {
        RunOutcome::Done(v) => Out::Done(display(&v)),
        RunOutcome::Exit(c) => Out::Exit(c),
        RunOutcome::Uncaught(v) => Out::Uncaught(display(&v)),
    };
    Ok((out, logs))
}

fn vm_run(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let mut vm = Vm::new(Rc::new(compiled));
    let r = vm.run()?;
    let logs = vm.logs.clone();
    let out = match r {
        RunOutcome::Done(v) => Out::Done(display(&v)),
        RunOutcome::Exit(c) => Out::Exit(c),
        RunOutcome::Uncaught(v) => Out::Uncaught(display(&v)),
    };
    Ok((out, logs))
}

/// 对照运行：断言两后端结果与 logs 逐字一致，返回摘要便于测试断言
fn parity(src: &str) -> (Out, Vec<String>) {
    let a = interp_run(src).expect("interp 失败");
    let b = vm_run(src).expect("vm 失败");
    assert_eq!(fmt_out(&a.0), fmt_out(&b.0), "结果不一致\n源码：\n{src}");
    assert_eq!(a.1, b.1, "logs 不一致\n源码：\n{src}");
    b
}

/// 对照运行（预期 Panic）：断言两后端 Panic 文案逐字一致，返回文案
fn parity_panic(src: &str) -> String {
    let a = interp_run(src);
    let b = vm_run(src);
    let am = match a {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 interp Panic，实际 {o:?}\n源码：\n{src}"),
    };
    let bm = match b {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 vm Panic，实际 {o:?}\n源码：\n{src}"),
    };
    assert_eq!(am, bm, "Panic 文案不一致\n源码：\n{src}");
    bm
}

fn fmt_out(o: &Out) -> String {
    match o {
        Out::Done(s) => format!("Done({s})"),
        Out::Exit(c) => format!("Exit({c})"),
        Out::Uncaught(s) => format!("Uncaught({s})"),
    }
}

// ── 算术 / 优先级 / 字符串 ──

#[test]
fn arithmetic_and_precedence() {
    let (out, _) = parity("fn main() -> Int:\n    return 2 + 3 * 4\n");
    assert!(matches!(out, Out::Done(s) if s == "14"));
}

#[test]
fn bracket_restore_and_negative() {
    let (out, _) = parity("fn main() -> Int:\n    return (2 + 3) * -4\n");
    assert!(matches!(out, Out::Done(s) if s == "-20"));
}

#[test]
fn interpolation_and_escape() {
    // 字符串转义 v0.2（规格 §12 修订 #9）：源码 \" → "（interp/VM 一致）
    let src = "fn main():\n    let n = 3\n    log.info(\"n={n}, quote=\\\"x\\\"\")\n";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] n=3, quote=\"x\""]);
}

// ── regex / 字符串扫描原语（T-DM4-03）──

#[test]
fn regex_primitives_parity() {
    let src = r#"fn main():
    let m1 = regex.is_match("[0-9]{{6,}}", "id 123456 ok")
    let m2 = regex.is_match("[0-9]{{6,}}", "id 12345 ok")
    log.info("{m1} {m2}")
    match regex.find("[0-9]{{6,}}", "id 123456 ok 789012"):
        case Some(v) => log.info("find={v}")
        case None() => log.info("none")
    let xs = regex.find_all("[0-9]{{4,}}", "a 12345 b 999 c 789012 d")
    log.info("n={xs.len()} first={xs[0]} second={xs[1]}")
    let lz = regex.find("a.*?b", "a1b2b")
    log.info("lazy={lz}")
    let alt = regex.is_match("cat|dog", "hotdog")
    log.info("alt={alt}")
    let cls = regex.find_all("[^,]+", "a,b,c")
    log.info("class={cls.len()}")
    let anc = regex.is_match("^abc$", "abc")
    log.info("anchor={anc}")
"#;
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(
        logs,
        vec![
            "[info] true false",
            "[info] find=123456",
            "[info] n=2 first=12345 second=789012",
            "[info] lazy=Some(a1b)",
            "[info] alt=true",
            "[info] class=3",
            "[info] anchor=true",
        ]
    );
}

#[test]
fn regex_invalid_pattern_parity() {
    let msg = parity_panic("fn main():\n    let _ = regex.is_match(\"[\", \"x\")\n");
    assert!(msg.contains("regex 语法错误"), "{msg}");
}

// ── Bytes 字节序列 + CRC32/varint/位域原语（RFC-0017）──

#[test]
fn bytes_primitives_parity() {
    let src = r#"fn main():
    let b = Bytes([0, 1, 127, 128, 255])
    log.info("{b.len()} {b.get(3)}")
    b.set(1, 200)
    b.push(7)
    log.info("{b.to_list()}")
    let s = b.slice(1, 3)
    log.info("{s}")
    let ascii = Bytes([49, 50, 51, 52, 53, 54, 55, 56, 57])
    log.info("crc={bytes.crc32(ascii)}")
    let v = bytes.varint_encode(300)
    log.info("enc={v}")
    match bytes.varint_decode(v, 0):
        case Ok(pair) => log.info("dec={pair}")
        case Err(e) => log.info("err={e}")
    let bits = Bytes([0, 0, 0, 0])
    bytes.set_bits(bits, 3, 10, 677)
    log.info("bits={bytes.get_bits(bits, 3, 10)}")
    match bytes.varint_decode(Bytes([128]), 0):
        case Ok(_) => log.info("ok")
        case Err(_) => log.info("trunc")
"#;
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(
        logs,
        vec![
            "[info] 5 128",
            "[info] [0, 200, 127, 128, 255, 7]",
            "[info] Bytes([200, 127])",
            "[info] crc=3421780262",
            "[info] enc=Bytes([172, 2])",
            "[info] dec=(300, 2)",
            "[info] bits=677",
            "[info] trunc",
        ]
    );
}

#[test]
fn bytes_error_parity() {
    let msg = parity_panic("fn main():\n    let _ = Bytes([256])\n");
    assert!(msg.contains("Bytes 元素须在 0..=255"), "{msg}");
    let msg = parity_panic("fn main():\n    let b = Bytes([1, 2])\n    b.get(5)\n");
    assert!(msg.contains("Bytes 下标越界"), "{msg}");
    let msg = parity_panic("fn main():\n    let _ = bytes.varint_encode(-1)\n");
    assert!(msg.contains("非负 Int"), "{msg}");
    let msg =
        parity_panic("fn main():\n    let b = Bytes([1])\n    let _ = bytes.get_bits(b, 0, 9)\n");
    assert!(msg.contains("字节位域越界"), "{msg}");
}

// ── match 各模式 ──

#[test]
fn match_variant_tuple_literal_nested() {
    let src = "\
enum E:
    A(Int, Int)
    B(String)
    Empty

fn pick(e: E) -> String:
    return match e:
        case A(x, 0) => \"A zero {x}\"
        case A(_, y) => \"A other {y}\"
        case B(s) => \"B {s}\"
        case Empty => \"none\"

fn main():
    log.info(pick(E.A(1, 0)))
    log.info(pick(E.A(2, 5)))
    log.info(pick(E.B(\"hi\")))
    log.info(pick(E.Empty))
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec![
            "[info] A zero 1",
            "[info] A other 5",
            "[info] B hi",
            "[info] none"
        ]
    );
}

#[test]
fn match_literal_and_binding_fallthrough() {
    let src = "\
fn main():
    for x in [1, 2, \"a\", true]:
        match x:
            case 1 => log.info(\"one\")
            case 2 => log.info(\"two\")
            case \"a\" => log.info(\"str\")
            case v => log.info(\"other {v}\")
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec![
            "[info] one",
            "[info] two",
            "[info] str",
            "[info] other true"
        ]
    );
}

#[test]
fn match_no_arm_panics_with_value() {
    // 裸 Ident 是绑定模式（总是命中）；无匹配须用字面量/变体模式构造
    parity_panic("fn main():\n    match 1:\n        case 2 => log.info(\"two\")\n");
}

#[test]
fn tuple_pattern_in_match_and_let() {
    let src = "\
fn main():
    let (a, b) = (1, 2)
    match (a, b):
        case (1, x) => log.info(\"first {x}\")
    log.info(\"{a} {b}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] first 2", "[info] 1 2"]);
}

// ── Result / Option / ? / guard ──

#[test]
fn question_propagation_ok_and_err() {
    let src = "\
fn may_fail(n: Int) -> Result[Int, String]:
    if n > 0:
        return Ok(n * 10)
    return Err(\"neg {n}\")

fn wrap(n: Int) -> Result[Int, String]:
    let v = may_fail(n)?
    return Ok(v + 1)

fn main():
    log.info(\"{wrap(2)?}\")
    let e = wrap(-1)
    match e:
        case Ok(v) => log.info(\"ok {v}\")
        case Err(m) => log.info(\"err {m}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 21", "[info] err neg -1"]);
}

#[test]
fn guard_else_and_exit_code() {
    let src = "\
fn main():
    let n = 5
    guard n > 10 else:
        exit(3)
    log.info(\"unreachable\")
";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Exit(3)));
    assert!(logs.is_empty());
}

#[test]
fn guard_let_unwraps() {
    let src = "\
fn main():
    guard let x = Some(7) else:
        return
    log.info(\"{x}\")
    guard let y = None else:
        log.info(\"miss\")
        return
    log.info(\"unreachable {y}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 7", "[info] miss"]);
}

#[test]
fn option_orelse_and_bool_or() {
    let src = "\
fn main():
    log.info(\"{None orelse 5}\")
    log.info(\"{Some(2) orelse 5}\")
    log.info(\"{true or false}\")
    log.info(\"{false or 9}\")
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec!["[info] 5", "[info] 2", "[info] true", "[info] 9"]
    );
}

#[test]
fn uncaught_err_side_result() {
    let src = "fn main() -> Result[Int, String]:\n    return Err(\"boom\")\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Uncaught(s) if s == "boom"));
}

#[test]
fn uncaught_non_err_value_is_done() {
    let src = "fn main() -> Int:\n    return 42\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "42"));
}

// ── 闭包 / 捕获 / map ──

#[test]
fn closure_captures_and_map() {
    let src = "\
fn main():
    let base = 100
    let add = fn(x: Int) { base + x }
    let xs = [1, 2, 3]
    let ys = xs.map(fn(v) { add(v) * 2 })
    log.info(\"{ys.len()}\")
    log.info(\"{ys[0]} {ys[1]} {ys[2]}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 3", "[info] 202 204 206"]);
}

#[test]
fn closure_cannot_reassign_captured() {
    // 捕获不可变绑定（check 层 D0107 保证），VM/interp 行为一致：读捕获值
    let src = "\
fn main():
    let n = 1
    let f = fn() { n }
    log.info(\"{f()}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 1"]);
}

// ── spawn / join（v0 顺序语义）──

#[test]
fn spawn_join_seq_semantics() {
    let src = "\
fn work(n: Int) -> Int:
    return n * 3

fn main():
    let t = spawn work(4)
    match t.join():
        case Ok(v) => log.info(\"got {v}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] got 12"]);
}

#[test]
fn spawn_closure_join_err_path() {
    let src = "\
enum JobError:
    Empty(String)

fn load(path: String) -> Result[Int, JobError]:
    guard path.len() > 0 else:
        return Err(JobError.Empty(path))
    return Ok(path.len())

fn main():
    let t = spawn fn() { load(\"\") }
    match t.join():
        case Ok(n) => log.info(\"{n}\")
        case Err(e) => log.info(\"failed {e}\")
";
    let (_, logs) = parity(src);
    // display(Str) 不加引号：Empty("") 的载荷空串显示为 Empty()
    assert_eq!(logs, vec!["[info] failed Empty()"]);
}

// ── defer ──

#[test]
fn defer_lifo_order() {
    let src = "\
fn f():
    defer log.info(\"first\")
    defer log.info(\"second\")
    log.info(\"body\")
    return

fn main():
    f()
    log.info(\"after\")
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec![
            "[info] body",
            "[info] second",
            "[info] first",
            "[info] after"
        ]
    );
}

#[test]
fn defer_runs_on_error_propagation() {
    let src = "\
fn risky() -> Result[Int, String]:
    defer log.info(\"cleanup\")
    return Err(\"bad\")

fn main():
    match risky():
        case Ok(v) => log.info(\"{v}\")
        case Err(m) => log.info(\"err {m}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] cleanup", "[info] err bad"]);
}

#[test]
fn defer_inside_defer_error_swallowed() {
    // defer 内控制流/错误吞掉（对齐 interp）；defer 仅接受单表达式体
    let src = "\
fn f():
    defer log.info(\"outer done\")
    defer log.missing()
    return

fn main():
    f()
    log.info(\"main done\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] outer done", "[info] main done"]);
}

// ── struct / musts ──

#[test]
fn struct_literal_and_field_access() {
    let src = "\
struct Point:
    x: Int

fn main():
    let p = Point(x: 3)
    log.info(\"{p.x}\")
    p.x = 10
    log.info(\"{p.x}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 3", "[info] 10"]);
}

#[test]
fn struct_must_violation_message() {
    parity_panic("struct P:\n    n: Int must range(1..=10)\n\nfn main():\n    let p = P(n: 99)\n");
}

#[test]
fn fn_param_and_ret_musts() {
    let src = "\
fn norm(n: Int must range(1..)) -> Int must range(0..=100):
    return n * 2

fn main():
    log.info(\"{norm(4)}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 8"]);
}

#[test]
fn fn_ret_must_violation_message() {
    parity_panic(
        "fn bad() -> Int must range(0..=10):\n    return 50\n\nfn main():\n    log.info(\"{bad()}\")\n",
    );
}

#[test]
fn named_args_call() {
    let src = "\
fn f(a: Int, b: Int) -> Int:
    return a - b

fn main():
    log.info(\"{f(b: 1, a: 10)}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 9"]);
}

// ── impl 方法 ──

#[test]
fn impl_method_dispatch() {
    let src = "\
enum ApiError:
    NotFound(Int)
    BadData(String)

impl ApiError:
    fn message(self) -> String:
        return match self:
            case NotFound(id) => \"user {id} not found\"
            case BadData(msg) => \"bad data: {msg}\"

fn main():
    let e = ApiError.NotFound(7)
    log.error(e.message())
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[error] user 7 not found"]);
}

#[test]
fn single_field_struct_display() {
    let src = "\
struct Tag:
    name: String

fn main():
    let t = Tag(name: \"x\")
    log.info(\"{t}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] Tag(name: x)"]);
}

// ── 内建方法 ──

#[test]
fn builtin_methods_len_push_chunks() {
    let src = "\
fn main():
    let s = \"héllo\"
    log.info(\"{s.len()}\")
    let xs = [1]
    xs.push(2)
    xs.push(3)
    log.info(\"{xs.len()}\")
    let cs = xs.chunks(2)
    log.info(\"{cs.len()}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 5", "[info] 3", "[info] 2"]);
}

#[test]
fn index_out_of_bounds_message() {
    parity_panic("fn main():\n    let xs = [1, 2]\n    log.info(\"{xs[5]}\")\n");
}

// ── Map.get（缺键 → None，docs/标准库_v1.md §1.3）──

#[test]
fn map_get_some_none_named_arg() {
    // interp/vm 双后端：命中 → Some、缺键 → None；契约形参名 key 命名实参对位
    let src = r#"fn main() -> Result[String, String]:
    let m = json.parse("{{\"k\": 1}}")?
    match m.get("k"):
        case Some(n) => log.info("k={n}")
        case None => log.info("missing")
    match m.get("nope"):
        case Some(_) => log.info("bug")
        case None => log.info("none")
    match m.get(key: "k"):
        case Some(n) => log.info("named={n}")
        case None => log.info("named missing")
    return Ok("done")
"#;
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] k=1", "[info] none", "[info] named=1"]);
}

#[test]
fn map_index_missing_key_panic_parity() {
    let msg = parity_panic(
        "fn main() -> Result[String, String]:\n    let m = json.parse(\"{{}}\")?\n    let x = m[\"nope\"]\n    return Ok(\"unreachable\")\n",
    );
    assert!(msg.contains("Map 无键 nope"), "{msg}");
}

// ── json \uXXXX 转义（T-DM1-02 教训修复，双后端共享 json_parse） ──

#[test]
fn json_parse_unicode_escapes_parity() {
    // \u0041 → A；\n 换行（len=3）；代理对 \ud83d\ude00 → 😀
    let src = r#"fn main() -> Result[String, String]:
    let m = json.parse("{{\"s\": \"\\u0041\", \"nl\": \"a\\nb\", \"emoji\": \"\\ud83d\\ude00\"}}")?
    let s = m["s"]
    let nl = m["nl"]
    let e = m["emoji"]
    log.info("{s} {nl.len()} {e.codepoints()}")
    return Ok("done")
"#;
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] A 3 [128512]"]);
}

// ── Map 迭代访问器（P0）：底层 BTreeMap，按键升序 ──

#[test]
fn map_iterators_parity() {
    // keys/values/items 同为按键升序（确定性序，契约注明）；size 即条目数
    let src = r#"fn main() -> Result[String, String]:
    let m = json.parse("{{\"b\": 2, \"a\": 1, \"c\": 3}}")?
    log.info("{m.keys()}")
    log.info("{m.values()}")
    log.info("{m.items()}")
    log.info("{m.size()}")
    log.info("{m.size() == m.keys().len()}")
    return Ok("done")
"#;
    let (out, logs) = parity(src);
    assert!(
        matches!(out, Out::Done(ref s) if s == "Ok(done)"),
        "{out:?}"
    );
    assert_eq!(
        logs,
        vec![
            "[info] [a, b, c]",
            "[info] [1, 2, 3]",
            "[info] [(a, 1), (b, 2), (c, 3)]",
            "[info] 3",
            "[info] true",
        ]
    );
}

// ── Map/List 引用语义契约（P0，DM2 T-DM2-01/02 暴露）：Map.get 取出的 List/struct 与容器共享 ──

#[test]
fn map_value_list_ref_semantics_parity() {
    let src = r#"struct S:
    xs: List[Int]

fn main() -> Result[String, String]:
    let m = json.parse("{{\"k\": [1, 2]}}")?
    let got = m.get("k")
    match got:
        case Some(lst):
            let _ = lst.push(3)
        case None():
            log.info("missing")
    let v1 = m["k"]
    log.info("{v1}")
    let mut m2: Map[String, List[Int]] = {}
    let _ = m2.insert("a", [10])
    let got2 = m2.get("a")
    match got2:
        case Some(lst2):
            let _ = lst2.push(20)
        case None():
            log.info("missing")
    let v2 = m2["a"]
    log.info("{v2}")
    let s = S(xs: [1])
    let ys = s.xs
    let _ = ys.push(2)
    log.info("{s.xs}")
    return Ok("done")
"#;
    let (out, logs) = parity(src);
    assert!(
        matches!(out, Out::Done(ref s) if s == "Ok(done)"),
        "{out:?}"
    );
    assert_eq!(
        logs,
        vec!["[info] [1, 2, 3]", "[info] [10, 20]", "[info] [1, 2]",]
    );
}

// ── P2 process.rss_kb：跨平台进程常驻内存读数（Linux 应 > 0；不可用 -1）──

#[test]
fn process_rss_kb_parity() {
    let src = r#"fn main() -> Result[String, String]:
    let kb = process.rss_kb()
    assert(kb > 0)
    log.info("rss-ok")
    return Ok("done")
"#;
    let (out, logs) = parity(src);
    assert!(
        matches!(out, Out::Done(ref s) if s == "Ok(done)"),
        "{out:?}"
    );
    assert_eq!(logs, vec!["[info] rss-ok"]);
}

// ── P1 `case P =>` 同行赋值臂 + 换行缩进块臂 ──

#[test]
fn match_arrow_assign_and_block_arm_parity() {
    let src = r#"fn main() -> Result[String, String]:
    let r = 0
    match 1:
        case 1 => r = 5
        case _ => assert(false)
    let x = match 2:
        case 2 =>
            let y = 3
            y + 4
        case _ => 0
    log.info("{r} {x}")
    return Ok("done")
"#;
    let (out, logs) = parity(src);
    assert!(
        matches!(out, Out::Done(ref s) if s == "Ok(done)"),
        "{out:?}"
    );
    assert_eq!(logs, vec!["[info] 5 7"]);
}

// ── P1 String/Int 标准库补齐：parse_int / starts_with / ends_with / slice / chr ──

#[test]
fn string_parse_int_slice_chr_parity() {
    let src = r#"fn main() -> Result[String, String]:
    let n = match " -42 ".parse_int():
        case Ok(v):
            log.info("{v}")
        case Err(_):
            log.info("bad")
    match "abc".parse_int():
        case Ok(_):
            log.info("bad-ok")
        case Err(_):
            log.info("bad-err")
    let s = "hello世界"
    let sw = s.starts_with("he")
    let ew = s.ends_with("界")
    let sub = s.slice(1, 4)
    let cpv = 20013
    let cp = cpv.chr()
    log.info("{sw} {ew} {sub} {cp}")
    return Ok("done")
"#;
    let (out, logs) = parity(src);
    assert!(
        matches!(out, Out::Done(ref s) if s == "Ok(done)"),
        "{out:?}"
    );
    assert_eq!(
        logs,
        vec!["[info] -42", "[info] bad-err", "[info] true true ell 中",]
    );
}

// ── Map.insert / Map.remove（C1 批）：就地更新，双后端同果 ──

#[test]
fn map_insert_remove_parity() {
    // insert：新键 true / 覆盖 false；引用语义（函数内 insert 调用方可见）；
    // remove：存在 true / 不存在 false；迭代序按键升序不受插入顺序影响
    let src = "\
fn main():
    let m = json.parse(\"{{}}\")?
    let n1 = m.insert(\"b\", 2)
    let n2 = m.insert(\"a\", 1)
    let n3 = m.insert(\"b\", 20)
    log.info(\"{n1} {n2} {n3}\")           # true true false
    log.info(\"{m.size()} {m.keys()}\")    # 2 [a, b]（升序，与插入顺序无关）
    let got = m[\"b\"]
    log.info(\"{got}\")                    # 覆盖生效 → 20
    let _ = fill(m)
    let c = m[\"c\"]
    log.info(\"{m.size()} {c}\")           # 引用语义：fill 内 insert 外部可见 → 3 3
    let r1 = m.remove(\"a\")
    let r2 = m.remove(\"zz\")
    log.info(\"{r1} {r2}\")                # true false（不存在不报错）
    log.info(\"{m.size()} {m.keys()}\")    # 2 [b, c]
    return Ok(\"done\")

fn fill(m: Map[String, Int]) -> Bool:
    return m.insert(\"c\", 3)
";
    let (out, logs) = parity(src);
    assert!(
        matches!(out, Out::Done(ref s) if s == "Ok(done)"),
        "{out:?}"
    );
    assert_eq!(
        logs,
        vec![
            "[info] true true false",
            "[info] 2 [a, b]",
            "[info] 20",
            "[info] 3 3",
            "[info] true false",
            "[info] 2 [b, c]",
        ]
    );
}

// ── json.parse V 按使用点绑定（C2 批）：同函数 Map/List/标量三形态共存 ──

#[test]
fn json_parse_usage_bound_parity() {
    // 形态1 Map：下标物化（m["a"]）；形态2 List：迭代物化（for x in vs）；
    // 形态3 标量：直接统一（return x 期望 Float）——T-DM1-06 期间三者无法同函数共存
    let src = "\
fn main():
    match json.parse(\"{{\\\"a\\\": 1}}\"):
        case Ok(m):
            let one = m[\"a\"]
            log.info(\"one={one}\")
        case Err(_) => assert(false)
    match json.parse(\"[1.5, 2.5]\"):
        case Ok(vs):
            for x in vs:
                log.info(\"x={x}\")
        case Err(_) => assert(false)
    let arg = \"0.25\"
    let f = scalar_of(arg)
    log.info(\"f={f}\")
    let bad = json.parse(\"\")
    log.info(\"{bad}\")                    # 空输入 → Err
    return ()

fn scalar_of(text: String) -> Float:
    match json.parse(text):
        case Ok(x) => return x
        case Err(_) => assert(false)
    return 0.0
";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)), "{out:?}");
    assert_eq!(
        logs,
        vec![
            "[info] one=1",
            "[info] x=1.5",
            "[info] x=2.5",
            "[info] f=0.25",
            "[info] Err(json.parse 失败：空输入)",
        ]
    );
}

// ── List.sort / sort_by（P0）：就地稳定排序，双后端同序 ──

#[test]
fn list_sort_parity() {
    // Int/Float 混合数值、字符串、布尔（false < true）
    let src = "\
fn main():
    let xs = [3, 1.5, 2]
    xs.sort()
    log.info(\"{xs}\")
    let ys = [\"b\", \"a\", \"c\"]
    ys.sort()
    log.info(\"{ys}\")
    let bs = [true, false, true]
    bs.sort()
    log.info(\"{bs}\")
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec![
            "[info] [1.5, 2, 3]",
            "[info] [a, b, c]",
            "[info] [false, true, true]"
        ]
    );
}

#[test]
fn list_sort_mixed_panic_parity() {
    let msg = parity_panic("fn main():\n    let xs = [1, \"a\"]\n    xs.sort()\n");
    assert!(msg.contains("List.sort 元素不可比较"), "{msg}");
}

#[test]
fn list_sort_by_desc_and_stability_parity() {
    // 降序：cmp = b - a（lambda 写法）；稳定性：恒 0 比较器保持原相对序
    let src = r#"fn main():
    let xs = [1, 3, 2]
    xs.sort_by(fn(a, b) { b - a })
    log.info("{xs}")
    let ys = ["b", "a", "c"]
    ys.sort_by(fn(a, b) { 0 })
    log.info("{ys}")
"#;
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] [3, 2, 1]", "[info] [b, a, c]"]);
}

#[test]
fn list_sort_by_key_stability_parity() {
    // 元组按首列排序、次列保持原序（稳定）：key helper 解构首元素
    let src = r#"fn key(p: (Int, String)) -> Int:
    let (k, _) = p
    return k

fn main():
    let ps = [(1, "x"), (0, "z"), (1, "y")]
    ps.sort_by(fn(a, b) { key(a) - key(b) })
    log.info("{ps}")
"#;
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] [(0, z), (1, x), (1, y)]"]);
}

// ── List.pop / List.remove（C3 批）：就地移除并返回元素，双后端同语义同文案 ──

#[test]
fn list_remove_pop_parity() {
    // pop 尾部；remove(0) 取前端（FIFO）、remove 中部右侧左移；共享引用就地更新
    let src = "\
fn main():
    let xs = [10, 20, 30, 40]
    let last = xs.pop()
    log.info(\"last={last} xs={xs}\")
    let front = xs.remove(0)
    log.info(\"front={front} xs={xs}\")
    let mid = xs.remove(1)
    log.info(\"mid={mid} xs={xs}\")
    let ys = [\"a\"]
    let only = ys.remove(0)
    log.info(\"only={only} ys={ys}\")
";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)), "{out:?}");
    assert_eq!(
        logs,
        vec![
            "[info] last=40 xs=[10, 20, 30]",
            "[info] front=10 xs=[20, 30]",
            "[info] mid=30 xs=[20]",
            "[info] only=a ys=[]",
        ]
    );
}

#[test]
fn list_pop_empty_panic_parity() {
    let msg = parity_panic(
        "fn main():\n    let xs: List[Int] = []\n    let x = xs.pop()\n    log.info(\"{x}\")\n",
    );
    assert!(msg.contains("List.pop 空表不可弹出"), "{msg}");
}

#[test]
fn list_remove_out_of_bounds_panic_parity() {
    // 越界（≥len）与负数下标同一文案（含实际下标与长度）
    let msg = parity_panic(
        "fn main():\n    let xs = [1, 2]\n    let x = xs.remove(5)\n    log.info(\"{x}\")\n",
    );
    assert!(msg.contains("List.remove 下标越界：5（长度 2）"), "{msg}");
    let msg = parity_panic(
        "fn main():\n    let xs = [1, 2]\n    let x = xs.remove(-1)\n    log.info(\"{x}\")\n",
    );
    assert!(msg.contains("List.remove 下标越界：-1（长度 2）"), "{msg}");
}

#[test]
fn list_insert_parity() {
    // 头插、中插、尾插（i == len 合法即追加）、空表插 0；共享引用就地更新
    let src = "\
fn main():
    let xs = [20, 30]
    xs.insert(0, 10)
    log.info(\"head={xs}\")
    xs.insert(2, 25)
    log.info(\"mid={xs}\")
    xs.insert(4, 40)
    log.info(\"tail={xs}\")
    let ys: List[Int] = []
    ys.insert(0, 1)
    log.info(\"empty={ys}\")
    let shared = xs
    xs.insert(0, 5)
    log.info(\"shared={shared}\")
";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)), "{out:?}");
    assert_eq!(
        logs,
        vec![
            "[info] head=[10, 20, 30]",
            "[info] mid=[10, 20, 25, 30]",
            "[info] tail=[10, 20, 25, 30, 40]",
            "[info] empty=[1]",
            "[info] shared=[5, 10, 20, 25, 30, 40]",
        ]
    );
}

#[test]
fn list_insert_out_of_bounds_panic_parity() {
    // 越界（>len）与负数下标同一文案（含实际下标与长度）；idx == len 合法不报错
    let msg = parity_panic(
        "fn main():\n    let xs = [1, 2]\n    xs.insert(3, 9)\n    log.info(\"{xs}\")\n",
    );
    assert!(msg.contains("List.insert 下标越界：3（长度 2）"), "{msg}");
    let msg = parity_panic(
        "fn main():\n    let xs = [1, 2]\n    xs.insert(-1, 9)\n    log.info(\"{xs}\")\n",
    );
    assert!(msg.contains("List.insert 下标越界：-1（长度 2）"), "{msg}");
}

// ── String.codepoints（P0）：按 Unicode 码点拆分 ──

#[test]
fn string_codepoints_parity() {
    // ASCII、中文、emoji（U+1F600 单码点）；插值内不允许嵌套字符串 → 先绑定变量
    let src = r#"fn main():
    let a = "ab"
    let zh = "中"
    let em = "😀"
    log.info("{a.codepoints()}")
    log.info("{zh.codepoints()}")
    log.info("{em.codepoints()}")
"#;
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec!["[info] [97, 98]", "[info] [20013]", "[info] [128512]"]
    );
}

// ── fs.rename（P0）：文件重命名/移动，Err(String) 家族风格 ──

#[test]
fn fs_rename_parity() {
    let dir = std::env::temp_dir().join(format!("dyad-fs-rename-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir_str = dir.to_string_lossy().to_string();
    // rename 成功（旧路径消失、新路径内容不变）、失败（Err 文案前缀）
    let src = format!(
        r#"fn main() -> String:
    fs.write("{dir_str}/old.txt", "v")?
    let r = match fs.rename("{dir_str}/old.txt", "{dir_str}/new.txt"):
        case Ok(_) => "ok"
        case Err(e) => "E:" + e
    let c = match fs.read("{dir_str}/new.txt"):
        case Ok(v) => v
        case Err(e) => e
    let gone = fs.exists("{dir_str}/old.txt")
    let r2 = match fs.rename("{dir_str}/missing.txt", "{dir_str}/x.txt"):
        case Ok(_) => "ok2"
        case Err(e) => "E2:" + e
    return r + "/" + c + "/" + "{{gone}}" + "/" + r2
"#
    );
    let (out, _) = parity(&src);
    let Out::Done(s) = out else {
        panic!("{out:?}");
    };
    // 错误文案含 OS 描述（双后端共享 fs_io → 逐字一致）；仅断言可移植前缀
    assert!(s.starts_with("ok/v/false/E2:fs.rename 失败"), "{s}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fs_rename_type_panic_parity() {
    // checker 静态拦截；parity 无 check 层，运行时 Panic 文案双后端一致
    let msg = parity_panic("fn main():\n    let _ = fs.rename(1, 2)\n");
    assert!(msg.contains("fs.rename 参数应为 String"), "{msg}");
}

// ── String 方法广度（待办 #22）──

#[test]
fn string_breadth_parity() {
    // interp/vm 双后端逐字一致：contains/find（字符语义）/trim/split/replace
    let src = r#"fn main():
    let s = "hello, world"
    let jp = "日本語テキスト find"
    let d = "2026-12-02"
    let c = s.contains("wor")
    let r = d.replace("-", "/")
    log.info("{c}")
    log.info("  pad  ".trim())
    let parts = "a,b,c".split(",")
    log.info("{parts[0]}{parts[1]}{parts[2]}")
    log.info("{parts.len()}")
    log.info("{r}")
    match jp.find("find"):
        case Some(n) => log.info("{n}")
        case None => log.info("none")
    match "no-sep".find(","):
        case Some(_) => log.info("bug")
        case None => log.info("none")
"#;
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec![
            "[info] true",
            "[info] pad",
            "[info] abc",
            "[info] 3",
            "[info] 2026/12/02",
            "[info] 8",
            "[info] none",
        ]
    );
}

// ── 多 impl From 收敛（待办 #20：from_pool 按载荷类型遍历匹配）──

#[test]
fn multiple_impl_from_converges_each() {
    // interp/vm 双后端：E1 → from-E1、E2 → from-E2（单槽覆盖 bug 下两者都走后声明项）
    let src = r#"enum E1:
    Fail(String)
enum E2:
    Net(Int)
enum App:
    Wrapped(String)

impl From[E1] for App:
    fn from(e: E1) -> App:
        return App.Wrapped("from-E1")

impl From[E2] for App:
    fn from(e: E2) -> App:
        return App.Wrapped("from-E2:{e}")

fn src1() -> Result[Int, E1]:
    return Err(E1.Fail("boom"))

fn src2() -> Result[Int, E2]:
    return Err(E2.Net(7))

fn top1() -> Result[String, App]:
    let a = src1()?
    return Ok("done")

fn top2() -> Result[String, App]:
    let b = src2()?
    return Ok("done")

fn main() -> String:
    let r1 = top1()
    let r2 = top2()
    return "{r1}|{r2}"
"#;
    let (out, logs) = parity(src);
    assert!(logs.is_empty(), "{logs:?}");
    match out {
        Out::Done(s) => {
            assert!(s.contains("from-E1"), "{s}");
            assert!(s.contains("from-E2:Net(7)"), "{s}");
        }
        o => panic!("预期 Done，实际 {o:?}"),
    }
}

#[test]
fn list_map_closure_semantics() {
    let src = "\
fn main():
    let xs = [1, 2]
    let ys = xs.map(fn(v) { v + 1 })
    log.info(\"{ys[0]} {ys[1]}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 2 3"]);
}

// ── for / range / zip ──

#[test]
fn for_range_and_list() {
    let src = "\
fn main():
    let mut acc = 0
    for i in 0..3:
        acc += i
    for x in [10, 20]:
        acc += x
    for (a, b) in zip([1, 2], [3, 4]):
        acc += a + b
    log.info(\"{acc}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 43"]);
}

#[test]
fn while_break_parity() {
    // C4 批：while 条件循环 + break 跳最内层，双后端同语义
    let src = "\
fn main():
    let mut n = 0
    while n < 100:
        n = n + 1
    log.info(\"{n}\")
    let mut m = 0
    while true:
        m = m + 1
        if m >= 7:
            break
    log.info(\"{m}\")
    for i in range(1..=3):
        let mut j = 0
        while true:
            j = j + 1
            if j >= i:
                break
        log.info(\"i={i} j={j}\")
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec![
            "[info] 100",
            "[info] 7",
            "[info] i=1 j=1",
            "[info] i=2 j=2",
            "[info] i=3 j=3"
        ]
    );
}

#[test]
fn while_non_bool_cond_panic_parity() {
    // 条件非 Bool：双后端 Panic 文案逐字一致（kind=2 专属文案）
    let msg = parity_panic("fn main():\n    while 1:\n        break\n");
    assert!(msg.contains("while 条件应为 Bool，得到 "), "{msg}");
}

#[test]
fn not_bang_parity() {
    // C5 批：逻辑非双形态 not / !，双后端同语义；优先级高于比较
    let src = "\
fn main():
    let a = true
    log.info(\"{not a}\")
    let xs = [1, 2]
    log.info(\"{not (xs.len() == 0)}\")
    log.info(\"{!false}\")
    log.info(\"{not (not true and false)}\")
    let mut n = 0
    while not (n >= 3):
        n = n + 1
    log.info(\"{n}\")
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec![
            "[info] false",
            "[info] true",
            "[info] true",
            "[info] true",
            "[info] 3"
        ]
    );
}

#[test]
fn not_non_bool_panic_parity() {
    // 非 Bool 操作数：双后端 Panic 文案逐字一致
    let msg = parity_panic("fn main():\n    let x = not 42\n    log.info(\"{x}\")\n");
    assert!(msg.contains("无法取非："), "{msg}");
}

#[test]
fn rem_parity() {
    // C5 批：% 取模，Int 截断取余 / Float f64 rem，双后端同语义同优先级
    let src = "\
fn main():
    log.info(\"{7 % 3}\")
    log.info(\"{-7 % 3}\")
    log.info(\"{7.5 % 2}\")
    log.info(\"{7 % 4 * 2}\")
    log.info(\"{10 % 2 == 0}\")
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec![
            "[info] 1",
            "[info] -1",
            "[info] 1.5",
            "[info] 6",
            "[info] true"
        ]
    );
}

#[test]
fn string_parse_float_parity() {
    // C5 批：String.parse_float 合法/空白容忍/非法 Err，双后端同语义同文案
    let src = "\
fn main():
    let f = \"3.25\".parse_float()?
    log.info(\"{f}\")
    let g = \"  1.5  \".parse_float()?
    log.info(\"{g}\")
    match \"abc\".parse_float():
        case Ok(v) => log.info(\"got\")
        case Err(e) => log.info(\"{e}\")
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec!["[info] 3.25", "[info] 1.5", "[info] invalid float literal"]
    );
}

#[test]
fn tuple_index_field_parity() {
    // C8 批：元组下标字段 .0/.1，双后端同语义；List[(A,B)] 链式访问；
    // 越界文案逐字一致
    let src = "\
fn main():
    let t = (1, \"a\")
    log.info(\"{t.0}\")
    log.info(\"{t.1}\")
    let xs = [(1, \"a\"), (2, \"b\")]
    log.info(\"{xs[1].0}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 1", "[info] a", "[info] 2"]);
}

#[test]
fn tuple_index_oob_panic_parity() {
    let msg = parity_panic(
        "fn main():\n    let t = (1, \"a\")\n    let x = t.5\n    log.info(\"{x}\")\n",
    );
    assert!(msg.contains("下标越界：5（元组长度 2）"), "{msg}");
}

#[test]
fn string_escape_newline_parity() {
    // C7 批：语言级 \n / \t / \r 转义，双后端同语义；len 按字符（3 字符）；
    // \\n（双反斜杠）仍为字面 \n 两字符，旧语义不变。
    // 插值内禁字符串字面量（D0013）——先算局部量再插
    let src = "\
fn main():
    let s = \"a\\nb\"
    let nl = \"\\n\"
    let tab_cr = \"\\tx\\n\"
    let lit = \"\\\\n\"
    log.info(\"{s.len()}\")
    log.info(\"{s.contains(nl)}\")
    log.info(\"{tab_cr.trim()}\")
    log.info(\"{lit.len()}\")
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec!["[info] 3", "[info] true", "[info] x", "[info] 2"]
    );
}

#[test]
fn for_inclusive_range_and_snapshot() {
    let src = "\
fn main():
    let xs = [1]
    for x in xs:
        xs.push(x + 100)
    log.info(\"{xs.len()}\")
    let mut n = 0
    for _ in 1..=3:
        n += 1
    log.info(\"{n}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 2", "[info] 3"]);
}

#[test]
fn open_range_expr_panics() {
    parity_panic("fn main():\n    let r = 0..\n    log.info(\"{r}\")\n");
}

#[test]
fn range_builtin_identity() {
    let src = "\
fn main():
    let r = range(1..4)
    let mut n = 0
    for _ in r:
        n += 1
    log.info(\"{n}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 3"]);
}

// ── log 三路 / env / exit ──

#[test]
fn log_levels_and_exit_passthrough() {
    let src = "\
fn main():
    log.info(\"i\")
    log.warn(\"w\")
    log.error(\"e\")
    exit(0)
";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Exit(0)));
    assert_eq!(logs, vec!["[info] i", "[warn] w", "[error] e"]);
}

// ── or 双语义 / and ──

#[test]
fn and_bool_semantics() {
    let src = "\
fn main():
    log.info(\"{true and 3}\")
    log.info(\"{false and 3}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 3", "[info] false"]);
}

// ── 一元负号 / 嵌套调用 ──

#[test]
fn nested_calls_and_unary() {
    let src = "\
fn double(n: Int) -> Int:
    return n * 2

fn main():
    log.info(\"{double(double(-3))}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] -12"]);
}

// ── 变量遮蔽 / 块作用域槽位复用 ──

#[test]
fn scopes_reuse_and_shadowing() {
    let src = "\
fn main():
    let a = 1
    if true:
        let b = 2
        log.info(\"{a + b}\")
    if true:
        let b = 3
        log.info(\"{a + b}\")
    log.info(\"{a}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 3", "[info] 4", "[info] 1"]);
}

// ── 方法命名实参（按签名绑定） ──

#[test]
fn method_named_args_bind_by_signature() {
    // 命名实参乱序：按 impl 签名绑定（修复前按位置传 → dx=3, dy=1 → 31）
    let src = "\
struct P:
    x: Int

impl P:
    fn delta(self, dx: Int, dy: Int) -> Int:
        return dx * 10 + dy

fn main():
    let p = P(x: 0)
    log.info(\"{p.delta(dy: 3, dx: 1)}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 13"]);
}

#[test]
fn method_mixed_positional_and_named_args() {
    let src = "\
struct P:
    x: Int

impl P:
    fn delta(self, dx: Int, dy: Int) -> Int:
        return dx * 10 + dy

fn main():
    let p = P(x: 0)
    log.info(\"{p.delta(1, dy: 2)}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 12"]);
}

#[test]
fn method_named_args_missing_param_panics() {
    parity_panic(
        "struct P:\n    x: Int\n\nimpl P:\n    fn delta(self, dx: Int, dy: Int) -> Int:\n        return dx * 10 + dy\n\nfn main():\n    let p = P(x: 0)\n    log.info(\"{p.delta(dx: 1)}\")\n",
    );
}

#[test]
fn builtin_method_named_args_bind_by_contract() {
    // 内建方法命名实参按 std.dyi 契约形参名对位（push(v)，2026-11-25 落地，双后端一致）
    let (out, logs) =
        parity("fn main():\n    let xs = [1]\n    xs.push(v: 2)\n    log.info(\"{xs.len()}\")\n");
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] 2"]);
}

#[test]
fn builtin_method_named_args_unknown_name_panics() {
    // 契约形参为 v，未知名 w 拒绝（不静默丢名）
    parity_panic("fn main():\n    let xs = [1]\n    xs.push(w: 2)\n");
}

#[test]
fn defer_exit_swallowed() {
    // defer 内控制流忽略：exit 不生效，函数正常返回（两后端语义一致）
    let src = "\
fn f():
    defer exit(2)
    defer log.info(\"cleanup\")
    log.info(\"body\")
    return

fn main():
    f()
    log.info(\"after\")
";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] body", "[info] cleanup", "[info] after"]);
}

// ── 开区间 range（运行时拒绝，仅 must 约束支持） ──

#[test]
fn open_range_expr_rejected() {
    parity_panic("fn main():\n    let r = 0..\n");
}

// ── 递归（pass1 占位 code object 回归：自递归调用曾误判「实参个数超出参数表」） ──

#[test]
fn direct_recursion_fib() {
    let src = "\
fn fib(n: Int) -> Int:
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)

fn main() -> Int:
    return fib(15)
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "610"));
}

#[test]
fn recursion_with_musts_and_named_args() {
    // 递归 + 参数级 must（占位对象携带 musts，但运行时用填充后对象校验）
    let src = "\
fn down(n: Int must range(0..=10)) -> Int:
    if n == 0:
        return 0
    return down(n: n - 1)

fn main() -> Int:
    return down(8)
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "0"));
    // must 违约在递归深处同样触发
    parity_panic(
        "fn down(n: Int must range(0..=10)) -> Int:\n    if n == 0:\n        return 0\n    return down(n: n - 1)\n\nfn main() -> Int:\n    return down(-3)\n",
    );
}

// ── time 内建（基础内建广度 P0）：时钟值不可 parity 等值——测类型与单调性 ──

#[test]
fn time_builtins_monotonic_parity() {
    // unix_ms 单调不减；mono_ms 差值 ≥ 0 且忙等后严格增大（两后端各自读时钟）
    let src = "\
fn main():
    let a = time.unix_ms()
    let b = time.unix_ms()
    assert(b >= a)
    let m1 = time.mono_ms()
    let mut i = 0
    for _ in 0..2000000:
        i += 1
    let m2 = time.mono_ms()
    assert(m2 > m1)
    assert(i == 2000000)
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(_)));
}

// ── time 微秒版 + String.byte_len + fs.size + Channel.try_send（T-DM1-12 衍生批）──

#[test]
fn time_us_builtins_monotonic_parity() {
    let src = "\
fn main():
    let a = time.unix_us()
    let b = time.unix_us()
    assert(b >= a)
    assert(a > 0)
    let m1 = time.mono_us()
    let mut i = 0
    for _ in 0..200000:
        i += 1
    let m2 = time.mono_us()
    assert(m2 > m1)
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(_)));
}

#[test]
fn string_byte_len_parity() {
    let src = "\
fn main():
    assert_eq(\"中文\".len(), 2)
    assert_eq(\"中文\".byte_len(), 6)
    assert_eq(\"abc\".byte_len(), 3)
    assert_eq(\"\".byte_len(), 0)
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(_)));
}

#[test]
fn fs_size_parity() {
    let src = "\
fn main() -> Result[Unit, String]:
    let p = \"/tmp/dyad_parity_fs_size_9f3c.txt\"
    fs.write(p, \"hello\")?
    let n = fs.size(p)?
    assert_eq(n, 5)
    fs.write(p, \"中\")?
    assert_eq(fs.size(p)?, 3)
    fs.remove(p)?
    return Ok(())
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(_)));
}

#[test]
fn channel_try_send_parity() {
    let src = "\
fn main():
    let q: Channel[Int] = Channel(1)
    assert(q.try_send(1))
    assert(!q.try_send(2))
    match q.recv():
        case Ok(v):
            assert_eq(v, 1)
        case Err(_):
            assert(false)
    assert(q.try_send(3))
    match q.recv():
        case Ok(v):
            assert_eq(v, 3)
        case Err(_):
            assert(false)
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(_)));
}

#[test]
fn channel_try_send_closed_panics_parity() {
    let src = "\
fn main():
    let q: Channel[Int] = Channel(1)
    q.close()
    let _ok = q.try_send(1)
";
    let msg = parity_panic(src);
    assert!(msg.contains("已关闭"), "{msg}");
}

// ── math 内建（P0）：Float 数值必须 parity 锁定（Float bug 前车之鉴）──

#[test]
fn math_float_builtins_parity() {
    // 九函数逐个断言（结果精确可比的值；exp/ln/sqrt/pow 均为 IEEE 精确点）
    let src = "\
fn main():
    assert_eq(math.exp(0.0), 1.0)
    assert_eq(math.ln(1.0), 0.0)
    assert_eq(math.sqrt(4.0), 2.0)
    assert_eq(math.pow(2.0, 10.0), 1024.0)
    assert_eq(math.abs(-3.5), 3.5)
    assert_eq(math.min(1.5, 2.5), 1.5)
    assert_eq(math.max(1.5, 2.5), 2.5)
    assert_eq(math.floor(2.7), 2.0)
    assert_eq(math.ceil(2.1), 3.0)
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(_)));
}

#[test]
fn math_ln_domain_panic_parity() {
    // x≤0 → Panic，文案两后端逐字一致
    let msg = parity_panic("fn main():\n    log.info(\"{math.ln(0.0)}\")\n");
    assert!(msg.contains("math.ln 定义域为 x > 0"), "{msg}");
}

#[test]
fn math_sqrt_domain_panic_parity() {
    let msg = parity_panic("fn main():\n    log.info(\"{math.sqrt(-1.0)}\")\n");
    assert!(msg.contains("math.sqrt 定义域为 x >= 0"), "{msg}");
}

#[test]
fn math_type_panic_parity() {
    // checker 会拦 Int 实参；parity 无 check 层，运行时类型 Panic 文案双后端一致
    let msg = parity_panic("fn main():\n    log.info(\"{math.abs(1)}\")\n");
    assert!(msg.contains("math.abs 参数应为 Float"), "{msg}");
}

// ── fs 内建（docs/标准库_v1.md §3：双后端共享 dyad_interp::fs_io） ──

#[test]
fn fs_roundtrip_parity() {
    let dir = std::env::temp_dir().join(format!("dyad-fs-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir_str = dir.to_string_lossy().to_string();
    let src = format!(
        "fn main() -> Result[String, String]:\n    fs.mkdir(\"{dir_str}/sub\")?\n    fs.mkdir(\"{dir_str}/sub\")?\n    fs.write(\"{dir_str}/sub/b.txt\", \"beta\")?\n    fs.write(\"{dir_str}/sub/a.txt\", \"alpha\")?\n    let names = fs.list(\"{dir_str}/sub\")?\n    let acc = \"\"\n    for n in names:\n        acc += n + \",\"\n    fs.append(\"{dir_str}/sub/a.txt\", \"!\")?\n    let content = fs.read(\"{dir_str}/sub/a.txt\")?\n    fs.remove(\"{dir_str}/sub/b.txt\")?\n    fs.remove_all(\"{dir_str}/sub\")?\n    return Ok(acc + \"|\" + content)\n"
    );
    let (out, _) = parity(&src);
    assert!(matches!(out, Out::Done(s) if s == "Ok(a.txt,b.txt,|alpha!)"));
    assert!(!dir.join("sub").exists(), "fs.remove_all 未删目录");
}

#[test]
fn fs_error_parity() {
    // Err 值含 os error 原文：双后端消息逐字一致
    let src = "fn main() -> String:\n    let r = match fs.read(\"/tmp/dyad-fs-parity-missing/nope\"):\n        case Ok(v) => v\n        case Err(e) => \"E:\" + e\n    return r\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s.starts_with("E:fs.read 失败")));
}

#[test]
fn fs_exists_parity() {
    // 谓词语义（docs/标准库_v1.md §1.2）：双后端返回一致
    let dir = std::env::temp_dir().join(format!("dyad-fs-ex-parity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("flag"), "v").unwrap();
    let dir_str = dir.to_string_lossy().to_string();
    let src = format!(
        "fn main() -> String:\n    let a = fs.exists(\"{dir_str}/flag\")\n    let b = fs.exists(\"{dir_str}/nope\")\n    return \"{{a}}/{{b}}\"\n"
    );
    let (out, _) = parity(&src);
    assert!(matches!(out, Out::Done(s) if s == "true/false"));
}

// ── json 内建（docs/标准库_v1.md §2：双后端共享 dyad_interp::json_*） ──

#[test]
fn json_roundtrip_parity() {
    // parse → stringify 幂等（键序 BTreeMap 排序）；同时覆盖字符串转义（源码内嵌 JSON，字面 {{ }}）
    let src = r#"fn main() -> Result[String, String]:
    let m = json.parse("{{\"name\": \"Ada\", \"nums\": [1, 2.5, null], \"flag\": false}}")?
    let t1 = json.stringify(m)
    let m2 = json.parse(t1)?
    return Ok(json.stringify(m2))
"#;
    let (out, _) = parity(src);
    assert!(
        matches!(out, Out::Done(s) if s == "Ok({\"flag\":false,\"name\":\"Ada\",\"nums\":[1,2.5,null]})")
    );
}

#[test]
fn json_error_parity() {
    // parse Err 消息（含偏移）双后端逐字一致
    // （转义 v0.2：源码 {{ → {，构造非法 JSON "{bad"）
    let src = "fn main() -> String:\n    let r = match json.parse(\"{{bad\"):\n        case Ok(_) => \"ok\"\n        case Err(e) => e\n    return r\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s.starts_with("json.parse 失败")));
}

// ── or / orelse 拆分（决策 #4） ─────────────────────────────

#[test]
fn or_bool_parity() {
    let (out, _) = parity("fn main() -> Bool:\n    return (1 > 2) or (3 > 2)\n");
    assert!(matches!(out, Out::Done(s) if s == "true"));
}

#[test]
fn orelse_parity() {
    let src =
        "fn main() -> Int:\n    let a = Some(5) orelse 0\n    let b = None orelse 0\n    return a + b\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "5"));
}

#[test]
fn or_option_panic_parity() {
    let msg = parity_panic("fn main() -> Int:\n    return Some(1) or 2\n");
    assert!(msg.contains("or 左侧应为 Bool"), "{msg}");
}

#[test]
fn orelse_bool_panic_parity() {
    let msg = parity_panic("fn main() -> Bool:\n    return true orelse false\n");
    assert!(msg.contains("orelse 左侧应为 Option"), "{msg}");
}

// ── 测试脚手架：assert / assert_eq（主张 #4 收尾，文案四端一致） ──

#[test]
fn assert_pass_parity() {
    let src = "fn main():\n    assert(1 + 1 == 2)\n    assert_eq(1 + 1, 2)\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "()"));
}

#[test]
fn assert_fail_panic_parity() {
    let msg = parity_panic("fn main():\n    assert(1 == 2)\n");
    assert!(msg.contains("断言失败"), "{msg}");
}

#[test]
fn assert_eq_fail_panic_parity() {
    let msg = parity_panic("fn main():\n    assert_eq(1 + 1, 3)\n");
    assert!(msg.contains("断言失败：2 != 3"), "{msg}");
}

#[test]
fn assert_eq_string_parity() {
    let src = "fn main():\n    assert_eq(\"ab\" + \"c\", \"abc\")\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "()"));
}

// ── Float 算术回归（v0.1 曾把 Float 的 Mul/Div 粘贴成 a - b，两后端同源共错：
//    2.0*3.0 → -1、7.0/2.0 → 5；由任务集扩充实测发现，assert_eq 拦截） ──

#[test]
fn float_mul_div_regression_parity() {
    let src = "fn main():\n    assert_eq(2.0 * 3.0, 6.0)\n    assert_eq(7.0 / 2.0, 3.5)\n    assert_eq(2.5 * 4.0, 10.0)\n    assert_eq(0.5 * 2.0, 1.0)\n    assert_eq(3.0 * 4.0, 12.0)\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "()"));
}

#[test]
fn float_add_sub_regression_parity() {
    let src = "fn main():\n    assert_eq(1.5 + 2.25, 3.75)\n    assert_eq(10.0 - 4.0, 6.0)\n    assert_eq(0.0 + 12.0, 12.0)\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "()"));
}

#[test]
fn float_int_promotion_parity() {
    let src = "fn main():\n    assert_eq(1 + 0.5, 1.5)\n    assert_eq(2 * 0.5, 1.0)\n    assert_eq(3 / 2, 1)\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "()"));
}

#[test]
fn float_compare_parity() {
    let src = "fn main():\n    assert(1.5 < 2.5)\n    assert(3.0 >= 3.0)\n    assert(0.5 == 0.5)\n    assert(1.0 != 2.0)\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "()"));
}

#[test]
fn float_mul_in_call_parity() {
    // 乘法经函数调用与列表遍历路径（非仅字面量折叠）
    let src = "struct Rect:\n    w: Float\n    h: Float\n\nfn area(r: Rect) -> Float:\n    return r.w * r.h\n\nfn main():\n    let mut total = 0.0\n    for r in [Rect(w: 3.0, h: 4.0), Rect(w: 2.0, h: 5.0)]:\n        total += area(r)\n    assert_eq(total, 22.0)\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "()"));
}

// ── C9 批：复合类型相等（== / != / assert_eq 复用同一 value_eq，双后端同语义）──

#[test]
fn composite_eq_operator_parity() {
    // List 顺序敏感 / Tuple 逐元素 / Struct 同名同字段（字段序无关）/ 嵌套递归
    // 插值内禁字符串字面量（D0013），复合值先绑局部量再插
    let src = "\
struct Point:
    x: Int
    tags: List[String]

fn main():
    log.info(\"{[1, 2] == [1, 2]}\")
    log.info(\"{[1, 2] == [2, 1]}\")
    log.info(\"{[1, 2] != [1, 2]}\")
    let ta = (1, \"a\")
    let tb = (1, \"b\")
    log.info(\"{ta == ta}\")
    log.info(\"{ta == tb}\")
    let p1 = Point(x: 1, tags: [\"t\"])
    let p2 = Point(tags: [\"t\"], x: 1)
    let p3 = Point(x: 1, tags: [])
    log.info(\"{p1 == p2}\")
    log.info(\"{p1 == p3}\")
    let nested = [[1], [2]]
    let nested2 = [[1], [2]]
    log.info(\"{nested == nested2}\")
";
    let (_, logs) = parity(src);
    assert_eq!(
        logs,
        vec![
            "[info] true",
            "[info] false",
            "[info] false",
            "[info] true",
            "[info] false",
            "[info] true",
            "[info] false",
            "[info] true",
        ]
    );
}

#[test]
fn composite_assert_eq_pass_parity() {
    let src = "fn main():\n    assert_eq([1, 2], [1, 2])\n    assert_eq(Some(1), Some(1))\n    assert_eq((1, 2), (1, 2))\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(s) if s == "()"));
}

#[test]
fn composite_assert_eq_panic_parity() {
    let msg = parity_panic("fn main():\n    assert_eq([1, 2], [1, 3])\n");
    assert!(
        msg.contains("断言失败") && msg.contains("[1, 2]") && msg.contains("[1, 3]"),
        "{msg}"
    );
}

#[test]
fn composite_eq_operator_panic_free_struct_field_parity() {
    // `!=` 不等路径 + struct 字段异值
    let src = "struct P:\n    x: Int\n\nfn main():\n    let a = P(x: 1)\n    let b = P(x: 2)\n    log.info(\"{a != b}\")\n";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] true"]);
}

// ── C10 批：fn 类型字段直调（T-DM1-05；四后端同语义同文案）──

#[test]
fn fn_field_direct_call_parity() {
    // 闭包字段（含捕获）直调
    let src = "\
struct Counter:
    counter: fn(String) -> Int

fn main():
    let base = 10
    let c = Counter(counter: fn(s: String) { base + s.len() })
    let n = c.counter(\"abc\")
    log.info(\"{n}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 13"]);
}

#[test]
fn fn_field_fnref_direct_call_parity() {
    // 顶层函数引用字段直调（FnRef 路径）
    let src = "\
fn double_len(s: String) -> Int:
    return s.len() * 2

struct Counter:
    counter: fn(String) -> Int

fn main():
    let c = Counter(counter: double_len)
    let n = c.counter(\"abcd\")
    log.info(\"{n}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 8"]);
}

#[test]
fn fn_field_panic_texts_parity() {
    // 非 fn 字段保持原「无方法」文案；Closure 命名实参拒绝（interp 同文案）
    let msg = parity_panic("struct P:\n    x: Int\n\nfn main():\n    let p = P(x: 1)\n    p.x()\n");
    assert!(msg.contains("无方法 x"), "{msg}");

    let msg2 = parity_panic(
        "struct Counter:\n    counter: fn(String) -> Int\n\nfn main():\n    let c = Counter(counter: fn(s: String) { s.len() })\n    c.counter(s: \"a\")\n",
    );
    assert!(msg2.contains("闭包调用不支持命名实参"), "{msg2}");
}

#[test]
fn unit_literal_parity() {
    // C14：`()` = Unit 字面量，Result[Unit, E] 写路径四端同语义
    let src = "\
fn g() -> Result[Unit, String]:
    return Ok(())

fn main():
    let r = g()
    let n = match r:
        case Ok(v):
            1
        case Err(e):
            0
    let u = ()
    log.info(\"{u}\")
    log.info(\"{n}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] ()", "[info] 1"]);
}

// ── 2026-12-10 无争议小项：Float.to_int / List.fold+sum / Channel[T](n) ──

#[test]
fn float_to_int_truncates_parity() {
    let src = "\
fn main():
    assert_eq(2.9.to_int(), 2)
    assert_eq(2.1.to_int(), 2)
    let neg = -2.9
    assert_eq(neg.to_int(), -2)
    assert_eq(0.0.to_int(), 0)
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(_)));
}

#[test]
fn list_fold_and_sum_parity() {
    let src = "\
fn main():
    let xs = [1, 2, 3, 4]
    assert_eq(xs.fold(0, fn(acc, x) { acc + x }), 10)
    assert_eq(xs.fold(1, fn(acc, x) { acc * x }), 24)
    assert_eq(xs.sum(), 10)
    let fs = [1.5, 2.5]
    assert_eq(fs.sum(), 4.0)
    assert_eq([].fold(0, fn(a, x) { a + x }), 0)
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(_)));
}

// ── RFC-0007：enum 命名字段载荷（interp / vm 逐字一致）──

#[test]
fn enum_named_fields_display_and_match_parity() {
    let src = "\
enum Capacity:
    Exceeded(limit: Int, got: Int)
    Fine

fn describe(e: Capacity) -> String:
    return match e:
        case Exceeded(limit: l, got: g) => \"limit={l} got={g}\"
        case Fine => \"fine\"

fn main():
    let e = Capacity.Exceeded(got: 12, limit: 10)
    log.info(\"{e}\")
    log.info(describe(e))
    let f = Capacity.Fine
    log.info(describe(f))
";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(
        logs,
        vec![
            "[info] Exceeded(limit: 10, got: 12)",
            "[info] limit=10 got=12",
            "[info] fine",
        ]
    );
}

#[test]
fn enum_named_nested_pattern_parity() {
    let src = "\
enum Inner:
    A(x: Int)
    B

enum Outer:
    V(inner: Inner)

fn main():
    for o in [Outer.V(inner: Inner.A(x: 7)), Outer.V(inner: Inner.B)]:
        match o:
            case V(inner: A(x: n)) => log.info(\"A {n}\")
            case V(inner: B) => log.info(\"B\")
";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] A 7", "[info] B"]);
}

#[test]
fn channel_explicit_type_args_parity() {
    let src = "\
fn main():
    let q = Channel[Int](1)
    q.send(7)
    match q.recv():
        case Ok(v):
            assert_eq(v, 7)
        case Err(_):
            assert(false)
";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Done(_)));
}

#[test]
fn generic_and_unit_struct_parity() {
    // RFC-0008：泛型 struct（类型实参运行时擦除）+ 空 struct，四端行为一致
    let src = "\
struct Box[T]:
    value: T

struct Marker

impl Box[T]:
    fn get(self) -> T:
        return self.value

fn main():
    let a = Box[Int](value: 1)
    let b = Box(value: \"hi\")
    let m = Marker()
    log.info(\"{a} {b} {a.get()} {b.get()} {m}\")
";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(
        logs,
        vec!["[info] Box(value: 1) Box(value: hi) 1 hi Marker()"]
    );
}

#[test]
fn map_literal_and_key_assignment_parity() {
    // RFC-0009：Map 字面量 + 键赋值 + 空表（上下文推断），interp/vm 一致
    let src = "\
fn main() -> Int:
    let mut m = {\"a\": 1, \"a\": 2, \"b\": 3}
    m[\"a\"] = 10
    m[\"c\"] = 5
    let n = {\"x\": {\"y\": 7}}
    let e: Map[String, Int] = {}
    let a = m[\"a\"]
    let c = m[\"c\"]
    let y = n[\"x\"][\"y\"]
    log.info(\"{a}-{c}-{y}\")
    return a + c + y
";
    let (out, logs) = parity(src);
    // 重复键后写覆盖：{\"a\": 1, \"a\": 2} 最终为 2，再被 m[\"a\"] = 10 覆盖
    assert!(matches!(&out, Out::Done(s) if s == "22"), "{out:?}");
    assert_eq!(logs, vec!["[info] 10-5-7"]);
}

// ── 2026-12-19 DM3/DM4 语言缺口第一批：json.stringify 增强 / deep_clone / time.sleep / math.dot·cosine / fs.walk ──

#[test]
fn json_stringify_struct_enum_float_parity() {
    // 整值 Float 保留小数点；struct → 对象（字段升序）；enum → 带标签对象
    let src = r#"struct P:
    x: Int
    y: Float

enum E:
    A
    B(v: Int)

fn main() -> String:
    let p = P(x: 1, y: 1.0)
    let e = E.B(v: 3)
    return json.stringify([p, 2.0, e])
"#;
    let (out, _) = parity(src);
    assert!(
        matches!(&out, Out::Done(s) if s == "[{\"x\":1,\"y\":1.0},2.0,{\"$enum\":\"E\",\"$variant\":\"B\",\"payload\":[3]}]"),
        "{out:?}"
    );
}

#[test]
fn deep_clone_parity() {
    let src = r#"struct P:
    xs: List[Int]

fn main() -> String:
    let mut xs = [1, 2]
    let m = {"a": xs}
    let p = P(xs: xs)
    let cm = deep_clone(m)
    let cp = deep_clone(p)
    xs.push(3)
    assert_eq(cm, {"a": [1, 2]})
    assert_eq(m["a"], [1, 2, 3])
    p.xs.push(4)
    assert_eq(cp, P(xs: [1, 2]))
    assert_eq(p.xs, [1, 2, 3, 4])
    return "cloned"
"#;
    let (out, _) = parity(src);
    assert!(matches!(&out, Out::Done(s) if s == "cloned"), "{out:?}");
}

#[test]
fn time_sleep_parity() {
    let src = r#"fn main() -> String:
    let t0 = time.mono_us()
    time.sleep(2ms)
    let t1 = time.mono_us()
    if t1 - t0 < 1000:
        return "too-fast"
    return "slept"
"#;
    let (out, _) = parity(src);
    assert!(matches!(&out, Out::Done(s) if s == "slept"), "{out:?}");

    let msg = parity_panic("fn main():\n    time.sleep(5)\n");
    assert!(msg.contains("time.sleep 参数应为 Duration"), "{msg}");
}

#[test]
fn math_dot_cosine_parity() {
    let src = r#"fn main() -> String:
    let a = [1.0, 2.0, 3.0]
    let b = [4.0, 5.0, 6.0]
    assert(math.abs(math.dot(a, b) - 32.0) < 0.000000001)
    assert(math.abs(math.cosine(a, b) - 0.9746318461970762) < 0.000000001)
    assert(math.abs(math.cosine([0.0, 0.0, 0.0], b)) < 0.000000001)
    return "vec"
"#;
    let (out, _) = parity(src);
    assert!(matches!(&out, Out::Done(s) if s == "vec"), "{out:?}");

    let msg = parity_panic("fn main():\n    math.dot([1.0], [1.0, 2.0])\n");
    assert!(msg.contains("维度不一致"), "{msg}");
}

#[test]
fn bitwise_and_wrapping_parity() {
    // RFC-0013：& | ^ << >> 64 位二补数 + Int 算术环绕
    let src = r#"fn main() -> String:
    assert_eq(6 & 3, 2)
    assert_eq(6 | 3, 7)
    assert_eq(6 ^ 3, 5)
    assert_eq(1 << 10, 1024)
    assert_eq(-8 >> 1, -4)
    # 优先级：| < ^ < & < << < + < *
    assert_eq(1 | 2 ^ 3 & 7, 1)
    assert_eq(1 << 2 + 1, 8)
    assert_eq(1 + 2 * 3, 7)
    # 环绕语义（RFC-0013 定案）
    let max = 9223372036854775807
    let min = max + 1
    assert_eq(min, -max - 1)
    assert_eq(min - 1, max)
    assert_eq(max * 2, -2)
    return "bits"
"#;
    let (out, _) = parity(src);
    assert!(matches!(&out, Out::Done(s) if s == "bits"), "{out:?}");

    let msg = parity_panic("fn main():\n    let x = 1 << 64\n");
    assert!(msg.contains("移位位数越界"), "{msg}");
}

#[test]
fn map_non_string_key_parity() {
    // RFC-0015：非字符串键（Int/Bool/Float）+ 空 Map 注解推断 + 计算键
    let src = r#"fn main() -> String:
    let mut m: Map[Int, String] = {}
    assert_eq(m.size(), 0)
    assert_eq(m.insert(2, "b"), true)
    assert_eq(m.insert(1, "a"), true)
    assert_eq(m.insert(2, "c"), false)
    assert_eq(m[1], "a")
    assert_eq(m[2], "c")
    let g3 = match m.get(3):
        case None() => true
        case Some(_) => false
    assert(g3)
    let g1 = match m.get(1):
        case Some(v) => v == "a"
        case None() => false
    assert(g1)
    assert_eq(m.keys(), [1, 2])
    assert_eq(m.items(), [(1, "a"), (2, "c")])
    m[3] = "d"
    assert_eq(m[3], "d")
    assert_eq(m.remove(2), true)
    assert_eq(m.remove(2), false)
    let b: Map[Bool, Int] = {true: 1, false: 0}
    assert_eq(b[true], 1)
    assert_eq(b.keys(), [false, true])
    let f: Map[Float, Int] = {1.5: 1}
    assert_eq(f[1.5], 1)
    let s = {1 + 1: "two"}
    assert_eq(s[2], "two")
    return "map"
"#;
    let (out, _) = parity(src);
    assert!(matches!(&out, Out::Done(s) if s == "map"), "{out:?}");

    let msg = parity_panic("fn main():\n    let m: Map[Int, String] = {}\n    let x = m[9]\n");
    assert!(msg.contains("Map 无键 9"), "{msg}");
}

#[test]
fn struct_compact_shape_parity() {
    // RFC-0016：共享形状驻留 + 紧凑字段数组下的显示/赋值/克隆/JSON 行为
    let src = r#"struct P:
    name: String
    age: Int

fn main() -> String:
    let a = P(age: 1, name: "x")
    let b = P(name: "y", age: 2)
    assert_eq(a, P(name: "x", age: 1))
    assert(a != b)
    assert_eq("{a}", "P(age: 1, name: x)")
    a.age = 3
    assert_eq(a.age, 3)
    let c = deep_clone(a)
    c.age = 9
    assert_eq(a.age, 3)
    assert_eq(c.age, 9)
    assert_eq(json.stringify(a), "{{\"age\":3,\"name\":\"x\"}}")
    return "ok"
"#;
    let (out, _) = parity(src);
    assert!(matches!(&out, Out::Done(s) if s == "ok"), "{out:?}");
}

#[test]
fn f32_typed_array_axpy_parity() {
    let src = r#"fn main() -> String:
    let mut a = Float32Array([1.0, 2.0, 3.0])
    assert_eq(a.len(), 3)
    assert_eq(a.get(1), 2.0)
    a.set(1, 4.0)
    a.push(5.0)
    let b = Float32Array([10.0, 20.0, 30.0, 40.0])
    a.axpy(b, 0.5)
    assert_eq(a.to_list(), [6.0, 14.0, 18.0, 25.0])
    assert(math.abs(math.dot_f32(a, b) - 1880.0) < 0.001)
    let c = Float32Array([0.0, 0.0, 0.0, 0.0])
    assert_eq(math.cosine_f32(a, c), 0.0)
    assert(math.abs(math.cosine_f32(a, a) - 1.0) < 0.000001)
    assert_eq(math.axpy([1.0, 2.0], [10.0, 20.0], 2.0), [12.0, 24.0])
    assert(math.abs(math.f32(0.1) - 0.10000000149011612) < 0.0000000001)
    return "f32"
"#;
    let (out, _) = parity(src);
    assert!(matches!(&out, Out::Done(s) if s == "f32"), "{out:?}");

    let msg = parity_panic("fn main():\n    let a = Float32Array([1.0])\n    a.get(3)\n");
    assert!(msg.contains("Float32Array 下标越界"), "{msg}");
}

#[test]
fn fs_walk_parity() {
    let dir = std::env::temp_dir().join(format!("dyad-fs-walk-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    std::fs::write(dir.join("sub/b.txt"), "b").unwrap();
    let dir_s = dir.to_string_lossy().to_string();
    let src = format!(
        "fn main() -> String:\n    match fs.walk(\"{dir_s}\"):\n        case Ok(xs):\n            let mut out = \"\"\n            for x in xs:\n                out = out + x + \";\"\n            return out\n        case Err(e):\n            return \"ERR:\" + e\n"
    );
    let (out, _) = parity(&src);
    let expected = format!("{dir_s}/a.txt;{dir_s}/sub/b.txt;");
    assert!(matches!(&out, Out::Done(s) if *s == expected), "{out:?}");
    let _ = std::fs::remove_dir_all(&dir);

    let miss = format!("fn main() -> String:\n    match fs.walk(\"{dir_s}/nope\"):\n        case Ok(_) => return \"ok\"\n        case Err(e) => return e\n");
    let (out, _) = parity(&miss);
    assert!(
        matches!(&out, Out::Done(s) if s.starts_with("fs.walk 失败")),
        "{out:?}"
    );
}

#[test]
fn catch_panic_parity() {
    // 2026-12-19（DM3/DM4 缺口 P1）：must 违规 / 断言失败可捕获为 Err，进程不退出
    let src = r#"struct Item:
    n: Int must range(1..=10)

fn main() -> String:
    let ok = catch_panic(fn() { Item(n: 5).n })
    let bad = catch_panic(fn() { Item(n: 99).n })
    let a = catch_panic(fn() { assert(false) })
    let okv = match ok:
        case Ok(v) => v
        case Err(_) => 0
    assert_eq(okv, 5)
    let must_msg = match bad:
        case Ok(_) => "bad-ok"
        case Err(msg) => msg
    if not must_msg.contains("must 校验失败"):
        return "wrong-must:" + must_msg
    let assert_msg = match a:
        case Ok(_) => "bad-assert"
        case Err(msg) => msg
    if assert_msg != "断言失败":
        return "wrong-assert:" + assert_msg
    return "isolated"
"#;
    let (out, _) = parity(src);
    assert!(matches!(&out, Out::Done(s) if s == "isolated"), "{out:?}");
}

#[test]
fn json_value_parity() {
    // 2026-12-19（DM3/DM4 缺口 P1）：JsonValue 统一值模型（解析/模式匹配/访问器/构造/序列化）
    let src = r#"fn type_name(v: JsonValue) -> String:
    return match v:
        case JsonValue.Null => "null"
        case JsonValue.Bool(_) => "bool"
        case JsonValue.Int(_) => "int"
        case JsonValue.Float(_) => "float"
        case JsonValue.Str(_) => "string"
        case JsonValue.Array(_) => "array"
        case JsonValue.Object(_) => "object"

fn get_str(v: JsonValue, k: String) -> String:
    match json.get(v, k):
        case Some(x):
            return match json.as_str(x):
                case Some(s) => s
                case None() => "<not-str>"
        case None():
            return "<missing>"

fn get_int(v: JsonValue, k: String) -> Int:
    match json.get(v, k):
        case Some(x):
            return match json.as_int(x):
                case Some(n) => n
                case None() => -1
        case None():
            return -2

fn get_float(v: JsonValue, k: String) -> Float:
    match json.get(v, k):
        case Some(x):
            return match json.as_float(x):
                case Some(f) => f
                case None() => -1.0
        case None():
            return -2.0

fn get_bool(v: JsonValue, k: String) -> Bool:
    match json.get(v, k):
        case Some(x):
            return match json.as_bool(x):
                case Some(b) => b
                case None() => false
        case None():
            return false

fn main() -> String:
    let jv = match json.parse_value("{{\"name\":\"Ada\",\"age\":36,\"score\":0.5,\"ok\":true,\"tags\":[\"a\",1],\"nil\":null}}"):
        case Ok(v) => v
        case Err(e) => return "parse:" + e
    assert_eq(type_name(jv), "object")
    assert_eq(json.kind(jv), "object")
    assert_eq(get_str(jv, "name"), "Ada")
    assert_eq(get_int(jv, "age"), 36)
    assert_eq(get_float(jv, "score"), 0.5)
    assert_eq(get_float(jv, "age"), 36.0)
    assert_eq(get_bool(jv, "ok"), true)
    assert(json.has(jv, "nil"))
    let nilv = match json.get(jv, "nil"):
        case Some(x) => x
        case None() => JsonValue.Null
    assert(json.is_null(nilv))
    assert_eq(type_name(nilv), "null")
    assert_eq(json.size(jv), 6)
    assert_eq(json.keys(jv), ["age", "name", "nil", "ok", "score", "tags"])
    let tags = match json.get(jv, "tags"):
        case Some(x) => x
        case None() => JsonValue.Null
    assert_eq(json.kind(tags), "array")
    let arr = match json.as_array(tags):
        case Some(a) => a
        case None() => []
    assert_eq(arr.len(), 2)
    assert_eq(type_name(arr[0]), "string")
    assert_eq(type_name(arr[1]), "int")
    let first = match json.at(tags, 0):
        case Some(x) => x
        case None() => JsonValue.Null
    assert_eq(json.kind(first), "string")
    let back = json.stringify(jv)
    assert_eq(back, "{{\"age\":36,\"name\":\"Ada\",\"nil\":null,\"ok\":true,\"score\":0.5,\"tags\":[\"a\",1]}}")
    let manual = JsonValue.Object({"x": JsonValue.Int(1), "y": JsonValue.Array([JsonValue.Str("z"), JsonValue.Null])})
    assert_eq(json.stringify(manual), "{{\"x\":1,\"y\":[\"z\",null]}}")
    let bad = match json.parse_value("[1,"):
        case Ok(_) => "ok?"
        case Err(_) => "err"
    assert_eq(bad, "err")
    return "jv-ok"
"#;
    let (out, _) = parity(src);
    assert!(matches!(&out, Out::Done(s) if s == "jv-ok"), "{out:?}");
}

#[test]
fn mut_param_container_write_parity() {
    // 2026-12-19（D0121）：mut 参数允许键/下标写入，引用语义反映到调用方
    let src = r#"struct Ep:
    vectors: List[List[Float]]

fn push_one(mut ep: Ep, i: Int):
    ep.vectors[i] = [9.0]

fn bump(mut xs: List[Int]):
    xs[0] = 7

fn main() -> String:
    let e = Ep(vectors: [[0.0], [0.0]])
    push_one(e, 1)
    assert_eq(e.vectors[1], [9.0])
    let xs = [1, 2]
    bump(xs)
    assert_eq(xs, [7, 2])
    return "mut-param-ok"
"#;
    let (out, _) = parity(src);
    assert!(
        matches!(&out, Out::Done(s) if s == "mut-param-ok"),
        "{out:?}"
    );
}
