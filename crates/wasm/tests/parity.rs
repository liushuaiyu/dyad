//! RFC-0005 第 2/3 步三端 parity：interp / vm / wasm 同源码行为对照
//! （复用 vm/tests/parity.rs 模式，三端结果与 logs 逐字一致）。
//!
//! 覆盖第 2 步核心子集全部复用通路：
//! Int 内联算术与序比较快路径（Eq/Ne/Lt/Le/Gt/Ge，含负数）/ Float binop 慢路径 /
//! 具名函数调用（含递归）/ 闭包 MakeClosure + CallValue / CallMethod（内建 + impl）/
//! struct 构造与字段读写 / enum 变体 + match 穷尽（变体/裸变体/字面量/元组）/
//! 列表/元组构造与下标 / for-range 与元组模式迭代 / 字符串插值 / guard /
//! `?` 传播 / exit 透传 / Uncaught / panic 文案。
//!
//! 第 3 步桥接：defer 注册与 LIFO（主帧 wasm 直线 + 被调帧 VM）/ panic/exit
//! 路径 defer 收尾（h_abort_frame）/ defer 共享槽位读写可见性 / SpawnCall +
//! SpawnSeq + join + join_timeout Elapsed / 未 join 遗留任务（vm/wasm 两端，
//! interp v0 顺序语义无真实并发，见 RFC-0005 §7bis）/ py FFI（PushPy/CallPy
//! 真实调用 + 异常 err 侧 + 导入失败）。

use std::rc::Rc;

use dyad_interp::{display, RunOutcome};
use dyad_syntax::dyi::DyiRegistry;
use dyad_vm::Vm;

#[derive(Debug, PartialEq)]
enum Out {
    Done(String),
    Exit(i32),
    Uncaught(String),
}

fn run_out(r: RunOutcome, logs: Vec<String>) -> (Out, Vec<String>) {
    let out = match r {
        RunOutcome::Done(v) => Out::Done(display(&v)),
        RunOutcome::Exit(c) => Out::Exit(c),
        RunOutcome::Uncaught(v) => Out::Uncaught(display(&v)),
    };
    (out, logs)
}

fn interp_run(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    let r = it.run()?;
    Ok(run_out(r, it.logs.clone()))
}

fn vm_run(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let mut vm = Vm::new(Rc::new(compiled));
    let r = vm.run()?;
    Ok(run_out(r, vm.logs.clone()))
}

fn wasm_assemble(src: &str) -> Result<dyad_wasm::WasmBackend, String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let dyi = Rc::new(
        DyiRegistry::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .expect("加载 .dyi 失败"),
    );
    dyad_wasm::WasmBackend::new(Rc::new(compiled), dyi)
}

fn wasm_run(src: &str) -> Result<(Out, Vec<String>), String> {
    let mut wb = wasm_assemble(src).expect("wasm 装配失败");
    let r = wb.run()?;
    Ok(run_out(r, wb.logs().clone()))
}

/// 三端对照：结果与 logs 逐字一致，返回摘要便于断言
fn parity(src: &str) -> (Out, Vec<String>) {
    let a = interp_run(src).expect("interp 失败\n源码：\n{src}");
    let b = vm_run(src).expect("vm 失败\n源码：\n{src}");
    let w = wasm_run(src).expect("wasm 失败\n源码：\n{src}");
    assert_eq!(a.0, b.0, "interp/vm 结果不一致\n源码：\n{src}");
    assert_eq!(a.0, w.0, "interp/wasm 结果不一致\n源码：\n{src}");
    assert_eq!(a.1, b.1, "interp/vm logs 不一致\n源码：\n{src}");
    assert_eq!(a.1, w.1, "interp/wasm logs 不一致\n源码：\n{src}");
    w
}

/// 三端对照（预期 Panic）：文案逐字一致
fn parity_panic(src: &str) -> String {
    let a = interp_run(src);
    let b = vm_run(src);
    let w = wasm_run(src);
    let am = match a {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 interp Panic，实际 {o:?}\n源码：\n{src}"),
    };
    let bm = match b {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 vm Panic，实际 {o:?}\n源码：\n{src}"),
    };
    let wm = match w {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 wasm Panic，实际 {o:?}\n源码：\n{src}"),
    };
    assert_eq!(am, bm, "interp/vm Panic 文案不一致\n源码：\n{src}");
    assert_eq!(am, wm, "interp/wasm Panic 文案不一致\n源码：\n{src}");
    wm
}

