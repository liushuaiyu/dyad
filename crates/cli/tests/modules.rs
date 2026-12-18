//! 模块系统端到端集成测试（模块系统 v0）
//!
//! 进程级：真实 dyad 二进制。覆盖：同目录短名 use、相对路径 use、
//! pub 导出（D0115 未导出/不存在）、未导入符号 D0102、循环导入 E_CYCLE、
//! 选择性导入重名冲突、project 模式兼容（包依赖 + 本地模块混用）。

use std::path::{Path, PathBuf};
use std::process::Command;

fn dyad() -> Command {
    Command::new(env!("CARGO_BIN_EXE_dyad"))
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dyad-cli-mod-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(dir: &Path, name: &str, src: &str) -> PathBuf {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&p, src).unwrap();
    p
}

fn out2s(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const UTIL_SRC: &str = "\
# utils.dyad ─ 被导入模块：pub 导出 + 私有辅助
pub fn add(a: Int, b: Int) -> Int:
    return a + b

fn private_twice(x: Int) -> Int:
    return add(x, x)

pub enum Color:
    Red
    Green(Int)

pub struct Point:
    x: Int
    y: Int
";

const MAIN_SRC: &str = "\
use utils

fn main():
    let p = utils.Point(x: 1, y: 2)
    log.info(\"{utils.add(p.x, p.y)}\")
    let c = utils.Color.Green(3)
    let text = match c:
        case Green(n) => \"green {n}\"
        case Red => \"red\"
    log.info(text)
";

const MAIN_SELECTIVE_SRC: &str = "\
use utils.{add, Point}

fn main():
    let p = Point(x: 1, y: 2)
    log.info(\"{add(p.x, p.y)}\")
";

#[test]
fn whole_module_import_run() {
    let tmp = tmpdir("whole");
    put(&tmp, "utils.dyad", UTIL_SRC);
    let main = put(&tmp, "main.dyad", MAIN_SRC);

    let out = dyad().arg("check").arg(&main).output().unwrap();
    assert!(out.status.success(), "check 失败：{}", out2s(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("OK"), "{stdout}");

    let out = dyad().arg("run").arg(&main).output().unwrap();
    assert!(out.status.success(), "run 失败：{}", out2s(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("3"), "{stdout}");
    assert!(stdout.contains("green 3"), "{stdout}");
}

#[test]
fn relative_path_import_and_backends() {
    let tmp = tmpdir("rel");
    put(&tmp, "sub/utils.dyad", UTIL_SRC);
    let main = put(
        &tmp,
        "main.dyad",
        "use ./sub.utils\n\nfn main():\n    log.info(\"{utils.add(40, 2)}\")\n",
    );
    let out = dyad().arg("run").arg(&main).output().unwrap();
    assert!(out.status.success(), "run 失败：{}", out2s(&out));
    assert!(out2s(&out).contains("42"));

    // vm 后端与 interp 同一展开程序（三端零改动的回归点）
    let out = dyad()
        .arg("run")
        .arg(&main)
        .arg("--backend")
        .arg("vm")
        .output()
        .unwrap();
    assert!(out.status.success(), "vm run 失败：{}", out2s(&out));
    assert!(out2s(&out).contains("42"));
}

#[test]
fn unexported_symbol_reports_d0115() {
    let tmp = tmpdir("d0115");
    put(&tmp, "utils.dyad", UTIL_SRC);
    let main = put(
        &tmp,
        "main.dyad",
        "use utils.{add, private_twice}\n\nfn main():\n    log.info(\"{add(1, 2)}\")\n",
    );
    let out = dyad().arg("check").arg(&main).output().unwrap();
    assert!(!out.status.success(), "未导出符号应报错：{}", out2s(&out));
    assert!(out2s(&out).contains("D0115"), "{}", out2s(&out));
    assert!(out2s(&out).contains("未导出"), "{}", out2s(&out));
}

#[test]
fn unknown_symbol_reports_d0115() {
    let tmp = tmpdir("d0115b");
    put(&tmp, "utils.dyad", UTIL_SRC);
    let main = put(
        &tmp,
        "main.dyad",
        "use utils.{nope}\n\nfn main():\n    log.info(\"x\")\n",
    );
    let out = dyad().arg("check").arg(&main).output().unwrap();
    assert!(!out.status.success());
    assert!(out2s(&out).contains("没有顶层符号 nope"), "{}", out2s(&out));
}

#[test]
fn unimported_symbol_reports_d0102() {
    let tmp = tmpdir("d0102");
    put(&tmp, "utils.dyad", UTIL_SRC);
    // utils.add 未导入：裸引用 D0102（模块作用域的核心判据）
    let main = put(
        &tmp,
        "main.dyad",
        "fn main():\n    log.info(\"{add(1, 2)}\")\n",
    );
    let out = dyad().arg("check").arg(&main).output().unwrap();
    assert!(!out.status.success(), "未导入引用应报错：{}", out2s(&out));
    assert!(out2s(&out).contains("D0102"), "{}", out2s(&out));
    // 未导入的 ns 调用同样 D0102
    let main2 = put(
        &tmp,
        "main2.dyad",
        "fn main():\n    log.info(\"{utils.add(1, 2)}\")\n",
    );
    let out = dyad().arg("check").arg(&main2).output().unwrap();
    assert!(!out.status.success());
    assert!(out2s(&out).contains("D0102"), "{}", out2s(&out));
}

#[test]
fn private_symbol_does_not_leak_across_files() {
    let tmp = tmpdir("leak");
    put(&tmp, "utils.dyad", UTIL_SRC);
    // 跨文件私有符号全局唯一（private_twice 只在 utils 出现）也不可裸引用
    let main = put(
        &tmp,
        "main.dyad",
        "fn main():\n    log.info(\"{private_twice(3)}\")\n",
    );
    let out = dyad().arg("check").arg(&main).output().unwrap();
    assert!(!out.status.success(), "私有符号泄漏应报错：{}", out2s(&out));
    assert!(out2s(&out).contains("D0102"), "{}", out2s(&out));
}

#[test]
fn cycle_import_reports_ecycle() {
    let tmp = tmpdir("cycle");
    put(
        &tmp,
        "a.dyad",
        "use b\n\npub fn fa() -> Int:\n    return 1\n",
    );
    put(
        &tmp,
        "b.dyad",
        "use a\n\npub fn fb() -> Int:\n    return 2\n",
    );
    let main = put(
        &tmp,
        "main.dyad",
        "use a\n\nfn main():\n    log.info(\"{a.fa()}\")\n",
    );
    let out = dyad().arg("check").arg(&main).output().unwrap();
    assert!(!out.status.success(), "循环导入应报错：{}", out2s(&out));
    assert!(out2s(&out).contains("E_CYCLE"), "{}", out2s(&out));
}

#[test]
fn selective_import_conflict_reports_euse() {
    let tmp = tmpdir("conflict");
    put(&tmp, "utils.dyad", UTIL_SRC);
    let main = put(
        &tmp,
        "main.dyad",
        "use utils.{add}\n\nfn add(a: Int, b: Int) -> Int:\n    return a - b\n\nfn main():\n    log.info(\"{add(5, 2)}\")\n",
    );
    let out = dyad().arg("check").arg(&main).output().unwrap();
    assert!(!out.status.success());
    assert!(out2s(&out).contains("E_USE"), "{}", out2s(&out));
}

#[test]
fn selective_import_name_not_hijacked_by_module_stem() {
    // C6 批（T-DM1-06 回归锁）：本地文件模块 stem（calibrate.dyad）与
    // 选择性导入符号名（embedder.{calibrate}）同名时，符号调用须解析到
    // 导入符号而非被模块劫持（曾报"实参报 Map"）。三种形态均须 run 成功：
    // ①非入口文件内选择导入 + 模块仅被其他文件导入 ②同文件双 use
    // ③模块 stem 文件存在但完全未被导入
    let tmp = tmpdir("hijack");
    put(
        &tmp,
        "embedder.dyad",
        "pub struct Embedder:\n    dim: Int\n\npub fn calibrate(e: Embedder) -> Float:\n    return 0.75\n",
    );
    put(
        &tmp,
        "calibrate.dyad",
        "pub struct R:\n    tag: String\n\npub fn report(r: R) -> String:\n    return r.tag\n",
    );
    // ① 非入口文件选择导入；calibrate 模块被入口 use
    let episodic = put(
        &tmp,
        "episodic.dyad",
        "use embedder.{calibrate}\n\npub fn ep_probe() -> Float:\n    let e = Embedder(dim: 4)\n    return calibrate(e)\n",
    );
    let main = put(
        &tmp,
        "main.dyad",
        "use calibrate.{R}\nuse episodic.{ep_probe}\n\nfn main():\n    let r = R(tag: \"ok\")\n    log.info(\"{r.tag}\")\n    log.info(\"{ep_probe()}\")\n",
    );
    let out = dyad().arg("run").arg(&main).output().unwrap();
    assert!(out.status.success(), "run 失败：{}", out2s(&out));
    assert!(out2s(&out).contains("0.75"), "{}", out2s(&out));
    // ② 同文件双 use（ns calibrate + 符号 calibrate 并存）
    let both = put(
        &tmp,
        "both.dyad",
        "use calibrate.{R, report}\nuse embedder.{calibrate}\n\npub fn both_probe() -> Float:\n    let e = Embedder(dim: 4)\n    return calibrate(e)\n\npub fn both_tag() -> String:\n    return report(R(tag: \"x\"))\n",
    );
    let main2 = put(
        &tmp,
        "main2.dyad",
        "use both.{both_probe, both_tag}\n\nfn main():\n    log.info(\"{both_probe()}\")\n    log.info(\"{both_tag()}\")\n",
    );
    let out = dyad().arg("run").arg(&main2).output().unwrap();
    assert!(
        out.status.success(),
        "同文件双 use run 失败：{}",
        out2s(&out)
    );
    assert!(out2s(&out).contains("0.75"), "{}", out2s(&out));
    assert!(out2s(&out).contains("x"), "{}", out2s(&out));
    // ③ check 通过（覆盖类型检查路径）
    let out = dyad().arg("check").arg(&episodic).output().unwrap();
    assert!(out.status.success(), "check 失败：{}", out2s(&out));
}

#[test]
fn cross_module_collision_is_mangled() {
    let tmp = tmpdir("mangle");
    // a/b 各自私有同名 add：各自文件内引用互不串线
    put(
        &tmp,
        "a.dyad",
        "fn add(x: Int) -> Int:\n    return x + 1\n\npub fn go_a() -> Int:\n    return add(1)\n",
    );
    put(
        &tmp,
        "b.dyad",
        "fn add(x: Int) -> Int:\n    return x + 2\n\npub fn go_b() -> Int:\n    return add(1)\n",
    );
    let main = put(
        &tmp,
        "main.dyad",
        "use a\nuse b\n\nfn main():\n    log.info(\"{a.go_a()} {b.go_b()}\")\n",
    );
    let out = dyad().arg("run").arg(&main).output().unwrap();
    assert!(out.status.success(), "run 失败：{}", out2s(&out));
    assert!(out2s(&out).contains("2 3"), "{}", out2s(&out));
}

#[test]
fn project_mode_with_pkg_and_local_module() {
    let tmp = tmpdir("proj");
    // 依赖包（拼接兼容语义：包内声明无须 pub）
    let pkg = tmp.join("util");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("dyad.toml"),
        "[package]\nname = \"util\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(pkg.join("main.dyad"), UTIL_SRC).unwrap();
    // 本地模块 + 主程序：包依赖与本地文件模块混用
    put(
        &tmp,
        "helpers.dyad",
        "pub fn twice(x: Int) -> Int:\n    return x * 2\n",
    );
    std::fs::write(
        tmp.join("dyad.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nutil = { path = \"util\" }\n",
    )
    .unwrap();
    let main = put(
        &tmp,
        "main.dyad",
        "use util.{add}\nuse helpers\n\nfn main():\n    log.info(\"{add(twice(2), 1)}\")\n",
    );
    let out = dyad().arg("run").arg(&main).output().unwrap();
    assert!(out.status.success(), "project run 失败：{}", out2s(&out));
    assert!(out2s(&out).contains("5"), "{}", out2s(&out));
}

#[test]
fn single_file_without_use_unchanged() {
    // 零回归判据：无本地 use 的单文件走原路径，内建照常
    let tmp = tmpdir("plain");
    let main = put(&tmp, "main.dyad", "fn main():\n    log.info(\"{1 + 2}\")\n");
    let out = dyad().arg("run").arg(&main).output().unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    assert!(out2s(&out).contains("3"));
}

#[test]
fn diag_carries_source_file_name() {
    // C11（T-DM1-01）：多文件项目下诊断须定位到真实来源文件——
    // ①类型错误在模块文件 → 文件名前缀 utils.dyad:行:列；②D0115 未导出 → main.dyad 前缀
    let tmp = tmpdir("diagfile");
    put(
        &tmp,
        "dyad.toml",
        "[package]\nname = \"diagfile\"\nversion = \"0.1.0\"\n",
    );
    put(
        &tmp,
        "utils.dyad",
        "pub fn helper(n: Int) -> Int:\n    return n + \"a\"\n",
    );
    let main = put(
        &tmp,
        "main.dyad",
        "use utils.{helper}\n\nfn main():\n    let x = helper(1)\n    log.info(\"{x}\")\n",
    );
    let out = dyad().arg("check").arg(&main).output().unwrap();
    let s = out2s(&out);
    assert!(s.contains("utils.dyad:2:12"), "模块文件诊断未带文件名：{s}");

    put(
        &tmp,
        "utils.dyad",
        "fn secret() -> Int:\n    return 1\n\npub fn helper(n: Int) -> Int:\n    return n\n",
    );
    put(
        &tmp,
        "main.dyad",
        "use utils.{secret}\n\nfn main():\n    log.info(\"{secret()}\")\n",
    );
    let out = dyad().arg("check").arg(&main).output().unwrap();
    let s = out2s(&out);
    assert!(
        s.contains("main.dyad:1:1") && s.contains("D0115"),
        "D0115 未带文件名：{s}"
    );
}

#[test]
fn single_file_diag_no_file_prefix() {
    // C11 零回归：单文件模式（无 dyad.toml）诊断保持 "行:列" 原格式
    let tmp = tmpdir("nojson");
    let main = put(&tmp, "main.dyad", "fn main():\n    let x = 1 + \"a\"\n");
    let out = dyad().arg("check").arg(&main).output().unwrap();
    let s = out2s(&out);
    assert!(s.contains("D0101 [error] 2:13"), "单文件诊断格式变化：{s}");
    assert!(!s.contains(".dyad:"), "单文件诊断不应带文件名：{s}");
}

#[test]
fn builtin_prefix_shadow_warns_and_rel_import_forces_local() {
    // D0119：本地 http.dyad 存在但 use 未写 ./ → 告警（不阻断），本地文件不加载
    let tmp = tmpdir("prefix-shadow");
    put(
        &tmp,
        "http.dyad",
        "pub fn ping() -> String:\n    return \"pong\"\n",
    );
    let main = put(
        &tmp,
        "main.dyad",
        "use http.{ping}\n\nfn main():\n    log.info(\"{ping()}\")\n",
    );
    let out = dyad().arg("check").arg(&main).output().unwrap();
    let s = out2s(&out);
    assert!(out.status.success(), "告警不应阻断：{s}");
    assert!(s.contains("D0119") && s.contains("http.dyad"), "{s}");

    // 显式相对导入 use ./http → 本地优先，运行成功且无 D0119
    let main2 = put(
        &tmp,
        "main2.dyad",
        "use ./http.{ping}\n\nfn main():\n    log.info(\"{ping()}\")\n",
    );
    let out = dyad().arg("run").arg(&main2).output().unwrap();
    let s = out2s(&out);
    assert!(out.status.success(), "{s}");
    assert!(s.contains("pong"), "{s}");
    assert!(!s.contains("D0119"), "显式 ./ 不应告警：{s}");
}

#[test]
fn imported_struct_field_dep_type_and_postfix_chain() {
    // P0：选择性导入 struct 后，其字段声明类型（未导入的自定义类型）不应在调用方
    // 报 D0102；同时 `b.vals[1]` 字段后下标应解析为 Index 而非泛型类型实参
    let tmp = tmpdir("field-dep-chain");
    put(
        &tmp,
        "m.dyad",
        "pub struct Meta:\n    tag: Int\n\npub struct Boxed:\n    vals: List[Int]\n    meta: Meta\n\npub fn make_meta() -> Meta:\n    return Meta(tag: 7)\n",
    );
    let main = put(
        &tmp,
        "main.dyad",
        "use m.{Boxed, make_meta}\n\nfn main():\n    let b = Boxed(vals: [10, 20], meta: make_meta())\n    log.info(\"{b.meta.tag} {b.vals[1]}\")\n",
    );
    let out = dyad().arg("run").arg(&main).output().unwrap();
    let s = out2s(&out);
    assert!(out.status.success(), "{s}");
    assert!(s.contains("7 20"), "{s}");
}

#[test]
fn print_and_println_builtins() {
    // P1：print 不换行、println 换行；参数非 String 编译期报错
    let tmp = tmpdir("print-builtin");
    let main = put(
        &tmp,
        "main.dyad",
        "fn main():\n    print(\"a\")\n    print(\"b\")\n    println(\"c\")\n",
    );
    let out = dyad().arg("run").arg(&main).output().unwrap();
    let s = out2s(&out);
    assert!(out.status.success(), "{s}");
    assert!(s.contains("abc\n"), "{s}");
}
