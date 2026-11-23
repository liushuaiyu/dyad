//! 原生基线基准：测算 Cranelift native 后端的预期收益上限（决策 #17 复评 / RFC-0004 证据）。
//!
//! 默认 `#[ignore]`（CI 不跑计时测试），手动执行：
//!   cargo test --release -p dyad-vm --test bench_native -- --ignored --nocapture
//!
//! 三层对照（同一程序集，docs/基准测试_v0.md 的四程序）：
//! - vm            当前字节码 VM（含 parse/compile 前端，与 bench.rs 同口径）
//! - value         值表示不变（Value 枚举 + Rc<RefCell>）的直线原生代码：无 dispatch 循环、
//!                 无栈机，Int 运算走静态类型特化快路径（ Dyad 是静态类型，原生后端可特化），
//!                 容器/Rc 与 interp 共用——**Cranelift 后端（值表示不变）收益的理论上限代理**
//! - value_shared  仅消除 dispatch、运算仍走 apply_binop 动态实现——**只换后端不做类型特化的下限代理**
//! - raw           纯 Rust 原生类型（i64/Vec/String）——机器码绝对余量（需值表示特化才能触及）
//!
//! 判据（决策 #17 / RFC-0004）：vm/value ≥ 3x → Cranelift 立项；否则维持字节码 VM 到 v1.0。

use std::cell::RefCell;
use std::cmp::Ordering;
use std::hint::black_box;
use std::rc::Rc;
use std::time::Instant;

use dyad_interp::{apply_binop, display, Value, VmClosureVal};
use dyad_syntax::ast::BinOp;

// ── 基准程序集（与 bench.rs 逐字一致）────────────────────────

const LOOP_SUM: &str =
    "fn main() -> Int:\n    let mut total = 0\n    for i in 0..50000:\n        total = total + i / 7\n    return total\n";
const FIB: &str =
    "fn fib(n: Int) -> Int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n\nfn main() -> Int:\n    return fib(20)\n";
const MAP_CLOSURE: &str =
    "fn main() -> Int:\n    let xs = [1, 2, 3, 4, 5, 6, 7, 8]\n    let mut total = 0\n    for i in 0..2000:\n        let ys = xs.map(fn(v) { v * 2 + i })\n        total = total + ys.len()\n    return total\n";
const INTERPOLATION: &str =
    "fn main() -> Int:\n    let mut total = 0\n    for i in 0..3000:\n        let s = \"item {i} at {i * 2}\"\n        total = total + s.len()\n    return total\n";

// ── 计时工具 ─────────────────────────────────────────────────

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

fn ok(e: Result<Value, dyad_interp::Flow>) -> Value {
    match e {
        Ok(v) => v,
        Err(_) => unreachable!("基准程序无运行时错误"),
    }
}

/// 结果对齐辅助：四程序返回值均为 Int
fn as_int(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        other => panic!("期望 Int，得到 {}", display(other)),
    }
}

// ── raw：纯 Rust 原生类型（机器码绝对余量）────────────────────

fn raw_loop_sum() -> i64 {
    let mut total: i64 = 0;
    for i in 0..black_box(50000i64) {
        total += black_box(i) / 7;
    }
    black_box(total)
}

fn raw_fib(n: i64) -> i64 {
    if n < 2 {
        return n;
    }
    raw_fib(n - 1) + raw_fib(n - 2)
}

fn raw_map_closure() -> usize {
    let xs: Vec<i64> = vec![black_box(1), 2, 3, 4, 5, 6, 7, 8];
    let mut total = 0usize;
    for i in 0..black_box(2000i64) {
        let ys: Vec<i64> = xs.iter().map(|&v| v * 2 + black_box(i)).collect();
        total += black_box(ys.len());
    }
    black_box(total)
}

fn raw_interpolation() -> usize {
    let mut total = 0usize;
    for i in 0..black_box(3000i64) {
        let s = format!("item {} at {}", black_box(i), black_box(i) * 2);
        total += black_box(s.len());
    }
    black_box(total)
}

// ── value：值表示不变 + 静态类型特化（Cranelift 上限代理）──────
//
// 与原生后端同构：局部变量仍是 Value（64 字节枚举、Rc 容器共享语义不变），
// 但运算按静态类型走 Int 快路径（checker 已知类型 → 原生后端可特化），无 dispatch、无栈机。

#[inline]
fn vadd(l: &Value, r: &Value) -> Value {
    match (l, r) {
        (Value::Int(a), Value::Int(b)) => Value::Int(a + b),
        _ => ok(apply_binop(BinOp::Add, l, r)),
    }
}

#[inline]
fn vsub(l: &Value, r: &Value) -> Value {
    match (l, r) {
        (Value::Int(a), Value::Int(b)) => Value::Int(a - b),
        _ => ok(apply_binop(BinOp::Sub, l, r)),
    }
}

