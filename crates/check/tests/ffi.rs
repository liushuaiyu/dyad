//! FFI 类型检查测试：.dyi 符号静态检查（决策 #16~#19）

use dyad_check::{check_detailed, check_detailed_with_dyi};
use dyad_syntax::dyi::{parse_dyi, DyiRegistry};

fn registry(src: &str) -> DyiRegistry {
    let mut reg = DyiRegistry::default();
    reg.files.push(("test.dyi".into(), parse_dyi(src).unwrap()));
    reg
}

fn codes(diags: &[dyad_diagnostics::Diagnostic]) -> Vec<String> {
    diags.iter().map(|d| d.code.to_string()).collect()
}

const DYI: &str = r#"
py module demo:
    fn load(path: String, mode: String = "r") -> Handle    throws
    fn count() -> Int    throws

py class demo.Handle:
    fn read(self) -> String    throws
    fn flush(self) -> Unit
"#;

/// use py 绑定 + 模块调用 throws → Result[T, PyError]；默认值参数可省略
#[test]
fn py_module_call_throws_and_defaults() {
    let prog = dyad_syntax::parse(
        "use py.demo as demo\nfn get() -> Result[Int, PyError]:\n    let n = demo.count()?\n    return Ok(n)\nfn load() -> Result[Handle, PyError]:\n    let h = demo.load(\"a\")?\n    return Ok(h)\n",
    )
    .unwrap();
    let reg = registry(DYI);
    let (diags, bindings, _) = check_detailed_with_dyi(&prog, &reg);
    assert!(diags.is_empty(), "应零诊断：{:?}", codes(&diags));
    assert_eq!(bindings["get.n"], "Int");
    assert_eq!(bindings["load.h"], "Handle");
}

/// 类实例方法：throws → Result，no-throws 直返
#[test]
fn dyi_class_method_result_and_unit() {
    let prog = dyad_syntax::parse(
        "use py.demo as demo\nfn get() -> Result[String, PyError]:\n    let h = demo.load(\"a\")?\n    let s = h.read()?\n    h.flush()\n    return Ok(s)\n",
    )
    .unwrap();
    let reg = registry(DYI);
    let (diags, bindings, _) = check_detailed_with_dyi(&prog, &reg);
    assert!(diags.is_empty(), "应零诊断：{:?}", codes(&diags));
    assert_eq!(bindings["get.s"], "String");
}

/// D0111：未在 .dyi 声明的 Py 方法 / FFI 调用
#[test]
fn d0111_undeclared_py_method_and_call() {
    let prog = dyad_syntax::parse(
        "use py.demo as demo\nfn get() -> Result[Handle, PyError]:\n    let h = demo.load(\"a\")?\n    h.nope()\n    demo.gone()\n    return Ok(h)\n",
    )
    .unwrap();
    let reg = registry(DYI);
    let (diags, _, _) = check_detailed_with_dyi(&prog, &reg);
    let c = codes(&diags);
    assert_eq!(
        c.iter().filter(|x| x.as_str() == "D0111").count(),
        2,
        "{c:?}"
    );
    // 无注册表 → 宽容（Phase 1 行为不变）
    let (diags0, _, _) = check_detailed(&prog);
    assert!(
        diags0.is_empty(),
        "无 .dyi 时应零诊断：{:?}",
        codes(&diags0)
    );
}

/// D0114（待办 #18）：帧依赖 Python 内建的 FFI 调用提示级警告，每符号一次
#[test]
fn d0113_frame_dependent_builtin_hint() {
    let prog = dyad_syntax::parse(
        "use py.demo as demo\nfn f() -> Result[Int, PyError]:\n    let a = demo.eval(\"1+1\")?\n    let b = demo.eval(\"2+2\")?\n    return Ok(a + b)\n",
    )
    .unwrap();
    let reg = registry(
        "py module demo:\n    fn eval(code: String) -> Int    throws\n    fn load(path: String) -> Int    throws\n",
    );
    let (diags, _, _) = check_detailed_with_dyi(&prog, &reg);
    let hints: Vec<_> = diags.iter().filter(|d| d.code == "D0114").collect();
    assert_eq!(hints.len(), 1, "两次调用只提示一次：{:?}", codes(&diags));
    assert_eq!(
        hints[0].severity,
        dyad_diagnostics::Severity::Hint,
        "提示级不阻断"
    );
    // hint 不阻断：ok 判定只看 Error（D0114 之外零诊断）
    assert!(
        diags.iter().all(|d| d.code != "D0101" && d.code != "D0102"),
        "{:?}",
        codes(&diags)
    );
    // 非名单符号不报（demo.load）
    let prog2 = dyad_syntax::parse(
        "use py.demo as demo\nfn f() -> Result[Int, PyError]:\n    let n = demo.load(\"a\")?\n    return Ok(n)\n",
    )
    .unwrap();
    let (diags2, _, _) = check_detailed_with_dyi(&prog2, &reg);
    assert!(
        diags2.iter().all(|d| d.code != "D0114"),
        "{:?}",
        codes(&diags2)
    );
}