/// 带 logs 的三端 runner（panic 路径对照用：run Err 时仍回收 logs）
fn interp_run_full(src: &str) -> (Result<(Out, Vec<String>), String>, Vec<String>) {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    let r = it.run();
    let logs = it.logs.clone();
    let r = r.map(|x| run_out(x, it.logs.clone()));
    (r, logs)
}

fn vm_run_full(src: &str) -> (Result<(Out, Vec<String>), String>, Vec<String>) {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let mut vm = Vm::new(Rc::new(compiled));
    let r = vm.run();
    let logs = vm.logs.clone();
    let r = r.map(|x| run_out(x, logs.clone()));
    (r, logs)
}

fn wasm_run_full(src: &str) -> (Result<(Out, Vec<String>), String>, Vec<String>) {
    let mut wb = wasm_assemble(src).expect("wasm 装配失败");
    let r = wb.run();
    let logs = wb.logs().clone();
    let r = r.map(|x| run_out(x, logs.clone()));
    (r, logs)
}

/// 三端对照（预期 Panic）：文案 + logs 逐字一致（panic 路径 defer 收尾对照）
fn parity_panic_full(src: &str) -> (String, Vec<String>) {
    let (a, alogs) = interp_run_full(src);
    let (b, blogs) = vm_run_full(src);
    let (w, wlogs) = wasm_run_full(src);
    let am = match a {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 interp Panic，实际 {o:?}\n源码：\n{src}"),
    };
    let bm = match b {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 vm Panic，实际 {o:?}\n源码：\n{src}"),
    };
    let wm = match w {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 wasm Panic，实际 {o:?}\n源码：\n{src}"),
    };
    assert_eq!(am, bm, "interp/vm Panic 文案不一致\n源码：\n{src}");
    assert_eq!(am, wm, "interp/wasm Panic 文案不一致\n源码：\n{src}");
    assert_eq!(alogs, blogs, "interp/vm logs 不一致\n源码：\n{src}");
    assert_eq!(alogs, wlogs, "interp/wasm logs 不一致\n源码：\n{src}");
    (wm, wlogs)
}

/// 两端对照（vm/wasm）：绿色线程调度语义。interp v0 spawn 为顺序语义（任务体
/// 即刻执行、无真实并发/Elapsed 路径），与 VM 调度器在任务体时序上不等价，
/// 见 RFC-0005 §7bis 串行化降级决策
fn parity_vm_wasm(src: &str) -> (Out, Vec<String>) {
    let b = vm_run(src).expect("vm 失败\n源码：\n{src}");
    let w = wasm_run(src).expect("wasm 失败\n源码：\n{src}");
    assert_eq!(b.0, w.0, "vm/wasm 结果不一致\n源码：\n{src}");
    assert_eq!(b.1, w.1, "vm/wasm logs 不一致\n源码：\n{src}");
    w
}

/// 两端对照（vm/wasm，预期 Panic）：文案逐字一致
fn parity_vm_wasm_panic(src: &str) -> String {
    let b = vm_run(src);
    let w = wasm_run(src);
    let bm = match b {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 vm Panic，实际 {o:?}\n源码：\n{src}"),
    };
    let wm = match w {
        Err(m) => m,
        Ok((o, _)) => panic!("预期 wasm Panic，实际 {o:?}\n源码：\n{src}"),
    };
    assert_eq!(bm, wm, "vm/wasm Panic 文案不一致\n源码：\n{src}");
    wm
}

// ── 算术与序比较（快路径 + 慢路径）──

#[test]
fn int_arith_and_precedence() {
    let (out, _) = parity("fn main() -> Int:\n    return (1 + 2) * 3 - 10 / 2\n");
    assert_eq!(out, Out::Done("4".into()));
}

