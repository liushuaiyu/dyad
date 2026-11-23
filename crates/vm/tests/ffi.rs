//! FFI 运行时对照测试：PyHandle 全链路（use py 导入、模块调用、默认实参、
//! 属性链、方法调用、kwargs、Index、as[] 下转、异常 → PyError、From 收敛）。
//! interp / vm 双后端对照，全部跑在 scripts/py_mocks 的 mock Python 包上
//! （torch/transformers 真包需联网下载 BERT，mock 接口面与示例 2 一一对应）。

use std::rc::Rc;
use std::sync::Once;

use dyad_interp::{display, Interp, RunOutcome};
use dyad_syntax::dyi::DyiRegistry;
use dyad_vm::Vm;

static PY_SETUP: Once = Once::new();

fn setup_python() {
    PY_SETUP.call_once(|| {
        let mocks = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("scripts")
            .join("py_mocks");
        std::env::set_var("PYTHONPATH", &mocks);
    });
}

fn registry() -> Rc<DyiRegistry> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples");
    Rc::new(DyiRegistry::load_dir(&dir).expect("加载 examples/*.dyi 失败"))
}

/// 统一结果摘要：两后端各自产出后必须相等
#[derive(Debug)]
enum Out {
    Done(String),
    Exit(i32),
    Uncaught(String),
}

fn interp_ffi(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = Interp::with_dyi(&prog, registry());
    let r = it.run()?;
    let logs = it.logs.clone();
    let out = match r {
        RunOutcome::Done(v) => Out::Done(display(&v)),
        RunOutcome::Exit(c) => Out::Exit(c),
        RunOutcome::Uncaught(v) => Out::Uncaught(display(&v)),
    };
    Ok((out, logs))
}

fn vm_ffi(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let mut vm = Vm::with_dyi(Rc::new(compiled), registry());
    let r = vm.run()?;
    let logs = vm.logs.clone();
    let out = match r {
        RunOutcome::Done(v) => Out::Done(display(&v)),
        RunOutcome::Exit(c) => Out::Exit(c),
        RunOutcome::Uncaught(v) => Out::Uncaught(display(&v)),
    };
    Ok((out, logs))
}

fn fmt_out(o: &Out) -> String {
    match o {
        Out::Done(s) => format!("Done({s})"),
        Out::Exit(c) => format!("Exit({c})"),
        Out::Uncaught(s) => format!("Uncaught({s})"),
    }
}

/// 对照运行：断言两后端结果与 logs 逐字一致，返回摘要便于测试断言
fn parity_ffi(src: &str) -> (Out, Vec<String>) {
    setup_python();
    let a = interp_ffi(src).expect("interp 失败");
    let b = vm_ffi(src).expect("vm 失败");
    assert_eq!(fmt_out(&a.0), fmt_out(&b.0), "结果不一致\n源码：\n{src}");
    assert_eq!(a.1, b.1, "logs 不一致\n源码：\n{src}");
    b
}

// ── use py 导入 + 模块调用 ──────────────────────────────────

#[test]
fn py_module_call_no_throws() {
    // cuda.is_available 在 .dyi 声明 throws → 运行时包装 Ok；
    // mock 无 CUDA → False
    let (out, _) = parity_ffi(
        "use py.torch as torch\nfn main() -> Result[Bool, PyError]:\n    let ok = torch.cuda.is_available()?\n    return Ok(ok)\n",
    );
    assert!(
        matches!(out, Out::Done(ref s) if s == "Ok(false)"),
        "实际 {out:?}"
    );
}

#[test]
fn py_module_call_default_param() {
    // map_location 默认值 "cpu"，实参省略；load 需要真实存在的文件（CWD=crates/vm）
    let (out, _) = parity_ffi(
        "use py.torch as torch\nfn main() -> Result[Bool, PyError]:\n    let m = torch.load(\"Cargo.toml\")?\n    m.eval()\n    return Ok(true)\n",
    );
    assert!(
        matches!(out, Out::Done(ref s) if s == "Ok(true)"),
        "实际 {out:?}"
    );
}

// ── 方法链 + kwargs + 跨界数据 ──────────────────────────────

#[test]
fn py_method_chain_kwargs() {
    // load(named kwarg) → eval → __call__(kwargs) → softmax(dim:-1) →
    // argmax(dim:-1) → cpu → to_int_list：mock 单行 logits → [1]
    let (out, _) = parity_ffi(
        "use py.torch as torch\nfn main() -> Result[List[Int], PyError]:\n    let m = torch.load(\"Cargo.toml\", map_location: \"cpu\")?\n    m.eval()\n    let logits = m(input_ids: 1, attention_mask: 2)?\n    let probs = logits.softmax(dim: -1)?\n    let top = probs.argmax(dim: -1)?.cpu().to_int_list()?\n    return Ok(top)\n",
    );
    assert!(
        matches!(out, Out::Done(ref s) if s == "Ok([1])"),
        "实际 {out:?}"
    );
}

// ── Index + as[] 下转（示例 2 的 enc["input_ids"].as[Tensor]()）──

#[test]
fn py_index_and_downcast() {
    let (out, _) = parity_ffi(
        "use py.torch as torch\nuse py.transformers as transformers\nfn main() -> Result[Int, PyError]:\n    let tok = transformers.AutoTokenizer.from_pretrained(\"mock-model\")?\n    let enc = tok([\"hello world\"], padding: true, truncation: true, return_tensors: \"pt\")?\n    guard let ids = enc[\"input_ids\"].as[Tensor]() else:\n        return Ok(0)\n    let top = ids.argmax(dim: -1)?.cpu().to_int_list()?\n    return Ok(top.len())\n",
    );
    assert!(
        matches!(out, Out::Done(ref s) if s == "Ok(1)"),
        "实际 {out:?}"
    );
}

// ── 异常 → PyError（决策 #19：异常绝不静默）─────────────────

#[test]
fn py_exception_becomes_err_value() {
    // torch.load 文件不存在 → FileNotFoundError → Err(PyError) 沿 ? 传播
    // → main 返回 Err(...)，顶层以 Uncaught（err 侧载荷）呈现
    let (out, _) = parity_ffi(
        "use py.torch as torch\nfn main() -> Result[String, PyError]:\n    let m = torch.load(\"missing.bin\")?\n    return Ok(\"ok\")\n",
    );
    assert!(
        matches!(out, Out::Uncaught(ref s) if s.contains("FileNotFoundError: model file not found: missing.bin")),
        "实际 {out:?}"
    );
}

// ── From 收敛（决策 #19：impl From[PyError] for 自家错误）────

#[test]
fn py_from_conversion() {
    // helper 的 PyError 在 main 的 ? 处经 impl From[PyError] for AppError 收敛
    // → main 返回 Err(Wrapped(...)) → 顶层 Uncaught 展示 err 侧载荷
    let (out, _) = parity_ffi(
        "use py.torch as torch\nenum AppError:\n    Wrapped(String)\n\nimpl From[PyError] for AppError:\n    fn from(e: PyError) -> AppError:\n        return AppError.Wrapped(\"py: {e}\")\n\nfn helper() -> Result[Int, PyError]:\n    let m = torch.load(\"missing.bin\")?\n    return Ok(1)\n\nfn main() -> Result[Int, AppError]:\n    let v = helper()?\n    return Ok(v)\n",
    );
    assert!(
        matches!(out, Out::Uncaught(ref s) if s.contains("Wrapped(py: FileNotFoundError")),
        "实际 {out:?}"
    );
}