/// 实参校验：命名实参按名对位、类型不匹配 D0101、缺参 D0101
#[test]
fn dyi_arg_checking() {
    // 命名实参按名对位 + 默认值省略
    let ok = dyad_syntax::parse(
        "use py.demo as demo\nfn get() -> Result[Handle, PyError]:\n    let h = demo.load(path: \"a\")?\n    return Ok(h)\n",
    )
    .unwrap();
    let reg = registry(DYI);
    let (diags, _, _) = check_detailed_with_dyi(&ok, &reg);
    assert!(diags.is_empty(), "命名实参应通过：{:?}", codes(&diags));
    // 类型不匹配
    let bad = dyad_syntax::parse(
        "use py.demo as demo\nfn get() -> Result[Handle, PyError]:\n    let h = demo.load(3)?\n    return Ok(h)\n",
    )
    .unwrap();
    let (diags, _, _) = check_detailed_with_dyi(&bad, &reg);
    assert!(
        codes(&diags).contains(&"D0101".to_string()),
        "{:?}",
        codes(&diags)
    );
    // 缺必需参数
    let miss = dyad_syntax::parse(
        "use py.demo as demo\nfn get() -> Result[Handle, PyError]:\n    let h = demo.load()?\n    return Ok(h)\n",
    )
    .unwrap();
    let (diags, _, _) = check_detailed_with_dyi(&miss, &reg);
    assert!(
        codes(&diags).contains(&"D0101".to_string()),
        "{:?}",
        codes(&diags)
    );
}

/// as[T]() → Option[T]（决策 #18，guard 组合）
#[test]
fn py_as_returns_option() {
    let prog = dyad_syntax::parse(
        "use py.demo as demo\nfn get(h: Py) -> Int:\n    guard let v = h.as[Handle]() else:\n        return 0\n    return 1\n",
    )
    .unwrap();
    let reg = registry(DYI);
    let (diags, bindings, _) = check_detailed_with_dyi(&prog, &reg);
    assert!(diags.is_empty(), "应零诊断：{:?}", codes(&diags));
    assert_eq!(bindings["get.v"], "Handle");
}

/// Py 下标 → 仍为不透明 Py
#[test]
fn py_index_is_py() {
    let prog = dyad_syntax::parse(
        "use py.demo as demo\nfn get() -> Result[Py, PyError]:\n    let h = demo.load(\"a\")?\n    let x = h[\"k\"]\n    return Ok(x)\n",
    )
    .unwrap();
    let reg = registry(DYI);
    let (diags, bindings, _) = check_detailed_with_dyi(&prog, &reg);
    assert!(diags.is_empty(), "应零诊断：{:?}", codes(&diags));
    assert_eq!(bindings["get.x"], "Py");
}

/// 类实例传入 Py 参数兼容（不透明句柄语义）
#[test]
fn dyi_class_accepts_py_param() {
    let prog = dyad_syntax::parse(
        "use py.demo as demo\nfn take(h: Py) -> Result[Int, PyError]:\n    return Ok(demo.count()?)\nfn get() -> Result[Int, PyError]:\n    let h = demo.load(\"a\")?\n    return take(h)\n",
    )
    .unwrap();
    let reg = registry(DYI);
    let (diags, _, _) = check_detailed_with_dyi(&prog, &reg);
    assert!(
        diags.is_empty(),
        "Handle 应可传给 Py 参数：{:?}",
        codes(&diags)
    );
}