#[inline]
fn vmul(l: &Value, r: &Value) -> Value {
    match (l, r) {
        (Value::Int(a), Value::Int(b)) => Value::Int(a * b),
        _ => ok(apply_binop(BinOp::Mul, l, r)),
    }
}

#[inline]
fn vdiv(l: &Value, r: &Value) -> Value {
    match (l, r) {
        (Value::Int(a), Value::Int(b)) => Value::Int(a / b),
        _ => ok(apply_binop(BinOp::Div, l, r)),
    }
}

fn value_loop_sum() -> Value {
    let mut total = Value::Int(0);
    for i in 0..black_box(50000i64) {
        let iv = Value::Int(black_box(i));
        let q = vdiv(&iv, &Value::Int(7)); // i / 7
        total = vadd(&total, &q); // total + (i / 7)
    }
    black_box(total)
}

/// 仅消除 dispatch（不做类型特化）：运算全部走 apply_binop 动态实现——下限代理
fn value_loop_sum_shared() -> Value {
    let mut total = Value::Int(0);
    for i in 0..black_box(50000i64) {
        let iv = Value::Int(black_box(i));
        let q = ok(apply_binop(BinOp::Div, &iv, &Value::Int(7)));
        total = ok(apply_binop(BinOp::Add, &total, &q));
    }
    black_box(total)
}

fn value_fib(n: &Value) -> Value {
    let two = Value::Int(2);
    if num_lt(n, &two) {
        return n.clone();
    }
    let one = Value::Int(1);
    let a = vsub(n, &one); // n - 1
    let r1 = value_fib(&a);
    let b = vsub(n, &two); // n - 2
    let r2 = value_fib(&b);
    vadd(&r1, &r2)
}

#[inline]
fn num_lt(a: &Value, b: &Value) -> bool {
    // 原生后端对 Int<Int 的特化形态（fallback 走 interp 共享的 num_cmp）
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x < y,
        _ => dyad_interp::num_cmp(a, b) == Some(Ordering::Less),
    }
}

fn value_map_closure() -> i64 {
    // xs = [1..8]，List Rc 共享语义与 VM 一致
    let xs = Value::List(Rc::new(RefCell::new(
        (1..=8i64).map(Value::Int).collect::<Vec<_>>(),
    )));
    let mut total: i64 = 0;
    for i in 0..black_box(2000i64) {
        // 每轮闭包对象分配（对齐 MakeClosure：Rc 分配 + 捕获快照）
        let closure = Rc::new(VmClosureVal {
            code_idx: 0,
            captures: vec![Value::Int(black_box(i))],
        });
        let cap = &closure.captures[0];
        let ys: Vec<Value> = match &xs {
            Value::List(items) => items
                .borrow()
                .iter()
                .map(|v| {
                    let a = vmul(v, &Value::Int(2)); // v * 2
                    vadd(&a, cap) // + i
                })
                .collect(),
            _ => unreachable!(),
        };
        let list = Value::List(Rc::new(RefCell::new(ys)));
        if let Value::List(l) = &list {
            total += l.borrow().len() as i64; // ys.len()
        }
    }
    total
}

fn value_interpolation() -> usize {
    let mut total = 0usize;
    for i in 0..black_box(3000i64) {
        // 插值组装与 VM 同构：字面量段 push_str + 值段走 display
        let mut s = String::new();
        s.push_str("item ");
        s.push_str(&display(&Value::Int(black_box(i))));
        s.push_str(" at ");
        s.push_str(&display(&Value::Int(black_box(i) * 2)));
        total += black_box(s.len());
    }
    black_box(total)
}

// ── vm：当前字节码 VM（bench.rs 同口径，含 parse/compile）──────

fn vm_time(src: &str, runs: usize) -> u128 {
    time_min(
        || {
            let prog = dyad_syntax::parse(src).expect("解析失败");
            let compiled = dyad_compiler::compile(&prog).expect("编译失败");
            let mut vm = dyad_vm::Vm::new(Rc::new(compiled));
            let r = vm.run().expect("vm 运行失败");
            assert!(matches!(r, dyad_interp::RunOutcome::Done(_)));
        },
        runs,
    )
}

// ── 主测试 ───────────────────────────────────────────────────

