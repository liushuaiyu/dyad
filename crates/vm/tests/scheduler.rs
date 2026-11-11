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
    assert_eq!(logs, vec!["[info] run A", "[info] joined A", "[info] run B"]);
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
    assert_eq!(logs, vec!["[info] elapsed: Elapsed", "[info] cancelled: Cancelled"]);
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
