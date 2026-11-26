//! 临时调试：最小用例 validation 定位（诊断后删除）

/// 有 hang 风险的运行用例：外壳用 timeout 控制
fn run_wasm(src: &str) {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let dyi = std::rc::Rc::new(
        dyad_syntax::dyi::DyiRegistry::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .expect("加载 .dyi 失败"),
    );
    let mut wb = dyad_wasm::WasmBackend::new(std::rc::Rc::new(compiled), dyi).expect("装配失败");
    match wb.run() {
        Ok(r) => println!("outcome: {r:?} logs={:?}", wb.logs()),
        Err(e) => println!("err: {e}"),
    }
}

#[test]
fn run_no_log() {
    run_wasm(
        "fn main() -> Int:\n    let mut total = 0\n    for i in 0..0:\n        total = total + i\n    return total\n",
    );
}

#[test]
fn run_with_log() {
    run_wasm(
        "fn main() -> Int:\n    let mut total = 0\n    for i in 0..3:\n        total = total + i\n    log.info(\"{total}\")\n    return total\n",
    );
}

#[test]
fn dump_artifact() {
    let bytes = match std::fs::read("/tmp/dyad-wasm-cli/main.wasm") {
        Ok(b) => b,
        Err(_) => return, // 无产物时跳过（scratch 调试用，不阻塞测试套件）
    };
    let mut result = String::new();
    wasmprinter::Config::new()
        .print_offsets(true)
        .print(&bytes, &mut wasmprinter::PrintFmtWrite(&mut result))
        .expect("打印失败");
    println!("════ WAT（main.wasm）════\n{result}");
    let engine = wasmtime::Engine::default();
    if let Err(e) = wasmtime::Module::new(&engine, &bytes) {
        println!("── validate err: {e:#}");
    }
}

#[test]
fn dump_minimal() {
    for src in [
        "fn make_adder(n: Int):\n    return fn(x) { x + n }\n\nfn main() -> Int:\n    let add5 = make_adder(5)\n    return add5(37)\n",
    ] {
        let prog = dyad_syntax::parse(src).expect("解析失败");
        let compiled = std::rc::Rc::new(dyad_compiler::compile(&prog).expect("编译失败"));
        let sizes = dyad_native::lower::buf_sizes(&compiled);
        println!(
            "sizes = {sizes:?}  prog.consts={} mirror=+1  main={:?}",
            compiled.consts.len(),
            compiled.main
        );
        println!("════ 字节码 ════");
        for (ci, code) in compiled.code_objects.iter().enumerate() {
            println!("── code[{ci}] {} n_locals={} params={:?} captures={:?}",
                code.name, code.n_locals, code.params, code.captures);
            for (ip, instr) in code.code.iter().enumerate() {
                println!("  {ip:3}: {instr:?}");
            }
        }
        println!("main = {:?}", compiled.main);
        let emitted =
            dyad_wasm::emit_module(&compiled).expect("emit 失败");
        let mut result = String::new();
        wasmprinter::Config::new()
            .print_offsets(true)
            .print(&emitted.wasm, &mut wasmprinter::PrintFmtWrite(&mut result))
            .expect("打印失败");
        let wat = result;
        println!("════ WAT ════\n{wat}");
        // wasmtime 精确报错
        let engine = wasmtime::Engine::default();
        if let Err(e) = wasmtime::Module::new(&engine, &emitted.wasm) {
            println!("── validate err: {e:#}");
        }
        run_wasm(src);
    }
}
