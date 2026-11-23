//! 基准测试：解释器（树遍历） vs 字节码 VM 的执行耗时对照。
//!
//! 默认 `#[ignore]`（CI 不跑计时测试），手动执行：
//!   cargo test -p dyad-vm --test bench -- --ignored --nocapture
//!
//! 指标口径（docs/基准测试_v0.md）：
//! - 加速比 = interp 耗时 / vm 耗时（多次取最小值，降低调度/抖动噪声）
//! - 决策 #17 复评判据：VM 相对原生机器码的开销占比 > 30% 时优先评估 Cranelift

use std::rc::Rc;
use std::time::Instant;

use dyad_interp::Interp;
use dyad_vm::Vm;

/// 基准程序：解释密集、纯计算、无 IO，结果确定性（interp/vm 语义已 parity 锁定）
const PROGRAMS: &[(&str, &str)] = &[
    (
        "loop_sum（5 万次循环累加 + 整除）",
        "fn main() -> Int:\n    let mut total = 0\n    for i in 0..50000:\n        total = total + i / 7\n    return total\n",
    ),
    (
        "fib(20)（递归调用 ~1.4 万次）",
        "fn fib(n: Int) -> Int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n\nfn main() -> Int:\n    return fib(20)\n",
    ),
    (
        "map_closure（2000 轮 × 8 元素闭包映射）",
        "fn main() -> Int:\n    let xs = [1, 2, 3, 4, 5, 6, 7, 8]\n    let mut total = 0\n    for i in 0..2000:\n        let ys = xs.map(fn(v) { v * 2 + i })\n        total = total + ys.len()\n    return total\n",
    ),
    (
        "interpolation（3000 轮字符串插值）",
        "fn main() -> Int:\n    let mut total = 0\n    for i in 0..3000:\n        let s = \"item {i} at {i * 2}\"\n        total = total + s.len()\n    return total\n",
    ),
];

/// 同一程序重复 runs 次，返回最短耗时（微秒）——最小值对环境抖动最不敏感
fn time_min<F: FnMut()>(mut f: F, runs: usize) -> u128 {
    let mut best = u128::MAX;
    for _ in 0..runs {
        let t = Instant::now();
        f();
        let us = t.elapsed().as_micros();
        if us < best {
            best = us;
        }
    }
    best
}

fn interp_bench(src: &str, runs: usize) -> u128 {
    time_min(
        || {
            let prog = dyad_syntax::parse(src).expect("解析失败");
            let mut it = Interp::new(&prog);
            let r = it.run().expect("interp 运行失败");
            assert!(matches!(r, dyad_interp::RunOutcome::Done(_)));
        },
        runs,
    )
}

fn vm_bench(src: &str, runs: usize) -> u128 {
    time_min(
        || {
            let prog = dyad_syntax::parse(src).expect("解析失败");
            let compiled = dyad_compiler::compile(&prog).expect("编译失败");
            let mut vm = Vm::new(Rc::new(compiled));
            let r = vm.run().expect("vm 运行失败");
            assert!(matches!(r, dyad_interp::RunOutcome::Done(_)));
        },
        runs,
    )
}

#[test]
#[ignore = "计时基准，手动跑：cargo test -p dyad-vm --test bench -- --ignored --nocapture"]
fn bench_interp_vs_vm() {
    const RUNS: usize = 5;
    println!(
        "\n{:<38} {:>12} {:>12} {:>10}",
        "程序", "interp(µs)", "vm(µs)", "加速比"
    );
    println!("{}", "-".repeat(76));
    for (name, src) in PROGRAMS {
        let ti = interp_bench(src, RUNS);
        let tv = vm_bench(src, RUNS);
        let speedup = ti as f64 / tv as f64;
        println!(
            "{:<38} {:>12} {:>12} {:>9.2}x",
            name,
            ti.to_string(),
            tv.to_string(),
            speedup
        );
    }
    println!("\n注：计时含 parse/compile 前端（同一口径计入两后端，可忽略量级差异）。");
}
