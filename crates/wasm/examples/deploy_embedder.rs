//! RFC-0005 第 4 步部署示例：最小 embedder 宿主（wasmtime 边缘/服务端形态）。
//!
//! 演示 dyad wasm 部署链路的三段：
//!   ① 产物：emit_module 产出 .wasm 模块——与 `dyad build --target wasm` 调用同一
//!      确定性函数，若有磁盘产物则逐字节对比验证一致性
//!   ② 契约：模块依赖的 "dyad" host import 清单（used_helpers → h::NAMES）+
//!      memory 导出 + 常量池镜像（线性内存 0 号区，80B/条）+ 主帧偏移——
//!      任何宿主按此契约装载（契约明细见 `dyad build --target wasm` 输出）
//!   ③ 装载：wasmtime 宿主（WasmBackend）注册 host import 后 JIT 执行，
//!      输出结果与日志（defer LIFO 顺序）
//!
//! 手动执行：
//!   cargo run --release -p dyad-wasm --example deploy_embedder
//!   # 可选参数：工程目录（默认 examples/deploy_wasm，即 dyad build --target wasm 的输入）
//!
//! 边界（RFC-0005 附录 D）：Call 混合模式（wasm_fn_shim→VM 解释）需要宿主持有
//! 字节码 prog，故当前部署单元 = 源码经 Dyad 运行时装载；纯 .wasm 独立装载
//! （不依赖 Dyad 运行时的外部宿主，如浏览器 JS 契约宿主）待 Call 全 wasm 化
//! 后开放——届时仍按 ② 的同一 host import 契约。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use dyad_compiler::CompiledProgram;
use dyad_interp::{display, RunOutcome};
use dyad_native::helpers::h;
use dyad_wasm::{emit_module, WasmBackend};

fn main() {
    let dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/deploy_wasm")
        });

    // 读 dyad.toml 取入口（与 CLI build 同一产物输入）
    let manifest = std::fs::read_to_string(dir.join("dyad.toml")).expect("读 dyad.toml 失败");
    let entry = manifest
        .lines()
        .find_map(|l| l.trim().strip_prefix("entry"))
        .and_then(|s| s.split('"').nth(1))
        .expect("dyad.toml 缺 entry 字段");
    let src_path = dir.join(entry);
    let src = std::fs::read_to_string(&src_path).expect("读入口源文件失败");

    // ① 产物：parse → check 由 `dyad build` 完成，embedder 演示从字节码编译起
    let prog = dyad_syntax::parse(&src).expect("解析失败");
    let compiled = Rc::new(dyad_compiler::compile(&prog).expect("编译失败"));
    let emitted = emit_module(&compiled).expect("emit 失败");

    let artifact = dir.join(format!(
        "{}.wasm",
        src_path.file_stem().unwrap().to_str().unwrap()
    ));
    match std::fs::read(&artifact) {
        Ok(bytes) if bytes == emitted.wasm => {
            println!(
                "① 产物：{artifact_name}（{n} 字节）与磁盘现有产物逐字节一致",
                artifact_name = artifact.display(),
                n = emitted.wasm.len()
            );
        }
        _ => {
            std::fs::write(&artifact, &emitted.wasm).expect("写 .wasm 失败");
            println!(
                "① 产物：{artifact_name}（{n} 字节）已产出（等价 dyad build --target wasm）",
                artifact_name = artifact.display(),
                n = emitted.wasm.len()
            );
        }
    }

    // ② 契约：host import 清单 + memory + 常量池镜像 + 主帧偏移
    println!(
        "② 契约：{} 个 \"dyad\" host import + memory 导出",
        emitted.used_helpers.len()
    );
    for &hidx in &emitted.used_helpers {
        println!("    import \"dyad/{}\"", h::NAMES[hidx]);
    }
    println!(
        "    常量池镜像：{} 条 × 80B 写入线性内存 0 号区；主帧偏移 {}",
        emitted.consts.len(),
        emitted.fb_off
    );

    // ③ 装载：wasmtime 宿主 JIT 执行（host import 注册在 WasmBackend::new 内）
    let mut wb = WasmBackend::new(
        compiled.clone(),
        Rc::new(
            dyad_syntax::dyi::DyiRegistry::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
                .expect("加载 .dyi 失败"),
        ),
    )
    .expect("wasmtime 装配失败");
    let outcome = wb.run().expect("wasm 运行失败");
    println!("③ 装载运行：");
    for l in wb.logs() {
        println!("    {l}"); // logs 自带 [info]/[error] 级别前缀
    }
    match outcome {
        RunOutcome::Done(v) => println!("    退出码 0，返回值 {}", display(&v)),
        RunOutcome::Exit(n) => println!("    退出码 {n}（exit）"),
        RunOutcome::Uncaught(v) => println!("    未捕获错误：{}", display(&v)),
    }
}
