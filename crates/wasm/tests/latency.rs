//! 编译延迟验收（RFC-0005 判据②硬门槛：单文件 <100ms，守住 AI 验证回路主张）
//!
//! 三档计时：
//! - emit：字节码 → wasm 模块字节（emitter::emit_module）
//! - 装配：emit + wasmtime JIT（WasmBackend::new，RFC-0005 §3 口径）
//! - 全程：parse → check → compile → emit + JIT（CLI 实际路径）
//!
//! 实测值打印到 stdout（--nocapture 可见），供 RFC 附录回填。

use std::rc::Rc;
use std::time::Instant;

use dyad_syntax::dyi::DyiRegistry;

/// 代表性程序：循环 + Int 序比较 + 递归调用 + 闭包 + 列表 + 插值（第 2 步核心子集全覆盖）
const SRC: &str = "fn fib(n: Int) -> Int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\n\nstruct P:\n    x: Int\n    y: Int\n\nfn main():\n    let xs = [1, 2, 3].map(fn(v) { v * 10 })\n    log.info(\"{xs}\")\n    let mut total = 0\n    for i in 0..10:\n        total = total + i\n    let p = P(x: total, y: fib(10))\n    log.info(\"sum={p.x} fib={p.y}\")\n";

fn dyi() -> Rc<DyiRegistry> {
    Rc::new(
        DyiRegistry::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .expect("加载 .dyi 失败"),
    )
}

#[test]
fn compile_latency_under_100ms() {
    // 全程前置段：parse + check + 字节码编译（与 wasm 装配分开计）
    let t0 = Instant::now();
    let prog = dyad_syntax::parse(SRC).expect("解析失败");
    let t_parse = t0.elapsed();

    let t1 = Instant::now();
    let compiled = Rc::new(dyad_compiler::compile(&prog).expect("编译失败"));
    let t_bc = t1.elapsed();

    // emit 单档
    let t2 = Instant::now();
    let emitted = dyad_wasm::emit_module(&compiled).expect("emit 失败");
    let t_emit = t2.elapsed();

    // 装配档（emit + wasmtime JIT）：重新 new 一次 WasmBackend（emit 在其内部重跑，
    // 计入装配档口径——对齐 RFC-0005 §3「wasmtime 全程」）
    let t3 = Instant::now();
    let _wb = dyad_wasm::WasmBackend::new(compiled.clone(), dyi()).expect("装配失败");
    let t_assemble = t3.elapsed();

    // 红线断言（硬门槛②）
    assert!(t_emit.as_millis() < 100, "emit 延迟 {t_emit:?} ≥ 100ms");
    assert!(
        t_assemble.as_millis() < 100,
        "装配延迟 {t_assemble:?} ≥ 100ms"
    );

    println!(
        "── 编译延迟实测（dyad-wasm，{SRC_LEN} 字节源码，{fns} 个 code object）──",
        SRC_LEN = SRC.len(),
        fns = compiled.code_objects.len(),
    );
    println!("parse            {t_parse:>10?}");
    println!("字节码编译        {t_bc:>10?}");
    println!("wasm emit        {t_emit:>10?}");
    println!("emit + JIT 装配   {t_assemble:>10?}");
    println!(
        "全程（不含 parse/check 的 CLI 前置语义层）= 字节码 + 装配 {:.1?}",
        t_bc + t_assemble
    );
    let _ = emitted; // 只为持有 emit 结果引用期
}
