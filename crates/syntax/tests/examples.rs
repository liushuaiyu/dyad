//! 验收测试：三个 Phase 0 示例必须零错误词法解析 + 零错误解析
//! （docs/语法规格_EBNF_v0.1.md 的验收标准）

use dyad_syntax::ast::Item;
use dyad_syntax::{lex, parse};

#[test]
fn lexes_all_phase0_examples() {
    for name in ["main.dyad", "infer.dyad", "batch.dyad"] {
        let path = format!("{}/../../examples/{}", env!("CARGO_MANIFEST_DIR"), name);
        let src =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {path} 失败: {e}"));
        if let Err(e) = lex(&src) {
            panic!("{name}: {e}");
        }
    }
}

/// 三示例零错误解析（验收标准）
#[test]
fn parses_all_phase0_examples() {
    let cases = [
        ("main.dyad", 13usize),  // use 4 + struct 3 + enum 1 + impl 1 + fn 4
        ("infer.dyad", 17usize), // use 7 + struct 3（含 Summary）+ enum 1 + impl 2 + fn 4
        ("batch.dyad", 9usize),  // use 5 + enum 1 + impl 1 + fn 2
    ];
    for (name, want) in cases {
        let path = format!("{}/../../examples/{}", env!("CARGO_MANIFEST_DIR"), name);
        let src =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {path} 失败: {e}"));
        let prog = parse(&src).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(prog.items.len(), want, "{name} 顶层 item 数不符");
    }
}

/// 结构抽查：main.dyad 的关键声明
#[test]
fn main_dyad_structure() {
    let src = std::fs::read_to_string(format!(
        "{}/../../examples/main.dyad",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let prog = parse(&src).unwrap();
    let names: Vec<String> = prog
        .items
        .iter()
        .map(|it| match it {
            Item::Use(u) => u.path.join("."),
            Item::Struct(s) => s.name.clone(),
            Item::Enum(e) => e.name.clone(),
            Item::Impl(i) => match &i.target {
                dyad_syntax::ast::ImplTarget::Inherent { name, .. } => format!("impl {name}"),
                dyad_syntax::ast::ImplTarget::From { from, for_name } => {
                    format!("impl From for {for_name}")
                }
            },
            Item::Fn(f) => format!("fn {}", f.name),
        })
        .collect();
    assert!(names.contains(&"CreateUser".to_string()));
    assert!(names.contains(&"User".to_string()));
    assert!(names.contains(&"ApiError".to_string()));
    assert!(names.contains(&"impl ApiError".to_string()));
    assert!(names.contains(&"fn get_user".to_string()));
    assert!(names.contains(&"fn main".to_string()));
}
