//! RFC-0005 第 4 步验收基准：四基准 wasm vs VM 加速比 + 编译延迟。
//!
//! 程序集与 crates/native/tests/bench.rs / docs/基准测试_v0.md 逐字一致：
//! loop_sum / fib(20) / map_closure / interpolation。
//!
//! 口径（对齐 RFC-0005 §5 定案）：
//! - 加速比 = 编译一次、纯执行计时：VM 侧每轮新建 Vm（parse/compile 移出计时）；
//!   wasm 侧复用 WasmBackend::run（emit+JIT 在 new 时一次完成，计时外），
//!   logs 每轮清空
//! - 编译延迟 = WasmBackend::new 全程（emit + wasmtime JIT，判据②硬门槛 <100ms）
//! - **加速比为软指标（RFC-0005 §5 定案）：只实测记录进 RFC 附录，不作回退判据**——
//!   wasm 主场景是浏览器/边缘部署，Call 已直调 wasm 化、闭包（CallIndirect）/
//!   方法（CallMethod）经 shim 重入 wasm（Phase 3 生态，RFC-0005 附录 D bis/D ter）：
//!   被调函数体全程 wasm 执行，残余 host 边界为一次绑定/分派往返 + 内建调用，
//!   与 vm 的比较口径仍受此支配，非 lowering 质量问题；与 RFC-0004 附录 B
//!   map_closure 的架构边界同理。本测试不断言 ≥3x。
//!
//! 手动执行（release 才有意义）：
//!   cargo test --release -p dyad-wasm --test bench -- --ignored --nocapture

use std::rc::Rc;
use std::time::Instant;

use dyad_compiler::CompiledProgram;
use dyad_interp::{display, RunOutcome};
use dyad_syntax::dyi::DyiRegistry;
use dyad_vm::Vm;
use dyad_wasm::WasmBackend;

// ── 基准程序集（与 native/tests/bench.rs 逐字一致）──────────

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

// ── 工具（对齐 native bench 同口径）──────────────────────────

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
#[ignore = "计时基准，手动跑：cargo test --release -p dyad-wasm --test bench -- --ignored --nocapture"]
fn bench_wasm_vs_vm() {
    const VM_RUNS: usize = 5; // 慢侧少跑取最小值（native bench 同口径）
    const WASM_RUNS: usize = 50; // 快侧多跑降抖动

    println!(
        "\n{:<34} {:>10} {:>10} {:>9} {:>10}",
        "程序", "vm(µs)", "wasm(µs)", "加速比", "编译(ms)"
    );
    println!("{}", "-".repeat(80));

    for (name, src) in PROGRAMS {
        let prog = compile_prog(src);
        let vm_us = vm_time(&prog, VM_RUNS);

        // 编译延迟：WasmBackend::new 全程（判据②）
        let t = Instant::now();
        let mut wb = WasmBackend::new(prog.clone(), dyi_empty()).expect("wasm 装配失败");
        let compile_us = t.elapsed().as_micros();

        // 预热 + 结果对齐（wasm 与 vm 返回值一致才计时）
        let r = wb.run().expect("wasm 运行失败");
        let v = match r {
            RunOutcome::Done(v) => v,
            _ => panic!("wasm 结果异常"),
        };
        let mut vm_ref = Vm::new(prog.clone());
        let vm_v = match vm_ref.run().expect("vm 运行失败") {
            RunOutcome::Done(v) => v,
            _ => panic!(),
        };
        assert_eq!(as_int(&v), as_int(&vm_v), "{name} 结果不一致");

        // wasm 纯执行计时（复用后端，logs 清空避免累积）
        let wasm_us = time_min(
            || {
                let r = wb.run().expect("wasm 运行失败");
                assert!(matches!(r, RunOutcome::Done(_)));
                wb.logs_mut().clear();
            },
            WASM_RUNS,
        );

        let ratio = vm_us as f64 / wasm_us as f64;
        println!(
            "{:<34} {:>10} {:>10} {:>8.2}x {:>10.2}",
            name,
            vm_us.to_string(),
            wasm_us.to_string(),
            ratio,
            compile_us as f64 / 1000.0,
        );
        // 判据②硬门槛：编译延迟 <100ms（加速比不断言——软指标，§5 定案）
        assert!(
            compile_us < 100_000,
            "{name} 编译延迟 {} µs 超出判据②",
            compile_us
        );
    }

    println!(
        "\n口径（RFC-0005 §5 定案）：加速比为软指标——Call 已直调 wasm 化（附录 D bis）、\
闭包/方法经 shim 重入 wasm（附录 D ter），残余 host 边界为一次绑定/分派往返 + 内建调用，\
只实测记录进 RFC 附录，不作回退判据；编译延迟 <100ms 为判据②硬门槛。"
    );
}
