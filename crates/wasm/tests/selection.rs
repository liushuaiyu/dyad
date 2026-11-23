//! RFC-0005 选型实测：wasmtime JIT 编译延迟（opt speed / none）vs wasmi 翻译
//! 延迟 vs native 装配，同一 hello 程序对齐口径。判据：wasmtime 编译延迟
//! <100ms（验收③红线，作为断言纳入常规回归）；wasmi 仅作对照（纯解释执行，
//! 若入选则加速比判据不适用）。
//!
//! 手动复跑（release 口径，与 RFC 附录数据同源）：
//!   cargo test --release -p dyad-wasm --test selection -- --nocapture

use std::rc::Rc;
use std::time::Instant;

use dyad_syntax::dyi::DyiRegistry;

fn hello_compiled() -> (Rc<dyad_compiler::CompiledProgram>, Rc<DyiRegistry>) {
    let src = "fn main() -> Int:\n    return 40 + 2\n";
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let dyi = Rc::new(
        DyiRegistry::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .expect("加载 .dyi 失败"),
    );
    (Rc::new(compiled), dyi)
}

// [debug] 临时二分用例已删（定位完成：spec unreachable 不跨块传播 + h_match_bare 无 sp）

#[test]
fn selection_latency_report() {
    let (prog, dyi) = hello_compiled();
    let t = Instant::now();
    let emitted = dyad_wasm::emit_module(&prog).expect("emit 失败");
    let emit_us = t.elapsed().as_secs_f64() * 1e6;
    println!("wasm emitter emit           {:>10.0} µs", emit_us);
    println!("wasm 模块体积               {:>10} B", emitted.wasm.len());

    // wasmtime JIT：opt speed（默认档位）
    let mut cfg = wasmtime::Config::new();
    cfg.cranelift_opt_level(wasmtime::OptLevel::Speed);
    let engine = wasmtime::Engine::new(&mut cfg).expect("engine 失败");
    let mut samples = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        wasmtime::Module::new(&engine, &emitted.wasm).expect("wasmtime 编译失败");
        samples.push(t.elapsed().as_secs_f64() * 1e6);
    }
    let speed_us = samples.iter().cloned().fold(f64::INFINITY, f64::min);
    println!(
        "wasmtime JIT (opt speed)    {:>10.0} µs（5 轮取最小）",
        speed_us
    );
    assert!(
        speed_us < 100_000.0,
        "wasmtime 编译延迟 {:.0}µs 超 100ms 红线（验收③）",
        speed_us
    );

    // wasmtime JIT：opt none（红线超限时降低档位的兜底路径）
    let mut cfg0 = wasmtime::Config::new();
    cfg0.cranelift_opt_level(wasmtime::OptLevel::None);
    let engine0 = wasmtime::Engine::new(&mut cfg0).expect("engine 失败");
    let t = Instant::now();
    wasmtime::Module::new(&engine0, &emitted.wasm).expect("wasmtime 编译失败");
    let none_us = t.elapsed().as_secs_f64() * 1e6;
    println!("wasmtime JIT (opt none)     {:>10.0} µs", none_us);

    // wasmi 翻译（验证 + 内部表示构建，无机器码生成）
    let wengine = wasmi::Engine::default();
    let t = Instant::now();
    let _ = wasmi::Module::new(&wengine, &emitted.wasm[..]).expect("wasmi 编译失败");
    let wasmi_us = t.elapsed().as_secs_f64() * 1e6;
    println!("wasmi 翻译                  {:>10.0} µs", wasmi_us);

    // native 装配（既有基线：1.3~2.3ms 量级）
    let t = Instant::now();
    let _ = dyad_native::NativeBackend::new(prog.clone(), dyi.clone()).expect("native 装配失败");
    let native_us = t.elapsed().as_secs_f64() * 1e6;
    println!("native 装配（emit+JIT 全程）{:>10.0} µs", native_us);

    println!(
        "\n判据（RFC-0005 验收③）：wasmtime 编译延迟 <100ms（实测 {:.2}ms ✅）；\
wasmi 仅对照（解释执行，加速比判据不适用）。",
        speed_us / 1000.0
    );
}
