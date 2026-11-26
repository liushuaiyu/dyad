//! 决策 #15：任务树观测的类型契约（spawn 命名 / Task.status / concurrent.dump）

use dyad_check::check_detailed;
use std::collections::HashMap;

fn check_src(src: &str) -> (Vec<String>, HashMap<String, String>) {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let (diags, bindings, _) = check_detailed(&prog);
    (
        diags.iter().map(|d| d.code.to_string()).collect(),
        bindings,
    )
}

// ── spawn 命名 ──

#[test]
fn spawn_named_typechecks() {
    let (diags, _) = check_src(
        "fn w(n: Int):\n    log.info(\"{n}\")\n\nfn main():\n    let t = spawn(w(1), name: \"producer\")\n    match t.join():\n        case _ => ()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn spawn_paren_unnamed_also_ok() {
    let (diags, _) = check_src(
        "fn w():\n    log.info(\"x\")\n\nfn main():\n    let t = spawn(w())\n    match t.join():\n        case _ => ()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn spawn_name_must_be_string() {
    let (diags, _) = check_src(
        "fn w():\n    log.info(\"x\")\n\nfn main():\n    let t = spawn(w(), name: 42)\n    match t.join():\n        case _ => ()\n",
    );
    assert!(diags.contains(&"D0101".to_string()), "{diags:?}");
}

// ── TaskStatus 枚举 ──

#[test]
fn status_infer_and_match() {
    // status() → TaskStatus；全变体覆盖不报 D0105
    let (diags, b) = check_src(
        "fn w():\n    log.info(\"x\")\n\nfn main():\n    let t = spawn w()\n    let s = t.status()\n    match s:\n        case TaskStatus.Running => log.info(\"running\")\n        case TaskStatus.Blocked => log.info(\"blocked\")\n        case TaskStatus.Done => log.info(\"done\")\n        case TaskStatus.Failed => log.info(\"failed\")\n        case TaskStatus.Cancelled => log.info(\"cancelled\")\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.s"], "TaskStatus");
}

#[test]
fn status_match_missing_variant_d0105() {
    let (diags, _) = check_src(
        "fn w():\n    log.info(\"x\")\n\nfn main():\n    let t = spawn w()\n    match t.status():\n        case TaskStatus.Running => log.info(\"running\")\n        case TaskStatus.Done => log.info(\"done\")\n",
    );
    assert_eq!(diags, vec!["D0105"]);
}

#[test]
fn status_unknown_variant_d0101() {
    let (diags, _) = check_src(
        "fn w():\n    log.info(\"x\")\n\nfn main():\n    let t = spawn w()\n    match t.status():\n        case TaskStatus.Zombie => log.info(\"z\")\n",
    );
    // 未知变体 D0101 + 由此产生的穷尽性缺失 D0105
    assert!(diags.contains(&"D0101".to_string()), "{diags:?}");
}

// ── concurrent.dump ──

#[test]
fn dump_returns_string() {
    let (diags, b) = check_src("fn main():\n    let s = concurrent.dump()\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.s"], "String");
}
