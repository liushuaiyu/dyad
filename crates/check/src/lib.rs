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
//! | D0101 | 类型不匹配（含实参/字段/分支/未知方法/字段/下标/调用） |
//! | D0102 | 未知名称 / 未知类型名（2026-11-11 收紧启用）|
//! | D0103 | `?` 仅作用于 Result            |
//! | D0104 | if/guard 条件应为 Bool         |
//!
//! 严格性（2026-11-11 收紧）：
//! - 未知名称 / 未知类型名报 D0102；完全已知类型上的未知方法 / 字段 / 下标 /
//!   调用报 D0101（FFI 符号走 D0111；无 .dyi 注册表时 FFI 保持宽容）
//! - 非 py `use` 行登记外部符号（std/appdb 等，v0 无模块系统），按未知类型宽容
//! - 接收者未知（推断变量）时方法 / 字段保持宽容，避免误报级联
//! - match 穷尽性、捕获规则、join 一次性检查已落地（D0105/D0107/D0108）

pub mod checker;
pub mod types;

pub use checker::Checker;
pub use types::{ty_display, Ty};

use dyad_diagnostics::Diagnostic;
use dyad_syntax::dyi::DyiRegistry;
use dyad_syntax::{ImplTarget, Item, Program};
use std::collections::HashMap;
use std::rc::Rc;

/// 检查程序，返回诊断
pub fn check(prog: &Program) -> Vec<Diagnostic> {
    check_detailed(prog).0
}

/// 检查程序（无 .dyi 接口，FFI 全部走宽容路径）
pub fn check_detailed(prog: &Program) -> (Vec<Diagnostic>, HashMap<String, String>, Vec<String>) {
    check_detailed_with_dyi(prog, &DyiRegistry::default())
}

/// 检查程序（携带 .dyi 接口注册表：FFI 符号静态检查，决策 #17/#18）
pub fn check_detailed_with_dyi(
    prog: &Program,
    dyi: &DyiRegistry,
) -> (Vec<Diagnostic>, HashMap<String, String>, Vec<String>) {
    let mut c = Checker::with_dyi(Rc::new(dyi.clone()));
    c.check_program(prog);
    let bindings = c
        .bindings
        .iter()
        .map(|(k, t)| (k.clone(), ty_display(&c.sub.resolve(t))))
        .collect();
    (c.diags, bindings, c.notes)
}

/// 检查程序（模块系统 v0）：携带模块作用域过滤器——
/// 顶层函数最终名 → 该文件可见符号集（本文件顶层 + use 导入），
/// 集合外名称一律 D0102（内建/外部符号由 checker 自行放行）
pub fn check_detailed_scoped(
    prog: &Program,
    dyi: &DyiRegistry,
    scope: checker::ModuleScope,
) -> (Vec<Diagnostic>, HashMap<String, String>, Vec<String>) {
    let mut c = Checker::with_dyi(Rc::new(dyi.clone()));
    c.set_module_scope(scope);
    c.check_program(prog);
    let bindings = c
        .bindings
        .iter()
        .map(|(k, t)| (k.clone(), ty_display(&c.sub.resolve(t))))
        .collect();
    (c.diags, bindings, c.notes)
}

// ── LSP 支撑：悬停 + 跳转定义 ───────────────────────────────

/// 符号种类（跳转定义用）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Fn,
    Method,
    Struct,
    Field,
    Enum,
    Variant,
}

impl SymbolKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SymbolKind::Fn => "fn",
            SymbolKind::Method => "method",
            SymbolKind::Struct => "struct",
            SymbolKind::Field => "field",
            SymbolKind::Enum => "enum",
            SymbolKind::Variant => "variant",
        }
    }
}

/// 同文件符号：名称 + 定义位置（1 起始行列，指向声明名本身）
#[derive(Debug, Clone)]
pub struct Symbol {
    pub kind: SymbolKind,
    pub name: String,
    /// 归属类型（impl 方法 / 字段 / 变体的所属名）
    pub container: Option<String>,
    pub line: usize,
    pub col: usize,
}

/// 完整分析结果：诊断 + hover 类型表 + 符号表
#[derive(Debug, Clone, Default)]
pub struct Analysis {
    pub diags: Vec<Diagnostic>,
    /// (行, 列) → 推断类型显示串（悬停查询；列为表达式起点，1 起始）
    pub types: HashMap<(usize, usize), String>,
    /// 同文件符号表（跳转定义）
    pub symbols: Vec<Symbol>,
}

/// 解析 + 类型检查 + 符号采集，一次产出 LSP 需要的全部数据
pub fn analyze(prog: &Program) -> Analysis {
    let mut c = Checker::new();
    c.check_program(prog);
    let types = c
        .hover
        .iter()
        .map(|(k, t)| (*k, ty_display(&c.sub.resolve(t))))
        .collect();
    Analysis {
        diags: c.diags,
        types,
        symbols: collect_symbols(prog),
    }
}

/// 遍历顶层 item 采集符号定义位置（v0：同文件）
fn collect_symbols(prog: &Program) -> Vec<Symbol> {
    let mut out = Vec::new();
    for item in &prog.items {
        match item {
            Item::Fn(f) => out.push(Symbol {
                kind: SymbolKind::Fn,
                name: f.name.clone(),
                container: None,
                // f.span 指向声明关键字（有 pub 前缀时为 pub），+关键字长 +1 落到名字
                line: f.span.line,
                col: f.span.col + 3 + if f.is_pub { 4 } else { 0 },
            }),
            Item::Struct(s) => {
                out.push(Symbol {
                    kind: SymbolKind::Struct,
                    name: s.name.clone(),
                    container: None,
                    line: s.span.line,
                    col: s.span.col + 7 + if s.is_pub { 4 } else { 0 }, // "struct" + 空格
                });
                for f in &s.fields {
                    out.push(Symbol {
                        kind: SymbolKind::Field,
                        name: f.name.clone(),
                        container: Some(s.name.clone()),
                        line: f.span.line,
                        col: f.span.col,
                    });
                }
            }
            Item::Enum(e) => {
                out.push(Symbol {
                    kind: SymbolKind::Enum,
                    name: e.name.clone(),
                    container: None,
                    line: e.span.line,
                    col: e.span.col + 5 + if e.is_pub { 4 } else { 0 }, // "enum" + 空格
                });
                for v in &e.variants {
                    out.push(Symbol {
                        kind: SymbolKind::Variant,
                        name: v.name.clone(),
                        container: Some(e.name.clone()),
                        line: v.span.line,
                        col: v.span.col,
                    });
                }
            }
            Item::Impl(im) => {
                let target = match &im.target {
                    ImplTarget::Inherent { name, .. } => name.clone(),
                    ImplTarget::From { for_name, .. } => for_name.clone(),
                };
                for f in &im.fns {
                    out.push(Symbol {
                        kind: SymbolKind::Method,
                        name: f.name.clone(),
                        container: Some(target.clone()),
                        line: f.span.line,
                        col: f.span.col + 3,
                    });
                }
            }
            Item::Use(_) => {}
        }
    }
    out
}
