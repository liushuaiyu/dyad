//! 验收测试：三个 Phase 0 示例必须零错误词法解析
//! （docs/语法规格_EBNF_v0.1.md 的验收标准）

use dyad_syntax::lex;

#[test]
fn lexes_all_phase0_examples() {
    for name in ["main.dyad", "infer.dyad", "batch.dyad"] {
        let path = format!("{}/../../examples/{}", env!("CARGO_MANIFEST_DIR"), name);
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读取 {path} 失败: {e}"));
        if let Err(e) = lex(&src) {
            panic!("{name}: {e}");
        }
    }
}