#[test]
#[ignore = "计时基准，手动跑：cargo test --release -p dyad-vm --test bench_native -- --ignored --nocapture"]
fn bench_native_ceiling() {
    const VM_RUNS: usize = 5; // 慢侧少跑取最小值（与 bench.rs 同口径）
    const FAST_RUNS: usize = 50; // 原生侧快，多跑降抖动

    // 预热 + 正确性对齐（value/raw 与 vm 结果一致才计时）
    {
        let pv = dyad_syntax::parse(LOOP_SUM).unwrap();
        let c = dyad_compiler::compile(&pv).unwrap();
        let mut vm = dyad_vm::Vm::new(Rc::new(c));
        let vm_v = match vm.run().unwrap() {
            dyad_interp::RunOutcome::Done(v) => v,
            _ => panic!(),
        };
        assert_eq!(
            as_int(&value_loop_sum()),
            as_int(&vm_v),
            "loop_sum 三层结果不一致"
        );
        assert_eq!(as_int(&value_loop_sum_shared()), as_int(&vm_v));
        assert_eq!(raw_loop_sum(), as_int(&vm_v));

        let pv = dyad_syntax::parse(FIB).unwrap();
        let c = dyad_compiler::compile(&pv).unwrap();
        let mut vm = dyad_vm::Vm::new(Rc::new(c));
        let vm_v = match vm.run().unwrap() {
            dyad_interp::RunOutcome::Done(v) => v,
            _ => panic!(),
        };
        let n = Value::Int(20);
        assert_eq!(as_int(&value_fib(&n)), as_int(&vm_v), "fib 三层结果不一致");
        assert_eq!(raw_fib(black_box(20)), as_int(&vm_v));

        let pv = dyad_syntax::parse(MAP_CLOSURE).unwrap();
        let c = dyad_compiler::compile(&pv).unwrap();
        let mut vm = dyad_vm::Vm::new(Rc::new(c));
        let vm_v = match vm.run().unwrap() {
            dyad_interp::RunOutcome::Done(v) => v,
            _ => panic!(),
        };
        assert_eq!(value_map_closure(), as_int(&vm_v), "map_closure 结果不一致");
        assert_eq!(raw_map_closure() as i64, as_int(&vm_v));

        let pv = dyad_syntax::parse(INTERPOLATION).unwrap();
        let c = dyad_compiler::compile(&pv).unwrap();
        let mut vm = dyad_vm::Vm::new(Rc::new(c));
        let vm_v = match vm.run().unwrap() {
            dyad_interp::RunOutcome::Done(v) => v,
            _ => panic!(),
        };
        assert_eq!(
            value_interpolation() as i64,
            as_int(&vm_v),
            "interpolation 结果不一致"
        );
        assert_eq!(raw_interpolation() as i64, as_int(&vm_v));
    }

    let cases: Vec<(&str, &str, u128, u128, u128, Option<u128>)> = vec![
        (
            "loop_sum（5 万次循环累加+整除）",
            LOOP_SUM,
            vm_time(LOOP_SUM, VM_RUNS),
            time_min(
                || {
                    value_loop_sum();
                },
                FAST_RUNS,
            ),
            time_min(
                || {
                    raw_loop_sum();
                },
                FAST_RUNS,
            ),
            Some(time_min(
                || {
                    value_loop_sum_shared();
                },
                FAST_RUNS,
            )),
        ),
        (
            "fib(20)（递归 ~2.2 万次调用）",
            FIB,
            vm_time(FIB, VM_RUNS),
            time_min(
                || {
                    let n = Value::Int(20);
                    value_fib(&n);
                },
                FAST_RUNS,
            ),
            time_min(
                || {
                    raw_fib(black_box(20));
                },
                FAST_RUNS,
            ),
            None,
        ),
        (
            "map_closure（2000 轮 × 8 元素闭包映射）",
            MAP_CLOSURE,
            vm_time(MAP_CLOSURE, VM_RUNS),
            time_min(
                || {
                    value_map_closure();
                },
                FAST_RUNS,
            ),
            time_min(
                || {
                    raw_map_closure();
                },
                FAST_RUNS,
            ),
            None,
        ),
        (
            "interpolation（3000 轮字符串插值）",
            INTERPOLATION,
            vm_time(INTERPOLATION, VM_RUNS),
            time_min(
                || {
                    value_interpolation();
                },
                FAST_RUNS,
            ),
            time_min(
                || {
                    raw_interpolation();
                },
                FAST_RUNS,
            ),
            None,
        ),
    ];

    println!(
        "\n{:<36} {:>9} {:>9} {:>9} {:>10} {:>10} {:>8}",
        "程序", "vm(µs)", "value", "shared", "raw", "vm/value", "vm/raw"
    );
    println!("{}", "-".repeat(96));
    for (name, src, tv, tval, traw, tshared) in &cases {
        let _ = src;
        let shared_col = tshared.map(|t| t.to_string()).unwrap_or_else(|| "-".into());
        println!(
            "{:<36} {:>9} {:>9} {:>9} {:>10} {:>9.1}x {:>7.0}x",
            name,
            tv.to_string(),
            tval.to_string(),
            shared_col,
            traw.to_string(),
            *tv as f64 / *tval as f64,
            *tv as f64 / *traw as f64,
        );
    }
    println!(
        "\n判据：vm/value ≥ 3x → Cranelift（值表示不变）立项；raw 列为值表示特化后的绝对余量。"
    );
    println!(
        "注：vm 计时含 parse/compile 前端（与 bench.rs 同口径）；value/raw 为纯计算体，不含前端。"
    );
}
