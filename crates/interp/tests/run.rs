//! 解释器端到端测试：main() 求值 + log 记录断言

use dyad_interp::{display, Interp};

/// 运行结果摘要（Done 值 / Exit 码 / Uncaught 值的显示串）
enum Out {
    Done(String),
    Exit(i32),
    Uncaught(String),
}

fn run(src: &str) -> Result<(Out, Vec<String>), String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut it = Interp::new(&prog);
    let r = it.run()?;
    let logs = it.logs.clone();
    let out = match r {
        dyad_interp::RunOutcome::Done(v) => Out::Done(display(&v)),
        dyad_interp::RunOutcome::Exit(c) => Out::Exit(c),
        dyad_interp::RunOutcome::Uncaught(v) => Out::Uncaught(display(&v)),
    };
    if std::env::var("DYAD_TEST_DBG").is_ok() {
        eprintln!("OUT {}", dbg_out(&out));
    }
    Ok((out, logs))
}

#[allow(dead_code)]
fn dbg_out(out: &Out) -> String {
    match out {
        Out::Done(s) => format!("Done({s})"),
        Out::Exit(c) => format!("Exit({c})"),
        Out::Uncaught(s) => format!("Uncaught({s})"),
    }
}

#[test]
fn arithmetic_and_precedence() {
    let (out, _) = run("fn main() -> Int:\n    return 2 + 3 * 4\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "14"));
}

#[test]
fn string_interpolation() {
    let (out, logs) = run(
        "struct P:\n    name: String\n    age: Int\n\nfn main():\n    let p = P(name: \"Ada\", age: 36)\n    log.info(\"{p.name} is {p.age}\")\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] Ada is 36"]);
}

