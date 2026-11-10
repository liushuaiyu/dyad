//! HM 推断原型单元测试：闭包参数 / let / 泛型调用 / spawn-join / 错误报告

use dyad_check::check_detailed;
use dyad_diagnostics::Diagnostic;

/// 解析 + 检查，返回（诊断, 绑定类型表, notes），解析失败 panic
fn check_src(src: &str) -> (Vec<String>, std::collections::HashMap<String, String>, Vec<String>) {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let (diags, bindings, notes) = check_detailed(&prog);
    (
        diags.iter().map(|d| d.code.to_string()).collect(),
        bindings,
        notes,
    )
}

/// 解析 + 检查，返回完整诊断（位置断言用）
fn check_full(src: &str) -> Vec<Diagnostic> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    check_detailed(&prog).0
}

#[test]
fn let_infer_basic() {
    let (diags, b, _) = check_src(
        "fn f() -> Int:\n    let x = 1\n    return x + 2\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.x"], "Int");
}

#[test]
fn let_with_annotation_checks() {
    let (diags, _, _) = check_src(
        "fn f():\n    let x: Int = \"hi\"\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn closure_param_inferred_from_body() {
    let (diags, b, _) = check_src(
        "fn f():\n    let g = fn(a) { a + 1 }\n    let h = g\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.a"], "Int");
    assert_eq!(b["f.h"], "fn(Int) -> Int");
}

#[test]
fn closure_param_inferred_from_generic_method() {
    let (diags, b, _) = check_src(
        "fn f(xs: List[String]):\n    let r = xs.map(fn(s) { s.len() })\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    // 闭包参数 s 由 List.map 的方案实例化统一为元素类型 String
    assert_eq!(b["f.s"], "String");
    assert_eq!(b["f.r"], "List[Int]");
}

#[test]
fn generic_call_tuple_destructure() {
    let (diags, b, _) = check_src(
        "fn f() -> (Int, String):\n    return (1, \"a\")\n\nfn g():\n    let (n, s) = f()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["g.n"], "Int");
    assert_eq!(b["g.s"], "String");
}

#[test]
fn spawn_join_channel_types() {
    let (diags, b, _) = check_src(
        "fn job() -> Result[Int, String]:\n    return Ok(1)\n\nfn f() -> Result[Int, JoinError[String]]:\n    let t = spawn job()\n    match t.join():\n        case Ok(n):\n            return Ok(n)\n        case Err(e):\n            return Err(e)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.t"], "Task[Int, String]");
    assert_eq!(b["f.n"], "Int");
    assert_eq!(b["f.e"], "JoinError[String]");
}

#[test]
fn join_timeout_elapsed_variant() {
    let (diags, b, _) = check_src(
        "fn f() -> Result[Int, JoinError[String]]:\n    let t = spawn 1\n    match t.join_timeout(30s):\n        case Ok(n) => return Ok(n)\n        case Err(Elapsed()) => return Err(Elapsed())\n        case Err(Failed(e)) => return Err(e)\n        case Err(Cancelled) => return Err(Cancelled)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.e"], "JoinError[String]");
}

#[test]
fn question_requires_result() {
    let (diags, _, _) = check_src(
        "fn f() -> Int:\n    return 5?\n",
    );
    assert_eq!(diags, vec!["D0103"]);
}

#[test]
fn question_propagates_with_from_conversion() {
    let (diags, _, _) = check_src(
        "enum E2:\n    Wrapped(E1)\n\nimpl From[E1] for E2:\n    fn from(e: E1) -> E2:\n        return E2.Wrapped(e)\n\nfn inner() -> Result[Int, E1]:\n    return Ok(1)\n\nfn outer() -> Result[Int, E2]:\n    let n = inner()?\n    return Ok(n)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn condition_must_be_bool() {
    let (diags, _, _) = check_src(
        "fn f():\n    if 1:\n        return\n",
    );
    assert_eq!(diags, vec!["D0104"]);
}

#[test]
fn binary_type_mismatch() {
    let (diags, _, _) = check_src(
        "fn f():\n    let x = 1 + \"a\"\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn struct_field_check_and_infer() {
    let (diags, b, _) = check_src(
        "struct P:\n    x: Int\n\nfn f():\n    let p = P(x: 1)\n    let y = p.x\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.y"], "Int");
}

#[test]
fn struct_field_type_mismatch() {
    let (diags, _, _) = check_src(
        "struct P:\n    x: Int\n\nfn f():\n    let p = P(x: \"a\")\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn struct_missing_field() {
    let (diags, _, _) = check_src(
        "struct P:\n    x: Int\n\nfn f():\n    let p = P(y: 1)\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn arg_count_mismatch() {
    let (diags, _, _) = check_src(
        "fn f(a: Int, b: Int) -> Int:\n    return a + b\n\nfn g():\n    f(1)\n",
    );
    assert!(diags.iter().any(|c| c == "D0101"));
}

#[test]
fn guard_let_unwraps_option() {
    let (diags, b, _) = check_src(
        "fn f(o: String?):\n    guard let s = o else:\n        return\n    let n = s\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.s"], "String");
    assert_eq!(b["f.n"], "String");
}

#[test]
fn option_or_fallback() {
    let (diags, b, _) = check_src(
        "fn f():\n    let d = env.get(\"X\") or \"cpu\"\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.d"], "String");
}

#[test]
fn for_loop_elem_type() {
    let (diags, b, _) = check_src(
        "fn f(xs: List[String]):\n    for x in xs:\n        let y = x\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.x"], "String");
    assert_eq!(b["f.y"], "String");
}