#[test]
fn int_compare_all_forms() {
    // 快路径全 6 形态 + 负数（覆盖 Cmp i64 有符号比较修复）
    let (out, _) = parity(concat!(
        "fn main():\n",
        "    log.info(\"{1 < 2} {2 <= 2} {3 > 4} {5 >= 5} {6 == 6} {7 != 7}\")\n",
        "    log.info(\"{-3 < 2} {-3 > -5} {-1 == -1} {0 > -1}\")\n",
    ));
    assert_eq!(out, Out::Done("()".into()));
}

#[test]
fn compare_in_loop_condition() {
    // fib 递归里的序比较（if n < 2）+ 调用
    let (out, _) = parity(
        "fn fib(n: Int) -> Int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n\nfn main() -> Int:\n    return fib(15)\n",
    );
    assert_eq!(out, Out::Done("610".into()));
}

#[test]
fn float_binop_slow_path() {
    let (out, _) = parity("fn main():\n    let x = 1.5\n    log.info(\"{x * 2.0 + 0.25}\")\n");
    assert_eq!(out, Out::Done("()".into()));
}

// ── 调用通路 ──

#[test]
fn named_call_and_recursion() {
    let (out, _) = parity(
        "fn fact(n: Int) -> Int:\n    if n <= 1:\n        return 1\n    return n * fact(n - 1)\n\nfn main() -> Int:\n    return fact(6)\n",
    );
    assert_eq!(out, Out::Done("720".into()));
}

#[test]
fn closure_capture_and_call() {
    let (out, _) = parity(
        "fn make_adder(n: Int):\n    return fn(x) { x + n }\n\nfn main() -> Int:\n    let add5 = make_adder(5)\n    return add5(37)\n",
    );
    assert_eq!(out, Out::Done("42".into()));
}

#[test]
fn builtin_methods_and_len() {
    let (out, _) = parity(
        "fn main():\n    let xs = [10, 20, 30]\n    let ys = xs.map(fn(v) { v + 1 })\n    log.info(\"{xs.len()} {ys}\")\n",
    );
    assert_eq!(out, Out::Done("()".into()));
}

// ── 复合值 ──

#[test]
fn struct_fields_read_write() {
    let (out, _) = parity(
        "struct P:\n    x: Int\n    y: Int\n\nfn main() -> Int:\n    let mut p = P(x: 3, y: 4)\n    p.y = p.x * 10\n    return p.x + p.y\n",
    );
    assert_eq!(out, Out::Done("33".into()));
}

#[test]
fn list_index_read_write() {
    let (out, _) = parity(
        "fn main() -> Int:\n    let mut xs = [1, 2, 3]\n    xs[1] = 20\n    return xs[0] + xs[1] + xs[2]\n",
    );
    assert_eq!(out, Out::Done("24".into()));
}

#[test]
fn tuple_construction() {
    let (out, _) = parity("fn main():\n    let t = (1, \"a\")\n    log.info(\"{t}\")\n");
    assert_eq!(out, Out::Done("()".into()));
}

// ── enum / match 穷尽 / impl 方法 ──

#[test]
fn enum_match_exhaustive() {
    let (out, _) = parity(
        "enum Op:\n    Add(Int, Int)\n    Neg(Int)\n    Id\n\nfn eval(op: Op) -> Int:\n    return match op:\n        case Add(a, b) => a + b\n        case Neg(v) => -v\n        case Id => 7\n\nfn main():\n    log.info(\"{eval(Op.Add(2, 3))} {eval(Op.Neg(9))} {eval(Op.Id)}\")\n",
    );
    assert_eq!(out, Out::Done("()".into()));
}

#[test]
fn impl_method_dispatch() {
    let (out, _) = parity(
        "enum ApiError:\n    NotFound(Int)\n    BadData(String)\n\nimpl ApiError:\n    fn message(self) -> String:\n        return match self:\n            case NotFound(id) => \"user {id} not found\"\n            case BadData(msg) => \"bad data: {msg}\"\n\nfn main():\n    let nf = ApiError.NotFound(7)\n    let bd = ApiError.BadData(\"oops\")\n    log.error(\"{nf.message()}\")\n    log.error(\"{bd.message()}\")\n",
    );
    assert_eq!(out, Out::Done("()".into()));
}

