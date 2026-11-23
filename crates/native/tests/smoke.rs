//! RFC-0004 冒烟测试：native 后端 vs interp 输出一致（parity 基准）。
//! - 第 1 步子集：循环累加整除 7 的和
//! - 第 2 步子集：fib 直接调用递归（Call）+ map 闭包（MakeClosure/MakeList/CallMethod）
//!   （源码取自 crates/vm/tests/bench.rs，两套后端跑同一程序）

use std::rc::Rc;

use dyad_interp::{value_eq, RunOutcome, Value};
use dyad_native::NativeBackend;
use dyad_syntax::dyi::DyiRegistry;

const LOOP_SUM: &str =
    "fn main() -> Int:\n    let mut total = 0\n    for i in 0..50000:\n        total = total + i / 7\n    return total\n";

// crates/vm/tests/bench.rs 原文
const FIB: &str = "fn fib(n: Int) -> Int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n\nfn main() -> Int:\n    return fib(20)\n";

const MAP_CLOSURE: &str = "fn main() -> Int:\n    let xs = [1, 2, 3, 4, 5, 6, 7, 8]\n    let mut total = 0\n    for i in 0..2000:\n        let ys = xs.map(fn(v) { v * 2 + i })\n        total = total + ys.len()\n    return total\n";

fn interp_run(src: &str) -> Value {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    match it.run().expect("interp 运行失败") {
        RunOutcome::Done(v) => v,
        other => panic!("interp 非 Done 结束：{other:?}"),
    }
}

fn native_run(src: &str) -> Value {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let dyi = Rc::new(
        DyiRegistry::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .expect("加载 .dyi 失败"),
    );
    let mut nb = NativeBackend::new(Rc::new(compiled), dyi).expect("native 装配失败");
    match nb.run().expect("native 运行失败") {
        RunOutcome::Done(v) => v,
        other => panic!("native 非 Done 结束：{other:?}"),
    }
}

#[test]
fn native_loop_sum_matches_interp() {
    let expected = interp_run(LOOP_SUM);
    let got = native_run(LOOP_SUM);
    assert!(
        value_eq(&got, &expected),
        "native 与 interp 不一致：{got:?} vs {expected:?}"
    );
}

#[test]
fn native_fib_matches_interp() {
    // Call 直接调用 + 递归 + arena 分段帧缓冲（fib(20) = 6765）
    let expected = interp_run(FIB);
    let got = native_run(FIB);
    assert!(
        value_eq(&got, &expected),
        "fib parity 失败：native={got:?}, interp={expected:?}"
    );
    assert!(matches!(got, Value::Int(6765)));
}

#[test]
fn native_map_closure_matches_interp() {
    // MakeList + MakeClosure（捕获 i）+ CallMethod(map → VM 解释闭包体/len)
    let expected = interp_run(MAP_CLOSURE);
    let got = native_run(MAP_CLOSURE);
    assert!(
        value_eq(&got, &expected),
        "map_closure parity 失败：native={got:?}, interp={expected:?}"
    );
    assert!(matches!(got, Value::Int(16000)));
}
