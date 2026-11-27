//! 决策 #13：Mutex[T] 并发语义（vm 绿色线程后端）
//!
//! 覆盖：跨任务互斥（lock 停车 → unlock 唤醒重探）、guard.v 共享底层可见性、
//! 自死锁 Panic（同任务重复 lock）、全局死锁 Panic（互等无任务可跑）。
//! 非阻塞路径（lock/guard.v/unlock/自死锁文案）与 interp 对照。

use std::rc::Rc;

use dyad_interp::{display, Interp, RunOutcome};
use dyad_vm::Vm;

fn vm_run(src: &str) -> Result<(RunOutcome, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let mut vm = Vm::new(Rc::new(compiled));
    let r = vm.run()?;
    Ok((r, vm.logs.clone()))
}

/// interp 同源运行（parity 对照用）
fn interp_run(src: &str) -> Result<(String, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = Interp::new(&prog);
    let r = it.run()?;
    let out = match r {
        RunOutcome::Done(v) => display(&v),
        RunOutcome::Exit(c) => format!("exit {c}"),
        RunOutcome::Uncaught(e) => display(&e),
    };
    Ok((out, it.logs.clone()))
}

// ── 跨任务互斥：停车-唤醒 ──

#[test]
fn lock_parks_until_holder_unlocks() {
    // main 锁住期间 join 任务：worker lock 停车 → main unlock 唤醒重探获得锁
    let (out, logs) = vm_run(
        "fn worker(m: Mutex[List[Int]]):\n    let g = m.lock()\n    g.v.push(1)\n    log.info(\"in lock: {g.v}\")\n    g.unlock()\n\nfn main():\n    let m = Mutex([0])\n    let t = spawn worker(m)\n    let g = m.lock()\n    g.v.push(10)\n    g.unlock()\n    log.info(\"main released\")\n    match t.join():\n        case _ => log.info(\"joined\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    // 互斥保证顺序：main 先 +10，唤醒后任务再 +1
    assert_eq!(
        logs,
        vec![
            "[info] main released",
            "[info] in lock: [0, 10, 1]",
            "[info] joined"
        ]
    );
}

#[test]
fn guard_v_reference_shared_across_tasks() {
    // 引用类型底层共享：任务在锁内 push，main 锁内可见
    let (out, logs) = vm_run(
        "fn worker(m: Mutex[List[Int]]):\n    let g = m.lock()\n    g.v.push(2)\n    g.unlock()\n\nfn main():\n    let m = Mutex([1])\n    let t = spawn worker(m)\n    match t.join():\n        case _ => ()\n    let g = m.lock()\n    g.v.push(3)\n    log.info(\"{g.v}\")\n    g.unlock()\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] [1, 2, 3]"]);
}

#[test]
fn mutex_serializes_two_workers() {
    // 两个 worker 竞争同一把锁：计数恰好递增两次（互斥正确性）
    let (out, logs) = vm_run(
        "fn worker(m: Mutex[List[Int]]):\n    let g = m.lock()\n    g.v.push(1)\n    g.unlock()\n\nfn main():\n    let m = Mutex([0])\n    let t1 = spawn worker(m)\n    let t2 = spawn worker(m)\n    match t1.join():\n        case _ => ()\n    match t2.join():\n        case _ => ()\n    let g = m.lock()\n    log.info(\"count={g.v}\")\n    g.unlock()\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] count=[0, 1, 1]"]);
}

// ── 死锁检测 ──

#[test]
fn double_lock_same_task_self_deadlock() {
    // 同任务重复 lock → 自死锁 Panic（文案与 interp 一致）
    let src = "fn main():\n    let m = Mutex(1)\n    let g = m.lock()\n    let g2 = m.lock()\n";
    let vm_err = vm_run(src).expect_err("应 Panic");
    let it_err = interp_run(src).expect_err("应 Panic");
    assert!(vm_err.contains("自死锁"), "{vm_err}");
    assert_eq!(vm_err, it_err);
}

#[test]
fn worker_double_lock_self_deadlock() {
    // 任务体内重复 lock → 自死锁 Panic 经 join 传播到 main
    let r = vm_run(
        "fn worker(m: Mutex[Int]):\n    let g = m.lock()\n    let g2 = m.lock()\n    g.unlock()\n\nfn main():\n    let m = Mutex(1)\n    let t = spawn worker(m)\n    match t.join():\n        case _ => log.info(\"never\")\n",
    );
    let msg = r.expect_err("任务自死锁应 Panic");
    assert!(msg.contains("自死锁"), "{msg}");
}

#[test]
fn cross_task_deadlock_global_panic() {
    // main 锁住不放并 join 等锁的任务：任务 lock 停车后无任务可跑 → 全局死锁 Panic
    let r = vm_run(
        "fn worker(m: Mutex[Int]):\n    let g = m.lock()\n    g.unlock()\n\nfn main():\n    let m = Mutex(1)\n    let t = spawn worker(m)\n    let g = m.lock()\n    match t.join():\n        case _ => log.info(\"never\")\n",
    );
    let msg = r.expect_err("互等应全局死锁 Panic");
    assert!(msg.contains("死锁"), "{msg}");
}

// ── 非阻塞路径 parity ──

#[test]
fn lock_guard_v_unlock_parity() {
    let src = "fn main():\n    let m = Mutex(7)\n    let g = m.lock()\n    log.info(\"{g.v}\")\n    g.unlock()\n    log.info(\"ok\")\n";
    let (_, vm_logs) = vm_run(src).expect("vm 失败");
    let (_, it_logs) = interp_run(src).expect("interp 失败");
    assert_eq!(vm_logs, it_logs);
    assert_eq!(vm_logs, vec!["[info] 7", "[info] ok"]);
}

#[test]
fn unlock_without_lock_parity() {
    let src =
        "fn main():\n    let m = Mutex(1)\n    let g = m.lock()\n    g.unlock()\n    g.unlock()\n";
    let vm_err = vm_run(src).expect_err("应 Panic");
    let it_err = interp_run(src).expect_err("应 Panic");
    assert_eq!(vm_err, it_err);
    assert!(vm_err.contains("未加锁"), "{vm_err}");
}
