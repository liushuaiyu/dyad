//! Dyad 类型检查与 HM 推断原型（待办清单"类型系统"第 1 项）
//!
//! 设计：算法 W 的约束单化变体（union-find 替换表 + let 绑定）。
//! 内建标准预导入的类型方案覆盖三示例（main/infer/batch）的全部推断场景：
//! `let` 推断、闭包参数推断（函数体 + 泛型方法签名双路径）、
//! 泛型调用实例化、spawn/join 通道类型、`?` 传播与 From 转换解析。
//!
//! 错误码表（D01xx 段，承接 dyad-diagnostics D0001~D0013）：
//! | 码    | 含义                          |
//! |-------|-------------------------------|
//! | D0101 | 类型不匹配（含实参/字段/分支） |
//! | D0102 | 未知名称（预留：v0 不触发，见下）|
//! | D0103 | `?` 仅作用于 Result            |
//! | D0104 | if/guard 条件应为 Bool         |
//!
//! 原型限制（刻意从宽）：
//! - 未知名称 / 外部方法不报 D0102，按"未知类型"参与推断——FFI 与 `.dyi`
//!   接口未就绪，三个示例依赖大量外部符号，严格模式待 Phase 2 接入
//! - AST 尚无 span，诊断位置暂为 0:0，消息带 `[函数名]` 上下文
//! - match 穷尽性、捕获规则、join 一次性检查是后续待办项

pub mod checker;
pub mod types;

pub use checker::Checker;
pub use types::{ty_display, Ty};

use dyad_diagnostics::Diagnostic;
use dyad_syntax::Program;
use std::collections::HashMap;

/// 检查程序，返回诊断
pub fn check(prog: &Program) -> Vec<Diagnostic> {
    check_detailed(prog).0
}

/// 检查程序，返回（诊断, 绑定类型表"{函数}.{变量}"→显示类型, 宽容降级记录）
pub fn check_detailed(
    prog: &Program,
) -> (Vec<Diagnostic>, HashMap<String, String>, Vec<String>) {
    let mut c = Checker::new();
    c.check_program(prog);
    let bindings = c
        .bindings
        .iter()
        .map(|(k, t)| (k.clone(), ty_display(&c.sub.resolve(t))))
        .collect();
    (c.diags, bindings, c.notes)
}
