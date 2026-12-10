//! fmt 子命令端到端集成测试：真实 `dyad` 二进制。
//!
//! 验收标准（待办清单 Phase 2 fmt 项）：
//! 1. `dyad fmt` 写回后文件即为规范格式，`--check` 通过
//! 2. `--check` 对未格式化文件退出 1（CI 模式）
//! 3. 语义等价：fmt 前后 `dyad run` 行为完全一致（demo_api / demo_batch）
//!    ；五个示例 fmt 前后 `dyad check` 均通过

use std::process::{Command, Output};

fn examples(name: &str) -> String {
    format!("{}/../../examples/{}", env!("CARGO_MANIFEST_DIR"), name)
}

/// 把示例复制到临时目录（fmt 测试不改动仓库原文件）
fn temp_copy(src_name: &str, dst_name: &str) -> String {
    let src = std::fs::read_to_string(examples(src_name)).expect("读示例失败");
    let path = std::env::temp_dir().join(dst_name);
    std::fs::write(&path, &src).expect("写临时文件失败");
    path.to_string_lossy().into_owned()
}

fn temp_src(name: &str, src: &str) -> String {
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, src).expect("写临时文件失败");
    path.to_string_lossy().into_owned()
}

fn cleanup(path: &str) {
    let _ = std::fs::remove_file(path);
}

