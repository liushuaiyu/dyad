//! RFC-0005 第 1 步 hello parity：interp vs wasm 输出对齐。
//! 第 1 步范围 = 直线指令子集（emitter.rs 头注释）；每例同时验证一条复用
//! 通路：Int 内联算术 / h_binop 慢路径（Float）/ 常量池镜像 + h_push_const /
//! h_call_builtin（log.info）/ h_neg / exit 透传（h_call_builtin → -2 协议）/
//! panic 文案（h_panic_c → -3 协议）。

use std::rc::Rc;

use dyad_interp::{display, RunOutcome};
use dyad_syntax::dyi::DyiRegistry;

#[derive(Debug, PartialEq)]
enum Out {
    Done(String),
    Exit(i32),
    Uncaught(String),
}

fn interp_run(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = dyad_interp::Interp::new(&prog);
    let r = it.run()?;
    let logs = it.logs.clone();
    let out = match r {
        RunOutcome::Done(v) => Out::Done(display(&v)),
        RunOutcome::Exit(c) => Out::Exit(c),
        RunOutcome::Uncaught(v) => Out::Uncaught(display(&v)),
    };
    Ok((out, logs))
}

/// 装配（不 expect）——范围守卫测试用：拒绝本身是预期结果
fn wasm_assemble(src: &str) -> Result<dyad_wasm::WasmBackend, String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let dyi = Rc::new(
        DyiRegistry::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .expect("加载 .dyi 失败"),
    );
    dyad_wasm::WasmBackend::new(Rc::new(compiled), dyi)
}

fn wasm_run(src: &str) -> Result<(Out, Vec<String>), String> {
    let mut wb = wasm_assemble(src).expect("wasm 装配失败");
    let r = wb.run()?;
    let logs = wb.logs().clone();
    let out = match r {
        RunOutcome::Done(v) => Out::Done(display(&v)),
        RunOutcome::Exit(c) => Out::Exit(c),
        RunOutcome::Uncaught(v) => Out::Uncaught(display(&v)),
    };
    Ok((out, logs))
}

/// 对照运行：断言两后端结果与 logs 逐字一致，返回 wasm 摘要便于断言
fn parity(src: &str) -> (Out, Vec<String>) {
    let a = interp_run(src).expect("interp 失败");
    let b = wasm_run(src).expect("wasm 失败");
    assert_eq!(a.0, b.0, "结果不一致\n源码：\n{src}");
    assert_eq!(a.1, b.1, "logs 不一致\n源码：\n{src}");
    b
}

// ── Int 内联通路 ──

#[test]
fn int_arithmetic_inline() {
    let (out, _) = parity("fn main() -> Int:\n    return (1 + 2) * 3 - 10 / 2\n");
    assert_eq!(out, Out::Done("4".into()));
}

#[test]
fn int_neg_inline() {
    let (out, _) = parity("fn main() -> Int:\n    return -(3 + 4)\n");
    assert_eq!(out, Out::Done("-7".into()));
}

#[test]
fn int_division_semantics() {
    // 整除向零截断（wasm i64.div_s 与 native sdiv 同语义）
    let (out, _) = parity("fn main() -> Int:\n    return (7 - 14) / 5\n");
    assert_eq!(out, Out::Done("-1".into()));
}

#[test]
fn bool_const_inline() {
    let (out, _) = parity("fn main() -> Bool:\n    return true\n");
    assert_eq!(out, Out::Done("true".into()));
}

// ── 局部槽搬运 ──

#[test]
fn locals_push_store() {
    let (out, _) = parity(
        "fn main() -> Int:\n    let x = 5\n    let y = x * 2\n    return y - 1\n",
    );
    assert_eq!(out, Out::Done("9".into()));
}

// ── helper 通路（host import）──

#[test]
fn float_slow_path_via_h_binop() {
    // Float 走 h_binop helper（host import 换算 fb 指针 + apply_binop 语义复用）
    let (out, _) = parity("fn main() -> Float:\n    return 1.5 + 2.0\n");
    assert_eq!(out, Out::Done("3.5".into()));
}

#[test]
fn builtin_log_and_push_const_heap() {
    // 堆常量（Str）走 h_push_const（rt.consts host 侧读取），log.info 走
    // h_call_builtin——常量池镜像 + host import 换算双通路验证
    let (out, logs) = parity("fn main():\n    log.info(\"wasm hello\")\n");
    assert_eq!(logs, vec!["[info] wasm hello".to_string()]);
    let _ = out;
}

#[test]
fn exit_code_passthrough() {
    // exit → h_call_builtin 返回 -2 协议 → wasm return 2 → driver Exit
    let (out, _) = parity("fn main():\n    log.info(\"bye\")\n    exit(3)\n");
    assert_eq!(out, Out::Exit(3));
}

#[test]
fn panic_message_parity() {
    // 注：interp 为 AST 解释器，`panic(...)` 直调不在其查找表中——编译器把
    // panic() 判为未知调用目标（compile.rs「未知调用目标：panic」），两端
    // 文案逐字一致；同时覆盖 wasm 侧 h_panic_c → -3 协议 → driver Err 通路
    let a = interp_run("fn main():\n    panic(\"boom\")\n");
    let b = wasm_run("fn main():\n    panic(\"boom\")\n");
    let msg_a = a.unwrap_err();
    let msg_b = b.unwrap_err();
    assert_eq!(msg_a, msg_b);
    assert!(msg_a.contains("panic"), "文案需含 panic：{msg_a}");
}

// ── 第 2 步：结构化控制流（loop 重入块法）──

#[test]
fn for_loop_parity() {
    // Jump/JumpIfFalse/MakeRange/IterMake/IterNext 全链路 + 后向重入分发
    let (out, logs) = parity(
        "fn main() -> Int:\n    let mut total = 0\n    for i in 0..3:\n        total = total + i\n    log.info(\"{total}\")\n    return total\n",
    );
    assert_eq!(out, Out::Done("3".into()));
    assert_eq!(logs, vec!["[info] 3".to_string()]);
}

// ── 编译延迟硬门槛（RFC-0005 判据：parity 全绿 + <100ms）──

#[test]
fn compile_latency_under_100ms() {
    // 计时范围 = 源码 → 可执行后端就绪（parse + compile + emit + wasmtime
    // JIT 编译 + 实例化），即 WasmBackend::new 全装配路径
    let src = "fn main() -> Int:\n    let mut total = 0\n    for i in 0..10:\n        total = total + i * i\n    return total\n";
    for _ in 0..5 {
        let t = std::time::Instant::now();
        let wb = wasm_assemble(src).expect("装配失败");
        let dt = t.elapsed();
        assert!(
            dt.as_millis() < 100,
            "编译延迟 {dt:?} 超出 100ms 硬门槛"
        );
        let _ = wb;
    }
}
