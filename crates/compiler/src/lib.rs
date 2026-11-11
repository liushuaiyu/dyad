//! Dyad 字节码编译器：AST → 指令序列
//!
//! 依据 docs/字节码指令集_v0.md（RFC-0002 方案 C：栈式 + 局部槽位化）。
//! 语义基准：crates/interp 树遍历解释器——VM 语义必须逐字对齐。
//!
//! 编译器只做语法层符号解析（不重做类型检查）：
//! - 未知名称直接拒绝（比解释器严格，但 check 先行时二者一致）
//! - 槽位分配：编译期作用域栈管理 slot 下标，块退出回收复用
//!   **例外**：函数含 defer 时，defer 引用的槽位不参与复用
//! - 内建单段 → CallBuiltin；两段按 segs.len()==2 分派
//! - 方法调用 xs.len() → Call{callee: Path{[xs,len]}} 翻译为 CallMethod

mod instr;
mod compile;

pub use instr::{Const, Instr, CodeObj, CompiledProgram};
pub use compile::compile;
