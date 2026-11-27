//! 决策 #13：Mutex[T] 顺序语义（interp 后端）
//!
//! interp 单线程无竞争：lock 空闲即占用；同上下文重复 lock → 自死锁 Panic；
//! unlock 未加锁 → Panic。阻塞路径不存在（无并发调度）。
//! vm 真实互斥/停车-唤醒见 crates/vm/tests/mutex.rs。

use dyad_interp::{display, Interp, RunOutcome};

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

#[test]
fn lock_guard_v_unlock_roundtrip() {
    let (out, logs) = interp_run(
        "fn main():\n    let m = Mutex(42)\n    let g = m.lock()\n    log.info(\"v={g.v}\")\n    g.unlock()\n    log.info(\"done\")\n",
    )
    .expect("interp 失败");
    assert_eq!(out, "()");
    assert_eq!(logs, vec!["[info] v=42", "[info] done"]);
}

#[test]
fn guard_v_reference_shared_for_list() {
    // 引用类型共享底层：guard 区间内 push，unlock 后再取仍可见
    let (out, logs) = interp_run(
        "fn main():\n    let m = Mutex([1])\n    let g = m.lock()\n    g.v.push(2)\n    g.unlock()\n    let g2 = m.lock()\n    log.info(\"{g2.v}\")\n    g2.unlock()\n",
    )
    .expect("interp 失败");
    assert_eq!(logs, vec!["[info] [1, 2]"]);
    assert_eq!(out, "()");
}

#[test]
fn double_lock_self_deadlock_panic() {
    let r = interp_run(
        "fn main():\n    let m = Mutex(1)\n    let g = m.lock()\n    let g2 = m.lock()\n",
    );
    let msg = r.expect_err("重复 lock 应 Panic");
    assert!(msg.contains("自死锁"), "{msg}");
}

#[test]
fn unlock_without_lock_panic() {
    let r = interp_run(
        "fn main():\n    let m = Mutex(1)\n    let g = m.lock()\n    g.unlock()\n    g.unlock()\n",
    );
    let msg = r.expect_err("未加锁 unlock 应 Panic");
    assert!(msg.contains("未加锁"), "{msg}");
}

#[test]
fn relock_after_unlock_ok() {
    let (out, _) = interp_run(
        "fn main():\n    let m = Mutex(3)\n    let g = m.lock()\n    g.unlock()\n    let g2 = m.lock()\n    g2.unlock()\n    return m.lock().v\n",
    )
    .expect("interp 失败");
    assert_eq!(out, "3");
}

#[test]
fn lock_rejects_args_panic() {
    let r = interp_run("fn main():\n    let m = Mutex(1)\n    m.lock(2)\n");
    let msg = r.expect_err("lock 实参应 Panic");
    assert!(msg.contains("lock 不接受实参"), "{msg}");
}
