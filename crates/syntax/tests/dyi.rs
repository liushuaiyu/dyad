//! .dyi 解析器与注册表测试（对 examples/torch.dyi 真文件 + 合成用例）

use dyad_syntax::dyi::{
    parse_dyi, parse_type, registry_for_source, DyiBlock, DyiFn, DyiRegistry, DyiType,
};
use std::path::Path;

const TORCH_DYI: &str = include_str!("../../../examples/torch.dyi");
const TRANSFORMERS_DYI: &str = include_str!("../../../examples/transformers.dyi");

#[test]
fn parse_torch_dyi_example() {
    let f = parse_dyi(TORCH_DYI).unwrap();
    assert_eq!(f.blocks.len(), 3);
    // module 块
    let (DyiBlock::Module { module, fns }) = &f.blocks[0] else {
        panic!("第一块应为 module");
    };
    assert_eq!(module, "torch");
    assert_eq!(fns.len(), 2);
    let load = &fns[0];
    assert_eq!(load.name, "load");
    assert_eq!(load.full, "torch.load");
    assert!(load.throws);
    assert_eq!(load.arity(), 2);
    assert_eq!(load.params[0].ty.as_ref().unwrap().display(), "String");
    assert_eq!(load.params[1].default.as_deref(), Some("\"cpu\""));
    assert_eq!(load.ret.display(), "Module");
    let cuda = &fns[1];
    assert_eq!(cuda.name, "cuda.is_available"); // module 块内点分名
    assert_eq!(cuda.ret.display(), "Bool");
    // class 块：torch.Tensor
    let (DyiBlock::Class { full_name, fns }) = &f.blocks[1] else {
        panic!("第二块应为 class");
    };
    assert_eq!(full_name, "torch.Tensor");
    let softmax = fns.iter().find(|f| f.name == "softmax").unwrap();
    assert!(softmax.has_self());
    assert_eq!(softmax.arity(), 1);
    assert_eq!(softmax.params[1].ty.as_ref().unwrap().display(), "Int");
    assert_eq!(softmax.ret.display(), "Tensor");
    let cpu = fns.iter().find(|f| f.name == "cpu").unwrap();
    assert!(!cpu.throws);
    let to_list = fns.iter().find(|f| f.name == "to_list").unwrap();
    assert_eq!(to_list.ret.display(), "List[Float]");
}

#[test]
fn parse_transformers_dyi_example() {
    let f = parse_dyi(TRANSFORMERS_DYI).unwrap();
    assert_eq!(f.blocks.len(), 2);
    let (DyiBlock::Class { full_name, fns }) = &f.blocks[0] else {
        panic!("应为 class");
    };
    assert_eq!(full_name, "transformers.AutoTokenizer");
    let fp = &fns[0];
    assert_eq!(fp.name, "from_pretrained");
    assert!(!fp.has_self()); // classmethod：无 self
    assert_eq!(fp.arity(), 1);
}

#[test]
fn parse_errors() {
    // 缺冒号
    assert!(parse_dyi("py module torch\n    fn load() -> Py").is_err());
    // 未知块头
    assert!(parse_dyi("module torch:").is_err());
    // fn 缺返回类型
    assert!(parse_dyi("py module t:\n    fn load() ").is_err());
    // 非法类型
    assert!(parse_dyi("py module t:\n    fn load() -> [x]").is_err());
    // 参数缺类型
    assert!(parse_dyi("py module t:\n    fn load(path) -> Py").is_err());
}

#[test]
fn parse_type_variants() {
    let d = |s: &str| parse_type(s, 1).unwrap().display();
    assert_eq!(d("Int"), "Int");
    assert_eq!(d("Int?"), "Int?");
    assert_eq!(d("List[Py]"), "List[Py]");
    assert_eq!(d("Map[String, Float]"), "Map[String, Float]");
    assert_eq!(d("torch.Tensor"), "torch.Tensor");
    assert!(parse_type("List[Int, Int]", 1).is_err());
    assert!(parse_type("", 1).is_err());
}

/// std 前缀块头（std.dyi 内建契约，docs/标准库_v1.md §6）
#[test]
fn parse_std_blocks() {
    let src = "std module json:\n    fn parse(text: String) -> Result[Map[String, V], String]\n\nstd class Server:\n    fn run(self) -> Never\n";
    let f = parse_dyi(src).unwrap();
    assert_eq!(f.blocks.len(), 2);
    let (DyiBlock::Module { module, fns }) = &f.blocks[0] else {
        panic!("第一块应为 module");
    };
    assert_eq!(module, "json");
    assert_eq!(fns[0].name, "parse");
    assert_eq!(fns[0].full, "json.parse");
    let (DyiBlock::Class { full_name, fns }) = &f.blocks[1] else {
        panic!("第二块应为 class");
    };
    assert_eq!(full_name, "Server");
    assert!(fns[0].has_self());
    assert_eq!(fns[0].ret.display(), "Never");
    // 未知块头仍报错
    assert!(parse_dyi("module json:").is_err());
}

