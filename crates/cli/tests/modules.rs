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
    put(&tmp, "helpers.dyad", "pub fn twice(x: Int) -> Int:\n    return x * 2\n");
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
    let main = put(
        &tmp,
        "main.dyad",
        "fn main():\n    log.info(\"{1 + 2}\")\n",
    );
    let out = dyad().arg("run").arg(&main).output().unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    assert!(out2s(&out).contains("3"));
}
