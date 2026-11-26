//! 决策 #13：Mutex[T] 的类型契约（guard 模式，docs/标准库_v1.md §5.2）
//!
//! 覆盖：Mutex/MutexGuard 构造与方法签名推断、guard.v 内值类型单化、
//! 实参类型/arity 校验（D0101）、unlock 一次性语义不做静态限制（defer 成对惯例）。

use dyad_check::check_detailed;
use std::collections::HashMap;

/// 解析 + 检查，返回（诊断码, 绑定类型表），解析失败 panic
fn check_src(src: &str) -> (Vec<String>, HashMap<String, String>) {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let (diags, bindings, _) = check_detailed(&prog);
    (
        diags.iter().map(|d| d.code.to_string()).collect(),
        bindings,
    )
}

// ── 类型推断 ──

#[test]
fn mutex_lock_unlock_infer() {
    let (diags, b) = check_src(
        "fn f(m: Mutex[Int]):\n    let g = m.lock()\n    let x = g.v\n    g.unlock()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    // guard 类型由接收者 Mutex[Int] 单化；guard.v 直取内值
    assert_eq!(b["f.g"], "MutexGuard[Int]");
    assert_eq!(b["f.x"], "Int");
}

#[test]
fn mutex_ctor_infer_from_value() {
    // T 未注解：由构造值驱动单化（对齐 Channel 先例）
    let (diags, b) = check_src("fn f():\n    let m = Mutex([1, 2])\n    let g = m.lock()\n    let l = g.v\n    l.push(3)\n    g.unlock()\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.l"], "List[Int]");
}

#[test]
fn mutex_guard_v_reference_mutation_visible() {
    // 引用类型语义：guard.v 拿到共享底层，push 可见（类型层面即 List[Int]）
    let (diags, _) = check_src(
        "fn f(m: Mutex[List[Int]]):\n    let g = m.lock()\n    g.v.push(1)\n    g.unlock()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

// ── 实参校验（D0101）──

#[test]
fn mutex_send_style_arg_rejected() {
    // lock 不接受实参（方法签名 arity 不符）
    let (diags, _) = check_src("fn f(m: Mutex[Int]):\n    m.lock(1)\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn mutex_unlock_arg_rejected() {
    let (diags, _) = check_src("fn f(m: Mutex[Int]):\n    let g = m.lock()\n    g.unlock(1)\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn mutex_guard_wrong_field() {
    // guard 上仅 .v 合法（完全已知类型收紧）
    let (diags, _) = check_src("fn f(m: Mutex[Int]):\n    let g = m.lock()\n    let x = g.inner\n    g.unlock()\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn mutex_guard_across_mutex_types() {
    // MutexGuard[Int] 与 MutexGuard[String] 不可互换
    let (diags, _) = check_src(
        "fn h(g: MutexGuard[String]):\n    g.unlock()\n\nfn f(m: Mutex[Int]):\n    h(m.lock())\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

// ── defer 成对惯例 ──

#[test]
fn mutex_lock_defer_unlock() {
    let (diags, _) = check_src(
        "fn f(m: Mutex[List[Int]]):\n    let g = m.lock()\n    defer g.unlock()\n    g.v.push(1)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}
