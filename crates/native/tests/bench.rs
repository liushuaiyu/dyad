//! RFC-0004 验收基准：四基准 native vs VM 加速比 + 单文件编译延迟。
//!
//! 程序集与 docs/基准测试_v0.md / crates/vm/tests/bench_native.rs 逐字一致：
//! loop_sum / fib(20) / map_closure / interpolation。
//!
//! 口径（对齐验收①③拆分 + 第 4 步修订口径决策）：
//! - 加速比 = 编译一次、纯执行计时：VM 侧每轮新建 Vm（parse/compile 移出计时）；
//!   native 侧复用 NativeBackend::run（compile_all 在装配时一次完成，计时外），
//!   logs 每轮清空——编译延迟单独按验收③测量（<100ms）
//! - 编译延迟 = NativeBackend::new 全程（含 probe_layout + compile_all + Rt 装配）
//! - 验收判据（修订口径，RFC-0004 附录留痕）：计算/调用密集基准 loop_sum、fib、
//!   interpolation ≥3x 为硬门槛；map_closure 为架构边界（闭包体执行链受共享服务
//!   bind_call/call_buf 每调用开销约束），仅记录实测数据，不作为回退判据
//!
//! 手动执行（release 才有意义）：
//!   cargo test --release -p dyad-native --test bench -- --ignored --nocapture

use std::rc::Rc;
use std::time::Instant;

use dyad_compiler::CompiledProgram;
use dyad_interp::{display, RunOutcome};
use dyad_native::NativeBackend;
use dyad_syntax::dyi::DyiRegistry;
use dyad_vm::Vm;

// ── 基准程序集（与 vm/tests/bench_native.rs 逐字一致）──────────

const LOOP_SUM: &str =
    "fn main() -> Int:\n    let mut total = 0\n    for i in 0..50000:\n        total = total + i / 7\n    return total\n";
const FIB: &str =
    "fn fib(n: Int) -> Int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n\nfn main() -> Int:\n    return fib(20)\n";
const MAP_CLOSURE: &str =
    "fn main() -> Int:\n    let xs = [1, 2, 3, 4, 5, 6, 7, 8]\n    let mut total = 0\n    for i in 0..2000:\n        let ys = xs.map(fn(v) { v * 2 + i })\n        total = total + ys.len()\n    return total\n";
const INTERPOLATION: &str =
    "fn main() -> Int:\n    let mut total = 0\n    for i in 0..3000:\n        let s = \"item {i} at {i * 2}\"\n        total = total + s.len()\n    return total\n";

const PROGRAMS: [(&str, &str); 4] = [
    ("loop_sum（5 万次循环累加+整除）", LOOP_SUM),
    ("fib(20)（递归 ~2.2 万次调用）", FIB),
    ("map_closure（2000 轮 × 8 元素闭包映射）", MAP_CLOSURE),
    ("interpolation（3000 轮字符串插值）", INTERPOLATION),
];

/// 修订口径：map_closure 为架构边界（仅记录，不作硬门槛），其余 ≥3x 硬门槛
const BOUNDARY: [&str; 1] = ["map_closure（2000 轮 × 8 元素闭包映射）"];

// ── 工具 ─────────────────────────────────────────────────────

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

fn as_int(v: &dyad_interp::Value) -> i64 {
    match v {
        dyad_interp::Value::Int(n) => *n,
        other => panic!("期望 Int，得到 {}", display(other)),
    }
}

fn compile_prog(src: &str) -> Rc<CompiledProgram> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    Rc::new(dyad_compiler::compile(&prog).expect("编译失败"))
}

fn dyi_empty() -> Rc<DyiRegistry> {
    Rc::new(
        DyiRegistry::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .expect("加载 .dyi 失败"),
    )
}

