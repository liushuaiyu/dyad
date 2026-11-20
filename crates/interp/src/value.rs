//! 值模型：Dyad 运行时数据的 Rust 表示
//!
//! v0 顺序语义说明：
//! - `spawn` 立即求值任务体，`Task` 直接持有已完成的结果（绿色线程调度待 Phase 2）
//! - List / Map / Struct 内部用 `Rc<RefCell>` 共享，`push` 等操作作用于共享底层数据
//! - Result / Option / JoinError 统一表示为 `EnumVariant`（与用户声明的 enum 同构）

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dyad_syntax::ast::Block;

/// 运行时值
///
/// 布局契约（RFC-0004 native 后端，2026-11-12）：`#[repr(u64)]` + 显式判别值
/// 保证 tag（u64）位于偏移 0、载荷位于偏移 8（全部载荷类型对齐 ≤8）。
/// dyad-native 的内联 Int/Bool 快路径按此读取 tag/payload；`NativeBackend::new`
/// 启动时用探针校验布局，不符则拒绝启用 native 后端。语义与之前完全一致。
#[derive(Debug, Clone)]
#[repr(u64)]
pub enum Value {
    Unit = 0,
    Int(i64) = 1,
    Float(f64) = 2,
    Bool(bool) = 3,
    Str(String) = 4,
    /// 微秒
    Duration(i64) = 5,
    List(Rc<RefCell<Vec<Value>>>) = 6,
    /// v0 仅支持字符串键（Map[String, T]）
    Map(Rc<RefCell<std::collections::BTreeMap<String, Value>>>) = 7,
    Tuple(Vec<Value>) = 8,
    /// from, to, inclusive（开区间 to=None 运行时不支持，求值时报错）
    Range(i64, i64, bool) = 9,
    Struct(String, Rc<RefCell<HashMap<String, Value>>>) = 10,
    /// 枚举变体（含内建 Result/Option/JoinError）
    EnumVariant {
        enum_name: String,
        variant: String,
        payload: Vec<Value>,
    } = 11,
    Closure(Rc<ClosureVal>) = 12,
    /// 字节码 VM 闭包（dyad-vm 专用：code object 下标 + 捕获快照；解释器不构造）
    VmClosure(Rc<VmClosureVal>) = 13,
    /// 顶层具名函数的引用（可传递、可调用）
    FnRef(String) = 14,
    /// 顺序语义：任务已求值完成，直接持有结果
    Task(Box<Value>) = 15,
    Semaphore(i32) = 16,
    Permit = 17,
    /// Python FFI 不透明句柄（决策 #18）：use py.<模块> 导入的模块 / 类 / 对象
    /// （Rc 包装：pyo3 0.27 的 Py<T> 无条件 Clone 已移除，克隆走引用计数）
    PyHandle(std::rc::Rc<pyo3::Py<pyo3::PyAny>>) = 18,
}

/// native 后端内联快路径使用的 tag 常量（与 Value 显式判别值一一对应）
pub mod tags {
    pub const UNIT: u64 = 0;
    pub const INT: u64 = 1;
    pub const FLOAT: u64 = 2;
    pub const BOOL: u64 = 3;
    pub const STR: u64 = 4;
    pub const DURATION: u64 = 5;
    pub const LIST: u64 = 6;
    pub const MAP: u64 = 7;
    pub const TUPLE: u64 = 8;
    pub const RANGE: u64 = 9;
    pub const STRUCT: u64 = 10;
    pub const ENUM_VARIANT: u64 = 11;
    pub const CLOSURE: u64 = 12;
    pub const VM_CLOSURE: u64 = 13;
    pub const FN_REF: u64 = 14;
    pub const TASK: u64 = 15;
    pub const SEMAPHORE: u64 = 16;
    pub const PERMIT: u64 = 17;
    pub const PY_HANDLE: u64 = 18;
}

/// 闭包：参数 + 单表达式体 + 定义时的作用域快照（仅可捕获不可变绑定，快照共享 Rc）
#[derive(Debug)]
pub struct ClosureVal {
    pub params: Vec<String>,
    pub body: Block,
    pub env: Vec<HashMap<String, Value>>,
}

/// VM 闭包：定义处 code object 下标 + 捕获值快照（槽位序）
#[derive(Debug)]
pub struct VmClosureVal {
    pub code_idx: u32,
    pub captures: Vec<Value>,
}

