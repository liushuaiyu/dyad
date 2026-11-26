//! 示例 4 / 决策 #12：Channel 并发语义（vm 绿色线程后端）
//!
//! 覆盖：停车-唤醒（park/wake）、cap=0 rendezvous 握手、缓冲满阻塞、
//! select 的 recv/join/default 全臂型、close 语义与 interp 对齐、
//! 死锁检测。缓冲/关闭等顺序可判定语义与 interp 的对照
//! 见 crates/interp/tests/channel.rs。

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

// ── 停车-唤醒 ──

#[test]
fn recv_parks_until_task_sends() {
    // main 先 recv（空缓冲）→ 停车自旋跑 sender → 唤醒后拿到值
    let (out, logs) = vm_run(
        "fn sender(ch: Channel[Int]):\n    ch.send(41)\n\nfn main():\n    let ch = Channel(4)\n    spawn sender(ch)\n    match ch.recv():\n        case Ok(v) => log.info(\"got {v}\")\n        case Err(_) => log.info(\"closed\")\n    log.info(\"done\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] got 41", "[info] done"]);
}

#[test]
fn send_parks_when_full_until_main_recvs() {
    // cap=1：任务连发两个值，第二个 send 停车；main 取一个 → 唤醒补位
    let (out, logs) = vm_run(
        "fn filler(ch: Channel[Int]):\n    ch.send(1)\n    ch.send(2)\n    log.info(\"filled\")\n\nfn main():\n    let ch = Channel(1)\n    spawn filler(ch)\n    match ch.recv():\n        case Ok(v) => log.info(\"a={v}\")\n        case Err(_) => log.info(\"closed\")\n    match ch.recv():\n        case Ok(v) => log.info(\"b={v}\")\n        case Err(_) => log.info(\"closed\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] a=1", "[info] filled", "[info] b=2"]);
}

#[test]
fn rendezvous_cap0_handshake() {
    // cap=0：发送方停车等待接收方到场，直接交付（不经缓冲）
    let (out, logs) = vm_run(
        "fn sender(ch: Channel[Int]):\n    ch.send(9)\n    log.info(\"sent\")\n\nfn main():\n    let ch = Channel(0)\n    spawn sender(ch)\n    match ch.recv():\n        case Ok(v) => log.info(\"got {v}\")\n        case Err(_) => log.info(\"closed\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    // 握手后 sender 在自身切片内先跑完（"sent"），main 恢复后才输出 got
    assert_eq!(logs, vec!["[info] sent", "[info] got 9"]);
}

#[test]
fn rendezvous_cap0_deadlock_when_alone() {
    // cap=0 且无接收者、无其他任务 → 死锁 Panic（main 不可停车）
    let r = vm_run("fn main():\n    let ch = Channel(0)\n    ch.send(1)\n");
    let msg = r.expect_err("rendezvous 死锁应 Panic");
    assert!(msg.contains("死锁") || msg.contains("阻塞"), "{msg}");
}

// ── close 语义（与 interp 对齐）──

#[test]
fn close_drains_then_channel_closed() {
    let src = "fn main():\n    let ch = Channel(4)\n    ch.send(7)\n    ch.close()\n    match ch.recv():\n        case Ok(v) => log.info(\"{v}\")\n        case Err(_) => log.info(\"closed\")\n    match ch.recv():\n        case Ok(v) => log.info(\"{v}\")\n        case Err(_) => log.info(\"closed\")\n";
    let (_, vm_logs) = vm_run(src).expect("vm 失败");
    let (_, it_logs) = interp_run(src).expect("interp 失败");
    assert_eq!(vm_logs, it_logs);
    assert_eq!(vm_logs, vec!["[info] 7", "[info] closed"]);
}

#[test]
fn send_after_close_panics() {
    let src = "fn main():\n    let ch = Channel(4)\n    ch.close()\n    ch.send(1)\n";
    let vm_err = vm_run(src).expect_err("应 Panic");
    let it_err = interp_run(src).expect_err("应 Panic");
    assert!(vm_err.contains("已关闭"), "{vm_err}");
    assert_eq!(vm_err, it_err);
}

// ── select：recv / join / default ──

#[test]
fn select_recv_arm_after_wake() {
    // 无就绪臂 + 无 default：任务停车 → sender 唤醒 → recv 臂执行
    let (out, logs) = vm_run(
        "fn sender(ch: Channel[Int]):\n    ch.send(5)\n\nfn main():\n    let ch = Channel(4)\n    spawn sender(ch)\n    select:\n        case r = ch.recv():\n            match r:\n                case Ok(v) => log.info(\"got {v}\")\n                case Err(_) => log.info(\"closed\")\n    log.info(\"done\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] got 5", "[info] done"]);
}

