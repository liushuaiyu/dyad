//! HM 推断原型单元测试：闭包参数 / let / 泛型调用 / spawn-join / 错误报告

use dyad_check::check_detailed;
use dyad_diagnostics::Diagnostic;
use dyad_syntax::ast::{Expr, Item, Span, Stmt};

/// 解析 + 检查，返回（诊断, 绑定类型表, notes），解析失败 panic
fn check_src(
    src: &str,
) -> (
    Vec<String>,
    std::collections::HashMap<String, String>,
    Vec<String>,
) {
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
    let (diags, b, _) = check_src("fn f() -> Int:\n    let x = 1\n    return x + 2\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.x"], "Int");
}

#[test]
fn let_with_annotation_checks() {
    let (diags, _, _) = check_src("fn f():\n    let x: Int = \"hi\"\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn closure_param_inferred_from_body() {
    let (diags, b, _) = check_src("fn f():\n    let g = fn(a) { a + 1 }\n    let h = g\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.a"], "Int");
    assert_eq!(b["f.h"], "fn(Int) -> Int");
}

#[test]
fn closure_param_inferred_from_generic_method() {
    let (diags, b, _) =
        check_src("fn f(xs: List[String]):\n    let r = xs.map(fn(s) { s.len() })\n");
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
    let (diags, _, _) = check_src("fn f() -> Int:\n    return 5?\n");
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
    let (diags, _, _) = check_src("fn f():\n    if 1:\n        return\n");
    assert_eq!(diags, vec!["D0104"]);
}

