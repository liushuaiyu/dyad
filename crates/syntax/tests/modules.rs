//! 模块系统 v0：pub 前缀解析 + 相对路径 use + fmt 往返

use dyad_fmt::format_source;
use dyad_syntax::ast::*;
use dyad_syntax::parse;

#[test]
fn pub_prefix_parses_for_all_four_decls() {
    let src = "pub fn f() -> Int:\n    return 1\n\npub struct S:\n    x: Int\n\npub enum E:\n    A\n    B(Int)\n\npub impl S:\n    fn get(self) -> Int:\n        return self.x\n";
    let prog = parse(src).expect("pub 前缀应可解析");
    assert_eq!(prog.items.len(), 4);
    assert!(matches!(&prog.items[0], Item::Fn(f) if f.is_pub && f.name == "f"));
    assert!(matches!(&prog.items[1], Item::Struct(s) if s.is_pub && s.name == "S"));
    assert!(matches!(&prog.items[2], Item::Enum(e) if e.is_pub && e.name == "E"));
    assert!(matches!(&prog.items[3], Item::Impl(i) if i.is_pub));
}

#[test]
fn non_pub_items_default_to_false() {
    let prog = parse("fn f():\n    pass\n").expect("普通 fn 可解析");
    assert!(matches!(&prog.items[0], Item::Fn(f) if !f.is_pub));
}

#[test]
fn pub_still_usable_as_plain_identifier() {
    // pub 未作关键字：可作变量名 / fn 名（pub 前缀仅在顶层紧随四种声明时生效）
    let prog = parse("fn pub() -> Int:\n    return 1\n").expect("fn pub 应可解析");
    assert!(matches!(&prog.items[0], Item::Fn(f) if f.name == "pub" && !f.is_pub));
}

#[test]
fn relative_use_prefix_is_stripped() {
    // `use ./sub/utils`（斜杠分段）与 `use sub.utils`（点分段）同义：
    // `./` 前缀剥除，分隔符归一化，fmt 输出点分段
    let prog = parse("use ./sub/utils\nuse sub.utils\nuse ./a.b\n").expect("相对路径 use 可解析");
    match (&prog.items[0], &prog.items[1], &prog.items[2]) {
        (Item::Use(a), Item::Use(b), Item::Use(c)) => {
            assert_eq!(a.path, vec!["sub".to_string(), "utils".to_string()]);
            assert!(!a.is_py);
            assert_eq!(a.path, b.path);
            assert_eq!(c.path, vec!["a".to_string(), "b".to_string()]);
        }
        _ => panic!("应为 Use 声明"),
    }
}

#[test]
fn fmt_preserves_pub_prefix() {
    let src = "pub fn f() -> Int:\n    return 1\n\npub enum E:\n    A(Int)\n";
    let out = format_source(src).expect("fmt 应成功");
    assert_eq!(out, src);
    // 再格式化一次（幂等）
    assert_eq!(format_source(&out).expect("fmt 幂等"), out);
}