#[test]
fn match_arm_patterns_bind_enum_payload() {
    let (diags, b, _) = check_src(
        "enum E:\n    Bad(String)\n\nfn f(e: E) -> String:\n    return match e:\n        case Bad(m) => m\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.m"], "String");
}

#[test]
fn assign_type_mismatch() {
    let (diags, _, _) = check_src(
        "fn f():\n    let mut x = 1\n    x = \"a\"\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

// ── match 穷尽性（D0105）────────────────────────────────────

#[test]
fn match_not_exhaustive_enum() {
    let (diags, _, _) = check_src(
        "enum E:\n    Bad(String)\n    Good\n\nfn f(e: E) -> String:\n    return match e:\n        case Bad(m) => m\n",
    );
    assert_eq!(diags, vec!["D0105"]);
}

#[test]
fn match_wildcard_covers_all() {
    let (diags, _, _) = check_src(
        "enum E:\n    Bad(String)\n    Good\n\nfn f(e: E) -> String:\n    return match e:\n        case Bad(m) => m\n        case _ => \"ok\"\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn match_exhaustive_enum_no_diag() {
    let (diags, _, _) = check_src(
        "enum E:\n    Bad(String)\n    Good\n\nfn f(e: E) -> String:\n    return match e:\n        case Bad(m) => m\n        case Good => \"ok\"\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn match_option_exhaustive() {
    let (diags, _, _) = check_src(
        "fn f(o: String?) -> String:\n    return match o:\n        case Some(s) => s\n        case None => \"\"\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn match_option_missing_none() {
    let (diags, _, _) = check_src(
        "fn f(o: String?) -> String:\n    return match o:\n        case Some(s) => s\n",
    );
    assert_eq!(diags, vec!["D0105"]);
}

#[test]
fn match_join_error_nested_missing() {
    // Err 已覆盖，但其载荷 JoinError 的子模式缺 Cancelled → 嵌套缺失 "Err.Cancelled"
    let (diags, _, _) = check_src(
        "fn f() -> Result[Int, JoinError[String]]:\n    let t = spawn 1\n    match t.join():\n        case Ok(n) => return Ok(n)\n        case Err(Elapsed()) => return Err(Elapsed())\n        case Err(Failed(e)) => return Err(e)\n",
    );
    assert_eq!(diags, vec!["D0105"]);
}

#[test]
fn match_join_error_nested_exhaustive() {
    let (diags, _, _) = check_src(
        "fn f() -> Result[Int, JoinError[String]]:\n    let t = spawn 1\n    match t.join():\n        case Ok(n) => return Ok(n)\n        case Err(Elapsed()) => return Err(Elapsed())\n        case Err(Failed(e)) => return Err(e)\n        case Err(Cancelled) => return Err(Cancelled)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

// ── T? 叠用（D0106）────────────────────────────────────────

#[test]
fn option_type_stacking_rejected() {
    let (diags, _, _) = check_src(
        "fn f(o: (String?)?):\n    return\n",
    );
    assert_eq!(diags, vec!["D0106"]);
}

#[test]
fn option_explicit_stacking_rejected() {
    let (diags, _, _) = check_src(
        "fn f(o: Option[String?]):\n    return\n",
    );
    assert_eq!(diags, vec!["D0106"]);
}

#[test]
fn option_single_ok() {
    let (diags, _, _) = check_src(
        "fn f(o: String?) -> Int:\n    guard let s = o else:\n        return 0\n    return s.len()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

// ── 变体构造器参数校验 ─────────────────────────────────────

#[test]
fn some_ctor_arg_count_checked() {
    let (diags, _, _) = check_src(
        "fn f():\n    let x = Some(1, 2)\n",
    );
    assert!(diags.iter().any(|c| c == "D0101"));
}

#[test]
fn some_ctor_type_inferred() {
    let (diags, b, _) = check_src(
        "fn f(s: String):\n    let o = Some(s)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.o"], "Option[String]");
}

#[test]
fn elapsed_ctor_rejects_payload() {
    let (diags, _, _) = check_src(
        "fn f() -> Result[Int, JoinError[String]]:\n    return Err(Elapsed(1))\n",
    );
    assert!(diags.iter().any(|c| c == "D0101"));
}

#[test]
fn failed_ctor_payload_type_checked() {
    let (diags, _, _) = check_src(
        "fn f() -> Result[Int, JoinError[String]]:\n    return Err(Failed(1))\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn declared_enum_ctor_arg_type_checked() {
    let (diags, _, _) = check_src(
        "enum JobError:\n    TimedOut(String)\n\nfn f() -> Result[Int, JobError]:\n    return Err(JobError.TimedOut(1))\n",
    );
    assert!(diags.iter().any(|c| c == "D0101"));
}

#[test]
fn declared_enum_ctor_ok() {
    let (diags, _, _) = check_src(
        "enum JobError:\n    TimedOut(String)\n\nfn f() -> Result[Int, JobError]:\n    return Err(JobError.TimedOut(\"slow\"))\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

// ── 闭包捕获规则（D0107）───────────────────────────────────

#[test]
fn closure_capture_mut_binding_rejected() {
    let (diags, _, _) = check_src(
        "fn f():\n    let mut x = 1\n    let g = fn() { x + 1 }\n",
    );
    assert_eq!(diags, vec!["D0107"]);
}

#[test]
fn closure_capture_immutable_ok() {
    let (diags, _, _) = check_src(
        "fn f():\n    let x = 1\n    let g = fn() { x + 1 }\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn closure_param_shadows_outer_mut_ok() {
    // 闭包参数与外层 mut 绑定同名：参数在自己的作用域，不算捕获
    let (diags, _, _) = check_src(
        "fn f():\n    let mut x = 1\n    let g = fn(x) { x + 1 }\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn closure_capture_mut_via_field_chain() {
    // 捕获通过字段链首段触发：state 为 mut → 报错
    let (diags, _, _) = check_src(
        "struct S:\n    n: Int\n\nfn f():\n    let mut s = S(n: 1)\n    let g = fn() { s.n }\n",
    );
    assert_eq!(diags, vec!["D0107"]);
}

// ── join 一次性（D0108）────────────────────────────────────

#[test]
fn task_join_twice_rejected() {
    let (diags, _, _) = check_src(
        "fn f() -> Result[Int, JoinError[String]]:\n    let t = spawn 1\n    let a = t.join()\n    let b = t.join()\n    return Ok(1)\n",
    );
    assert_eq!(diags, vec!["D0108"]);
}

#[test]
fn task_join_timeout_twice_rejected() {
    let (diags, _, _) = check_src(
        "fn f():\n    let t = spawn 1\n    let a = t.join_timeout(30s)\n    let b = t.join_timeout(60s)\n",
    );
    assert_eq!(diags, vec!["D0108"]);
}

#[test]
fn task_join_once_ok() {
    let (diags, _, _) = check_src(
        "fn f() -> Result[Int, JoinError[String]]:\n    let t = spawn 1\n    match t.join():\n        case Ok(n) => return Ok(n)\n        case Err(e) => return Err(e)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

// ── 诊断位置（AST span）────────────────────────────────────

#[test]
fn diag_position_let_stmt() {
    // let 类型不匹配：指向 let 语句起始（第 2 行第 5 列）
    let ds = check_full("fn f():\n    let x: Int = \"hi\"\n");
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code, "D0101");
    assert_eq!((ds[0].line, ds[0].col), (2, 5));
}

#[test]
fn diag_position_call_arg() {
    // 实参类型不匹配：指向第二处调用的 '('（第 3 行）
    let ds = check_full("fn f(a: Int):\n    f(1)\n    f(\"x\")\n");
    assert_eq!(ds.len(), 1);
    assert_eq!((ds[0].line, ds[0].col), (3, 6));
}

#[test]
fn diag_position_match_not_exhaustive() {
    // match 不穷尽：指向 match 关键字（第 2 行第 12 列）
    let ds = check_full(
        "enum E:\n    Bad(String)\n    Good\n\nfn f(e: E) -> String:\n    return match e:\n        case Bad(m) => m\n",
    );
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code, "D0105");
    assert_eq!((ds[0].line, ds[0].col), (6, 12));
}

#[test]
fn diag_position_fn_sig_option_stack() {
    // T? 叠用：签名级诊断指向 fn 定义（第 1 行第 1 列）
    let ds = check_full("fn f(o: (String?)?):\n    return\n");
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code, "D0106");
    assert_eq!((ds[0].line, ds[0].col), (1, 1));
}

#[test]
fn diag_position_join_twice() {
    // 重复 join：指向第二次 join 的 '.'（第 4 行）
    let ds = check_full(
        "fn f() -> Result[Int, JoinError[String]]:\n    let t = spawn 1\n    let a = t.join()\n    let b = t.join()\n",
    );
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code, "D0108");
    assert_eq!(ds[0].line, 4);
}