#[test]
fn while_cond_must_be_bool() {
    // C4 批：while 条件 Bool 约束同 if（D0104）
    let (diags, _, _) = check_src(
        "fn f() -> Int:\n    let mut n = 0\n    while n < 3:\n        n = n + 1\n    return n\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    let (diags, _, _) = check_src("fn f():\n    while 1:\n        break\n");
    assert_eq!(diags, vec!["D0104"]);
}

#[test]
fn break_outside_loop_rejected() {
    // C4 批：break 仅 while/for 体内合法（D0118）；循环体内嵌套 break 合法
    let (diags, _, _) = check_src("fn f():\n    break\n");
    assert_eq!(diags, vec!["D0118"]);
    let (diags, _, _) = check_src(
        "fn f() -> Int:\n    while true:\n        if true:\n            break\n    return 0\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    let (diags, _, _) =
        check_src("fn f() -> Int:\n    for n in range(1..=3):\n        break\n    return 0\n");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn binary_type_mismatch() {
    let (diags, _, _) = check_src("fn f():\n    let x = 1 + \"a\"\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn not_operand_must_be_bool() {
    // C5 批：not / ! 操作数须 Bool（D0101）；优先级高于比较——not n >= 3 即 (not n) >= 3
    let (diags, _, _) = check_src("fn f() -> Bool:\n    return not true\n");
    assert!(diags.is_empty(), "{diags:?}");
    let (diags, _, _) = check_src("fn f() -> Bool:\n    return !false\n");
    assert!(diags.is_empty(), "{diags:?}");
    let (diags, _, _) = check_src("fn f():\n    let x = not 42\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn rem_numeric_types() {
    // C5 批：% 数值运算（Int%Int → Int；Float 参与 → Float）；字符串 → D0101
    let (diags, b, _) = check_src("fn f() -> Int:\n    return 7 % 3\n");
    assert!(diags.is_empty(), "{diags:?}");
    let (diags, _, _) = check_src("fn f() -> Float:\n    return 7.5 % 2\n");
    assert!(diags.is_empty(), "{diags:?}");
    let (diags, _, _) = check_src("fn f():\n    let x = \"a\" % \"b\"\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn tuple_index_field_types() {
    // C8 批：元组下标字段 .0/.1 → 元素类型；越界 / 非数字下标 → D0101
    let (diags, b, _) = check_src("fn f() -> String:\n    let t = (1, \"a\")\n    return t.1\n");
    assert!(diags.is_empty(), "{diags:?}");
    let (diags, _, _) = check_src("fn f() -> String:\n    let t = (1, \"a\")\n    return t.9\n");
    assert!(diags.iter().any(|d| d == "D0101"), "{diags:?}");
    let (diags, _, _) = check_src("fn f():\n    let t = (1, \"a\")\n    let x = t.name\n");
    assert!(diags.iter().any(|d| d == "D0101"), "{diags:?}");
}

#[test]
fn composite_eq_same_type_allowed() {
    // C9 批：复合类型 == / != 静态放行（unify 同型即过）；运行时递归比较
    let (diags, b, _) =
        check_src("fn f() -> Bool:\n    let a = [1, 2]\n    let c = (1, \"a\")\n    return a == [2, 1] and c != (1, \"b\")\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.a"], "List[Int]");
    let (diags, _, _) = check_src("fn f():\n    let x = [1] == [\"a\"]\n");
    assert!(diags.iter().any(|d| d == "D0101"), "{diags:?}");
}

#[test]
fn struct_field_check_and_infer() {
    let (diags, b, _) =
        check_src("struct P:\n    x: Int\n\nfn f():\n    let p = P(x: 1)\n    let y = p.x\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.y"], "Int");
}

#[test]
fn struct_field_type_mismatch() {
    let (diags, _, _) = check_src("struct P:\n    x: Int\n\nfn f():\n    let p = P(x: \"a\")\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn struct_missing_field() {
    let (diags, _, _) = check_src("struct P:\n    x: Int\n\nfn f():\n    let p = P(y: 1)\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn arg_count_mismatch() {
    let (diags, _, _) =
        check_src("fn f(a: Int, b: Int) -> Int:\n    return a + b\n\nfn g():\n    f(1)\n");
    assert!(diags.iter().any(|c| c == "D0101"));
}

#[test]
fn guard_let_unwraps_option() {
    let (diags, b, _) =
        check_src("fn f(o: String?):\n    guard let s = o else:\n        return\n    let n = s\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.s"], "String");
    assert_eq!(b["f.n"], "String");
}

#[test]
fn option_orelse_fallback() {
    let (diags, b, _) = check_src("fn f():\n    let d = env.get(\"X\") orelse \"cpu\"\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.d"], "String");
}

#[test]
fn for_loop_elem_type() {
    let (diags, b, _) = check_src("fn f(xs: List[String]):\n    for x in xs:\n        let y = x\n");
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
    let (diags, _, _) = check_src("fn f():\n    let mut x = 1\n    x = \"a\"\n");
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
        "enum E:\n    Bad(String)\n    Good\n\nfn f(e: E) -> String:\n    return match e:\n        case Bad(m) => m\n        case Good() => \"ok\"\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn match_option_exhaustive() {
    let (diags, _, _) = check_src(
        "fn f(o: String?) -> String:\n    return match o:\n        case Some(s) => s\n        case None() => \"\"\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn match_option_missing_none() {
    let (diags, _, _) =
        check_src("fn f(o: String?) -> String:\n    return match o:\n        case Some(s) => s\n");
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
    let (diags, _, _) = check_src("fn f(o: (String?)?):\n    return\n");
    assert_eq!(diags, vec!["D0106"]);
}

#[test]
fn option_explicit_stacking_rejected() {
    let (diags, _, _) = check_src("fn f(o: Option[String?]):\n    return\n");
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
    let (diags, _, _) = check_src("fn f():\n    let x = Some(1, 2)\n");
    assert!(diags.iter().any(|c| c == "D0101"));
}

#[test]
fn some_ctor_type_inferred() {
    let (diags, b, _) = check_src("fn f(s: String):\n    let o = Some(s)\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.o"], "Option[String]");
}

#[test]
fn elapsed_ctor_rejects_payload() {
    let (diags, _, _) =
        check_src("fn f() -> Result[Int, JoinError[String]]:\n    return Err(Elapsed(1))\n");
    assert!(diags.iter().any(|c| c == "D0101"));
}

#[test]
fn failed_ctor_payload_type_checked() {
    let (diags, _, _) =
        check_src("fn f() -> Result[Int, JoinError[String]]:\n    return Err(Failed(1))\n");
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
    let (diags, _, _) = check_src("fn f():\n    let mut x = 1\n    let g = fn() { x + 1 }\n");
    assert_eq!(diags, vec!["D0107"]);
}

#[test]
fn closure_capture_immutable_ok() {
    let (diags, _, _) = check_src("fn f():\n    let x = 1\n    let g = fn() { x + 1 }\n");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn closure_param_shadows_outer_mut_ok() {
    // 闭包参数与外层 mut 绑定同名：参数在自己的作用域，不算捕获
    let (diags, _, _) = check_src("fn f():\n    let mut x = 1\n    let g = fn(x) { x + 1 }\n");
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

// ── spawn 未 join 提示（D0110，提示级不阻断）────────────────

#[test]
fn spawn_unjoined_hint() {
    let ds = check_full("fn f():\n    let t = spawn 1\n");
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code, "D0110");
    assert_eq!(ds[0].severity, dyad_diagnostics::Severity::Hint);
    assert_eq!((ds[0].line, ds[0].col), (2, 5));
}

#[test]
fn spawn_joined_no_hint() {
    let (diags, _, _) = check_src("fn f():\n    let t = spawn 1\n    let a = t.join()\n");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn spawn_join_timeout_no_hint() {
    let (diags, _, _) =
        check_src("fn f():\n    let t = spawn 1\n    let a = t.join_timeout(30s)\n");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn spawn_escaped_no_hint() {
    // 别名/传参/返回/观察 = 逃逸，不提示
    let (diags, _, _) = check_src("fn f():\n    let t = spawn 1\n    let u = t\n");
    assert!(diags.is_empty(), "{diags:?}");
    let (diags, _, _) = check_src("fn f():\n    let t = spawn 1\n    let s = t.status()\n");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn spawn_bare_no_hint() {
    // 不绑定变量的 spawn：fire-and-forget，由结构化并发收尾
    let (diags, _, _) = check_src("fn f():\n    spawn 1\n");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn spawn_rebind_single_hint_at_last_bind() {
    let ds = check_full("fn f():\n    let t = spawn 1\n    t = spawn 2\n");
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code, "D0110");
    assert_eq!(ds[0].line, 3);
}

// ── 裸标识符模式与 enum 变体同名告警（D0117，告警级不阻断）────

#[test]
fn bare_variant_name_pattern_warning() {
    // 裸 `case Ok` 是绑定模式（匹配一切值并绑定 Ok），非变体匹配
    // （T-DM1-01 两个 FAIL 的根因）；带载荷变体同名同样告警
    let ds = check_full(
        "enum Status:\n    Ok\n    NotFound\n    Other(Int)\n\nfn f(s: Status) -> Int:\n    match s:\n        case NotFound => return 1\n        case Ok => return 2\n",
    );
    let ws: Vec<_> = ds.iter().filter(|d| d.code == "D0117").collect();
    assert_eq!(ws.len(), 2, "{ds:?}");
    assert_eq!(ws[0].severity, dyad_diagnostics::Severity::Warning);
    assert!(ws[0].message.contains("绑定模式"), "{ds:?}");
}

#[test]
fn qualified_variant_pattern_no_warning() {
    // 带路径变体模式（Status.Ok）与括号形式（X()）不告警
    let ds = check_full(
        "enum Status:\n    Ok\n    NotFound\n\nfn f(s: Status) -> Int:\n    match s:\n        case Status.NotFound => return 1\n        case Status.Ok() => return 2\n",
    );
    assert!(ds.is_empty(), "{ds:?}");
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

// ── 原子表达式 span（LSP 前置）────────────────────────────

/// 取函数体第一条 let 语句的值表达式（span 断言用）
fn first_let_value(src: &str) -> Expr {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let f = match &prog.items[0] {
        Item::Fn(f) => f,
        _ => panic!("应为 fn"),
    };
    match &f.body.stmts[0] {
        Stmt::Let { value, .. } => value.clone(),
        _ => panic!("应为 let 语句"),
    }
}

#[test]
fn atom_span_list_at_open_bracket() {
    // List 的 span 起点 = '[' 的位置（第 2 行第 13 列）
    let e = first_let_value("fn f():\n    let x = [1, 2]\n");
    assert!(matches!(e, Expr::List { .. }));
    assert_eq!(
        e.span(),
        Span {
            line: 2,
            col: 13,
            file: 0
        }
    );
}

#[test]
fn atom_span_path_at_first_ident() {
    // Path 的 span 起点 = 首段 Ident（state 的 s，第 2 行第 13 列）
    let e = first_let_value("fn f():\n    let y = state.repo\n");
    assert!(matches!(e, Expr::Path { .. }));
    assert_eq!(
        e.span(),
        Span {
            line: 2,
            col: 13,
            file: 0
        }
    );
}

#[test]
fn atom_span_int_and_diag_at_list() {
    // Int 字面量的 span 起点 = token 起始（第 2 行第 13 列）
    let e = first_let_value("fn f():\n    let n = 42\n");
    assert!(matches!(e, Expr::Int { .. }));
    assert_eq!(
        e.span(),
        Span {
            line: 2,
            col: 13,
            file: 0
        }
    );
    // 列表元素类型不一致的诊断指向 List 自身（'['，第 2 行第 25 列）
    let ds = check_full("fn f():\n    let xs: List[Int] = [1, \"a\"]\n");
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code, "D0101");
    assert_eq!((ds[0].line, ds[0].col), (2, 25));
}

// ── must 约束定义校验（D0109）──────────────────────────────

#[test]
fn must_unknown_constraint_name() {
    let (diags, _, _) = check_src("struct S:\n    name: String must nonempty\n");
    assert_eq!(diags, vec!["D0109"]);
    // 点式路径同样按整名匹配（fs.exists 合法，其余点式未知）
    let (diags, _, _) = check_src("struct S:\n    p: String must fs.nope\n");
    assert_eq!(diags, vec!["D0109"]);
}

#[test]
fn must_wrong_arg_count() {
    // len 应 1 个参数，得到 0
    let (diags, _, _) = check_src("struct S:\n    name: String must len()\n");
    assert_eq!(diags, vec!["D0109"]);
    // range 应 1 个参数，得到 2
    let (diags, _, _) = check_src("struct S:\n    age: Int must range(0, 150)\n");
    assert_eq!(diags, vec!["D0109"]);
    // fs.exists 不带参数，带了触发
    let (diags, _, _) = check_src("struct S:\n    p: String must fs.exists(\"x\")\n");
    assert_eq!(diags, vec!["D0109"]);
}

#[test]
fn must_format_unknown_format_name() {
    let (diags, _, _) = check_src("struct S:\n    email: String must format(Phone)\n");
    assert_eq!(diags, vec!["D0109"]);
    // 已知格式名通过
    let (diags, _, _) = check_src(
        "struct S:\n    email: String must format(Email)\n    u: String must format(Url)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn must_builtin_full_list_passes() {
    let (diags, _, _) = check_src(
        "struct S:\n    name: String must len(1..=50)\n    age: Int? must range(0..=150)\n    lo: Int must min(0)\n    hi: Int must max(10)\n    dev: String must one_of(\"cpu\", \"cuda\")\n    email: String must format(Email)\n    path: String must fs.exists\n    score: Float must range(0.0..=1.0)\n    id: Int must range(0..)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn must_fn_param_and_ret_def_checks() {
    // 合法：参数级（前置）+ 返回级（后置），RFC-0001 方案 A
    let (diags, _, _) = check_src(
        "fn norm(n: Int must range(1..)) -> Int must range(0..=100):\n    return n * 2\n\nfn main() -> Int:\n    return norm(5)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    // 参数约束未知名 → D0109
    let (diags, _, _) = check_src("fn f(x: Int must bogus) -> Int:\n    return 1\n");
    assert_eq!(diags, vec!["D0109"]);
    // 返回约束格式名未知 → D0109
    let (diags, _, _) = check_src("fn f(x: Int) -> String must format(Phone):\n    return \"a\"\n");
    assert_eq!(diags, vec!["D0109"]);
    // 逗号歧义回归：下一参数不误吃为约束续接
    let (diags, _, _) = check_src(
        "fn f(a: Int must range(1..), b: Int) -> Int:\n    return a + b\n\nfn main() -> Int:\n    return f(1, 2)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn d0101_variant_pattern_on_unwrapped_value_specialized_hint() {
    // 真实 Agent 回路 t07 案例：join 的 Result 已在外层 case Ok(r) 解包，
    // LLM 对 r: Int 再嵌套 match —— D0101 应带特异化指引而非通用 hint
    let ds = check_full(
        "fn job() -> Result[Int, String]:\n    return Ok(21)\n\nfn main():\n    let t = spawn job()\n    match t.join():\n        case Ok(r) => match r:\n            case Ok(n) => log.info(\"{n}\")\n            case Err(e) => log.error(\"{e}\")\n        case Err(je) => log.error(\"join\")\n",
    );
    let hits: Vec<_> = ds.iter().filter(|d| d.code == "D0101").collect();
    assert!(!hits.is_empty(), "应有 D0101: {ds:?}");
    for d in &hits {
        assert!(
            d.message.contains("已是普通值"),
            "hint 应特异化: {}",
            d.message
        );
    }
    // 对照组：对枚举值正常匹配不误伤（变体模式，非裸绑定）
    let (ds, _, _) = check_src(
        "enum E:\n    A\n    B\n\nfn pick(e: E) -> Int:\n    return match e:\n        case E.A() => 1\n        case E.B() => 2\n",
    );
    assert!(ds.is_empty(), "{ds:?}");
}

// ── 严格检查（2026-11-11 收紧，销号 D0102 预留） ──────────────────────

#[test]
fn d0102_unknown_value_name() {
    // 单段未知名称（值引用）
    let (diags, _, _) = check_src("fn f():\n    let x = undefined_name\n");
    assert_eq!(diags, vec!["D0102"]);
    // 未知调用目标
    let (diags, _, _) = check_src("fn f():\n    let x = do_something(1)\n");
    assert_eq!(diags, vec!["D0102"]);
    // 多段路径首段未知
    let (diags, _, _) = check_src("fn f():\n    let x = cfg.field\n");
    assert_eq!(diags, vec!["D0102"]);
}

#[test]
fn d0102_unknown_type_name_with_dyi() {
    use dyad_check::check_detailed_with_dyi;
    use dyad_syntax::dyi::{parse_dyi, DyiRegistry};
    let mut reg = DyiRegistry::default();
    reg.files.push((
        "t.dyi".into(),
        parse_dyi("py module m:\n    fn a() -> Int\n").unwrap(),
    ));
    let prog = dyad_syntax::parse("fn f(x: Bogus) -> Int:\n    return x\n").unwrap();
    let (diags, _, _) = check_detailed_with_dyi(&prog, &reg);
    let codes: Vec<String> = diags.iter().map(|d| d.code.to_string()).collect();
    assert!(codes.contains(&"D0102".to_string()), "{codes:?}");
    // 对照：有 .dyi 注册表时，FFI 类名合法
    let prog =
        dyad_syntax::parse("use py.m\nfn f() -> Int:\n    let h = m.a()\n    return 1\n").unwrap();
    let (diags, _, _) = check_detailed_with_dyi(&prog, &reg);
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn use_external_symbols_stay_lenient() {
    // 非 py use 行登记的外部符号：类型注解、构造、方法、前缀路径均宽容
    // （Server 曾在此用作外部占位，现已转正为内建 → 改用 Cache）
    let (diags, _, _) = check_src(
        "use std.http.{Status}\nuse appdb.Repo\nuse std.cache.Cache\n\nfn f(r: Repo) -> Status:\n    let s = Cache(addr: \":80\")\n    let x = s.anything(1, 2)\n    let g = r.find(1)\n    return Status.A\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn d0101_missing_method_on_known_type() {
    // 完全已知类型（List）上不存在的方法 → D0101
    let (diags, _, _) = check_src("fn f(xs: List[Int]):\n    xs.nonexistent()\n");
    assert_eq!(diags, vec!["D0101"]);
    // 方法存在但实参类型不匹配 → D0101（签名不匹配）
    let (diags, _, _) = check_src("fn f(xs: List[Int]):\n    xs.push(\"s\")\n");
    assert_eq!(diags, vec!["D0101"]);
    // 对照：推断变量接收者保持宽容
    let (diags, _, _) = check_src("fn f():\n    let g = fn(a) { a + 1 }\n    let r = g(1)\n");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn d0101_index_on_result_and_tuple() {
    // Result 需先 ? / match 解包，不允许下标（FFI 宽松点的收紧）
    let (diags, _, _) = check_src("fn f(r: Result[Int, String]):\n    let x = r[0]\n");
    assert_eq!(diags, vec!["D0101"]);
    // 元组不支持运行时下标
    let (diags, _, _) = check_src("fn f(t: (Int, String)):\n    let x = t[0]\n");
    assert_eq!(diags, vec!["D0101"]);
    // 对照：List/Map 下标合法
    let (diags, _, _) = check_src(
        "fn f(xs: List[Int], m: Map[String, Int]):\n    let a = xs[0]\n    let b = m[\"k\"]\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn d0101_field_on_non_struct() {
    // 枚举值取字段 → D0101（应用 match 解构变体）
    let (diags, _, _) = check_src("enum E:\n    A\n    B(Int)\n\nfn f(e: E):\n    let x = e.a\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn d0101_call_on_non_fn_value() {
    let (diags, _, _) = check_src("fn f():\n    let x = 5\n    let y = x(1)\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn d0101_declared_type_name_as_value() {
    let (diags, _, _) = check_src("struct P:\n    x: Int\n\nfn f():\n    let y = P.x\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn d0101_pattern_variant_not_in_enum() {
    // 模式变体不属于 scrutinee 枚举 → D0101（Result 严格检查的 match 侧）
    let (diags, _, _) = check_src(
        "enum E:\n    A\n    B(Int)\n\nfn f(e: E) -> Int:\n    match e:\n        case A:\n            return 1\n        case B(n):\n            return n\n        case Ok(x):\n            return x\n",
    );
    assert!(diags.contains(&"D0101".to_string()), "{diags:?}");
    // 内建枚举：Option 上匹配 Err → D0101
    let (diags, _, _) = check_src(
        "fn f(o: Option[Int]) -> Int:\n    match o:\n        case Err(x):\n            return x\n        case _:\n            return 0\n",
    );
    assert_eq!(diags, vec!["D0101"]);
    // 对照：变体路径带显式前缀且正确时不误报
    let (diags, _, _) = check_src(
        "enum E:\n    A\n\nfn f(e: E) -> Int:\n    match e:\n        case E.A:\n            return 1\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

// ── fs 内建类型契约（docs/标准库_v1.md §3） ──

#[test]
fn fs_builtins_type_check() {
    let (diags, b, _) = check_src(
        "fn f() -> Result[Int, String]:\n    let t = fs.read(\"a.txt\")?\n    fs.write(\"b.txt\", t)?\n    fs.mkdir(\"d\")?\n    fs.remove_all(\"d\")?\n    let n = fs.list(\".\")?\n    return Ok(n.len())\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.t"], "String");
    assert_eq!(b["f.n"], "List[String]");
}

#[test]
fn fs_builtin_arg_type_mismatch() {
    // fs.read 实参非 String → D0101（调用签名不匹配）
    let (diags, _, _) = check_src("fn f():\n    let x = fs.read(42)\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn fs_builtin_arity_mismatch() {
    // fs.write 缺内容参数 → D0101
    let (diags, _, _) = check_src("fn f():\n    fs.write(\"b.txt\")\n");
    assert_eq!(diags, vec!["D0101"]);
}

// ── json 内建类型契约（docs/标准库_v1.md §2：泛型值类型 V 随使用点统一） ──

#[test]
fn json_builtins_type_check() {
    // m["count"] 与 n + 1 迫使 V 统一为 Int；stringify 返回 String
    let (diags, b, _) = check_src(
        "fn f() -> Result[Int, String]:\n    let m = json.parse(\"{{}}\")?\n    let n = m[\"count\"]\n    let s = json.stringify(m)\n    return Ok(n + 1)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.s"], "String");
}

#[test]
fn json_stringify_result_misuse() {
    // stringify 返回 String，误当 Int 用 → D0101
    let (diags, _, _) = check_src("fn f():\n    let s = json.stringify(42)\n    return s + 1\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn json_parse_var_receiver_method_get() {
    // C2 回归锁：自由 Var 接收者的方法分派按元数过滤候选——m.get(key)
    // 此前会被候选搜索错误物化为 Server[?]（Server.get 与 Map.get 同名），
    // 继而报"期望 2 个，实际 1 个"+"对 Unit 使用变体模式 Some"连环误报
    let (diags, _, _) = check_src(
        "fn f(text: String) -> Int:\n    match json.parse(text):\n        case Ok(m):\n            match m.get(\"k\"):\n                case Some(v) => return v\n                case None() => return 0\n        case Err(_) => return 0\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn json_parse_var_receiver_method_keys() {
    // 零参方法：keys 仅 Map 一个候选（method_index 按方法名索引），
    // 返回 List[String] 可迭代（V 按使用点绑定）
    let (diags, _, _) = check_src(
        "fn f(text: String) -> Int:\n    match json.parse(text):\n        case Ok(m):\n            let mut total = 0\n            for k in m.keys():\n                total = total + k.len()\n            return total\n        case Err(_) => return 0\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

// ── http server 装配校验（docs/标准库_v1.md §4.1，D0112；v1 仅 interp 后端） ──

#[test]
fn http_server_route_assembly_ok() {
    // :id ↔ 形参 id(Int)；verbose 有默认值 → query；state 形参与 Server[S] 单化
    let (diags, _, _) = check_src(
        "struct Repo:\n    n: Int\n\nfn get_user(state: Repo, id: Int, verbose: Bool = false) -> Result[String, String]:\n    return Ok(\"user-{id}\")\n\nfn main():\n    let s = Server(\":8000\", Repo(n: 1))\n    s.get(\"/users/:id\", get_user)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn http_route_param_name_mismatch() {
    // 路由 :uid 与形参 id 名字不对应 → D0112（按名绑定）
    let (diags, _, _) = check_src(
        "fn get_user(id: Int) -> Result[Int, String]:\n    return Ok(id)\n\nfn main():\n    let s = Server(\":8000\", 1)\n    s.get(\"/users/:uid\", get_user)\n",
    );
    assert!(diags.contains(&"D0112".to_string()), "{diags:?}");
}

#[test]
fn http_route_param_type_unresolvable() {
    // 路由参数类型必须可解析 Int/Float/String，Bool → D0112
    let (diags, _, _) = check_src(
        "fn get_user(flag: Bool) -> Result[Int, String]:\n    return Ok(1)\n\nfn main():\n    let s = Server(\":8000\", 1)\n    s.get(\"/users/:flag\", get_user)\n",
    );
    assert!(diags.contains(&"D0112".to_string()), "{diags:?}");
}

#[test]
fn http_route_inline_suffix_ok() {
    // RFC-0011：`:id:pin` 提取参数名 id（字面后缀 :pin 不进入形参名）
    let (diags, _, _) = check_src(
        "struct Repo:\n    n: Int\n\nfn pin(state: Repo, id: Int) -> Result[Int, String]:\n    return Ok(id)\n\nfn main():\n    let s = Server(\":8000\", Repo(n: 1))\n    s.post(\"/v1/memories/:id:pin\", pin)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn http_route_inline_suffix_missing_param() {
    // 后缀段的参数名 id 未在 handler 形参中声明 → D0112
    let (diags, _, _) = check_src(
        "fn pin() -> Result[Int, String]:\n    return Ok(1)\n\nfn main():\n    let s = Server(\":8000\", 1)\n    s.post(\"/v1/memories/:id:pin\", pin)\n",
    );
    assert!(diags.contains(&"D0112".to_string()), "{diags:?}");
}

#[test]
fn http_route_inline_suffix_type_unresolvable() {
    // 后缀段的参数类型仍须为 Int/Float/String，Bool → D0112
    let (diags, _, _) = check_src(
        "fn pin(id: Bool) -> Result[Int, String]:\n    return Ok(1)\n\nfn main():\n    let s = Server(\":8000\", 1)\n    s.post(\"/v1/memories/:id:pin\", pin)\n",
    );
    assert!(diags.contains(&"D0112".to_string()), "{diags:?}");
}

#[test]
fn http_route_trailing_colon_rejected() {
    // `:id:` 尾冒号后缀无意义（RFC-0011 §7-4）→ D0112
    let (diags, _, _) = check_src(
        "fn pin(id: Int) -> Result[Int, String]:\n    return Ok(id)\n\nfn main():\n    let s = Server(\":8000\", 1)\n    s.get(\"/x/:id:\", pin)\n",
    );
    assert!(diags.contains(&"D0112".to_string()), "{diags:?}");
}

#[test]
fn http_handler_two_state_params() {
    // 两个无默认值且非路径参数的形参 → 无法装配 → D0112
    let (diags, _, _) = check_src(
        "fn h(a: Int, b: Int) -> Result[Int, String]:\n    return Ok(a + b)\n\nfn main():\n    let s = Server(\":8000\", 1)\n    s.get(\"/x\", h)\n",
    );
    assert!(diags.contains(&"D0112".to_string()), "{diags:?}");
}

#[test]
fn http_state_type_mismatch() {
    // state 形参类型与 Server[S] 的 S 不一致 → D0101（单化失败）
    let (diags, _, _) = check_src(
        "fn get_user(state: String, id: Int) -> Result[Int, String]:\n    return Ok(id)\n\nfn main():\n    let s = Server(\":8000\", 1)\n    s.get(\"/users/:id\", get_user)\n",
    );
    assert!(diags.contains(&"D0101".to_string()), "{diags:?}");
}

#[test]
fn http_headers_param_ok() {
    // RFC-0010：Headers 形参与路径参数、state 并存；4 个内建方法可调用
    let (diags, _, _) = check_src(
        "struct Repo:\n    n: Int\n\nfn h(headers: Headers, state: Repo, id: Int) -> Result[String, String]:\n    let a = match headers.get(\"Authorization\"):\n        case Some(v) => v\n        case None() => \"none\"\n    let all = headers.all(\"X-Multi\")\n    let names = headers.names()\n    let has = headers.has(\"X-Test\")\n    return Ok(\"{a}|{has}|{all}|{names}|{id}|{state.n}\")\n\nfn main():\n    let s = Server(\":8000\", Repo(n: 1))\n    s.get(\"/x/:id\", h)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn http_two_headers_params() {
    // 请求头至多一个 Headers 形参 → D0112
    let (diags, _, _) = check_src(
        "fn h(a: Headers, b: Headers) -> Result[Int, String]:\n    return Ok(1)\n\nfn main():\n    let s = Server(\":8000\", 1)\n    s.get(\"/x\", h)\n",
    );
    assert!(diags.contains(&"D0112".to_string()), "{diags:?}");
}

// ── http client（docs/标准库_v1.md §4.4）──

#[test]
fn http_client_well_typed() {
    // http.get → Result[Response, String]；status() → Status（用户声明枚举）；
    // body() → String；json() → Result[Map[String, V], String]
    let src = "\
enum Status:
    Ok
    NotFound
    Other(Int)

fn describe(s: Status) -> String:
    match s:
        case Status.Ok => return \"ok\"
        case Status.NotFound => return \"gone\"
        case Status.Other(n) => return \"other\"

fn probe(url: String) -> Result[String, String]:
    let r = http.get(url)?
    let s = r.status()
    let b = r.body()
    let m = r.json()?
    let _ = m
    return Ok(describe(s) + \"|\" + b)

fn post_it(url: String) -> Result[String, String]:
    let r = http.post(url, \"{{}}\")
    let n = match r:
        case Ok(resp) => describe(resp.status())
        case Err(e) => e
    let _ = http.delete(url)
    let _ = http.put(url, \"{{}}\")
    return Ok(n)
";
    let (diags, _, _) = check_src(src);
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn http_client_wrong_arg_type() {
    // url 非 String → D0101
    let (diags, _, _) = check_src("fn main():\n    let r = http.get(1)\n    let _ = r\n");
    assert!(diags.contains(&"D0101".to_string()), "{diags:?}");
    // body 非 String → D0101
    let (diags, _, _) =
        check_src("fn main():\n    let r = http.post(\"http://x/\", 2)\n    let _ = r\n");
    assert!(diags.contains(&"D0101".to_string()), "{diags:?}");
}

#[test]
fn http_client_arity() {
    // http.get 只收一个实参；http.post 两个
    let (diags, _, _) = check_src("fn main():\n    let r = http.get()\n    let _ = r\n");
    assert!(!diags.is_empty(), "{diags:?}");
    let (diags, _, _) =
        check_src("fn main():\n    let r = http.post(\"http://x/\")\n    let _ = r\n");
    assert!(!diags.is_empty(), "{diags:?}");
}

#[test]
fn http_client_status_pattern_mismatch() {
    // describe 返回 String，与其他类型拼接 → D0101（status() 契约链路生效）
    let (diags, _, _) = check_src(
        "enum Status:\n    NotFound\n\nfn f(url: String) -> Result[Int, String]:\n    let r = http.get(url)?\n    let s = r.status()\n    let _ = s + 1\n    return Ok(1)\n",
    );
    assert!(diags.contains(&"D0101".to_string()), "{diags:?}");
}

// ── or / orelse 拆分（决策 #4） ─────────────────────────────

#[test]
fn or_bool_only_ok() {
    let (diags, b, _) = check_src("fn f(flag: Bool):\n    let x = flag or true\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.x"], "Bool");
}

#[test]
fn or_on_option_rejected() {
    let (diags, _, _) = check_src("fn f(o: Int?):\n    let x = o or 1\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn orelse_fallback_ok() {
    let (diags, b, _) = check_src("fn f(o: Int?):\n    let x = o orelse 1\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.x"], "Int");
}

#[test]
fn orelse_default_type_mismatch() {
    let (diags, _, _) = check_src("fn f(o: Int?):\n    let x = o orelse \"a\"\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn orelse_on_bool_rejected() {
    let (diags, _, _) = check_src("fn f(flag: Bool):\n    let x = flag orelse true\n");
    assert_eq!(diags, vec!["D0101"]);
}

// ── Map.get（缺键 None 契约，docs/标准库_v1.md §1.3）──

#[test]
fn map_get_infer_option() {
    let (diags, b, _) =
        check_src("fn f(m: Map[String, Int]):\n    let x = m.get(\"k\")\n    let y = x orelse 0\n");
    assert!(diags.is_empty(), "{diags:?}");
    // 缺键语义：返回 Option[V]，orelse 兜底解包
    assert_eq!(b["f.x"], "Option[Int]");
    assert_eq!(b["f.y"], "Int");
}

#[test]
fn map_get_named_arg_ok() {
    let (diags, b, _) = check_src("fn f(m: Map[String, Int]):\n    let x = m.get(key: \"k\")\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.x"], "Option[Int]");
}

#[test]
fn map_get_match_none_arm() {
    // match 穷尽性：Some/None 双臂闭合（Option 内建枚举复用）
    let (diags, _, _) = check_src(
        "fn f(m: Map[String, Int]) -> Int:\n    return match m.get(\"k\"):\n        case Some(v) => v\n        case None() => 0\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn map_get_wrong_key_type_rejected() {
    let (diags, _, _) = check_src("fn f(m: Map[String, Int]):\n    let x = m.get(1)\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn map_get_wrong_arity_rejected() {
    let (diags, _, _) = check_src("fn f(m: Map[String, Int]):\n    let x = m.get(\"k\", 2)\n");
    assert_eq!(diags, vec!["D0101"]);
}

// ── 多 impl From 收敛（待办 #20：from_pool 遍历匹配，单槽覆盖修复）──

#[test]
fn multiple_impl_from_all_match() {
    // 两个 impl From[X] for E 共存：各自的 ? 调用点都能找到对应转换（旧 bug：
    // methods[E]["from"] 单槽后写覆盖，第一个 impl 的调用点误报「缺少 impl From」）
    let (diags, _, _) = check_src(
        "enum E1:\n    Fail\nenum E2:\n    Net\nenum App:\n    Wrapped(String)\n\nimpl From[E1] for App:\n    fn from(e: E1) -> App:\n        return App.Wrapped(\"e1\")\n\nimpl From[E2] for App:\n    fn from(e: E2) -> App:\n        return App.Wrapped(\"e2\")\n\nfn src1() -> Result[Int, E1]:\n    return Err(E1.Fail)\n\nfn src2() -> Result[Int, E2]:\n    return Err(E2.Net)\n\nfn top() -> Result[String, App]:\n    let a = src1()?\n    let b = src2()?\n    return Ok(\"done\")\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn multiple_impl_from_unrelated_type_rejected() {
    // 第三个错误类型无 impl From → D0101（缺少 impl From）
    let (diags, _, _) = check_src(
        "enum E1:\n    Fail\nenum E3:\n    Bad\nenum App:\n    Wrapped(String)\n\nimpl From[E1] for App:\n    fn from(e: E1) -> App:\n        return App.Wrapped(\"e1\")\n\nfn src3() -> Result[Int, E3]:\n    return Err(E3.Bad)\n\nfn top() -> Result[String, App]:\n    let a = src3()?\n    return Ok(\"done\")\n",
    );
    assert!(diags.iter().any(|c| c == "D0101"));
}

// ── http client 可选尾参 headers（待办 #21：双形态按实参个数选形）──

#[test]
fn http_get_headers_overload_ok() {
    // 单参（回归）与双参（headers: Map[String, String]）两形态均通过
    let (diags, _, _) = check_src(
        "fn f(m: Map[String, String]) -> Result[String, String]:\n    let a = http.get(\"http://x/\")?\n    let b = http.get(\"http://x/\", m)?\n    return Ok(a.body() + b.body())\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn http_post_headers_overload_ok() {
    let (diags, _, _) = check_src(
        "fn f(m: Map[String, String]) -> Result[String, String]:\n    let r = http.post(\"http://x/\", \"hi\", m)?\n    return Ok(r.body())\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn http_headers_wrong_type_rejected() {
    // headers 非 Map[String, String] → D0101
    let (diags, _, _) = check_src(
        "fn f() -> Result[String, String]:\n    let r = http.get(\"http://x/\", \"token\")?\n    return Ok(r.body())\n",
    );
    assert!(diags.iter().any(|c| c == "D0101"));
}

// ── String 方法广度（待办 #22：contains/find/trim/split/replace）──

#[test]
fn string_breadth_infer_ok() {
    // find 返回 Option[Int]（缺键 None 语义，与 Map.get 同风格）；split → List[String]
    let (diags, b, _) = check_src(
        "fn f(s: String) -> Int:\n    let i = s.find(\"a\") orelse 0\n    let parts = s.split(\",\")\n    if s.contains(\"x\"):\n        return i\n    if parts.len() == 0:\n        return -1\n    return s.trim().replace(\"a\", \"b\").len()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.i"], "Int");
    assert_eq!(b["f.parts"], "List[String]");
}

#[test]
fn string_breadth_wrong_arg_type_rejected() {
    let (diags, _, _) = check_src("fn f(s: String):\n    let x = s.split(3)\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn string_replace_arity_rejected() {
    let (diags, _, _) = check_src("fn f(s: String):\n    let x = s.replace(\"a\")\n");
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn fn_field_method_call() {
    // C10 批：fn 类型字段直调放行（T-DM1-05），返回值按字段签名；
    // 实参个数/类型不符仍 D0101；非 fn 字段的方法调用仍 D0101
    let (diags, b, _) = check_src(
        "struct Counter:\n    counter: fn(String) -> Int\n\nfn f():\n    let c = Counter(counter: fn(s: String) { s.len() })\n    let n = c.counter(\"a\")\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.n"], "Int");

    let (diags2, _, _) = check_src(
        "struct Counter:\n    counter: fn(String) -> Int\n\nfn f():\n    let c = Counter(counter: fn(s: String) { s.len() })\n    let n = c.counter(1)\n",
    );
    assert!(diags2.iter().any(|d| d == "D0101"), "{diags2:?}");

    let (diags3, _, _) = check_src(
        "struct Counter:\n    counter: fn(String) -> Int\n\nfn f():\n    let c = Counter(counter: fn(s: String) { s.len() })\n    let n = c.counter(\"a\", \"b\")\n",
    );
    assert!(diags3.iter().any(|d| d == "D0101"), "{diags3:?}");

    let (diags4, _, _) =
        check_src("struct P:\n    x: Int\n\nfn f():\n    let p = P(x: 1)\n    let n = p.x()\n");
    assert!(diags4.iter().any(|d| d == "D0101"), "{diags4:?}");
}

#[test]
fn unit_literal_and_result_unit() {
    // C14（T-DM1-02 Unit 陷阱销号）：`()` 归一 Unit 字面量（Rust 同模型）；
    // Unit 类型注解合法化（此前落 Named("Unit") 宽容与推断 Ty::Unit 不 unify）；
    // `Ok(())` 在 Result[Unit, E] 注解下 E 可推断
    let (diags, b, _) = check_src(
        "fn g() -> Result[Unit, String]:\n    return Ok(())\n\nfn h():\n    let u = ()\n    let x: Unit = ()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["h.u"], "Unit");
    assert_eq!(b["h.x"], "Unit");
}

// ── RFC-0007：enum 命名字段载荷 ─────────────────────────────

#[test]
fn enum_named_fields_construct_and_match_ok() {
    // 命名构造（乱序）与命名模式（短路径 / 全路径）均无诊断
    let (diags, _, _) = check_src(
        "enum E:\n    V(a: Int, b: String)\n    N\n\nfn f(e: E) -> Int:\n    let _x = E.V(b: \"x\", a: 1)\n    return match e:\n        case E.V(a: n, b: s) => n\n        case V(b: s2, a: n2) => n2\n        case E.N => 0\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn enum_named_fields_unknown_field() {
    let (diags, _, _) = check_src(
        "enum E:\n    V(a: Int, b: String)\n\nfn f():\n    let _x = E.V(a: 1, b: \"x\", c: 2)\n",
    );
    assert_eq!(diags, vec!["D0101"], "未知字段应报 D0101：{diags:?}");
    let full = check_full(
        "enum E:\n    V(a: Int, b: String)\n\nfn f():\n    let _x = E.V(a: 1, b: \"x\", c: 2)\n",
    );
    assert!(full[0].message.contains("没有字段"), "{}", full[0].message);
}

#[test]
fn enum_named_fields_missing_field() {
    let (diags, _, _) =
        check_src("enum E:\n    V(a: Int, b: String)\n\nfn f():\n    let _x = E.V(a: 1)\n");
    assert_eq!(diags, vec!["D0101"], "缺字段应报 D0101：{diags:?}");
    let full = check_full("enum E:\n    V(a: Int, b: String)\n\nfn f():\n    let _x = E.V(a: 1)\n");
    assert!(full[0].message.contains("缺少字段"), "{}", full[0].message);
}

#[test]
fn enum_named_fields_duplicate_arg() {
    let (diags, _, _) = check_src(
        "enum E:\n    V(a: Int, b: String)\n\nfn f():\n    let _x = E.V(a: 1, a: 2, b: \"x\")\n",
    );
    assert_eq!(diags, vec!["D0101"], "重复赋值应报 D0101：{diags:?}");
}

#[test]
fn enum_named_variant_rejects_positional_args() {
    // 命名变体用位置实参：一次性报错，不级联缺少字段
    let src = "enum E:\n    V(a: Int, b: String)\n\nfn f():\n    let _x = E.V(1, \"x\")\n";
    let (diags, _, _) = check_src(src);
    assert_eq!(diags, vec!["D0101"], "位置实参应报一条 D0101：{diags:?}");
    let full = check_full(src);
    assert!(
        full[0].message.contains("构造请写字段名"),
        "{}",
        full[0].message
    );
}

#[test]
fn enum_positional_variant_rejects_named_args() {
    let (diags, _, _) = check_src("enum E:\n    P(Int)\n\nfn f():\n    let _x = E.P(n: 1)\n");
    assert_eq!(
        diags,
        vec!["D0101"],
        "位置变体命名实参应报 D0101：{diags:?}"
    );
}

#[test]
fn enum_named_pattern_rejects_positional_pattern() {
    let (diags, _, _) = check_src(
        "enum E:\n    V(a: Int)\n\nfn f(e: E) -> Int:\n    return match e:\n        case V(x) => x\n",
    );
    assert_eq!(
        diags,
        vec!["D0101"],
        "命名变体位置模式应报 D0101：{diags:?}"
    );
}

#[test]
fn enum_positional_pattern_rejects_named_pattern() {
    let (diags, _, _) = check_src(
        "enum E:\n    P(Int)\n\nfn f(e: E) -> Int:\n    return match e:\n        case P(n: x) => x\n",
    );
    assert_eq!(
        diags,
        vec!["D0101"],
        "位置变体命名模式应报 D0101：{diags:?}"
    );
}

#[test]
fn enum_named_field_type_mismatch() {
    let (diags, _, _) =
        check_src("enum E:\n    V(a: Int)\n\nfn f():\n    let _x = E.V(a: \"str\")\n");
    assert!(diags.iter().any(|d| d == "D0101"), "类型不匹配：{diags:?}");
}

#[test]
fn enum_decl_duplicate_field_name() {
    let (diags, _, _) = check_src("enum E:\n    V(a: Int, a: String)\n");
    assert_eq!(diags, vec!["D0101"], "声明重复字段名：{diags:?}");
}

#[test]
fn enum_named_nested_exhaustiveness() {
    // 嵌套命名模式只覆盖 Inner.A，遗漏 Inner.B → D0105
    let (diags, _, _) = check_src(
        "enum Inner:\n    A(x: Int)\n    B\n\nenum Outer:\n    V(inner: Inner)\n\nfn f(o: Outer):\n    match o:\n        case V(inner: A(x: n)) => n\n",
    );
    assert_eq!(diags, vec!["D0105"], "嵌套穷尽性：{diags:?}");
}

#[test]
fn map_literal_infers_map_type() {
    let (diags, b, _) =
        check_src("fn f() -> Int:\n    let m = {\"a\": 1, \"b\": 2}\n    return m[\"a\"]\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.m"], "Map[String, Int]");
}

#[test]
fn map_empty_with_annotation_ok() {
    let (diags, b, _) = check_src("fn f():\n    let m: Map[String, Int] = {}\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.m"], "Map[String, Int]");
}

#[test]
fn map_empty_in_call_and_return_context_ok() {
    let (diags, _, _) = check_src(
        "fn take(m: Map[String, Int]) -> Int:\n    return 0\n\nfn give() -> Map[String, Int]:\n    return {}\n\nfn f() -> Int:\n    return take({})\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn map_empty_without_context_d0122() {
    let (diags, _, _) = check_src("fn f():\n    let m = {}\n");
    assert_eq!(diags, vec!["D0122"], "{diags:?}");
}

#[test]
fn map_empty_non_string_key_annotation_ok() {
    // RFC-0015：注解 Map[Int, Bool] 参与空 Map 键/值推断
    let (diags, b, _) = check_src("fn f():\n    let mut m: Map[Int, Bool] = {}\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.m"], "Map[Int, Bool]");
}

#[test]
fn map_non_string_key_literal_infer() {
    let (diags, b, _) = check_src("fn f():\n    let m = {1: \"a\", 2: \"b\"}\n");
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.m"], "Map[Int, String]");
    let (diags2, b2, _) = check_src("fn f():\n    let m = {true: 1, false: 0}\n");
    assert!(diags2.is_empty(), "{diags2:?}");
    assert_eq!(b2["f.m"], "Map[Bool, Int]");
}

#[test]
fn map_hetero_keys_d0101() {
    let (diags, _, _) = check_src("fn f():\n    let m = {1: \"a\", \"b\": \"c\"}\n");
    assert!(diags.iter().any(|d| d == "D0101"), "{diags:?}");
}

#[test]
fn map_invalid_key_type_d0101() {
    let (diags, _, _) = check_src("fn f():\n    let m: Map[List[Int], Int] = {}\n");
    assert!(diags.iter().any(|d| d == "D0101"), "{diags:?}");
}

#[test]
fn map_hetero_values_d0101() {
    let (diags, _, _) = check_src("fn f():\n    let m = {\"a\": 1, \"b\": \"x\"}\n");
    assert!(diags.iter().any(|d| d == "D0101"), "{diags:?}");
}

#[test]
fn map_key_assign_immutable_d0121() {
    let (diags, _, _) = check_src("fn f():\n    let m = {\"a\": 1}\n    m[\"b\"] = 2\n");
    assert!(diags.iter().any(|d| d == "D0121"), "{diags:?}");
}

#[test]
fn map_key_assign_mut_ok() {
    let (diags, _, _) = check_src("fn f():\n    let mut m = {\"a\": 1}\n    m[\"b\"] = 2\n");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn json_value_api_checks() {
    // 2026-12-19（DM3/DM4 缺口 P1）：JsonValue 类型注解、访问器与内建枚举模式匹配
    let src = "fn f(j: JsonValue) -> Int:\n    let k = json.kind(j)\n    let n = json.size(j)\n    match j:\n        case JsonValue.Null => ()\n        case JsonValue.Bool(_) => ()\n        case JsonValue.Int(_) => ()\n        case JsonValue.Float(_) => ()\n        case JsonValue.Str(_) => ()\n        case JsonValue.Array(_) => ()\n        case JsonValue.Object(_) => ()\n    return n\n";
    let (diags, b, _) = check_src(src);
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["f.n"], "Int");
}

#[test]
fn json_value_wrong_arg_d0101() {
    let (diags, _, _) =
        check_src("fn f(m: Map[String, String]) -> String:\n    return json.kind(m)\n");
    assert!(diags.iter().any(|d| d == "D0101"), "{diags:?}");
}

// ── D0121：mut 参数标注放宽（2026-12-19）────────────────────

#[test]
fn mut_param_index_assign_ok() {
    let (diags, _, _) = check_src(
        "struct Ep:\n    vectors: List[List[Float]]\n\nfn push_one(mut ep: Ep, i: Int):\n    ep.vectors[i] = [1.0]\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn non_mut_param_index_assign_d0121() {
    let (diags, _, _) = check_src(
        "struct Ep:\n    vectors: List[List[Float]]\n\nfn push_one(ep: Ep, i: Int):\n    ep.vectors[i] = [1.0]\n",
    );
    assert_eq!(diags, vec!["D0121"], "{diags:?}");
}

#[test]
fn mut_param_captured_by_closure_d0107() {
    let (diags, _, _) = check_src("fn f(mut x: Int):\n    let g = fn() { x + 1 }\n");
    assert_eq!(diags, vec!["D0107"], "{diags:?}");
}
