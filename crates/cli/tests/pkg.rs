//! 包管理端到端集成测试（docs/包管理_v0.md §6/§8）
//!
//! 进程级：启动真实 dyad 二进制，验证 new/add/build/run 的 manifest 感知、
//! 依赖拼接、锁文件钉版本、E_USE_ITEM/E_MISSING 诊断。

use std::path::{Path, PathBuf};
use std::process::Command;

fn dyad() -> Command {
    Command::new(env!("CARGO_BIN_EXE_dyad"))
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dyad-cli-pkg-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 在 dir 下放一个 registry 包（dyad.toml + main.dyad）
fn put_reg_pkg(reg: &Path, name: &str, ver: &str, body: &str) {
    let p = reg.join(name).join(ver);
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(
        p.join("dyad.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"{ver}\"\n"),
    )
    .unwrap();
    std::fs::write(p.join("main.dyad"), body).unwrap();
}

/// 建项目：dyad.toml + main.dyad
fn put_project(dir: &Path, deps_toml: &str, main_src: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let mut m = format!("[package]\nname = \"{}\"\nversion = \"0.1.0\"\n", dir.file_name().unwrap().to_string_lossy());
    if !deps_toml.is_empty() {
        m.push_str(&format!("\n[dependencies]\n{deps_toml}"));
    }
    std::fs::write(dir.join("dyad.toml"), m).unwrap();
    std::fs::write(dir.join("main.dyad"), main_src).unwrap();
}

fn out2s(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const UTIL_BODY: &str = "fn hello() -> String:\n    return \"hello from util\"\n";
const APP_MAIN: &str = "use util.{hello}\n\nfn main():\n    log.info(hello())\n";

#[test]
fn registry_dep_build_run_and_lock_pinning() {
    let tmp = tmpdir("reg-e2e");
    let reg = tmp.join("registry");
    put_reg_pkg(&reg, "util", "0.1.0", UTIL_BODY);
    put_reg_pkg(&reg, "util", "0.1.2", UTIL_BODY);
    let app = tmp.join("app");
    put_project(&app, "util = { registry = \"0.1\" }\n", APP_MAIN);

    // build：解析 + 写锁 + 拼接检查
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .arg("build")
        .arg(app.to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "build 失败：{}", out2s(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("util@0.1.2"), "{stdout}");
    assert!(stdout.contains("顶层声明"), "{stdout}");
    // 锁文件钉住最高版本
    let lock = std::fs::read_to_string(app.join("dyad.lock")).unwrap();
    assert!(lock.contains("version = \"0.1.2\""), "{lock}");

    // run：manifest 自动发现（main.dyad 在项目内）
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .arg("run")
        .arg(app.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "run 失败：{}", out2s(&out));
    assert!(out2s(&out).contains("hello from util"), "{}", out2s(&out));

    // 锁钉版本：registry 出现 0.1.3 后仍用 0.1.2
    put_reg_pkg(&reg, "util", "0.1.3", UTIL_BODY);
    let lock_before = lock.clone();
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .arg("build")
        .arg(app.to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("util@0.1.2"), "锁未钉住：{stdout}");
    assert_eq!(
        std::fs::read_to_string(app.join("dyad.lock")).unwrap(),
        lock_before,
        "锁内容不应重写"
    );
}

#[test]
fn registry_dep_run_both_backends() {
    let tmp = tmpdir("reg-vm");
    let reg = tmp.join("registry");
    put_reg_pkg(&reg, "util", "0.1.0", UTIL_BODY);
    let app = tmp.join("app");
    put_project(&app, "util = { registry = \"0.1\" }\n", APP_MAIN);
    for backend in ["interp", "vm"] {
        let out = dyad()
            .env("DYAD_REGISTRY", &reg)
            .args(["run", "--backend", backend])
            .arg(app.join("main.dyad").to_string_lossy().as_ref())
            .output()
            .unwrap();
        assert!(out.status.success(), "{backend} 失败：{}", out2s(&out));
        assert!(out2s(&out).contains("hello from util"), "{}", out2s(&out));
    }
}

#[test]
fn path_dep_e2e() {
    let tmp = tmpdir("path-e2e");
    let util = tmp.join("util");
    put_project(&util, "", UTIL_BODY);
    let app = tmp.join("app");
    put_project(&app, "util = { path = \"../util\" }\n", APP_MAIN);
    let out = dyad()
        .arg("run")
        .arg(app.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    assert!(out2s(&out).contains("hello from util"), "{}", out2s(&out));
}

#[test]
fn git_dep_e2e_local_repo() {
    let tmp = tmpdir("git-e2e");
    let repo = tmp.join("util-repo");
    put_project(&repo, "", UTIL_BODY);
    for args in [
        vec!["init", repo.to_string_lossy().as_ref()],
        vec!["-C", repo.to_string_lossy().as_ref(), "add", "."],
        vec![
            "-C",
            repo.to_string_lossy().as_ref(),
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-m",
            "init",
        ],
    ] {
        let st = Command::new("git").args(&args).output().unwrap();
        assert!(st.status.success(), "git {:?} 失败：{}", args, out2s(&st));
    }
    let app = tmp.join("app");
    // TOML 基本字符串会把 \U 当 unicode 转义，git URL 用正斜杠
    let url = repo.display().to_string().replace('\\', "/");
    put_project(&app, &format!("util = {{ git = \"{url}\" }}\n"), APP_MAIN);
    let out = dyad()
        .env("DYAD_CACHE", tmp.join("cache"))
        .arg("run")
        .arg(app.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    assert!(out2s(&out).contains("hello from util"), "{}", out2s(&out));
    // 缓存目录已建（二次 run 走缓存）
    assert!(tmp.join("cache").join("git").exists());
}

#[test]
fn new_and_add_flow() {
    let tmp = tmpdir("new-add");
    let reg = tmp.join("registry");
    put_reg_pkg(&reg, "util", "0.1.0", UTIL_BODY);
    // new
    let out = dyad()
        .current_dir(&tmp)
        .arg("new")
        .arg("myproj")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    assert!(tmp.join("myproj").join("dyad.toml").is_file());
    assert!(tmp.join("myproj").join("main.dyad").is_file());
    // add（registry 依赖）
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .current_dir(tmp.join("myproj"))
        .arg("add")
        .arg("util@0.1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    let m = std::fs::read_to_string(tmp.join("myproj").join("dyad.toml")).unwrap();
    assert!(m.contains("util = { registry = \"0.1\" }"), "{m}");
    // add 重复 → 报错
    let out = dyad()
        .current_dir(tmp.join("myproj"))
        .arg("add")
        .arg("util")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out2s(&out).contains("已存在"), "{}", out2s(&out));
    // build 通过
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .arg("build")
        .arg(tmp.join("myproj").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
}

#[test]
fn e_use_item_missing_in_pkg() {
    let tmp = tmpdir("use-item");
    let reg = tmp.join("registry");
    put_reg_pkg(&reg, "util", "0.1.0", UTIL_BODY);
    let app = tmp.join("app");
    put_project(
        &app,
        "util = { registry = \"0.1\" }\n",
        "use util.{nonexistent}\n\nfn main():\n    return\n",
    );
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .arg("run")
        .arg(app.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out2s(&out).contains("E_USE_ITEM"), "{}", out2s(&out));
}

#[test]
fn e_use_item_pkg_not_declared() {
    let tmp = tmpdir("use-pkg");
    let app = tmp.join("app");
    put_project(&app, "", "use ghost.{item}\n\nfn main():\n    return\n");
    let out = dyad()
        .arg("run")
        .arg(app.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out2s(&out).contains("E_USE_ITEM"), "{}", out2s(&out));
}

#[test]
fn e_missing_unknown_registry_pkg() {
    let tmp = tmpdir("missing");
    let app = tmp.join("app");
    put_project(&app, "ghost = { registry = \"0.1\" }\n", "fn main():\n    return\n");
    let out = dyad()
        .env("DYAD_REGISTRY", tmp.join("empty-registry"))
        .arg("build")
        .arg(app.to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out2s(&out).contains("E_MISSING"), "{}", out2s(&out));
}

#[test]
fn e_dup_top_level_name_conflict() {
    let tmp = tmpdir("dup");
    let reg = tmp.join("registry");
    put_reg_pkg(&reg, "util", "0.1.0", "fn hello() -> Int:\n    return 1\n");
    let app = tmp.join("app");
    put_project(
        &app,
        "util = { registry = \"0.1\" }\n",
        "fn hello() -> Int:\n    return 2\n\nfn main():\n    return\n",
    );
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .arg("build")
        .arg(app.to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out2s(&out).contains("E_DUP"), "{}", out2s(&out));
}

#[test]
fn no_manifest_keeps_single_file_behavior() {
    let tmp = tmpdir("nofile");
    let src = tmp.join("solo.dyad");
    std::fs::write(&src, "fn main():\n    log.info(\"solo\")\n").unwrap();
    let out = dyad()
        .arg("run")
        .arg(src.to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    assert!(out2s(&out).contains("solo"), "{}", out2s(&out));
}