fn dyad(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dyad"))
        .args(args)
        .output()
        .expect("启动 dyad 失败")
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

// ── 基本行为 ────────────────────────────────────────────────

#[test]
fn fmt_check_passes_on_canonical_file() {
    // 先 fmt 写回，再 --check 应通过
    let path = temp_copy("demo_api.dyad", "dyad_fmt_check_ok.dyad");
    // 仓库示例已被 fmt 规范化（CI 收口后）；尾部追加一个空行使其偏离规范
    //（fmt 不保留块内空行），确保「写回」分支真实发生，测试不再依赖仓库示例状态
    {
        let src = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{src}\n")).unwrap();
    }
    let o = dyad(&["fmt", &path]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(code(&o), 0, "stdout: {out}");
    assert!(out.contains("已格式化"), "stdout: {out}");

    let o = dyad(&["fmt", &path, "--check"]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    cleanup(&path);
    assert_eq!(code(&o), 0, "stdout: {out}");
    assert!(out.contains("已是规范格式"), "stdout: {out}");
}

#[test]
fn fmt_check_fails_on_unformatted_file_exit_1() {
    // 多余空格 + 对齐冒号 → 非规范格式 → --check 退出 1 且不写回
    let src = "fn main():\n    let  x   =    1\n    log.info(\"{x}\")\n";
    let path = temp_src("dyad_fmt_check_fail.dyad", src);
    let o = dyad(&["fmt", &path, "--check"]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let after = std::fs::read_to_string(&path).unwrap();
    cleanup(&path);
    assert_eq!(code(&o), 1, "stdout: {out}");
    assert!(out.contains("未按规范格式"), "stdout: {out}");
    assert_eq!(after, src, "--check 模式不应写回文件");
}

#[test]
fn fmt_writes_back_and_is_idempotent() {
    let src = "fn main():\n    let  x   =    1\n    log.info(\"{x}\")\n";
    let path = temp_src("dyad_fmt_write.dyad", src);
    let o = dyad(&["fmt", &path]);
    assert_eq!(code(&o), 0);
    let formatted = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        formatted,
        "fn main():\n    let x = 1\n    log.info(\"{x}\")\n"
    );

    // 第二遍 fmt：已是规范格式，内容不变
    let o = dyad(&["fmt", &path]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    cleanup(&path);
    assert_eq!(code(&o), 0, "stdout: {out}");
    assert!(out.contains("已是规范格式"), "stdout: {out}");
}

#[test]
fn fmt_reports_syntax_error_exit_1() {
    let path = temp_src("dyad_fmt_syntax_err.dyad", "fn main(:\n    return 1\n");
    let o = dyad(&["fmt", &path]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    cleanup(&path);
    assert_eq!(code(&o), 1, "stdout: {out}");
    assert!(out.contains("D00"), "stdout: {out}");
}

#[test]
fn fmt_usage_error_exit_2() {
    let o = dyad(&["fmt"]);
    assert_eq!(code(&o), 2);
}

// ── 语义等价验收：fmt 前后行为一致 ──────────────────────────

/// 两个可运行示例：fmt 前后 `dyad run` 的 stdout 与退出码完全一致
#[test]
fn run_behavior_identical_after_fmt_demo_api() {
    run_equiv("demo_api.dyad", "dyad_fmt_equiv_api.dyad");
}

#[test]
fn run_behavior_identical_after_fmt_demo_batch() {
    run_equiv("demo_batch.dyad", "dyad_fmt_equiv_batch.dyad");
}

/// 示例 4：Channel/select 演示在 interp 下输出确定（join 先于消费）
#[test]
fn run_behavior_identical_after_fmt_demo_channel() {
    run_equiv("demo_channel.dyad", "dyad_fmt_equiv_channel.dyad");
}

fn run_equiv(src_name: &str, tmp_name: &str) {
    // 原文件行为
    let before = dyad(&["run", &examples(src_name)]);

    // fmt 后行为
    let path = temp_copy(src_name, tmp_name);
    let o = dyad(&["fmt", &path]);
    assert_eq!(
        code(&o),
        0,
        "fmt 失败: {}",
        String::from_utf8_lossy(&o.stdout)
    );
    let after = dyad(&["run", &path]);
    cleanup(&path);

    assert_eq!(
        code(&before),
        code(&after),
        "退出码不一致（{} vs {}）",
        code(&before),
        code(&after)
    );
    assert_eq!(
        String::from_utf8_lossy(&before.stdout),
        String::from_utf8_lossy(&after.stdout),
        "stdout 不一致"
    );
    assert_eq!(
        String::from_utf8_lossy(&before.stderr),
        String::from_utf8_lossy(&after.stderr),
        "stderr 不一致"
    );
}

/// 六个示例：fmt 后 `dyad check` 仍通过（覆盖三个不可运行的 FFI 示例）
#[test]
fn check_passes_on_all_five_examples_after_fmt() {
    for name in [
        "main.dyad",
        "infer.dyad",
        "batch.dyad",
        "demo_api.dyad",
        "demo_batch.dyad",
        "demo_channel.dyad",
    ] {
        let path = temp_copy(name, "dyad_fmt_chk_equiv.dyad");
        // batch.dyad 经本地模块 use infer.{...} 导入：临时目录须带 infer.dyad 模块文件
        if name == "batch.dyad" {
            temp_copy("infer.dyad", "infer.dyad");
        }
        let o = dyad(&["fmt", &path]);
        assert_eq!(code(&o), 0, "{name} fmt 失败");
        let o = dyad(&["check", &path]);
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        cleanup(&path);
        if name == "batch.dyad" {
            let infer_path = temp_copy("infer.dyad", "infer.dyad");
            cleanup(&infer_path);
        }
        assert_eq!(code(&o), 0, "{name} fmt 后 check 失败: {out}");
        assert!(out.contains("OK"), "{name}: {out}");
    }
}

/// fmt 写回后的文件再次 `dyad fmt --check` 必须通过（两遍零 diff 的端到端形态）
#[test]
fn fmt_check_roundtrip_all_examples() {
    for name in [
        "main.dyad",
        "infer.dyad",
        "batch.dyad",
        "demo_api.dyad",
        "demo_batch.dyad",
        "demo_channel.dyad",
    ] {
        let path = temp_copy(name, "dyad_fmt_roundtrip.dyad");
        dyad(&["fmt", &path]);
        let o = dyad(&["fmt", &path, "--check"]);
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        cleanup(&path);
        assert_eq!(code(&o), 0, "{name} 二次 fmt --check 失败: {out}");
    }
}

#[test]
fn fmt_preserves_explicit_relative_import_marker() {
    let path = temp_src(
        "dyad_fmt_rel_use.dyad",
        "use ./http.{ping}\n\nfn main():\n    log.info(\"{ping()}\")\n",
    );
    let o = dyad(&["fmt", &path]);
    assert_eq!(code(&o), 0);
    let s = std::fs::read_to_string(&path).unwrap();
    cleanup(&path);
    assert!(s.starts_with("use ./http.{ping}"), "fmt 丢失 ./：{s}");
}

#[test]
fn fmt_preserves_hash_line_comments() {
    let path = temp_src(
        "dyad_fmt_hash_comments.dyad",
        "# 顶部行注释\nfn main():\n    # 块内注释\n    log.info(\"x\") # 尾注释\n",
    );
    let o = dyad(&["fmt", &path]);
    assert_eq!(code(&o), 0);
    let s = std::fs::read_to_string(&path).unwrap();
    cleanup(&path);
    assert!(s.contains("# 顶部行注释"), "顶部注释丢失：{s}");
    assert!(s.contains("# 块内注释"), "块内注释丢失：{s}");
    assert!(s.contains("# 尾注释"), "尾注释丢失：{s}");
}

#[test]
fn fmt_preserves_explicit_call_type_args() {
    let path = temp_src(
        "dyad_fmt_call_type_args.dyad",
        "fn main():\n    let q = Channel[Int](1)\n    q.send(1)\n",
    );
    let o = dyad(&["fmt", &path]);
    assert_eq!(code(&o), 0);
    let s = std::fs::read_to_string(&path).unwrap();
    cleanup(&path);
    assert!(s.contains("Channel[Int](1)"), "fmt 丢失类型实参：{s}");
}
