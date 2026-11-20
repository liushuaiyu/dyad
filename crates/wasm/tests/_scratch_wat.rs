//! 临时调试：最小用例 validation 定位（诊断后删除）

#[test]
fn dump_minimal() {
    for src in [
        "fn main() -> Int:\n    let mut total = 0\n    for i in 0..3:\n        total = total + i\n    return total\n",
    ] {
        let prog = dyad_syntax::parse(src).expect("解析失败");
        let compiled = dyad_compiler::compile(&prog).expect("编译失败");
        let emitted = dyad_wasm::emit_module(&std::rc::Rc::new(compiled)).expect("emit 失败");
        let mut result = String::new();
        wasmprinter::Config::new()
            .print_offsets(true)
            .print(&emitted.wasm, &mut wasmprinter::PrintFmtWrite(&mut result))
            .expect("打印失败");
        let wat = result;
        println!("════ {src:?} ════\n{wat}");
        // wasmtime 精确报错
        let engine = wasmtime::Engine::default();
        if let Err(e) = wasmtime::Module::new(&engine, &emitted.wasm) {
            println!("── validate err: {e:#}");
        }
    }
}