#[test]
fn match_enum_with_payload() {
    let (out, _) = run(
        "enum E:\n    Bad(Int)\n    Good\n\nfn pick(e: E) -> String:\n    return match e:\n        case Bad(n) => \"bad-{n}\"\n        case Good => \"good\"\n\nfn main() -> String:\n    return pick(E.Bad(7))\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "bad-7"));
}

#[test]
fn guard_let_unwraps_and_else_diverges() {
    let (out, _) = run(
        "fn find(id: Int) -> String?:\n    if id == 1:\n        return Some(\"Ada\")\n    return None\n\nfn name_of(id: Int) -> String:\n    guard let s = find(id) else:\n        return \"unknown\"\n    return s\n\nfn main() -> String:\n    return name_of(1) + \"/\" + name_of(2)\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "Ada/unknown"));
}

#[test]
fn defer_lifo_order() {
    let (out, logs) = run(
        "fn work():\n    defer log.info(\"first\")\n    defer log.info(\"second\")\n    log.info(\"body\")\n\nfn main():\n    work()\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(
        logs,
        vec!["[info] body", "[info] second", "[info] first"]
    );
}

#[test]
fn closure_capture_and_list_map() {
    let (out, _) = run(
        "fn main() -> Int:\n    let factor = 10\n    let xs = [1, 2, 3]\n    let ys = xs.map(fn(n) { n * factor })\n    return ys[2]\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "30"));
}

#[test]
fn for_range_and_list_iteration() {
    let (out, _) = run(
        "fn main() -> Int:\n    let mut sum = 0\n    for n in range(1..=4):\n        sum += n\n    for s in [\"a\", \"b\"]:\n        sum += s.len()\n    return sum\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "12"));
}

#[test]
fn question_propagation() {
    let (out, logs) = run(
        "enum E:\n    Bad\n\nfn inner() -> Result[Int, E]:\n    return Err(E.Bad)\n\nfn outer() -> Result[Int, E]:\n    let n = inner()?\n    return Ok(n)\n\nfn main():\n    match outer():\n        case Ok(_) => log.info(\"ok\")\n        case Err(e) => log.info(\"err: {e}\")\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs.last().unwrap(), "[info] err: Bad");
}

#[test]
fn spawn_join_sequential_result_passthrough() {
    let (out, _) = run(
        "fn job() -> Result[Int, String]:\n    return Ok(21)\n\nfn main() -> Int:\n    let t = spawn job()\n    match t.join():\n        case Ok(n) => return n * 2\n        case Err(e) => return 0\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "42"));
}

#[test]
fn spawn_closure_body_runs() {
    let (out, _) = run(
        "fn main() -> Int:\n    let t = spawn fn() { 7 + 1 }\n    match t.join():\n        case Ok(n) => return n\n        case Err(e) => return 0\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "8"));
}

#[test]
fn exit_code_and_uncaught_err() {
    let (out, _) = run(
        "fn main():\n    log.info(\"bye\")\n    exit(3)\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Exit(3)));

    let (out, _) = run(
        "enum E:\n    Boom\n\nfn main() -> Result[Int, E]:\n    return Err(E.Boom)\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Uncaught(s) if s == "Boom"));
}

#[test]
fn struct_methods_and_field_mutation() {
    let (out, _) = run(
        "struct Counter:\n    n: Int\n\nimpl Counter:\n    fn bump(self) -> Int:\n        self.n = self.n + 1\n        return self.n\n\nfn main() -> Int:\n    let c = Counter(n: 0)\n    c.bump()\n    return c.bump()\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "2"));
}

#[test]
fn option_or_fallback() {
    let (out, _) = run(
        "fn main() -> String:\n    let d = env.get(\"DYAD_NOPE_XYZ\") or \"cpu\"\n    return d\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "cpu"));
}

#[test]
fn builtin_variant_ctors() {
    let (out, _) = run(
        "fn main() -> String:\n    let o = Some(\"v\")\n    match o:\n        case Some(s) => return s\n        case None => return \"\"\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "v"));
}

#[test]
fn runtime_error_unknown_name() {
    let r = run("fn main():\n    let x = nope\n");
    assert!(r.is_err());
    assert!(r.err().unwrap().contains("未知名称"));
}

#[test]
fn list_push_and_shared_mutation() {
    let (out, _) = run(
        "struct Bag:\n    items: List[Int]\n\nimpl Bag:\n    fn add(self, n: Int):\n        self.items.push(n)\n\nfn main() -> Int:\n    let b = Bag(items: [])\n    b.add(5)\n    b.items.push(7)\n    return b.items.len()\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "2"));
}

// ── REPL 会话求值 ───────────────────────────────────────────

use dyad_interp::SnippetOut;

fn sess_eval(it: &mut Interp, src: &str) -> String {
    match it.eval_snippet(src).unwrap() {
        SnippetOut::Value(v) => display(&v),
        SnippetOut::Defined(names) => format!("Defined({})", names.join(", ")),
        SnippetOut::Exit(c) => format!("Exit({c})"),
    }
}

#[test]
fn repl_define_fn_then_call() {
    let mut it = Interp::session();
    let out = sess_eval(&mut it, "fn double(n: Int) -> Int:\n    return n * 2\n");
    assert_eq!(out, "Defined(fn double)");
    let out = sess_eval(&mut it, "double(21)");
    assert_eq!(out, "42");
}

#[test]
fn repl_let_persists_across_inputs() {
    let mut it = Interp::session();
    sess_eval(&mut it, "let x = 5");
    let out = sess_eval(&mut it, "x * 2");
    assert_eq!(out, "10");
}

#[test]
fn repl_expr_and_statement_forms() {
    let mut it = Interp::session();
    assert_eq!(sess_eval(&mut it, "1 + 2"), "3");
    assert_eq!(sess_eval(&mut it, "\"a\" + \"b\""), "ab");
    // 语句输入：无尾表达式 → Unit（显示为 ()）
    sess_eval(&mut it, "let mut acc = 0");
    sess_eval(&mut it, "acc = acc + 3");
    assert_eq!(sess_eval(&mut it, "acc"), "3");
}

#[test]
fn repl_struct_enum_incremental() {
    let mut it = Interp::session();
    let out = sess_eval(&mut it, "struct P:\n    name: String\n");
    assert_eq!(out, "Defined(P)");
    let out = sess_eval(&mut it, "P(name: \"Ada\")");
    assert!(out.contains("Ada"));
    let out = sess_eval(&mut it, "enum C:\n    Red\n    Blue\n");
    assert_eq!(out, "Defined(C)");
    assert_eq!(sess_eval(&mut it, "C.Red"), "Red");
}

#[test]
fn repl_unknown_name_is_error() {
    let mut it = Interp::session();
    let r = it.eval_snippet("nope_field");
    assert!(r.is_err());
    assert!(r.err().unwrap().contains("未知名称"));
}

#[test]
fn repl_exit_and_redefine() {
    let mut it = Interp::session();
    sess_eval(&mut it, "let n = 1");
    // 重定义覆盖
    sess_eval(&mut it, "let n = 9");
    assert_eq!(sess_eval(&mut it, "n"), "9");
    match it.eval_snippet("exit(7)").unwrap() {
        SnippetOut::Exit(7) => {}
        other => panic!("期望 Exit(7)，得到 {:?}", match other {
            SnippetOut::Value(_) => "Value",
            SnippetOut::Defined(_) => "Defined",
            SnippetOut::Exit(_) => "other exit",
        }),
    }
}

// ── must 约束运行时执行 ─────────────────────────────────────

#[test]
fn must_len_violation_on_construction() {
    let r = run(
        "struct User:\n    name: String must len(1..=50)\n\nfn main():\n    let u = User(name: \"\")\n",
    );
    let err = r.err().expect("构造越界应 Panic");
    assert!(err.contains("must 校验失败"), "{err}");
    assert!(err.contains("len(1..=50)"), "{err}");
}

#[test]
fn must_range_violation_and_bounds() {
    // 上界越界
    let r = run(
        "struct T:\n    age: Int must range(0..=150)\n\nfn main():\n    let t = T(age: 200)\n",
    );
    assert!(r.err().unwrap().contains("range(0..=150)"));
    // 下界越界
    let r = run(
        "struct T:\n    id: Int must range(0..)\n\nfn main():\n    let t = T(id: -1)\n",
    );
    assert!(r.err().unwrap().contains("range(0..)"));
    // 边界值与无上界通过
    let (out, _) = run(
        "struct T:\n    age: Int must range(0..=150)\n    id: Int must range(0..)\n    score: Float must range(0.0..=1.0)\n\nfn main():\n    let t = T(age: 150, id: 0, score: 1.0)\n    return t.age\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "150"));
}

#[test]
fn must_one_of_violation_and_pass() {
    let r = run(
        "struct C:\n    device: String must one_of(\"cpu\", \"cuda\")\n\nfn main():\n    let c = C(device: \"gpu\")\n",
    );
    assert!(r.err().unwrap().contains("one_of(cpu | cuda)"));
    let (out, _) = run(
        "struct C:\n    device: String must one_of(\"cpu\", \"cuda\")\n\nfn main():\n    let c = C(device: \"cuda\")\n    return 1\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(_)));
}

#[test]
fn must_format_email() {
    let r = run(
        "struct S:\n    email: String must format(Email)\n\nfn main():\n    let s = S(email: \"not-an-email\")\n",
    );
    assert!(r.err().unwrap().contains("format(Email)"));
    let (out, _) = run(
        "struct S:\n    email: String must format(Email)\n\nfn main():\n    let s = S(email: \"ada@example.com\")\n    return 1\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(_)));
}

#[test]
fn must_nullable_none_passes_some_unwraps() {
    // None 未提供视为满足
    let (out, _) = run(
        "struct T:\n    age: Int? must range(0..=150)\n\nfn main():\n    let t = T(age: None)\n    return 1\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(_)));
    // Some(200) 解包后校验失败
    let r = run(
        "struct T:\n    age: Int? must range(0..=150)\n\nfn main():\n    let t = T(age: Some(200))\n",
    );
    assert!(r.err().unwrap().contains("must 校验失败"));
}

#[test]
fn must_checked_on_field_assignment() {
    // 字段赋值点同样触发约束
    let r = run(
        "struct Counter:\n    n: Int must range(0..=10)\n\nfn main():\n    let c = Counter(n: 0)\n    c.n = 20\n",
    );
    assert!(r.err().unwrap().contains("range(0..=10)"));
    // 合法赋值通过
    let (out, _) = run(
        "struct Counter:\n    n: Int must range(0..=10)\n\nfn main():\n    let c = Counter(n: 0)\n    c.n = 10\n    return c.n\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "10"));
}

// ── RFC-0001 方案 A：fn 参数级（前置）/ 返回级（后置）must ────

#[test]
fn must_fn_precondition() {
    // 前置失败：调用点（函数入口）拦截
    let r = run(
        "fn norm(n: Int must range(1..)) -> Int:\n    return n * 2\n\nfn main():\n    log.info(\"{norm(0)}\")\n",
    );
    let err = r.err().expect("前置失败应 Panic");
    assert!(err.contains("must 校验失败"), "{err}");
    assert!(err.contains("norm.n 值 0 不满足 range(1..)"), "{err}");
    // 前置通过
    let (out, _) = run(
        "fn norm(n: Int must range(1..)) -> Int:\n    return n * 2\n\nfn main() -> Int:\n    return norm(5)\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "10"));
}

#[test]
fn must_fn_postcondition() {
    // 后置失败：返回点拦截
    let r = run(
        "fn norm(n: Int) -> Int must range(0..=100):\n    return n * 2\n\nfn main():\n    log.info(\"{norm(200)}\")\n",
    );
    let err = r.err().expect("后置失败应 Panic");
    assert!(err.contains("norm.返回值 值 400 不满足 range(0..=100)"), "{err}");
    // 后置通过
    let (out, _) = run(
        "fn norm(n: Int) -> Int must range(0..=100):\n    return n * 2\n\nfn main() -> Int:\n    return norm(50)\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "100"));
}

#[test]
fn must_fn_param_multi_and_comma_disambiguation() {
    // 参数多约束（逗号续接）+ 下一参数不误吃（逗号歧义回归）
    let (out, _) = run(
        "fn tag(s: String must len(1..=10), n: Int must range(0..)) -> String:\n    return \"{s}-{n}\"\n\nfn main() -> String:\n    return tag(\"ok\", 3)\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "ok-3"));
    // 第一个约束（len）失败即拦截
    let r = run(
        "fn tag(s: String must len(1..=10), n: Int must range(0..)) -> String:\n    return \"{s}-{n}\"\n\nfn main() -> String:\n    return tag(\"\", 3)\n",
    );
    assert!(r.err().unwrap().contains("must 校验失败"));
}

// ── 方法命名实参（按签名绑定，2026-11-11 修复：此前静默丢名按位置传递） ──

#[test]
fn method_named_args_bind_by_signature() {
    // 命名实参乱序：按 impl 签名绑定（修复前按位置传 → dx=3, dy=1 → 31）
    let (out, logs) = run(
        "struct P:\n    x: Int\n\nimpl P:\n    fn delta(self, dx: Int, dy: Int) -> Int:\n        return dx * 10 + dy\n\nfn main():\n    let p = P(x: 0)\n    log.info(\"{p.delta(dy: 3, dx: 1)}\")\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] 13"]);
    // 位置 + 命名混用：位置按序填，命名按名对位
    let (_, logs) = run(
        "struct P:\n    x: Int\n\nimpl P:\n    fn delta(self, dx: Int, dy: Int) -> Int:\n        return dx * 10 + dy\n\nfn main():\n    let p = P(x: 0)\n    log.info(\"{p.delta(1, dy: 2)}\")\n",
    )
    .unwrap();
    assert_eq!(logs, vec!["[info] 12"]);
    // 缺参报错（字段链接收者同路径）
    let r = run(
        "struct P:\n    x: Int\n\nimpl P:\n    fn delta(self, dx: Int, dy: Int) -> Int:\n        return dx * 10 + dy\n\nfn main():\n    let p = P(x: 0)\n    log.info(\"{p.delta(dx: 1)}\")\n",
    );
    assert!(r.err().unwrap().contains("参数 dy 缺少实参"));
    // 内建方法带命名实参 → 报错（不静默丢名）
    let r = run("fn main():\n    let xs = [1]\n    xs.push(v: 2)\n");
    assert!(r.err().unwrap().contains("push 不支持命名实参"));
}

#[test]
fn defer_exit_swallowed() {
    // defer 内控制流忽略：exit 不生效，函数正常返回（锁定语义）
    let (out, logs) = run(
        "fn f():\n    defer exit(2)\n    defer log.info(\"cleanup\")\n    log.info(\"body\")\n    return\n\nfn main():\n    f()\n    log.info(\"after\")\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(logs, vec!["[info] body", "[info] cleanup", "[info] after"]);
}

#[test]
fn open_range_expr_rejected() {
    // 开区间 range 表达式运行时拒绝（仅 must 约束支持无上界，测试锁定）
    let r = run("fn main():\n    let r = 0..\n");
    assert!(r.err().unwrap().contains("开区间 range"));
}
