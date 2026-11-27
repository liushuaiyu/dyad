//! RFC-0004 第 3 步 parity 测试：全指令覆盖后 native vs interp 对照。
//! 用例模式取自 crates/vm/tests/parity.rs（同一源码两后端各跑一遍），断言
//! 结果（Done/Exit/Uncaught/Panic 文案）与 logs 逐字一致。
//! 覆盖：字符串插值 / struct 构造与字段读写 / 枚举 match 全模式 / `?` /
//! guard / or-and 短路 / defer（LIFO、err 侧、吞错）/ spawn-join / ret musts /
//! 内建调用 / 索引读写 / panic 文案。FFI（CallPy/AsPy）依赖 Python 环境，
//! 由 examples/infer.dyad 双后端跑通覆盖，不在本文件。

use std::rc::Rc;

use dyad_interp::{display, RunOutcome};
use dyad_native::NativeBackend;
use dyad_syntax::dyi::DyiRegistry;

#[derive(Debug, PartialEq)]
enum Out {
    Done(String),
    Exit(i32),
    Uncaught(String),
}

fn interp_run(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    let r = it.run()?;
    let logs = it.logs.clone();
    let out = match r {
        RunOutcome::Done(v) => Out::Done(display(&v)),
        RunOutcome::Exit(c) => Out::Exit(c),
        RunOutcome::Uncaught(v) => Out::Uncaught(display(&v)),
    };
    Ok((out, logs))
}

fn native_run(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let dyi = Rc::new(
        DyiRegistry::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .expect("加载 .dyi 失败"),
    );
    let mut nb = NativeBackend::new(Rc::new(compiled), dyi).expect("native 装配失败");
    let r = nb.run()?;
    let logs = nb.logs().clone();
    let out = match r {
        RunOutcome::Done(v) => Out::Done(display(&v)),
        RunOutcome::Exit(c) => Out::Exit(c),
        RunOutcome::Uncaught(v) => Out::Uncaught(display(&v)),
    };
    Ok((out, logs))
}

/// 对照运行：断言两后端结果与 logs 逐字一致，返回 native 摘要便于断言
fn parity(src: &str) -> (Out, Vec<String>) {
    let a = interp_run(src).expect("interp 失败");
    let b = native_run(src).expect("native 失败");
    assert_eq!(a.0, b.0, "结果不一致\n源码：\n{src}");
    assert_eq!(a.1, b.1, "logs 不一致\n源码：\n{src}");
    b
}

/// 对照运行（预期 Panic）：断言两后端 Panic 文案逐字一致
fn parity_panic(src: &str) -> String {
    let a = interp_run(src);
    let b = native_run(src);
    let am = match a {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 interp Panic，实际 {o:?}\n源码：\n{src}"),
    };
    let bm = match b {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 native Panic，实际 {o:?}\n源码：\n{src}"),
    };
    assert_eq!(am, bm, "Panic 文案不一致\n源码：\n{src}");
    bm
}

// ── 字符串插值（StrBuild）──

#[test]
fn interpolation_and_escape() {
    // 字符串转义 v0.2（规格 §12 修订 #9）：源码 \" → "（interp/native 一致）
    let src = "fn main():\n    let n = 3\n    log.info(\"n={n}, quote=\\\"x\\\"\")\n";
    let (out, logs) = parity(src);
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] n=3, quote=\"x\""]);
}

// ── match 各模式（MatchVariant/Literal/Tuple/Bare）──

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

// ── `?`（Question）与 guard（GuardPayload）──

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

// ── or / and 短路（OrJump/AndJump）──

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

// ── Uncaught err 侧（RetErr → h_ret_err）──

#[test]
fn uncaught_err_side_result() {
    let src = "fn main() -> Result[Int, String]:\n    return Err(\"boom\")\n";
    let (out, _) = parity(src);
    assert!(matches!(out, Out::Uncaught(s) if s == "boom"));
}

// ── spawn / join（SpawnCall/SpawnSeq，复用 VM 调度器）──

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

// ── defer（RegisterDefer/run_defers）──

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

// ── struct（MakeStruct/GetField/SetField/字段级 musts）与索引 ──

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
    let xs = [1, 2]
    xs[0] = 99
    log.info(\"{xs[0]} {xs[1]}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 3", "[info] 10", "[info] 99 2"]);
}

#[test]
fn struct_must_violation_message() {
    parity_panic("struct P:\n    n: Int must range(1..=10)\n\nfn main():\n    let p = P(n: 99)\n");
}

#[test]
fn index_out_of_bounds_message() {
    parity_panic("fn main():\n    let xs = [1, 2]\n    log.info(\"{xs[5]}\")\n");
}

// ── ret musts（h_ret → check_ret_musts）──

#[test]
fn fn_ret_musts_pass() {
    let src = "\
fn norm(n: Int) -> Int must range(0..=100):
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

// ── 内建调用（CallBuiltin：range/zip）与 for 迭代 ──

#[test]
fn builtin_calls_range_zip() {
    let src = "\
fn main():
    let r = range(1..4)
    let mut n = 0
    for _ in r:
        n += 1
    let mut acc = 0
    for (a, b) in zip([1, 2], [3, 4]):
        acc += a + b
    log.info(\"{n} {acc}\")
";
    let (_, logs) = parity(src);
    assert_eq!(logs, vec!["[info] 3 10"]);
}