impl Value {
    /// 内建枚举变体便捷构造
    pub fn result_ok(v: Value) -> Value {
        Value::EnumVariant { enum_name: "Result".into(), variant: "Ok".into(), payload: vec![v] }
    }

    pub fn result_err(v: Value) -> Value {
        Value::EnumVariant { enum_name: "Result".into(), variant: "Err".into(), payload: vec![v] }
    }

    pub fn option_some(v: Value) -> Value {
        Value::EnumVariant { enum_name: "Option".into(), variant: "Some".into(), payload: vec![v] }
    }

    pub fn option_none() -> Value {
        Value::EnumVariant { enum_name: "Option".into(), variant: "None".into(), payload: vec![] }
    }

    pub fn join_ok(v: Value) -> Value {
        Self::result_ok(v)
    }

    pub fn join_failed(v: Value) -> Value {
        Value::EnumVariant {
            enum_name: "JoinError".into(),
            variant: "Failed".into(),
            payload: vec![v],
        }
    }

    pub fn join_elapsed() -> Value {
        Value::EnumVariant {
            enum_name: "JoinError".into(),
            variant: "Elapsed".into(),
            payload: vec![],
        }
    }

    pub fn join_cancelled() -> Value {
        Value::EnumVariant {
            enum_name: "JoinError".into(),
            variant: "Cancelled".into(),
            payload: vec![],
        }
    }

    /// 是否为 Result/Option 的"失败"侧（`?` 传播的判据）
    pub fn is_err_side(&self) -> bool {
        match self {
            Value::EnumVariant { enum_name, variant, .. } => match enum_name.as_str() {
                "Result" => variant == "Err",
                "Option" => variant == "None",
                "JoinError" => true,
                _ => false,
            },
            _ => false,
        }
    }

    /// Result/Option 的载荷（Ok(v)/Some(v)）
    pub fn ok_payload(&self) -> Option<&Value> {
        match self {
            Value::EnumVariant { enum_name, variant, payload } => match enum_name.as_str() {
                "Result" if variant == "Ok" && payload.len() == 1 => payload.first(),
                "Option" if variant == "Some" && payload.len() == 1 => payload.first(),
                _ => None,
            },
            _ => None,
        }
    }
}

/// 人读渲染（字符串插值、log 输出、调试）
pub fn display(v: &Value) -> String {
    match v {
        Value::Unit => "()".into(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Str(s) => s.clone(),
        Value::Duration(us) => {
            if us % 1_000_000 == 0 {
                format!("{}s", us / 1_000_000)
            } else if us % 1_000 == 0 {
                format!("{}ms", us / 1_000)
            } else {
                format!("{us}us")
            }
        }
        Value::List(items) => {
            let inner: Vec<String> = items.borrow().iter().map(display).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Map(m) => {
            let inner: Vec<String> = m
                .borrow()
                .iter()
                .map(|(k, v)| format!("{k}: {}", display(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
        Value::Tuple(items) => {
            let inner: Vec<String> = items.iter().map(display).collect();
            format!("({})", inner.join(", "))
        }
        Value::Range(from, to, inc) => {
            format!("{}{}{}{}", from, if *inc { "..=" } else { ".." }, to, "")
        }
        Value::Struct(name, fields) => {
            // PyError（FFI 异常收敛值，决策 #19）→ "类型: 消息"
            if name == "PyError" {
                if let Some(s) = crate::py::py_error_display(v) {
                    return s;
                }
            }
            let inner: Vec<String> = fields
                .borrow()
                .iter()
                .map(|(k, v)| format!("{k}: {}", display(v)))
                .collect();
            format!("{name}({})", inner.join(", "))
        }
        Value::EnumVariant { variant, payload, .. } => {
            if payload.is_empty() {
                variant.clone()
            } else {
                let inner: Vec<String> = payload.iter().map(display).collect();
                format!("{variant}({})", inner.join(", "))
            }
        }
        Value::Closure(_) | Value::FnRef(_) | Value::VmClosure(_) => "<fn>".into(),
        Value::Task(_) => "<task>".into(),
        Value::Semaphore(n) => format!("Semaphore({n})"),
        Value::Permit => "<permit>".into(),
        Value::PyHandle(_) => crate::py::repr_display(v),
    }
}