#[test]
fn match_result_question_propagation() {
    let (out, _) = parity(
        "fn may_fail(n: Int) -> Result[Int, String]:\n    if n > 0:\n        return Ok(n * 2)\n    return Err(\"non-positive\")\n\nfn double(n: Int) -> Result[Int, String]:\n    let v = may_fail(n)?\n    return Ok(v + 1)\n\nfn main():\n    match double(10):\n        case Ok(v) => log.info(\"ok={v}\")\n        case Err(m) => log.error(\"err={m}\")\n    match double(-1):\n        case Ok(v) => log.info(\"ok={v}\")\n        case Err(m) => log.error(\"err={m}\")\n",
    );
    assert_eq!(out, Out::Done("()".into()));
}

#[test]
fn guard_else_path() {
    let (out, _) = parity(
        "fn clamp(n: Int) -> Result[Int, String]:\n    guard n >= 0 else:\n        return Err(\"negative\")\n    return Ok(n)\n\nfn main():\n    match clamp(5):\n        case Ok(v) => log.info(\"ok={v}\")\n        case Err(m) => log.error(\"err={m}\")\n",
    );
    assert_eq!(out, Out::Done("()".into()));
}

// ── 迭代 ──

#[test]
fn for_range_accumulate() {
    let (out, _) = parity(
        "fn main() -> Int:\n    let mut total = 0\n    for i in 0..100:\n        total = total + i\n    return total\n",
    );
    assert_eq!(out, Out::Done("4950".into()));
}

#[test]
fn for_tuple_pattern_zip() {
    let (out, _) = parity(
        "fn main():\n    for (a, b) in zip([1, 2], [\"x\", \"y\"]):\n        log.info(\"{a}:{b}\")\n",
    );
    assert_eq!(out, Out::Done("()".into()));
}

// ── 字符串 ──

#[test]
fn string_interpolation_nested() {
    let (out, _) = parity(
        "fn greet(name: String) -> String:\n    return \"hi, {name}!\"\n\nfn main():\n    let s = greet(\"Ada\")\n    log.info(\"{s} n={1 + 2}\")\n",
    );
    assert_eq!(out, Out::Done("()".into()));
}

// ── 控制流协议 ──

#[test]
fn exit_passthrough() {
    let (out, _) = parity("fn main():\n    exit(3)\n");
    assert_eq!(out, Out::Exit(3));
}

#[test]
fn uncaught_err_side_value() {
    let (out, _) = parity("fn main() -> Result[Int, String]:\n    return Err(\"boom\")\n");
    assert_eq!(out, Out::Uncaught("boom".into()));
}

#[test]
fn panic_list_oob_message() {
    let m = parity_panic("fn main():\n    let xs = [1, 2]\n    log.info(\"{xs[5]}\")\n");
    assert!(m.contains("越界"), "panic 文案 = {m}");
}

#[test]
fn panic_type_mismatch_message() {
    // Binop 慢路径类型错误 → helper Panic 文案三端一致
    let m = parity_panic("fn main():\n    let x = \"a\"\n    log.info(\"{x + 1}\")\n");
    assert!(!m.is_empty());
}

#[test]
fn short_circuit_or_and_jump() {
    let (out, _) = parity(
        "fn boom() -> Bool:\n    exit(9)\n\nfn main():\n    let a = true or boom()\n    log.info(\"{a}\")\n    let b = false and boom()\n    log.info(\"{b}\")\n",
    );
    assert_eq!(out, Out::Done("()".into()));
}

// ── 第 3 步：defer 桥接 ──

#[test]
fn defer_lifo_order_main_frame() {
    // 主帧（wasm 直线）RegisterDefer → h_ret 边界 LIFO 展开
    let (out, logs) = parity(concat!(
        "fn main():\n",
        "    defer log.info(\"cleanup-1\")\n",
        "    defer log.info(\"cleanup-2\")\n",
        "    log.info(\"body\")\n",
    ));
    assert_eq!(out, Out::Done("()".into()));
    assert_eq!(
        logs,
        vec!["[info] body", "[info] cleanup-2", "[info] cleanup-1"]
    );
}

