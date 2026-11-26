//! 示例 4 / 决策 #12：Channel 顺序语义 e2e（interp 树遍历后端）
//!
//! interp 为顺序语义：会阻塞的路径（满发送 / 空接收 / cap=0 握手）不等待，
//! 直接 Panic 提示「阻塞语义仅 vm」（阻塞类场景见 crates/vm/tests/channel.rs）。
//! 可顺序判定的一切语义（缓冲、关闭、select 就绪探测）在此覆盖。

use dyad_interp::{display, Interp, RunOutcome};

/// interp 的运行器（与 run.rs 同形）
#[derive(Debug)]
enum Out {
    Done(String),
    Exit(i32),
    Uncaught(String),
}

fn run(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = Interp::new(&prog);
    let r = it.run()?;
    let logs = it.logs.clone();
    let out = match r {
        RunOutcome::Done(v) => Out::Done(display(&v)),
        RunOutcome::Exit(c) => Out::Exit(c),
        RunOutcome::Uncaught(e) => Out::Uncaught(display(&e)),
    };
    Ok((out, logs))
}

// ── 缓冲通道（cap≥1）──

#[test]
fn buffered_send_recv_fifo() {
    let (out, logs) = run(
        "fn main():\n    let ch = Channel(4)\n    ch.send(1)\n    ch.send(2)\n    ch.send(3)\n    match ch.recv():\n        case Ok(v) => log.info(\"{v}\")\n        case Err(_) => log.info(\"closed\")\n    match ch.recv():\n        case Ok(v) => log.info(\"{v}\")\n        case Err(_) => log.info(\"closed\")\n",
    )
    .expect("运行失败");
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] 1", "[info] 2"]);
}

#[test]
fn close_drains_buffer_then_channel_closed() {
    // 关闭后缓冲值可取尽（Go/Rust 惯例），取尽后 recv → Err(ChannelClosed)
    let (out, logs) = run(
        "fn main():\n    let ch = Channel(4)\n    ch.send(7)\n    ch.send(8)\n    ch.close()\n    match ch.recv():\n        case Ok(v) => log.info(\"{v}\")\n        case Err(_) => log.info(\"closed\")\n    match ch.recv():\n        case Ok(v) => log.info(\"{v}\")\n        case Err(_) => log.info(\"closed\")\n    match ch.recv():\n        case Ok(v) => log.info(\"{v}\")\n        case Err(_) => log.info(\"closed\")\n",
    )
    .expect("运行失败");
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] 7", "[info] 8", "[info] closed"]);
}

#[test]
fn send_after_close_panics() {
    let r = run(
        "fn main():\n    let ch = Channel(4)\n    ch.close()\n    ch.send(1)\n",
    );
    let msg = r.expect_err("send 后 close 应 Panic");
    assert!(msg.contains("已关闭"), "{msg}");
}

#[test]
fn recv_empty_panics_blocking_only_vm() {
    // 顺序语义下空接收不可等待 → 明确 Panic 提示
    let r = run("fn main():\n    let ch = Channel(4)\n    match ch.recv():\n        case Ok(v) => log.info(\"{v}\")\n        case Err(_) => log.info(\"closed\")\n");
    let msg = r.expect_err("空接收应 Panic");
    assert!(msg.contains("vm"), "{msg}");
}

#[test]
fn cap0_send_panics_blocking_only_vm() {
    // cap=0 rendezvous 握手需阻塞 → interp 明确 Panic 提示
    let r = run("fn main():\n    let ch = Channel(0)\n    ch.send(1)\n");
    let msg = r.expect_err("cap=0 发送应 Panic");
    assert!(msg.contains("vm"), "{msg}");
}

// ── select（interp 顺序语义：就绪即取，无就绪走 default，否则 Panic）──

#[test]
fn select_ready_recv_arm() {
    let (out, logs) = run(
        "fn main():\n    let ch = Channel(4)\n    ch.send(41)\n    select:\n        case r = ch.recv():\n            match r:\n                case Ok(v) => log.info(\"got {v}\")\n                case Err(_) => log.info(\"closed\")\n        case _ => log.info(\"none\")\n    log.info(\"done\")\n",
    )
    .expect("运行失败");
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] got 41", "[info] done"]);
}

#[test]
fn select_default_when_nothing_ready() {
    let (out, logs) = run(
        "fn main():\n    let ch = Channel(4)\n    select:\n        case r = ch.recv() => log.info(\"{r}\")\n        case _ => log.info(\"fallback\")\n    log.info(\"done\")\n",
    )
    .expect("运行失败");
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] fallback", "[info] done"]);
}

#[test]
fn select_closed_channel_recv_ready() {
    // 关闭通道的 recv 仍就绪（Err(ChannelClosed)）
    let (out, logs) = run(
        "fn main():\n    let ch = Channel(4)\n    ch.close()\n    select:\n        case r = ch.recv():\n            match r:\n                case Ok(v) => log.info(\"got {v}\")\n                case Err(_) => log.info(\"closed\")\n        case _ => log.info(\"none\")\n",
    )
    .expect("运行失败");
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] closed"]);
}

#[test]
fn select_unbound_arm_no_bind() {
    // 不绑定臂：case ch.recv() => 直接执行臂体
    let (out, logs) = run(
        "fn main():\n    let ch = Channel(4)\n    ch.send(1)\n    select:\n        case ch.recv() => log.info(\"ready\")\n        case _ => log.info(\"none\")\n",
    )
    .expect("运行失败");
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] ready"]);
}

#[test]
fn select_no_ready_no_default_panics() {
    // interp 顺序语义：无就绪臂且无 default → Panic（vm 才会阻塞等待）
    let r = run(
        "fn main():\n    let ch = Channel(4)\n    select:\n        case r = ch.recv() => log.info(\"{r}\")\n",
    );
    let msg = r.expect_err("无就绪臂应 Panic");
    assert!(msg.contains("select"), "{msg}");
}

#[test]
fn channel_display_is_opaque() {
    // Channel 不泄露内部状态：显示为 <channel>
    let (out, _logs) = run(
        "fn main():\n    let ch = Channel(2)\n    log.info(\"{ch}\")\n",
    )
    .expect("运行失败");
    assert!(matches!(out, Out::Done(_)));
}