/// VM 侧纯执行计时（每轮新建 Vm，编译移出计时）
fn vm_time(prog: &Rc<CompiledProgram>, runs: usize) -> u128 {
    time_min(
        || {
            let mut vm = Vm::new(prog.clone());
            let r = vm.run().expect("vm 运行失败");
            assert!(matches!(r, RunOutcome::Done(_)));
        },
        runs,
    )
}

// ── 主测试 ───────────────────────────────────────────────────

#[test]
#[ignore = "计时基准，手动跑：cargo test --release -p dyad-native --test bench -- --ignored --nocapture"]
fn bench_native_vs_vm() {
    const VM_RUNS: usize = 5; // 慢侧少跑取最小值（bench_native 同口径）
    const NATIVE_RUNS: usize = 50; // 快侧多跑降抖动

    let mut all_ok = true;
    println!(
        "\n{:<34} {:>10} {:>10} {:>9} {:>10} {:>8}",
        "程序", "vm(µs)", "native(µs)", "加速比", "编译(ms)", "≥3x?"
    );
    println!("{}", "-".repeat(90));

    for (name, src) in PROGRAMS {
        let prog = compile_prog(src);
        let vm_us = vm_time(&prog, VM_RUNS);

        // 编译延迟：NativeBackend::new 全程（验收③）
        let t = Instant::now();
        let mut nb = NativeBackend::new(prog.clone(), dyi_empty()).expect("native 装配失败");
        let compile_us = t.elapsed().as_micros();

        // 预热 + 结果对齐（native 与 vm 返回值一致才计时）
        let r = nb.run().expect("native 运行失败");
        let v = match r {
            RunOutcome::Done(v) => v,
            _ => panic!("native 结果异常"),
        };
        let mut vm_ref = Vm::new(prog.clone());
        let vm_v = match vm_ref.run().expect("vm 运行失败") {
            RunOutcome::Done(v) => v,
            _ => panic!(),
        };
        assert_eq!(as_int(&v), as_int(&vm_v), "{name} 结果不一致");

        // native 纯执行计时（复用后端，logs 清空避免累积）
        let native_us = time_min(
            || {
                let r = nb.run().expect("native 运行失败");
                assert!(matches!(r, RunOutcome::Done(_)));
                nb.logs_mut().clear();
            },
            NATIVE_RUNS,
        );

        let ratio = vm_us as f64 / native_us as f64;
        let is_boundary = BOUNDARY.contains(&name);
        let pass = ratio >= 3.0 || is_boundary;
        if !pass {
            all_ok = false;
        }
        println!(
            "{:<34} {:>10} {:>10} {:>8.2}x {:>10.2} {:>8}",
            name,
            vm_us.to_string(),
            native_us.to_string(),
            ratio,
            compile_us as f64 / 1000.0,
            if is_boundary {
                "边界"
            } else if pass {
                "PASS"
            } else {
                "FAIL"
            },
        );
    }

    println!(
        "\n判据（RFC-0004 验收 + 修订口径）：loop_sum/fib/interpolation 加速比 ≥3x 硬门槛；\
map_closure 架构边界（bind_call/call_buf 共享服务每调用开销）仅记录；编译延迟 <100ms 单列验收③。"
    );
    assert!(all_ok, "存在未达 ≥3x 硬门槛的基准（见上表）");
}

#[test]
#[ignore = "计时验收，手动跑：cargo test --release -p dyad-native --test bench -- --ignored --nocapture"]
fn bench_compile_latency() {
    // 验收③：单文件编译 <100ms（守住 AI 验证回路主张）
    for (name, src) in PROGRAMS {
        let prog = compile_prog(src);
        let t = Instant::now();
        let _nb = NativeBackend::new(prog, dyi_empty()).expect("native 装配失败");
        let ms = t.elapsed().as_micros() as f64 / 1000.0;
        println!("{:<34} 编译 {:.2} ms（<100ms：{}）", name, ms, ms < 100.0);
        assert!(ms < 100.0, "{name} 编译延迟 {ms} ms 超出验收③（<100ms）");
    }
}