/// std.dyi 所需的类型形态：泛型具名/元组/fn 类型/嵌套括号的深度感知切分
#[test]
fn parse_std_type_forms() {
    let d = |s: &str| parse_type(s, 1).unwrap().display();
    // 泛型具名（Result/Task/JoinError/Server 等）
    assert_eq!(d("Result[T, E]"), "Result[T, E]");
    assert_eq!(d("JoinError[E]"), "JoinError[E]");
    assert_eq!(d("Server[S]"), "Server[S]");
    assert_eq!(d("Option[T]"), "T?");
    // 元组与 fn 类型
    assert_eq!(d("(A, B)"), "(A, B)");
    assert_eq!(d("fn(T) -> U"), "fn(T) -> U");
    assert_eq!(d("fn() -> Int"), "fn() -> Int");
    // 深度感知：嵌套括号内的逗号不切分
    assert_eq!(d("List[(A, B)]"), "List[(A, B)]");
    assert_eq!(
        d("Result[Map[String, V], String]"),
        "Result[Map[String, V], String]"
    );
    assert_eq!(d("List[List[T]]"), "List[List[T]]");
    // 非法形态仍报错
    assert!(parse_type("[x]", 1).is_err());
    assert!(parse_type("(A, B", 1).is_err());
    assert!(parse_type("fn(T) U", 1).is_err());
}

/// std.dyi 内建契约整体可解析（随编译器分发）
#[test]
fn parse_stdlib() {
    let reg = DyiRegistry::stdlib();
    assert!(!reg.is_empty());
    assert!(reg.module_fn("fs", &["read".to_string()]).is_some());
    assert!(reg.class_method("Server", "run").is_some());
    // stdlib 不与 load_dir 混流：FFI 注册表保持用户目录口径
    let empty = DyiRegistry::load_dir(Path::new("nonexistent_dir_xyz")).unwrap();
    assert!(empty.is_empty());
}

#[test]
fn registry_lookup() {
    // 仓库根的 examples 目录（测试 CWD 为包根，需回溯两级）
    let examples = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples");
    let reg = DyiRegistry::load_dir(&examples).unwrap();
    // 模块函数
    let load = reg
        .module_fn("torch", &["load".to_string()])
        .expect("torch.load 应可查到");
    assert!(load.throws);
    // 类方法（全名 / 短名）
    assert!(reg.class_method("torch.Tensor", "softmax").is_some());
    assert!(reg.class_method("Tensor", "softmax").is_some());
    assert!(reg.class_method("torch.Tensor", "nope").is_none());
    // 短名解析
    assert_eq!(reg.resolve_class("Tensor").as_deref(), Some("torch.Tensor"));
    assert_eq!(
        reg.resolve_class("Module").as_deref(),
        Some("torch.nn.Module")
    );
    // 方法池（不透明 Py 句柄）
    let pool = reg.method_pool("eval");
    assert_eq!(pool.len(), 1);
    assert_eq!(pool[0].full, "torch.nn.Module.eval");
    let pool2 = reg.method_pool("close");
    assert_eq!(pool2.len(), 2); // Module.close + PreTrainedTokenizer.close
                                // 空目录
    let empty = DyiRegistry::load_dir(&examples.join("nonexistent_dir_xyz")).unwrap();
    assert!(empty.is_empty());
}

/// fn 行为：DyiFn 的 has_self / arity
#[test]
fn dyi_fn_helpers() {
    let src = "py class torch.Tensor:\n    fn softmax(self, dim: Int) -> Tensor    throws\n";
    let f = parse_dyi(src).unwrap();
    let (DyiBlock::Class { fns, .. }) = &f.blocks[0] else {
        panic!()
    };
    let m: &DyiFn = &fns[0];
    assert!(m.has_self());
    assert_eq!(m.arity(), 1);
}

/// 回归（2026-12-01）：裸相对文件名（"a.dyad"）的 parent 是空串，read_dir("")
/// 失败曾静默丢掉全部 .dyi（checker 退化为宽容模式全放行）→ 回退当前目录
#[test]
fn registry_for_source_bare_filename_falls_back_to_cwd() {
    let tmp = std::env::temp_dir().join(format!("dyad_dyi_bare_test_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(
        tmp.join("m.dyi"),
        "py module demo:\n    fn f() -> Int    throws\n",
    )
    .unwrap();
    let original = std::env::current_dir().unwrap();
    std::env::set_current_dir(&tmp).unwrap();
    let bare = registry_for_source(Path::new("m.dyad"));
    let dotted = registry_for_source(Path::new("./m.dyad"));
    std::env::set_current_dir(original).unwrap();
    assert!(
        bare.module_fn("demo", &["f".to_string()]).is_some(),
        "裸文件名也应加载同目录 .dyi"
    );
    assert!(
        dotted.module_fn("demo", &["f".to_string()]).is_some(),
        "./ 前缀形态不受影响"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}
