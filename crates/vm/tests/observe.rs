//! 决策 #15：任务树观测（vm 绿色线程后端）
//!
//! 覆盖：spawn 命名、dump 树形渲染（Done/Running/Cancelled + 命名/编号 + 嵌套）、
//! task.status() 状态映射（Running/Done/Cancelled）、TaskStatus 枚举 match。
//! Blocked/Failed 状态在运行期可观测但不可用 join 探针触达（join 即死锁/panic
//! 传播），其映射由 task_status_value 分支保证。

use std::rc::Rc;

use dyad_interp::RunOutcome;
use dyad_vm::Vm;

fn vm_run(src: &str) -> Result<(RunOutcome, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let mut vm = Vm::new(Rc::new(compiled));
    let r = vm.run()?;
    Ok((r, vm.logs.clone()))
}

// ── spawn 命名 + dump 树 ──

#[test]
fn dump_named_and_nested_tree() {
    // outer 命名任务在锁区间内 spawn 内层任务；main join 后 dump 全树
    let (out, logs) = vm_run(
        "fn outer():\n    let inner = spawn fn() { 1 }\n    match inner.join():\n        case _ => ()\n    return ()\n\nfn main():\n    let t = spawn(outer(), name: \"outer\")\n    match t.join():\n        case _ => ()\n    log.info(concurrent.dump())\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    // outer 已 Done（join 返回），inner 已 Done（被 outer join 过）
    let dump = logs[0].strip_prefix("[info] ").expect("dump 应为 log");
    assert_eq!(
        dump,
        "main (Running)\n└─ outer (Done)\n   └─ task#1 (Done)\n"
    );
}

#[test]
fn dump_unnamed_numbering_and_running_state() {
    // 未命名任务 → task#<id>；join 前 dump → 任务 Pending 显示 Running
    let (out, logs) = vm_run(
        "fn worker():\n    return ()\n\nfn main():\n    let t = spawn worker()\n    log.info(concurrent.dump())\n    match t.join():\n        case _ => ()\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    let dump = logs[0].strip_prefix("[info] ").expect("dump 应为 log");
    assert_eq!(dump, "main (Running)\n└─ task#0 (Running)\n");
}

#[test]
fn dump_after_cancelled_shows_cancelled() {
    // join_timeout 预算耗尽 → 任务 Cancelled；dump 显示 Cancelled
    let (out, logs) = vm_run(
        "fn spin():\n    for i in range(0..=100000):\n        log.info(\"{i}\")\n    return ()\n\nfn main():\n    let t = spawn(spin(), name: \"slow\")\n    match t.join_timeout(1ms):\n        case Err(Elapsed) => log.info(\"elapsed\")\n        case _ => log.info(\"other\")\n    log.info(concurrent.dump())\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    let dump = logs
        .iter()
        .find(|l| l.contains("main (Running)"))
        .expect("应有 dump 日志")
        .strip_prefix("[info] ")
        .unwrap();
    assert_eq!(dump, "main (Running)\n└─ slow (Cancelled)\n");
}

// ── task.status() ──

#[test]
fn status_running_then_done() {
    let (out, logs) = vm_run(
        "fn worker():\n    return ()\n\nfn main():\n    let t = spawn worker()\n    match t.status():\n        case TaskStatus.Running => log.info(\"is running\")\n        case _ => log.info(\"not running\")\n    match t.join():\n        case _ => ()\n    match t.status():\n        case TaskStatus.Done => log.info(\"is done\")\n        case _ => log.info(\"not done\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] is running", "[info] is done"]);
}

#[test]
fn status_cancelled_after_timeout() {
    let (out, logs) = vm_run(
        "fn spin():\n    for i in range(0..=100000):\n        log.info(\"{i}\")\n    return ()\n\nfn main():\n    let t = spawn spin()\n    match t.join_timeout(1ms):\n        case Err(Elapsed) => ()\n        case _ => ()\n    match t.status():\n        case TaskStatus.Cancelled => log.info(\"cancelled\")\n        case _ => log.info(\"other\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs.last().unwrap(), "[info] cancelled");
}

#[test]
fn status_on_non_handle_task_is_done() {
    // 闭包 spawn 同为真实调度任务：延迟执行，join 后 status → Done
    let (out, logs) = vm_run(
        "fn main():\n    let t = spawn fn() { 42 }\n    match t.join():\n        case _ => ()\n    match t.status():\n        case TaskStatus.Done => log.info(\"done\")\n        case _ => log.info(\"other\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] done"]);
}

// ── parity：非观测路径不受命名影响 ──

#[test]
fn named_spawn_value_parity() {
    // 命名 spawn 的返回值语义与未命名一致（Task 句柄）
    let src = "fn worker(x: Int):\n    return x * 2\n\nfn main():\n    let t = spawn(worker(21), name: \"double\")\n    match t.join():\n        case Ok(v) => log.info(\"{v}\")\n        case e => log.info(\"{e}\")\n";
    let (r, logs) = vm_run(src).expect("vm 失败");
    assert!(matches!(r, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] 42"]);
}
