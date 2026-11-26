//! 示例 4 / 决策 #12：Channel 与 select 的类型契约
//!
//! 覆盖：Channel[T] 构造/方法签名推断、send/recv 实参校验、
//! select 臂形态 D0113（仅 recv()/join() 无实参方法调用）、
//! select 臂绑定为完整 Result 类型。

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

// ── Channel 类型推断 ──

#[test]
fn channel_send_recv_close_infer() {
    let (diags, b) = check_src(
        "fn f(ch: Channel[Int]) -> Result[Int, ChannelClosed]:\n    ch.send(1)\n    let x = ch.recv()?\n    ch.close()\n    return Ok(x)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    // recv 的 T 由接收者 Channel[Int] 单化得出
    assert_eq!(b["f.x"], "Int");
}

#[test]
fn channel_ctor_infer_from_send_arg() {
    // T 未注解：由 send 实参 Int 驱动单化
    let (diags, _) = check_src("fn f():\n    let ch = Channel(8)\n    ch.send(42)\n");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn channel_send_type_mismatch() {
    let (diags, _) = check_src("fn f(ch: Channel[Int]):\n    ch.send(\"x\")\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn channel_send_type_mismatch_across_channels() {
    // Channel[Int] 的值传给 Channel[String] 形参 → 不可互换
    let (diags, _) = check_src(
        "fn g(ch: Channel[String]):\n    ch.send(\"x\")\n\nfn f(a: Channel[Int]):\n    g(a)\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn channel_recv_result_type_in_match() {
    // recv 返回 Result[T, ChannelClosed]：match 消费 Ok/Err
    let (diags, b) = check_src(
        "fn f(ch: Channel[Int]) -> Result[Int, ChannelClosed]:\n    match ch.recv():\n        case Ok(v) => return Ok(v)\n        case Err(e) => return Err(e)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.v"], "Int");
    assert_eq!(b["f.e"], "ChannelClosed");
}

// ── select 臂形态（D0113）──

#[test]
fn select_recv_arm_ok() {
    let (diags, b) = check_src(
        "fn f(ch: Channel[Int]):\n    select:\n        case r = ch.recv() => log.info(\"{r}\")\n        case _ => log.info(\"none\")\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    // 臂绑定是完整 Result（显式错误原则）
    assert_eq!(b["f.r"], "Result[Int, ChannelClosed]");
}

#[test]
fn select_join_arm_ok() {
    let (diags, b) = check_src(
        "fn job() -> Result[Int, String]:\n    return Ok(1)\n\nfn f():\n    let t = spawn job()\n    select:\n        case r = t.join() => log.info(\"{r}\")\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.r"], "Result[Int, JoinError[String]]");
}

#[test]
fn select_unbound_recv_arm_ok() {
    // 不绑定臂：case ch.recv() => ...
    let (diags, _) = check_src(
        "fn f(ch: Channel[Int]):\n    select:\n        case ch.recv() => log.info(\"ready\")\n        case _ => log.info(\"none\")\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn select_arm_non_method_call() {
    // 臂操作是裸调用而非方法调用 → D0113
    let (diags, _) = check_src(
        "fn f(ch: Channel[Int]):\n    select:\n        case r = head() => log.info(\"{r}\")\n        case _ => log.info(\"none\")\n\nfn head() -> Int:\n    return 1\n",
    );
    assert!(diags.contains(&"D0113".to_string()), "{diags:?}");
}

#[test]
fn select_arm_recv_with_args() {
    // recv 带实参 → D0113（select 臂只监视无实参方法调用）
    let (diags, _) = check_src(
        "fn f(ch: Channel[Int]):\n    select:\n        case r = ch.recv(1) => log.info(\"{r}\")\n        case _ => log.info(\"none\")\n",
    );
    assert!(diags.contains(&"D0113".to_string()), "{diags:?}");
}

#[test]
fn select_arm_wrong_method_name() {
    // send 不能作为 select 臂操作 → D0113
    let (diags, _) = check_src(
        "fn f(ch: Channel[Int]):\n    select:\n        case r = ch.send(1) => log.info(\"{r}\")\n        case _ => log.info(\"none\")\n",
    );
    assert!(diags.contains(&"D0113".to_string()), "{diags:?}");
}

#[test]
fn select_arm_join_with_args() {
    // join(超时) 不入 select（join_timeout 是显式调用语义）→ D0113
    let (diags, _) = check_src(
        "fn job() -> Int:\n    return 1\n\nfn f():\n    let t = spawn job()\n    select:\n        case r = t.join(1) => log.info(\"{r}\")\n",
    );
    assert!(diags.contains(&"D0113".to_string()), "{diags:?}");
}

#[test]
fn select_arm_plain_expression() {
    // 臂操作是字面量/算术表达式 → D0113
    let (diags, _) = check_src(
        "fn f(ch: Channel[Int]):\n    select:\n        case r = 1 + 2 => log.info(\"{r}\")\n        case _ => log.info(\"none\")\n",
    );
    assert!(diags.contains(&"D0113".to_string()), "{diags:?}");
}
