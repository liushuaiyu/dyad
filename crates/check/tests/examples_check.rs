//! 三示例类型检查冒烟测试：零类型诊断 + 关键推断断言

use dyad_check::check_detailed_with_dyi;
use dyad_syntax::dyi::DyiRegistry;
use std::path::Path;

fn examples_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples")
}

fn check_file(
    path: &str,
) -> (
    Vec<String>,
    std::collections::HashMap<String, String>,
    Vec<String>,
) {
    let src = std::fs::read_to_string(path).expect("读取示例失败");
    let prog = dyad_syntax::parse(&src).expect("解析失败");
    let dyi = DyiRegistry::load_dir(&examples_dir()).unwrap();
    let (diags, bindings, notes) = check_detailed_with_dyi(&prog, &dyi);
    (
        diags
            .iter()
            .map(|d| format!("{} {}", d.code, d.message))
            .collect(),
        bindings,
        notes,
    )
}

#[test]
fn example1_main_dyad_checks_clean() {
    let (diags, _, _) = check_file(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/main.dyad"
    ));
    assert!(diags.is_empty(), "示例 1 应零类型诊断：{diags:?}");
}

#[test]
fn example2_infer_dyad_checks_clean() {
    let (diags, b, _) = check_file(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/infer.dyad"
    ));
    assert!(diags.is_empty(), "示例 2 应零类型诊断：{diags:?}");
    // csv/fs 管线元素类型贯通
    assert_eq!(b["run_pipeline.rows"], "List[Map[String, String]]");
    assert_eq!(b["run_pipeline.text"], "String");
    assert_eq!(b["run_pipeline.top"], "List[Int]");
    assert_eq!(b["run_pipeline.conf"], "List[Float]");
}

#[test]
fn example3_batch_dyad_checks_clean() {
    let (diags, b, _) = check_file(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/batch.dyad"
    ));
    assert!(diags.is_empty(), "示例 3 应零类型诊断：{diags:?}");
    // 泛型 map 中闭包参数 p 由 List[String] 推断
    assert_eq!(b["main.p"], "String");
    // spawn run_one → Task[List[Label], JobError]；join_timeout → Result[T, JoinError[E]]
    assert_eq!(b["main.tasks"], "List[Task[List[Label], JobError]]");
}
