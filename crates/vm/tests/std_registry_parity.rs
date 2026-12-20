//! 标准库内建注册四层 parity（T-DM3-01，docs/标准库_v1.md §6）
//!
//! 单一事实源：`crates/syntax/std.dyi`（签名契约）+ `dyad_syntax::std_registry`
//! （编译器内建名称表）。本测试逐项验证：
//! 1) std.dyi 声明的全部函数 ↔ 共享注册表双向一致；
//! 2) 每个函数在 compiler + interp + vm 都能被识别（以 100 个位置实参探测：
//!    应报参数/类型错误，而不是「未知调用目标 / 未知内建 / 未知函数」）；
//! 3) 可构造接收者的内建类方法在 interp/vm 都能被分派（不是「无方法」）。

use std::rc::Rc;

use dyad_syntax::dyi::{DyiBlock, DyiRegistry};
use dyad_syntax::std_registry::{BUILTIN_SINGLE, BUILTIN_TWO};

fn std_blocks() -> &'static [DyiBlock] {
    &DyiRegistry::stdlib().files[0].1.blocks
}

/// std.dyi 函数声明的调用路径（core 裸名 / http.Server 裸名 / 其余 模块.函数）
fn fn_paths() -> Vec<String> {
    let mut out = Vec::new();
    for b in std_blocks() {
        if let DyiBlock::Module { module, fns } = b {
            for f in fns {
                let p = if module == "core" || (module == "http" && f.name == "Server") {
                    f.name.clone()
                } else {
                    format!("{module}.{}", f.name)
                };
                out.push(p);
            }
        }
    }
    out.sort();
    out.dedup(); // http 客户端有带/不带 headers 的重载声明
    out
}

fn shared_paths() -> Vec<String> {
    let mut out: Vec<String> = BUILTIN_SINGLE.iter().map(|s| s.to_string()).collect();
    out.extend(BUILTIN_TWO.iter().map(|(a, b)| format!("{a}.{b}")));
    out.sort();
    out.dedup();
    out
}

#[test]
fn std_dyi_functions_match_shared_registry() {
    assert_eq!(fn_paths(), shared_paths(), "std.dyi 与 std_registry 漂移");
}

const UNKNOWN_MARKERS: &[&str] = &["未知调用目标", "未知内建", "未知函数", "无方法", "未知名称"];

fn probe(src: &str) -> Result<(), String> {
    let prog =
        dyad_syntax::parse(src).map_err(|e| format!("解析失败：{}", e.to_diagnostic().render()))?;
    let compiled = dyad_compiler::compile(&prog).map_err(|e| format!("编译失败：{e}"))?;
    // interp
    let mut it = dyad_interp::Interp::new(&prog);
    let ir = it.run().map(|_| ()).map_err(|e| format!("interp：{e}"));
    // vm
    let mut vm = dyad_vm::Vm::new(Rc::new(compiled));
    let vr = vm.run().map(|_| ()).map_err(|e| format!("vm：{e}"));
    for r in [&ir, &vr] {
        if let Err(msg) = r {
            for marker in UNKNOWN_MARKERS {
                if msg.contains(marker) {
                    return Err(format!("未注册（{msg}）\n源码：\n{src}"));
                }
            }
        }
    }
    // 探测调用故意给 100 个实参：应失败（参数/类型错误），但即使某个内建宽容成功，
    // 也不属于「未注册」，仍通过；只有未知标记判定为漂移。
    Ok(())
}

#[test]
fn every_std_function_recognized_by_compiler_interp_vm() {
    let zeros = vec!["0"; 100].join(", ");
    let mut failures = Vec::new();
    for path in fn_paths() {
        let src = format!("fn main():\n    let _ = {path}({zeros})\n");
        if let Err(e) = probe(&src) {
            failures.push(format!("{path}: {e}"));
        }
    }
    assert!(
        failures.is_empty(),
        "以下 std.dyi 函数未被某层注册（共 {}）：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn constructible_class_methods_recognized_by_interp_vm() {
    // 可无依赖构造的接收者（Task/Headers/Response/Permit/MutexGuard 依赖运行时
    // 上下文，方法名已由 std.dyi ↔ checker 契约覆盖）
    let receivers: &[(&str, &str)] = &[
        ("String", "\"\""),
        ("List", "[]"),
        ("Map", "{}"),
        ("Int", "0"),
        ("Float", "0.0"),
        ("Float32Array", "Float32Array([])"),
        ("Bytes", "Bytes([])"),
        ("Channel", "Channel(1)"),
        ("Mutex", "Mutex(1)"),
        ("Semaphore", "Semaphore(1)"),
        ("Server", "Server(\":0\", 1)"),
    ];
    let zeros = vec!["0"; 100].join(", ");
    let mut failures = Vec::new();
    for b in std_blocks() {
        if let DyiBlock::Class { full_name, fns } = b {
            let short = full_name.rsplit('.').next().unwrap_or(full_name);
            let Some((_, recv)) = receivers.iter().find(|(n, _)| *n == short) else {
                continue;
            };
            for f in fns {
                // Server.run 是阻塞服务循环（不校验实参个数）；方法名存在性由本循环
                // 其余方法 + std.dyi↔checker 契约覆盖，跳过实际执行
                if short == "Server" && f.name == "run" {
                    continue;
                }
                let src = format!(
                    "fn main():\n    let r = {recv}\n    let _ = r.{}({zeros})\n",
                    f.name
                );
                if let Err(e) = probe(&src) {
                    failures.push(format!("{short}.{}: {e}", f.name));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "以下内建方法未被 interp/vm 分派（共 {}）：\n{}",
        failures.len(),
        failures.join("\n")
    );
}
