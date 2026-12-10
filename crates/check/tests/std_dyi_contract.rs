//! std.dyi 内建契约 ↔ checker 内建表 双向一致性（docs/标准库_v1.md §6）
//!
//! std.dyi（crates/syntax/std.dyi，随编译器分发）是 std 四前缀的机器可读签名：
//! checker 校验、LSP 悬停/补全与文档生成的数据源。本测试保证契约与实现
//! （crates/check/src/checker.rs add_builtins）双向一致，防止任一侧漂移。

use dyad_check::Checker;
use dyad_syntax::dyi::{DyiBlock, DyiRegistry};
use std::collections::HashSet;

/// checker 内建表中「表达式形态 / 特殊分派」的裸名（不在 fns 表，推理器特判）：
/// spawn 为表达式形态；Some/None/Failed/Elapsed/Cancelled/ChannelClosed 为裸变体构造器特判
const SPECIAL_BARE: &[&str] = &[
    "Some",
    "None",
    "Failed",
    "Elapsed",
    "Cancelled",
    "ChannelClosed",
    "spawn",
];

/// 裸名前缀的 std module（fn 名即 checker 表键）；其余模块键为 "模块.函数名"
const BARE_MODULES: &[&str] = &["core"];

/// 非裸名模块中仍以裸名调用的 fn：(模块, fn 名)。http 仅 Server 构造为裸名
/// （client 四函数为点分 http.get 等，checker 表键带模块前缀）
const BARE_MODULE_FNS: &[(&str, &str)] = &[("http", "Server")];

/// fn 的 checker 表键：裸名或 "模块.函数名"
fn fn_key(module: &str, name: &str) -> String {
    if BARE_MODULES.contains(&module) || BARE_MODULE_FNS.contains(&(module, name)) {
        name.to_string()
    } else {
        format!("{module}.{name}")
    }
}

fn std_blocks() -> &'static [DyiBlock] {
    &DyiRegistry::stdlib().files[0].1.blocks
}

/// std.dyi 声明面：函数键集合 + (类短名, 方法名) 集合
fn declared() -> (HashSet<String>, HashSet<(String, String)>) {
    let mut fns = HashSet::new();
    let mut methods = HashSet::new();
    for b in std_blocks() {
        match b {
            DyiBlock::Module { module, fns: fs } => {
                for f in fs {
                    fns.insert(fn_key(module, &f.name));
                }
            }
            DyiBlock::Class { full_name, fns: fs } => {
                let recv = full_name
                    .rsplit('.')
                    .next()
                    .unwrap_or(full_name)
                    .to_string();
                for f in fs {
                    methods.insert((recv.clone(), f.name.clone()));
                }
            }
        }
    }
    (fns, methods)
}

#[test]
fn std_dyi_declares_everything_checker_has() {
    let c = Checker::new();
    let (fns, methods) = declared();
    for name in c.builtin_fn_names() {
        assert!(
            fns.contains(&name) || SPECIAL_BARE.contains(&name.as_str()),
            "checker 内建 `{name}` 未在 std.dyi 声明（契约漂移）"
        );
    }
    for (recv, m) in c.builtin_method_names() {
        assert!(
            methods.contains(&(recv.clone(), m.clone())),
            "checker 方法 `{recv}.{m}` 未在 std.dyi 声明（契约漂移）"
        );
    }
}

#[test]
fn checker_registers_everything_std_dyi_declares() {
    let c = Checker::new();
    let fn_names: HashSet<String> = c.builtin_fn_names().into_iter().collect();
    let method_names: HashSet<(String, String)> = c.builtin_method_names().into_iter().collect();
    for b in std_blocks() {
        match b {
            DyiBlock::Module { module, fns } => {
                for f in fns {
                    let key = fn_key(module, &f.name);
                    assert!(
                        fn_names.contains(&key) || SPECIAL_BARE.contains(&key.as_str()),
                        "std.dyi 声明的 `{key}` 未在 checker 内建表注册（契约漂移）"
                    );
                }
            }
            DyiBlock::Class { full_name, fns } => {
                let recv = full_name
                    .rsplit('.')
                    .next()
                    .unwrap_or(full_name)
                    .to_string();
                for f in fns {
                    assert!(
                        method_names.contains(&(recv.clone(), f.name.clone())),
                        "std.dyi 声明的方法 `{recv}.{}` 未在 checker 方法表注册（契约漂移）",
                        f.name
                    );
                }
            }
        }
    }
}