#[test]
fn defer_in_callee_and_cross_frame_order() {
    // 被调帧 defer 经 VM exec_defer（混合模式），主帧经 shim——跨帧 LIFO 序一致
    let (out, logs) = parity(concat!(
        "fn work():\n",
        "    defer log.info(\"w2\")\n",
        "    defer log.info(\"w1\")\n",
        "    log.info(\"work-body\")\n",
        "\n",
        "fn main():\n",
        "    defer log.info(\"m\")\n",
        "    log.info(\"start\")\n",
        "    work()\n",
        "    log.info(\"end\")\n",
    ));
    assert_eq!(out, Out::Done("()".into()));
    assert_eq!(
        logs,
        vec![
            "[info] start",
            "[info] work-body",
            "[info] w1",
            "[info] w2",
            "[info] end",
            "[info] m"
        ]
    );
}

#[test]
fn defer_sees_lazy_slot_state() {
    // defer 体边界求值（共享槽位读）：注册后对宿主局部的修改可见
    let (out, logs) = parity(concat!(
        "fn main():\n",
        "    let mut x = 1\n",
        "    defer log.info(\"x={x}\")\n",
        "    x = 2\n",
    ));
    assert_eq!(out, Out::Done("()".into()));
    assert_eq!(logs, vec!["[info] x=2"]);
}

#[test]
fn defer_mutations_visible_across_defers() {
    // defer 体共享宿主槽位（读）+ 堆值方法调用（写）：LIFO 下先注册的后跑，
    // 读到后注册 defer 的 push（对齐 native run_defers 共享 fb 语义）
    let (out, logs) = parity(concat!(
        "fn main():\n",
        "    let xs = [1]\n",
        "    defer log.info(\"len={xs.len()}\")\n",
        "    defer xs.push(4)\n",
    ));
    assert_eq!(out, Out::Done("()".into()));
    assert_eq!(logs, vec!["[info] len=2"]);
}

#[test]
fn defer_runs_on_panic_path() {
    // 异常路径收尾（protocol -3 → h_abort_frame → run_defers）+ 文案/logs 三端一致
    let (m, logs) = parity_panic_full(concat!(
        "fn main():\n",
        "    defer log.info(\"bye\")\n",
        "    let xs = [1, 2]\n",
        "    log.info(\"{xs[5]}\")\n",
    ));
    assert_eq!(logs, vec!["[info] bye"]);
    assert!(m.contains("越界"), "panic 文案 = {m}");
}

#[test]
fn defer_runs_on_exit_path() {
    // exit() → protocol -2 → h_abort_frame → run_defers → status 2 透传
    let (out, logs) = parity(concat!(
        "fn main():\n",
        "    defer log.info(\"bye\")\n",
        "    exit(7)\n",
    ));
    assert_eq!(out, Out::Exit(7));
    assert_eq!(logs, vec!["[info] bye"]);
}

// ── 第 3 步：spawn / join 桥接 ──

#[test]
fn spawn_call_and_join() {
    // SpawnCall → h_spawn_call（VM 调度器复用）；join 经 CALL_METHOD → schedule_join
    let (out, logs) = parity(concat!(
        "fn work(a: Int) -> Int:\n",
        "    return a * 2\n",
        "\n",
        "fn main():\n",
        "    let t = spawn work(21)\n",
        "    match t.join():\n",
        "        case Ok(v) => log.info(\"v={v}\")\n",
        "        case Err(Failed(err)) => log.error(\"e={err}\")\n",
    ));
    assert_eq!(out, Out::Done("()".into()));
    assert_eq!(logs, vec!["[info] v=42"]);
}

#[test]
fn spawn_seq_closure_and_join() {
    // SpawnSeq → h_spawn_seq：闭包任务体延迟执行
    let (out, logs) = parity(concat!(
        "fn main():\n",
        "    let t = spawn fn() { 7 * 6 }\n",
        "    match t.join():\n",
        "        case Ok(v) => log.info(\"v={v}\")\n",
        "        case Err(Failed(err)) => log.error(\"e={err}\")\n",
    ));
    assert_eq!(out, Out::Done("()".into()));
    assert_eq!(logs, vec!["[info] v=42"]);
}

