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
    let mut m = format!(
        "[package]\nname = \"{}\"\nversion = \"0.1.0\"\n",
        dir.file_name().unwrap().to_string_lossy()
    );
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

/// T-DM4-02：多文件依赖包——入口 use 包内本地模块；宿主 `use pkg.{门面}` 解析到
/// 定义模块（跨模块符号），包内私有符号不可被宿主导入（D0115）
#[test]
fn multi_file_dep_e2e() {
    let tmp = tmpdir("multi-file");
    let util = tmp.join("util");
    std::fs::create_dir_all(&util).unwrap();
    std::fs::write(
        util.join("dyad.toml"),
        "[package]\nname = \"util\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        util.join("main.dyad"),
        "use engine.{facade}\nuse api.{Greeting}\n",
    )
    .unwrap();
    std::fs::write(
        util.join("api.dyad"),
        "pub struct Greeting:\n    msg: String\n",
    )
    .unwrap();
    std::fs::write(
        util.join("engine.dyad"),
        "use api.{Greeting}\n\nfn hidden() -> String:\n    return \"hidden\"\n\npub fn facade() -> String:\n    let g = Greeting(msg: \"hello multi-file\")\n    return g.msg\n",
    )
    .unwrap();
    let app = tmp.join("app");
    put_project(
        &app,
        "util = { path = \"../util\" }\n",
        "use util.{facade}\n\nfn main():\n    log.info(facade())\n",
    );
    for backend in ["interp", "vm"] {
        let out = dyad()
            .args(["run", "--backend", backend])
            .arg(app.join("main.dyad").to_string_lossy().as_ref())
            .output()
            .unwrap();
        assert!(out.status.success(), "{backend} 失败：{}", out2s(&out));
        assert!(out2s(&out).contains("hello multi-file"), "{}", out2s(&out));
    }
    // 包内私有符号不可被宿主导入
    put_project(
        &app,
        "util = { path = \"../util\" }\n",
        "use util.{hidden}\n\nfn main():\n    log.info(hidden())\n",
    );
    let out = dyad()
        .arg("check")
        .arg(app.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(!out.status.success(), "私有符号应被拒绝：{}", out2s(&out));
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
    put_project(
        &app,
        "ghost = { registry = \"0.1\" }\n",
        "fn main():\n    return\n",
    );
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

// ── §8 收口：publish / 哈希校验 / git 版本枚举 ──────────────────

#[test]
fn publish_flow_and_hash_sidecar() {
    let tmp = tmpdir("publish");
    let reg = tmp.join("registry");
    let lib = tmp.join("mylib");
    put_project(&lib, "", UTIL_BODY);

    // publish：拷入 registry + 写 sidecar
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .arg("publish")
        .arg(lib.to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "publish 失败：{}", out2s(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("mylib@0.1.0"), "{stdout}");
    assert!(stdout.contains("sha256:"), "{stdout}");
    assert!(reg.join("mylib").join("0.1.0").join("dyad.toml").is_file());
    assert!(reg.join("mylib").join("0.1.0").join("main.dyad").is_file());
    assert!(reg.join("mylib").join("0.1.0.sha256").is_file());

    // 重复 publish 同版本 → 拒绝覆盖
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .arg("publish")
        .arg(lib.to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out2s(&out).contains("E_PUBLISH"), "{}", out2s(&out));
    assert!(out2s(&out).contains("不允许覆盖"), "{}", out2s(&out));

    // 消费：从 registry 依赖已发布的包（哈希校验通过）
    let app = tmp.join("app");
    put_project(
        &app,
        "mylib = { registry = \"0.1\" }\n",
        APP_MAIN.replace("util", "mylib").as_str(),
    );
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .arg("run")
        .arg(app.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "run 失败：{}", out2s(&out));
    assert!(out2s(&out).contains("hello from util"), "{}", out2s(&out));

    // 锁文件记录哈希
    let lock = std::fs::read_to_string(app.join("dyad.lock")).unwrap();
    assert!(lock.contains("hash = \""), "{lock}");

    // 篡改 registry 内容 → E_HASH
    std::fs::write(
        reg.join("mylib").join("0.1.0").join("main.dyad"),
        "fn hello() -> String:\n    return \"tampered\"\n",
    )
    .unwrap();
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .arg("run")
        .arg(app.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out2s(&out).contains("E_HASH"), "{}", out2s(&out));
}

#[test]
fn publish_strip_tests_flow() {
    let tmp = tmpdir("publish-strip");
    let reg = tmp.join("registry");
    let lib = tmp.join("mylib");
    let src = "\
## 生产函数
fn hello() -> String:
    return \"hello from util\"

## 测试（发布时应剥离，含文档注释）
fn test_hello():
    assert_eq(hello(), \"hello from util\")

## 尾部生产函数
fn twice(n: Int) -> Int:
    return n * 2
";
    put_project(&lib, "", src);

    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .args(["publish", lib.to_string_lossy().as_ref(), "--strip-tests"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "publish --strip-tests 失败：{}",
        out2s(&out)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("已剥离测试"), "{stdout}");

    let published =
        std::fs::read_to_string(reg.join("mylib").join("0.1.0").join("main.dyad")).unwrap();
    assert!(
        !published.contains("test_hello"),
        "测试函数未剥离：{published}"
    );
    assert!(
        !published.contains("测试（发布时应剥离"),
        "测试文档注释未剥离：{published}"
    );
    assert!(published.contains("fn hello()"), "{published}");
    assert!(published.contains("fn twice(n: Int)"), "{published}");

    // 剥离后的副本哈希与 sidecar 一致，可作为依赖消费
    let app = tmp.join("app");
    put_project(
        &app,
        "mylib = { registry = \"0.1\" }\n",
        "use mylib.{hello}\n\nfn main():\n    log.info(hello())\n",
    );
    let out = dyad()
        .env("DYAD_REGISTRY", &reg)
        .args(["run", app.join("main.dyad").to_string_lossy().as_ref()])
        .output()
        .unwrap();
    assert!(out.status.success(), "run 失败：{}", out2s(&out));
    assert!(out2s(&out).contains("hello from util"), "{}", out2s(&out));
}

#[test]
fn git_dep_req_enumeration_e2e() {
    let tmp = tmpdir("git-enum");
    let repo = tmp.join("util-repo");
    // base 提交（版本 0.0.0，避免首 tag 无改动）
    put_project(&repo, "", UTIL_BODY);
    std::fs::write(
        repo.join("dyad.toml"),
        "[package]\nname = \"util-repo\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    let repo_s = repo.to_string_lossy().to_string();
    let git = |args: &[&str]| {
        let st = Command::new("git").args(args).output().unwrap();
        assert!(st.status.success(), "git {args:?} 失败：{}", out2s(&st));
    };
    git(&["init", &repo_s]);
    git(&["-C", &repo_s, "config", "user.email", "t@t"]);
    git(&["-C", &repo_s, "config", "user.name", "t"]);
    git(&["-C", &repo_s, "add", "."]);
    git(&["-C", &repo_s, "commit", "-m", "base"]);
    // 两个版本 tag（0.1.0 / 0.2.0），dyad.toml version 随 tag 变
    for ver in ["0.1.0", "0.2.0"] {
        std::fs::write(
            repo.join("dyad.toml"),
            format!("[package]\nname = \"util_repo\"\nversion = \"{ver}\"\n"),
        )
        .unwrap();
        git(&["-C", &repo_s, "add", "."]);
        git(&["-C", &repo_s, "commit", "-m", ver]);
        git(&["-C", &repo_s, "tag", &format!("v{ver}")]);
    }
    let url = repo_s.replace('\\', "/");
    let app_main = APP_MAIN.replace("util", "util_repo");

    // req = "0.1" → 枚举 tags 取 v0.1.0
    let app1 = tmp.join("app1");
    put_project(
        &app1,
        &format!("util_repo = {{ git = \"{url}\", req = \"0.1\" }}\n"),
        &app_main,
    );
    let out = dyad()
        .env("DYAD_CACHE", tmp.join("cache"))
        .arg("run")
        .arg(app1.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    let lock = std::fs::read_to_string(app1.join("dyad.lock")).unwrap();
    assert!(lock.contains("version = \"0.1.0\""), "{lock}");

    // req = "0.2" → 取 v0.2.0
    let app2 = tmp.join("app2");
    put_project(
        &app2,
        &format!("util_repo = {{ git = \"{url}\", req = \"0.2\" }}\n"),
        &app_main,
    );
    let out = dyad()
        .env("DYAD_CACHE", tmp.join("cache"))
        .arg("run")
        .arg(app2.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    let lock = std::fs::read_to_string(app2.join("dyad.lock")).unwrap();
    assert!(lock.contains("version = \"0.2.0\""), "{lock}");

    // tag = 精确钉住旧版本
    let app3 = tmp.join("app3");
    put_project(
        &app3,
        &format!("util_repo = {{ git = \"{url}\", tag = \"v0.1.0\" }}\n"),
        &app_main,
    );
    let out = dyad()
        .env("DYAD_CACHE", tmp.join("cache"))
        .arg("run")
        .arg(app3.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    let lock = std::fs::read_to_string(app3.join("dyad.lock")).unwrap();
    assert!(lock.contains("version = \"0.1.0\""), "{lock}");

    // add --git --tag 写出 tag 键
    let app4 = tmp.join("app4");
    put_project(&app4, "", "fn main():\n    return\n");
    let out = dyad()
        .current_dir(&app4)
        .args(["add", "util_repo", "--git", &url, "--tag", "v0.1.0"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", out2s(&out));
    let m = std::fs::read_to_string(app4.join("dyad.toml")).unwrap();
    assert!(m.contains("tag = \"v0.1.0\""), "{m}");
}

#[test]
fn project_mode_respects_passed_file_and_warns_orphans() {
    let app = tmpdir("entry-override");
    put_project(&app, "", "fn main():\n    log.info(\"ENTRY\")\n");
    std::fs::write(app.join("alt.dyad"), "fn main():\n    log.info(\"ALT\")\n").unwrap();
    std::fs::write(
        app.join("orphan.dyad"),
        "fn test_orphan():\n    assert_eq(1, 1, \"x\")\n",
    )
    .unwrap();

    // run <alt>：尊重传入文件（旧行为会跑 manifest entry 的 ENTRY）
    let out = dyad()
        .arg("run")
        .arg(app.join("alt.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    let s = out2s(&out);
    assert!(out.status.success(), "{s}");
    assert!(s.contains("ALT") && !s.contains("ENTRY"), "{s}");

    // check <entry>：入口不可达模块告警 D0120
    let out = dyad()
        .arg("check")
        .arg(app.join("main.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    let s = out2s(&out);
    assert!(out.status.success(), "{s}");
    assert!(s.contains("D0120") && s.contains("orphan.dyad"), "{s}");

    // check <alt> 显式指定：其余文件不在本次范围，不告警
    let out = dyad()
        .arg("check")
        .arg(app.join("alt.dyad").to_string_lossy().as_ref())
        .output()
        .unwrap();
    let s = out2s(&out);
    assert!(out.status.success(), "{s}");
    assert!(!s.contains("D0120"), "显式文件不应告警孤儿：{s}");
}