/// 机器可读契约可查询（LSP 悬停/补全与文档生成的数据源演示）
#[test]
fn stdlib_signatures_are_queryable() {
    let reg = DyiRegistry::stdlib();
    let d = |module: &str, name: &str| {
        reg.module_fn(module, &[name.to_string()])
            .unwrap_or_else(|| panic!("{module}.{name} 应可查询"))
    };
    // 逐字对照 docs/标准库_v1.md §1~§4
    assert_eq!(d("fs", "read").ret.display(), "Result[String, String]");
    assert_eq!(d("fs", "write").ret.display(), "Result[Unit, String]",);
    assert_eq!(
        d("fs", "list").ret.display(),
        "Result[List[String], String]"
    );
    assert_eq!(d("fs", "exists").ret.display(), "Bool");
    assert_eq!(
        d("csv", "read").ret.display(),
        "Result[List[Map[String, String]], String]"
    );
    assert_eq!(
        d("json", "parse").ret.display(),
        "Result[V, String]" // C2 批：V 自由、按使用点绑定（2026-12-09）
    );
    assert_eq!(d("core", "zip").ret.display(), "List[(A, B)]");
    assert_eq!(d("core", "exit").ret.display(), "Never");
    assert_eq!(d("core", "range").ret.display(), "Range");
    // Option 在 dyi 显示串中作 T?（沿 FFI Optional 惯例）；Dyad 侧即 Option[String]
    assert_eq!(d("env", "get").ret.display(), "String?");
    assert_eq!(d("log", "info").ret.display(), "Unit");

    // 类方法：self 判定 + fn 类型/泛型渲染
    let map = reg.class_method("List", "map").expect("List.map 应可查询");
    assert!(map.has_self());
    assert_eq!(map.arity(), 1);
    assert_eq!(map.params[1].ty.as_ref().unwrap().display(), "fn(T) -> U");
    assert_eq!(map.ret.display(), "List[U]");
    // C3 批：pop/remove 返回元素类型 T
    let pop = reg.class_method("List", "pop").expect("List.pop 应可查询");
    assert!(pop.has_self());
    assert_eq!(pop.arity(), 0);
    assert_eq!(pop.ret.display(), "T");
    let rem = reg
        .class_method("List", "remove")
        .expect("List.remove 应可查询");
    assert_eq!(rem.arity(), 1);
    assert_eq!(rem.params[1].ty.as_ref().unwrap().display(), "Int");
    assert_eq!(rem.ret.display(), "T");
    let ins = reg
        .class_method("List", "insert")
        .expect("List.insert 应可查询");
    assert!(ins.has_self());
    assert_eq!(ins.arity(), 2);
    assert_eq!(ins.params[1].ty.as_ref().unwrap().display(), "Int");
    assert_eq!(ins.params[2].ty.as_ref().unwrap().display(), "T");
    assert_eq!(ins.ret.display(), "Unit");
    let run = reg
        .class_method("Server", "run")
        .expect("Server.run 应可查询");
    assert!(run.has_self());
    assert_eq!(run.ret.display(), "Never");
    let jt = reg
        .class_method("Task", "join_timeout")
        .expect("Task.join_timeout 应可查询");
    assert_eq!(jt.params[1].ty.as_ref().unwrap().display(), "Duration");
    assert_eq!(jt.ret.display(), "Result[T, JoinError[E]]");
    assert!(reg.class_method("Permit", "release").is_some());
    assert!(reg.class_method("Semaphore", "acquire").is_some());
    // Channel（示例 4 / 决策 #12，docs/标准库_v1.md §5.1）
    assert_eq!(d("core", "Channel").ret.display(), "Channel[T]");
    assert_eq!(d("core", "ChannelClosed").ret.display(), "ChannelClosed");
    let send = reg
        .class_method("Channel", "send")
        .expect("Channel.send 应可查询");
    assert!(send.has_self());
    assert_eq!(send.ret.display(), "Unit");
    let recv = reg
        .class_method("Channel", "recv")
        .expect("Channel.recv 应可查询");
    assert!(recv.has_self());
    assert_eq!(recv.ret.display(), "Result[T, ChannelClosed]");
    assert!(reg.class_method("Channel", "close").is_some());
    assert!(reg.class_method("String", "len").is_some());
    // Server 构造（裸名，装配校验 D0112 依赖的契约面）
    let server = d("http", "Server");
    assert_eq!(server.arity(), 2);
    assert_eq!(server.ret.display(), "Server");
    // http client（docs/标准库_v1.md §4.4）：点分键 + Response 访问器
    assert_eq!(d("http", "get").ret.display(), "Result[Response, String]");
    assert_eq!(d("http", "post").ret.display(), "Result[Response, String]");
    assert_eq!(d("http", "put").ret.display(), "Result[Response, String]");
    assert_eq!(
        d("http", "delete").ret.display(),
        "Result[Response, String]"
    );
    let st = reg
        .class_method("Response", "status")
        .expect("Response.status 应可查询");
    assert!(st.has_self());
    assert_eq!(st.ret.display(), "Status");
    let bd = reg
        .class_method("Response", "body")
        .expect("Response.body 应可查询");
    assert_eq!(bd.ret.display(), "String");
    let js = reg
        .class_method("Response", "json")
        .expect("Response.json 应可查询");
    assert_eq!(js.ret.display(), "Result[V, String]"); // C2 批同 json.parse
}
