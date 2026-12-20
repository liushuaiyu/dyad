//! dyad-interp：树遍历解释器（Phase 2 第一步）
//!
//! 值模型 + 求值器 + 内建标准预导入。v0 顺序语义：spawn 立即求值、join 返回已完成结果。
//! 并发（绿色线程调度、join 超时）待字节码 VM 阶段补齐。

pub mod bytes;
mod interp;
pub mod py;
pub mod regex;
mod value;

pub use interp::{
    apply_binop, csv_read_rows, deep_clone_value, error_to_json, fs_io, fs_walk,
    http_client_request, http_response, http_response_ct, json_error_body, json_parse,
    json_stringify, json_to_jsonvalue, json_value_call, make_float32_array, match_route, math_axpy,
    math_dot_cosine, math_dot_cosine_f32, num_cmp, parse_typed, payload_type_name, process_rss_kb,
    read_http_request, rebind_builtin_named, require_args, response_reason, status_code_variant,
    status_variant_code, type_last_name, unwrap_err, value_order, HttpRequest,
};
pub use interp::{value_eq, wildcard_match, Flow, Interp, RunOutcome, SnippetOut};
pub use regex::{regex_find, regex_find_all, regex_is_match};
pub use value::{
    display, register_enum_fields, tags, ChannelState, HttpResponseState, HttpServerState, MapKey,
    MutexHolder, MutexState, Value, VmClosureVal,
};
