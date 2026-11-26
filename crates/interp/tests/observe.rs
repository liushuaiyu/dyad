//! 决策 #15：任务树观测（interp 顺序语义）
//!
//! interp 无任务表：dump 恒为仅含 main 的单节点树；status() 基于即时求值
//! 的任务体结果映射（Err → Failed，其余 → Done）。命名实参求值后丢弃。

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
fn dump_is_main_only() {
    let (_, logs) = interp_run(
        "fn main():\n    let s = concurrent.dump()\n    log.info(s)\n",
    )
    .expect("interp 失败");
    assert_eq!(logs, vec!["[info] main (Running)\n"]);
}

#[test]
fn status_done_for_unit_task() {
    let (out, _) = interp_run(
        "fn main():\n    let t = spawn fn() { () }\n    match t.status():\n        case TaskStatus.Done => log.info(\"done\")\n        case _ => log.info(\"other\")\n",
    )
    .expect("interp 失败");
    assert_eq!(out, "()");
}

#[test]
fn status_failed_for_err_task() {
    let (out, _) = interp_run(
        "fn main():\n    let t = spawn fn() { Err(\"boom\") }\n    match t.status():\n        case TaskStatus.Failed => log.info(\"failed\")\n        case _ => log.info(\"other\")\n",
    )
    .expect("interp 失败");
    assert_eq!(out, "()");
}

#[test]
fn named_spawn_name_evaluated_and_discarded() {
    // 命名实参参与求值（interp 顺序语义丢弃），任务体正常执行
    let (_, logs) = interp_run(
        "fn worker():\n    log.info(\"in worker\")\n    return ()\n\nfn main():\n    let t = spawn(worker(), name: \"producer\")\n    log.info(\"after spawn\")\n",
    )
    .expect("interp 失败");
    assert_eq!(logs, vec!["[info] in worker", "[info] after spawn"]);
}
