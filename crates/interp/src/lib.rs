//! dyad-interp：树遍历解释器（Phase 2 第一步）
//!
//! 值模型 + 求值器 + 内建标准预导入。v0 顺序语义：spawn 立即求值、join 返回已完成结果。
//! 并发（绿色线程调度、join 超时）待字节码 VM 阶段补齐。

mod interp;
pub mod py;
mod value;

pub use interp::{
    apply_binop, csv_read_rows, fs_io, http_client_request, json_parse, json_stringify, num_cmp,
    process_rss_kb, rebind_builtin_named, require_args, status_code_variant, unwrap_err,
    value_order,
};
pub use interp::{value_eq, wildcard_match, Flow, Interp, RunOutcome, SnippetOut};
pub use value::{
    display, register_enum_fields, tags, ChannelState, HttpResponseState, HttpServerState,
    MutexHolder, MutexState, Value, VmClosureVal,
};