#[test]
fn spawn_join_err_side() {
    // 任务返回 err 侧 → join 原样呈现 Result（VM/interp 同语义：Failed 仅包
    // panic 任务）；err 值三端一致
    let (out, logs) = parity(concat!(
        "fn may_fail() -> Result[Int, String]:\n",
        "    return Err(\"task-boom\")\n",
        "\n",
        "fn main():\n",
        "    let t = spawn may_fail()\n",
        "    match t.join():\n",
        "        case Ok(v) => log.info(\"v={v}\")\n",
        "        case Err(e) => log.error(\"e={e}\")\n",
    ));
    assert_eq!(out, Out::Done("()".into()));
    assert_eq!(logs, vec!["[error] e=task-boom"]);
}

#[test]
fn join_timeout_elapsed_two_end() {
    // join_timeout 超时 → Elapsed（步数时钟确定性）；遗留任务在 main 退出时
    // 被收尾跑完（结构化并发）。interp v0 无 Elapsed 路径 → 两端对照
    let (out, logs) = parity_vm_wasm(concat!(
        "fn slow() -> Int:\n",
        "    let mut i = 0\n",
        "    for k in 0..500000:\n",
        "        i = i + k\n",
        "    return i\n",
        "\n",
        "fn main():\n",
        "    let t = spawn slow()\n",
        "    match t.join_timeout(5ms):\n",
        "        case Ok(v) => log.info(\"v={v}\")\n",
        "        case Err(Elapsed) => log.info(\"elapsed\")\n",
        "        case Err(Cancelled) => log.info(\"cancelled\")\n",
        "        case Err(Failed(err)) => log.error(\"e={err}\")\n",
    ));
    assert_eq!(out, Out::Done("()".into()));
    assert_eq!(logs, vec!["[info] elapsed"]);
}

#[test]
fn unjoined_panic_task_leftover_two_end() {
    // 未 join 的任务已 Panic：main 退出时 join_leftover_tasks 报错（错误不静默）
    let m = parity_vm_wasm_panic(concat!(
        "fn bad() -> Int:\n",
        "    let xs = [1]\n",
        "    return xs[9]\n",
        "\n",
        "fn main() -> Int:\n",
        "    let t = spawn bad()\n",
        "    return 5\n",
    ));
    assert!(m.contains("越界"), "panic 文案 = {m}");
}

// ── 第 3 步：py FFI 桥接 ──

#[test]
fn py_ffi_real_call() {
    // PushPy（use py.json 导入）+ CallPy（json.dumps）真实跨界调用
    let (out, logs) = parity(concat!(
        "use py.json\n",
        "\n",
        "fn main():\n",
        "    let s = json.dumps([1, 2, 3])\n",
        "    log.info(s)\n",
    ));
    assert_eq!(out, Out::Done("()".into()));
    assert_eq!(logs, vec!["[info] [1, 2, 3]"]);
}

#[test]
fn py_ffi_exception_err_side() {
    // Python 异常 → Err(PyError) 沿 err 侧返回（protocol -1 → h_ret_err 边界收尾）
    // → Uncaught；type/message 三端一致
    let (out, _) = parity(concat!(
        "use py.json\n",
        "\n",
        "fn main():\n",
        "    let v = json.loads(\"[1,\")\n",
        "    log.info(\"unreachable\")\n",
    ));
    match out {
        Out::Uncaught(m) => assert!(m.contains("JSONDecodeError"), "文案 = {m}"),
        other => panic!("预期 Uncaught，实际 {other:?}"),
    }
}

#[test]
fn py_import_failure_message() {
    // 导入失败三端同文案（同一 dyad_interp::py 承接）
    let src = "use py.nonexistent_module_xyz\n\nfn main():\n    log.info(\"hi\")\n";
    let a = interp_run(src);
    let b = vm_run(src);
    let w = wasm_run(src);
    let am = match a {
        Err(m) => m,
        Ok((o, _)) => panic!("预期导入失败，实际 {o:?}"),
    };
    let bm = match b {
        Err(m) => m,
        Ok((o, _)) => panic!("预期导入失败，实际 {o:?}"),
    };
    let wm = match w {
        Err(m) => m,
        Ok((o, _)) => panic!("预期导入失败，实际 {o:?}"),
    };
    assert_eq!(am, bm, "interp/vm 导入失败文案不一致");
    assert_eq!(am, wm, "interp/wasm 导入失败文案不一致");
    assert!(am.contains("nonexistent_module_xyz"), "文案 = {am}");
}
