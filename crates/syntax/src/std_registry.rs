//! 标准库内建注册表（单源，T-DM3-01）
//!
//! 编译器（`crates/compiler`）与契约测试共用同一份内建名称表，避免
//! std.dyi / checker / compiler / runtime 多处手抄漂移。运行时仍按路径
//! 分派实现，CI 由 `crates/vm/tests/std_registry_parity.rs` 逐项探测
//! 四层一致性（std.dyi ↔ checker ↔ compiler ↔ interp/vm）。
//!
//! 说明：`spawn` 为表达式形态（非函数调用路径），不入本表；`http.Server`
//! 在源码中按裸名 `Server(...)` 调用，故列在单段表。

/// 单段内建（core 内建 + `Server` 构造器）
pub const BUILTIN_SINGLE: &[&str] = &[
    "Float32Array",
    "Bytes",
    "Ok",
    "Err",
    "Some",
    "None",
    "Failed",
    "Elapsed",
    "Cancelled",
    "Semaphore",
    "Channel",
    "ChannelClosed",
    "Mutex",
    "range",
    "zip",
    "exit",
    "assert",
    "assert_eq",
    "deep_clone",
    "catch_panic",
    "print",
    "println",
    "Server",
];

/// 两段路径内建（模块.函数）
pub const BUILTIN_TWO: &[(&str, &str)] = &[
    ("log", "info"),
    ("log", "warn"),
    ("log", "error"),
    ("env", "required"),
    ("env", "get"),
    ("time", "mono_ms"),
    ("time", "unix_ms"),
    ("time", "mono_us"),
    ("time", "unix_us"),
    ("time", "sleep"),
    ("process", "rss_kb"),
    ("math", "exp"),
    ("math", "ln"),
    ("math", "sqrt"),
    ("math", "pow"),
    ("math", "abs"),
    ("math", "min"),
    ("math", "max"),
    ("math", "floor"),
    ("math", "ceil"),
    ("math", "dot"),
    ("math", "cosine"),
    ("math", "f32"),
    ("math", "axpy"),
    ("math", "dot_f32"),
    ("math", "cosine_f32"),
    ("io", "stdin_line"),
    ("fs", "glob"),
    ("fs", "exists"),
    ("fs", "read"),
    ("fs", "write"),
    ("fs", "append"),
    ("fs", "mkdir"),
    ("fs", "mkdir_all"),
    ("fs", "remove"),
    ("fs", "remove_all"),
    ("fs", "list"),
    ("fs", "size"),
    ("fs", "rename"),
    ("fs", "walk"),
    ("csv", "read"),
    ("json", "parse"),
    ("json", "parse_value"),
    ("json", "stringify"),
    ("json", "kind"),
    ("json", "is_null"),
    ("json", "get"),
    ("json", "at"),
    ("json", "has"),
    ("json", "keys"),
    ("json", "size"),
    ("json", "as_str"),
    ("json", "as_int"),
    ("json", "as_float"),
    ("json", "as_bool"),
    ("json", "as_array"),
    ("json", "as_object"),
    ("http", "get"),
    ("http", "post"),
    ("http", "put"),
    ("http", "delete"),
    ("concurrent", "dump"),
    ("regex", "is_match"),
    ("regex", "find"),
    ("regex", "find_all"),
    ("bytes", "crc32"),
    ("bytes", "varint_encode"),
    ("bytes", "varint_decode"),
    ("bytes", "get_bits"),
    ("bytes", "set_bits"),
];

/// 单段内建判定
pub fn is_builtin_single(name: &str) -> bool {
    BUILTIN_SINGLE.contains(&name)
}

/// 两段路径内建判定
pub fn is_builtin_two(module: &str, name: &str) -> bool {
    BUILTIN_TWO.contains(&(module, name))
}