#[test]
fn select_default_fires_immediately() {
    // 无就绪臂但有 default：立即走兜底，不阻塞
    let (out, logs) = vm_run(
        "fn main():\n    let ch = Channel(4)\n    select:\n        case r = ch.recv() => log.info(\"{r}\")\n        case _ => log.info(\"fallback\")\n    log.info(\"done\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] fallback", "[info] done"]);
}

#[test]
fn select_join_arm_first_finished() {
    // join 臂：先完成的任务被 select 选中（快任务先就绪）
    let (out, logs) = vm_run(
        "fn quick() -> Int:\n    return 1\n\nfn slow() -> Int:\n    let mut s = 0\n    for i in 0..200000:\n        s = s + i\n    return s\n\nfn main():\n    let slow_t = spawn slow()\n    let quick_t = spawn quick()\n    select:\n        case r = slow_t.join() => log.info(\"slow {r}\")\n        case r = quick_t.join() => log.info(\"quick {r}\")\n    log.info(\"done\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] quick Ok(1)", "[info] done"]);
}

#[test]
fn select_default_when_tasks_pending() {
    // join 臂未就绪 + default：不等待，立即走 default
    let (out, logs) = vm_run(
        "fn slow() -> Int:\n    let mut s = 0\n    for i in 0..200000:\n        s = s + i\n    return s\n\nfn main():\n    let t = spawn slow()\n    select:\n        case r = t.join() => log.info(\"{r}\")\n        case _ => log.info(\"not yet\")\n    match t.join():\n        case Ok(_) => log.info(\"joined\")\n        case Err(_) => log.info(\"err\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] not yet", "[info] joined"]);
}

#[test]
fn select_recv_between_two_channels() {
    // 多通道：任一就绪即执行对应臂
    let (out, logs) = vm_run(
        "fn put(ch: Channel[Int]):\n    ch.send(2)\n\nfn main():\n    let a = Channel(4)\n    let b = Channel(4)\n    spawn put(b)\n    select:\n        case r = a.recv():\n            match r:\n                case Ok(v) => log.info(\"a {v}\")\n                case Err(_) => log.info(\"a closed\")\n        case r = b.recv():\n            match r:\n                case Ok(v) => log.info(\"b {v}\")\n                case Err(_) => log.info(\"b closed\")\n    log.info(\"done\")\n",
    )
    .expect("vm 失败");
    assert!(matches!(out, RunOutcome::Done(_)));
    assert_eq!(logs, vec!["[info] b 2", "[info] done"]);
}

#[test]
fn select_deadlock_no_ready_no_default() {
    // 无就绪、无 default、无其他任务 → 死锁 Panic
    let r = vm_run(
        "fn main():\n    let ch = Channel(4)\n    select:\n        case r = ch.recv() => log.info(\"{r}\")\n",
    );
    let msg = r.expect_err("死锁应 Panic");
    assert!(msg.contains("死锁") || msg.contains("select"), "{msg}");
}

// ── 缓冲 FIFO（vm 与 interp 同序）──

#[test]
fn buffered_fifo_parity_with_interp() {
    let src = "fn main():\n    let ch = Channel(4)\n    ch.send(1)\n    ch.send(2)\n    ch.send(3)\n    match ch.recv():\n        case Ok(v) => log.info(\"{v}\")\n        case Err(_) => log.info(\"closed\")\n    match ch.recv():\n        case Ok(v) => log.info(\"{v}\")\n        case Err(_) => log.info(\"closed\")\n";
    let (_, vm_logs) = vm_run(src).expect("vm 失败");
    let (_, it_logs) = interp_run(src).expect("interp 失败");
    assert_eq!(vm_logs, it_logs);
    assert_eq!(vm_logs, vec!["[info] 1", "[info] 2"]);
}
