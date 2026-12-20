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
fn map_literal_duplicate_key_last_wins() {
    // RFC-0009：字面量重复键后写覆盖
    let (out, _) =
        run("fn main() -> Int:\n    let m = {\"a\": 1, \"a\": 2}\n    return m[\"a\"]\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "2"));
}

#[test]
fn map_literal_nested_and_empty() {
    let (out, logs) = run(
        "fn main() -> Int:\n    let n = {\"user\": {\"id\": 7}}\n    let e: Map[String, Int] = {}\n    let id = n[\"user\"][\"id\"]\n    log.info(\"id={id}\")\n    return id\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "7"));
    assert_eq!(logs, vec!["[info] id=7"]);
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
    assert_eq!(logs, vec!["[info] body", "[info] second", "[info] first"]);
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
fn while_loop_and_break() {
    // C4 批：条件循环跑满 + break 提前跳出（条件恒真时唯一出口）
    let (out, _) = run(
        "fn main() -> Int:\n    let mut n = 0\n    while n < 100:\n        n = n + 1\n    return n\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "100"));
    let (out, _) = run(
        "fn main() -> Int:\n    let mut n = 0\n    while true:\n        n = n + 1\n        if n >= 7:\n            break\n    return n\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "7"));
    // break 只跳最内层：外层 for 继续完整执行
    let (out, logs) = run(
        "fn main():\n    for i in range(1..=3):\n        let mut j = 0\n        while true:\n            j = j + 1\n            if j >= i:\n                break\n        log.info(\"i={i} j={j}\")\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(_)));
    assert_eq!(
        logs,
        vec!["[info] i=1 j=1", "[info] i=2 j=2", "[info] i=3 j=3"]
    );
    // FIFO 消费：while + remove(0)（C3 组合）
    let (out, _) = run(
        "fn main() -> Int:\n    let xs = [10, 20, 30]\n    let mut total = 0\n    while xs.len() > 0:\n        total = total + xs.remove(0)\n    return total\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "60"));
}

#[test]
fn not_and_bang_operators() {
    // C5 批：逻辑非双形态 not / !（同 AST）；优先级高于比较（!a == b 即 (!a) == b）
    let (out, _) = run("fn main() -> Bool:\n    let a = true\n    return not a\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "false"));
    let (out, _) =
        run("fn main() -> Bool:\n    let xs = [1, 2]\n    return not (xs.len() == 0)\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "true"));
    // 嵌套取非 + or/and 组合
    let (out, _) = run("fn main() -> Bool:\n    return not (not true and false)\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "true"));
    // 非 Bool 操作数 → Panic（文案与 vm 逐字一致；Panic 经 run 的 Err 通道返回）
    let err = run("fn main():\n    let x = not 42\n").err().unwrap();
    assert!(err.contains("无法取非："), "{err}");
    // while 条件中的使用（DM1 规避模式回访：正分支结构可改写）；
    // 注意 not 优先级高于比较，须写 not (n >= 3)（同 Rust !n >= 3）
    let (out, _) = run(
        "fn main() -> Int:\n    let mut n = 0\n    while not (n >= 3):\n        n = n + 1\n    return n\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "3"));
}

#[test]
fn rem_operator() {
    // C5 批：% 取模，Rust 截断取余语义
    let (out, _) = run("fn main() -> Int:\n    return 7 % 3\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "1"));
    // 负数截断取余（对齐 Rust：-7 % 3 == -1，非数学 mod）
    let (out, _) = run("fn main() -> Int:\n    return -7 % 3\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "-1"));
    // Float 参与即 Float rem
    let (out, _) = run("fn main() -> Float:\n    return 7.5 % 2\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "1.5"));
    // 与 */ 同优先级（左结合）：7 % 4 * 2 == (7 % 4) * 2 == 6
    let (out, _) = run("fn main() -> Int:\n    return 7 % 4 * 2\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "6"));
    // 商差法绕行等价性（T-DM1-02 回访）：i - (i / 2) * 2 与 i % 2 一致
    let (out, _) = run(
        "fn main() -> Int:\n    let mut diff = 0\n    for i in range(-5..=5):\n        diff = diff + (i % 2 - (i - (i / 2) * 2))\n    return diff\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "0"));
}

#[test]
fn string_parse_float() {
    // C5 批：String.parse_float —— 合法（含空白容忍）/ 非法 → Err
    let (out, _) =
        run("fn main() -> Float:\n    let f = \"3.25\".parse_float()?\n    return f\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "3.25"));
    let (out, _) =
        run("fn main() -> Float:\n    let f = \"  1.5  \".parse_float()?\n    return f\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "1.5"));
    let (out, _) = run(
        "fn main() -> String:\n    match \"abc\".parse_float():\n        case Ok(f) => return \"got\"\n        case Err(e) => return e\n",
    )
    .unwrap();
    assert!(matches!(out, Out::Done(s) if s.contains("invalid float literal")));
}

#[test]
fn string_escape_newline_tab() {
    // C7 批：语言级 \n / \t / \r 转义（替代 T-DM1-02 JSON 转义夹具绕行）
    let (out, _) = run("fn main() -> Int:\n    let s = \"a\\nb\"\n    return s.len()\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "3"));
    let (out, _) = run("fn main() -> Bool:\n    return \"a\\nb\".contains(\"\\n\")\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "true"));
    let (out, _) = run("fn main() -> String:\n    return \"\\tx\\n\".trim()\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "x"));
    // 未知转义保持原样（\\ → \ 与旧语义不变；\\n → 字面 \n 两字符）
    let (out, _) = run("fn main() -> Int:\n    return \"\\\\n\".len()\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "2"));
}

#[test]
fn tuple_index_field() {
    // C8 批：元组下标字段 .0/.1（T-DM1-03：List[(A, B)] 消费不再限于 for-in 解构）
    let (out, _) = run("fn main() -> String:\n    let t = (1, \"a\")\n    return t.1\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "a"));
    let (out, _) = run("fn main() -> Int:\n    let t = (1, \"a\")\n    return t.0 * 10\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "10"));
    // List[(A, B)] 元素下标链式访问
    let (out, _) =
        run("fn main() -> Int:\n    let xs = [(1, \"a\"), (2, \"b\")]\n    return xs[1].0\n")
            .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "2"));
    // 越界 → Panic（文案与 vm/helper 逐字一致；checker 层静态拦截，此为动态路径）
    let err = run("fn main():\n    let t = (1, \"a\")\n    let x = t.5\n")
        .err()
        .unwrap();
    assert!(err.contains("下标越界：5（元组长度 2）"), "{err}");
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
    let (out, _) = run("fn main():\n    log.info(\"bye\")\n    exit(3)\n").unwrap();
    assert!(matches!(out, Out::Exit(3)));

    let (out, _) =
        run("enum E:\n    Boom\n\nfn main() -> Result[Int, E]:\n    return Err(E.Boom)\n").unwrap();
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
fn option_orelse_fallback() {
    let (out, _) = run(
        "fn main() -> String:\n    let d = env.get(\"DYAD_NOPE_XYZ\") orelse \"cpu\"\n    return d\n",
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
        other => panic!(
            "期望 Exit(7)，得到 {:?}",
            match other {
                SnippetOut::Value(_) => "Value",
                SnippetOut::Defined(_) => "Defined",
                SnippetOut::Exit(_) => "other exit",
            }
        ),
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
    let r =
        run("struct T:\n    age: Int must range(0..=150)\n\nfn main():\n    let t = T(age: 200)\n");
    assert!(r.err().unwrap().contains("range(0..=150)"));
    // 下界越界
    let r = run("struct T:\n    id: Int must range(0..)\n\nfn main():\n    let t = T(id: -1)\n");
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
    assert!(
        err.contains("norm.返回值 值 400 不满足 range(0..=100)"),
        "{err}"
    );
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
    // 内建方法命名实参：按 std.dyi 契约形参名对位（push(v)，2026-11-25 落地）
    let (out, _) =
        run("fn main():\n    let xs = [1]\n    xs.push(v: 2)\n    return xs.len()\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "2"));
    // 未知名拒绝（契约形参为 v）
    let r = run("fn main():\n    let xs = [1]\n    xs.push(w: 2)\n");
    assert!(r.err().unwrap().contains("push 无命名实参 `w`"));
    // 位置 + 命名混用对内建同样成立（chunks(n)：map 返回闭包调用的 List）
    let (_, logs) = run(
        "fn main():\n    let xs = [1, 2, 3, 4]\n    let gs = xs.chunks(n: 2)\n    log.info(\"{gs.len()}\")\n",
    )
    .unwrap();
    assert_eq!(logs, vec!["[info] 2"]);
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

// ── fs 内建（docs/标准库_v1.md §3；实现 dyad_interp::fs_io，vm 共享） ──

fn fs_tmpdir(tag: &str) -> String {
    let d = std::env::temp_dir().join(format!("dyad-fs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.to_string_lossy().to_string()
}

#[test]
fn fs_write_read_append_roundtrip() {
    let dir = fs_tmpdir("wr");
    let f = format!("{dir}/a.txt");
    let src = format!(
        "fn main() -> Result[String, String]:\n    fs.write(\"{f}\", \"hello\")?\n    let r1 = fs.read(\"{f}\")?\n    fs.append(\"{f}\", \" world\")?\n    let r2 = fs.read(\"{f}\")?\n    fs.remove(\"{f}\")?\n    return Ok(r1 + \"/\" + r2)\n"
    );
    let (out, _) = run(&src).unwrap();
    match out {
        Out::Done(s) => assert_eq!(s, "Ok(hello/hello world)"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }
    assert!(!std::path::Path::new(&f).exists(), "fs.remove 未删除文件");
}

#[test]
fn fs_mkdir_list_remove_roundtrip() {
    let dir = fs_tmpdir("mlr");
    let src = format!(
        "fn main() -> Result[String, String]:\n    fs.mkdir(\"{dir}/sub\")?\n    fs.mkdir(\"{dir}/sub\")?\n    fs.write(\"{dir}/sub/b.txt\", \"beta\")?\n    fs.write(\"{dir}/sub/a.txt\", \"alpha\")?\n    let names = fs.list(\"{dir}/sub\")?\n    let acc = \"\"\n    for n in names:\n        acc += n + \",\"\n    fs.remove(\"{dir}/sub/b.txt\")?\n    let rest = fs.list(\"{dir}/sub\")?\n    let acc2 = \"\"\n    for n in rest:\n        acc2 += n + \",\"\n    fs.remove_all(\"{dir}/sub\")?\n    return Ok(acc + \"|\" + acc2)\n"
    );
    let (out, _) = run(&src).unwrap();
    // list 确定性排序（对齐 fs.glob 口径）；mkdir 幂等；remove 仅删单文件
    match out {
        Out::Done(s) => assert_eq!(s, "Ok(a.txt,b.txt,|a.txt,)"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }
    assert!(
        !std::path::Path::new(&dir).join("sub").exists(),
        "fs.remove_all 未删目录"
    );
}

#[test]
fn fs_error_paths_are_result_err() {
    // 读缺文件：`?` 在 main 顶层传播 → Uncaught（解包后的错误串）
    let dir = fs_tmpdir("err");
    let src =
        format!("fn main() -> Result[String, String]:\n    return fs.read(\"{dir}/nope.txt\")?\n");
    let (out, _) = run(&src).unwrap();
    let msg = match out {
        Out::Uncaught(s) => s,
        o => panic!("预期 Uncaught，实际 {}", dbg_out(&o)),
    };
    assert!(
        msg.starts_with("fs.read 失败") && msg.contains("nope.txt"),
        "{msg}"
    );

    // 写缺目录 / mkdir 缺父目录 / remove_all 缺路径：Err 值可用 match 取出
    let src = format!(
        "fn probe() -> String:\n    let r = match fs.write(\"{dir}/missing/x.txt\", \"v\"):\n        case Ok(_) => \"ok\"\n        case Err(e) => \"err:\" + e\n    return r\n\nfn main() -> String:\n    return probe()\n"
    );
    let (out, _) = run(&src).unwrap();
    match out {
        Out::Done(s) => assert!(s.starts_with("err:fs.write 失败"), "{s}"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }

    let src = format!(
        "fn main() -> Result[String, String]:\n    return fs.mkdir(\"{dir}/missing/child\")?\n"
    );
    let (out, _) = run(&src).unwrap();
    let msg = match out {
        Out::Uncaught(s) => s,
        o => panic!("预期 Uncaught，实际 {}", dbg_out(&o)),
    };
    assert!(msg.starts_with("fs.mkdir 失败"), "{msg}");

    // remove_all 缺路径：幂等 → Ok（与 std.dyi「幂等」声明一致，T-DM1-02 教训修复）；
    // `?` 传播 Ok(Unit) 后继续执行
    let src = format!(
        "fn main() -> Result[String, String]:\n    fs.remove_all(\"{dir}/missing/tree\")?\n    return Ok(\"idempotent\")\n"
    );
    let (out, _) = run(&src).unwrap();
    match out {
        Out::Done(s) => assert_eq!(s, "Ok(idempotent)", "{s}"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }
}

#[test]
fn fs_exists_predicate() {
    // 签名契约 docs/标准库_v1.md §1.2：谓词语义，不失败，返回 Bool
    let dir = fs_tmpdir("ex");
    let f = format!("{dir}/flag.txt");
    std::fs::write(&f, "v").unwrap();
    let src = format!(
        "fn main() -> String:\n    let a = fs.exists(\"{f}\")\n    let b = fs.exists(\"{dir}/nope.txt\")\n    return \"{{a}}/{{b}}\"\n"
    );
    let (out, _) = run(&src).unwrap();
    match out {
        Out::Done(s) => assert_eq!(s, "true/false"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }
}

// ── 字符串转义（v0.2 决策，docs/标准库_v1.md §2 前置） ──

#[test]
fn string_escape_semantics() {
    // \" → " 、\\ → \ 、{{ → { 、}} → } ；插值与转义共存
    let (out, logs) = run(r#"fn main():
    let q = "a\"b\\c"
    log.info("{q}")
    log.info("{{\"k\": 1}}")
"#)
    .unwrap();
    assert_eq!(
        logs,
        vec![
            "[info] a\"b\\c".to_string(),
            "[info] {\"k\": 1}".to_string()
        ]
    );
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
}

// ── json 内建（docs/标准库_v1.md §2；实现 dyad_interp::json_parse/json_stringify，vm 共享） ──

#[test]
fn json_parse_value_mapping() {
    // 值映射契约：null→None、整数→Int、小数→Float、bool、嵌套 List/Map
    // 源码内嵌 JSON：字面 { } 写 {{ }}（v0.2 转义语义）
    let src = r#"fn main() -> Result[String, String]:
    let m = json.parse("{{\"name\": \"Ada\", \"age\": 36, \"score\": 91.5, \"ok\": true, \"note\": null, \"tags\": [\"x\", 2], \"addr\": {{\"city\": \"SZ\"}}}}")?
    if m["name"] != "Ada":
        return Err("name")
    if m["age"] != 36:
        return Err("age")
    if m["score"] != 91.5:
        return Err("score")
    if m["ok"] != true:
        return Err("ok")
    if m["note"] != None:
        return Err("note")
    let tags = m["tags"]
    if tags.len() != 2:
        return Err("tags.len")
    if tags[0] != "x":
        return Err("tags0")
    if m["addr"]["city"] != "SZ":
        return Err("city")
    return Ok("mapped")
"#;
    let (out, _) = run(src).unwrap();
    match out {
        Out::Done(s) => assert_eq!(s, "Ok(mapped)", "{s}"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }
}

#[test]
fn json_parse_unicode_escapes() {
    // \uXXXX 转义（T-DM1-02 教训修复：此前 \u 处理后多吞一字符，越过闭引号报
    // "字符串未闭合"）；代理对合成；Dyad 源码层 \\u 反转义为 \ 后由 json 消费
    let src = r#"fn main() -> Result[String, String]:
    let m = json.parse("{{\"s\": \"\\u0041\", \"nl\": \"a\\nb\", \"emoji\": \"\\ud83d\\ude00\"}}")?
    if m["s"] != "A":
        return Err("basic")
    if m["nl"].len() != 3:
        return Err("newline")
    if m["emoji"].codepoints()[0] != 128512:
        return Err("surrogate")
    return Ok("unicode")
"#;
    let (out, _) = run(src).unwrap();
    match out {
        Out::Done(s) => assert_eq!(s, "Ok(unicode)", "{s}"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }
}

#[test]
fn json_stringify_roundtrip() {
    // parse → stringify 幂等稳定；键序按 Map 排序（BTreeMap）；Float 保小数
    let src = r#"fn main() -> Result[String, String]:
    let m = json.parse("{{\"name\": \"Ada\", \"nums\": [1, 2.5, null], \"flag\": false}}")?
    let t1 = json.stringify(m)
    let m2 = json.parse(t1)?
    let t2 = json.stringify(m2)
    if t1 != t2:
        return Err("unstable")
    if t1 != "{{\"flag\":false,\"name\":\"Ada\",\"nums\":[1,2.5,null]}}":
        return Err(t1)
    return Ok("stable")
"#;
    let (out, _) = run(src).unwrap();
    match out {
        Out::Done(s) => assert_eq!(s, "Ok(stable)", "{s}"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }
}

#[test]
fn json_error_paths() {
    // 非法 JSON → Err 值（含原因与偏移）；顶层非对象 → Err；stringify 非 JsonValue → Panic
    let src = r#"fn main() -> String:
    let r = match json.parse("{{bad"):
        case Ok(_) => "ok"
        case Err(e) => e
    return r
"#;
    let (out, _) = run(src).unwrap();
    match out {
        Out::Done(s) => assert!(s.starts_with("json.parse 失败"), "{s}"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }

    // C2 批（2026-12-09）：顶层放开为任意 JSON 值——数组文本解析成功；
    // 多余内容仍报错（"值后有多余内容"）
    let src = r#"fn main() -> String:
    let r = match json.parse("[1]"):
        case Ok(v) => "len={v.len()}"
        case Err(e) => e
    return r
"#;
    let (out, _) = run(src).unwrap();
    match out {
        Out::Done(s) => assert!(s.contains("1"), "{s}"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }

    let src = r#"fn main() -> String:
    let r = match json.parse("[1] x"):
        case Ok(_) => "ok"
        case Err(e) => e
    return r
"#;
    let (out, _) = run(src).unwrap();
    match out {
        Out::Done(s) => assert!(s.contains("多余内容"), "{s}"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }

    // 2026-12-19（DM3/DM4 缺口 P1）：struct/enum 支持 stringify（带标签对象/字段升序）
    let src = "struct P:\n    x: Int\n    y: String\n\nenum E:\n    A\n    B(v: Int)\n\nfn main() -> String:\n    let p = P(x: 1, y: \"a\")\n    let e1 = E.A\n    let e2 = E.B(v: 2)\n    return json.stringify([p, e1, e2])\n";
    let (out, _) = run(src).unwrap();
    match out {
        Out::Done(s) => assert_eq!(
            s,
            "[{\"x\":1,\"y\":\"a\"},{\"$enum\":\"E\",\"$variant\":\"A\"},{\"$enum\":\"E\",\"$variant\":\"B\",\"payload\":[2]}]",
            "{s}"
        ),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }
}

// ── or / orelse 拆分（决策 #4） ─────────────────────────────

// ── Map.get（缺键 → None；m[key] 索引缺键仍 Panic，docs/标准库_v1.md §1.3）──

#[test]
fn map_get_some_none() {
    let src = r#"fn main() -> Result[String, String]:
    let m = json.parse("{{\"k\": 1, \"name\": \"Ada\"}}")?
    match m.get("k"):
        case Some(n) => log.info("k={n}")
        case None => log.info("missing")
    match m.get("nope"):
        case Some(_) => log.info("bug")
        case None => log.info("none")
    return Ok("done")
"#;
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(logs, vec!["[info] k=1", "[info] none"]);
}

#[test]
fn map_get_named_arg() {
    // std.dyi 契约形参名 key：命名实参按名对位（rebind_builtin_named）
    let src = r#"fn main() -> Result[String, String]:
    let m = json.parse("{{\"k\": 7}}")?
    match m.get(key: "k"):
        case Some(n) => log.info("k={n}")
        case None => log.info("missing")
    return Ok("done")
"#;
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(logs, vec!["[info] k=7"]);
}

#[test]
fn map_index_missing_key_still_panics() {
    // m[key] 裸索引缺键维持致命（确定性优先，不改裸值语义）
    let r = run(
        "fn main() -> Result[String, String]:\n    let m = json.parse(\"{{}}\")?\n    let x = m[\"nope\"]\n    return Ok(\"unreachable\")\n",
    );
    let msg = r.err().unwrap();
    assert!(msg.contains("Map 无键 nope"), "{msg}");
}

// ── 多 impl From 收敛（待办 #20：from_pool 按载荷类型遍历匹配）──

#[test]
fn multiple_impl_from_converges_each() {
    // 两个 impl From[X] for App 共存：E1 → from-E1、E2 → from-E2（旧 bug：单槽
    // 后写覆盖，两者都走后声明的 from）
    let src = r#"enum E1:
    Fail(String)
enum E2:
    Net(Int)
enum App:
    Wrapped(String)

impl From[E1] for App:
    fn from(e: E1) -> App:
        return App.Wrapped("from-E1")

impl From[E2] for App:
    fn from(e: E2) -> App:
        return App.Wrapped("from-E2:{e}")

fn src1() -> Result[Int, E1]:
    return Err(E1.Fail("boom"))

fn src2() -> Result[Int, E2]:
    return Err(E2.Net(7))

fn top1() -> Result[String, App]:
    let a = src1()?
    return Ok("done")

fn top2() -> Result[String, App]:
    let b = src2()?
    return Ok("done")

fn main() -> String:
    let r1 = top1()
    let r2 = top2()
    return "{r1}|{r2}"
"#;
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert!(logs.is_empty(), "{logs:?}");
    match out {
        Out::Done(s) => {
            assert!(s.contains("from-E1"), "{s}");
            assert!(s.contains("from-E2:Net(7)"), "{s}");
        }
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }
}

// ── String 方法广度（待办 #22：contains/find/trim/split/replace）──

#[test]
fn string_breadth_end_to_end() {
    // find 为字符语义（中文字符串 "好" 下标 2，同 len 字符计数）；find 未命中 → None
    let src = r#"fn main():
    let s = "hello, world"
    let jp = "日本語テキスト find"
    let d = "2026-12-02"
    let c = s.contains("wor")
    let r = d.replace("-", "/")
    log.info("{c}")
    log.info("  pad  ".trim())
    let parts = "a,b,c".split(",")
    log.info("{parts[0]}{parts[1]}{parts[2]}")
    log.info("{parts.len()}")
    log.info("{r}")
    match jp.find("find"):
        case Some(n) => log.info("{n}")
        case None => log.info("none")
    match "no-sep".find(","):
        case Some(_) => log.info("bug")
        case None => log.info("none")
"#;
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(
        logs,
        vec![
            "[info] true",
            "[info] pad",
            "[info] abc",
            "[info] 3",
            "[info] 2026/12/02",
            "[info] 8",
            "[info] none",
        ]
    );
}

#[test]
fn string_breadth_empty_sep_panics() {
    // split 空分隔符 / replace 空 from → Panic（程序员 bug）
    let r = run("fn main():\n    let xs = \"a\".split(\"\")\n    return\n");
    assert!(r.err().unwrap().contains("split 分隔符不能为空"));
    let r = run("fn main():\n    let s = \"a\".replace(\"\", \"b\")\n    return\n");
    assert!(r.err().unwrap().contains("replace 查找串不能为空"));
}

#[test]
fn or_bool_shortcircuit() {
    let (out, _) = run("fn main() -> Bool:\n    return (1 > 2) or (3 > 2)\n").unwrap();
    assert!(matches!(out, Out::Done(s) if s == "true"));
}

#[test]
fn orelse_fallback() {
    let (out, _) =
        run("fn main() -> Int:\n    let a = Some(5) orelse 0\n    let b = None orelse 0\n    return a + b\n")
            .unwrap();
    assert!(matches!(out, Out::Done(s) if s == "5"));
}

// ── C9 批：复合类型相等（value_eq 单点扩展；== / != / assert_eq 四后端同语义）──

#[test]
fn composite_eq_operators() {
    // List 顺序敏感 / Tuple 逐元素 / Struct 同名同字段（字段序无关）/ 嵌套递归
    let src = r#"struct Point:
    x: Int
    tags: List[String]

fn main():
    log.info("{[1, 2] == [1, 2]}")
    log.info("{[1, 2] == [2, 1]}")
    log.info("{[1, 2] != [1, 2]}")
    let ta = (1, "a")
    let tb = (1, "b")
    log.info("{ta == ta}")
    log.info("{ta == tb}")
    let p1 = Point(x: 1, tags: ["t"])
    let p2 = Point(tags: ["t"], x: 1)
    let p3 = Point(x: 1, tags: [])
    log.info("{p1 == p2}")
    log.info("{p1 == p3}")
    let nested = [[1], [2]]
    let nested2 = [[1], [2]]
    log.info("{nested == nested2}")
"#;
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(
        logs,
        vec![
            "[info] true",
            "[info] false",
            "[info] false",
            "[info] true",
            "[info] false",
            "[info] true",
            "[info] false",
            "[info] true",
        ]
    );
}

#[test]
fn composite_eq_map_via_json() {
    // Map 相等：同键同值（键序无关）true；异值 false
    let src = r#"fn main() -> Result[String, String]:
    let a = json.parse("{{\"k\": 1, \"name\": \"Ada\"}}")?
    let b = json.parse("{{\"name\": \"Ada\", \"k\": 1}}")?
    let c = json.parse("{{\"k\": 2, \"name\": \"Ada\"}}")?
    log.info("{a == b}")
    log.info("{a == c}")
    return Ok("done")
"#;
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(logs, vec!["[info] true", "[info] false"]);
}

#[test]
fn assert_eq_composite_pass_and_panic() {
    // 同值通过（含 EnumVariant 载荷递归）；异值 Panic 文案含双值显示
    let (out, _) =
        run("fn main():\n    assert_eq([1, 2], [1, 2])\n    assert_eq(Some(1), Some(1))\n")
            .unwrap();
    assert!(matches!(out, Out::Done(_)));

    let r = run("fn main():\n    assert_eq([1, 2], [1, 3])\n");
    let msg = r.err().unwrap();
    assert!(
        msg.contains("断言失败") && msg.contains("[1, 2]") && msg.contains("[1, 3]"),
        "{msg}"
    );
}

// ── C10 批：fn 类型字段直调（T-DM1-05：wm.counter(x) 不再须先绑局部量）──

#[test]
fn fn_field_direct_call_closure() {
    // 闭包字段（含捕获）直调；返回值进业务路径
    let src = r#"struct Counter:
    counter: fn(String) -> Int

fn main():
    let base = 10
    let c = Counter(counter: fn(s: String) { base + s.len() })
    let n = c.counter("abc")
    let m = c.counter("")
    log.info("{n}")
    log.info("{m}")
"#;
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(logs, vec!["[info] 13", "[info] 10"]);
}

#[test]
fn fn_field_direct_call_fnref() {
    // 顶层函数引用赋给 fn 字段后直调（FnRef 路径）
    let src = r#"fn double_len(s: String) -> Int:
    return s.len() * 2

struct Counter:
    counter: fn(String) -> Int

fn main():
    let c = Counter(counter: double_len)
    let n = c.counter("abcd")
    log.info("{n}")
"#;
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(logs, vec!["[info] 8"]);
}

#[test]
fn fn_field_panic_texts() {
    // 非 fn 字段保持原「无方法」文案（parity 锁）；Closure 命名实参拒绝同 vm
    let msg = run("struct P:\n    x: Int\n\nfn main():\n    let p = P(x: 1)\n    p.x()\n")
        .err()
        .unwrap();
    assert!(msg.contains("无方法 x"), "{msg}");

    let msg2 = run(
        "struct Counter:\n    counter: fn(String) -> Int\n\nfn main():\n    let c = Counter(counter: fn(s: String) { s.len() })\n    c.counter(s: \"a\")\n",
    )
    .err()
    .unwrap();
    assert!(msg2.contains("闭包调用不支持命名实参"), "{msg2}");
}

#[test]
fn unit_literal_value() {
    // C14：`()` 求值 = Value::Unit（与 ? 传播产出的 Ok(Unit) 等值），
    // Result[Unit, E] 写路径可用
    let src = r#"fn g() -> Result[Unit, String]:
    return Ok(())

fn main():
    let r = g()
    let n = match r:
        case Ok(v):
            1
        case Err(e):
            0
    let u = ()
    log.info("{u}")
    log.info("{n}")
"#;
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(logs, vec!["[info] ()", "[info] 1"]);
}

// ── RFC-0007：enum 命名字段载荷 ─────────────────────────────

#[test]
fn enum_named_fields_display_and_match() {
    // 命名构造（乱序）→ payload 按声明序存放；Display 带字段名；命名模式按名绑定
    let src = "\
enum Capacity:
    Exceeded(limit: Int, got: Int)
    Fine

fn describe(e: Capacity) -> String:
    return match e:
        case Exceeded(limit: l, got: g) => \"limit={l} got={g}\"
        case Fine => \"fine\"

fn main():
    let e = Capacity.Exceeded(got: 12, limit: 10)
    log.info(\"{e}\")
    log.info(describe(e))
";
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(
        logs,
        vec![
            "[info] Exceeded(limit: 10, got: 12)",
            "[info] limit=10 got=12"
        ]
    );
}

#[test]
fn enum_positional_payload_unchanged() {
    // 位置载荷完全保留：构造/解构/Display 行为与 RFC-0007 之前一致
    let src = "\
enum E:
    P(Int, String)
    Empty

fn main():
    let e = E.P(1, \"x\")
    log.info(\"{e}\")
    match e:
        case P(n, s) => log.info(\"{n}-{s}\")
        case Empty => log.info(\"empty\")
";
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(logs, vec!["[info] P(1, x)", "[info] 1-x"]);
}

#[test]
fn generic_struct_and_unit_struct() {
    // RFC-0008：泛型 struct 构造（显式/推断）+ impl Box[T] 方法 + 空 struct。
    // Display 不显示类型实参（Box(value: 1)），空 struct 序列化为 `Marker()`。
    let src = "\
struct Box[T]:
    value: T

struct Marker

impl Box[T]:
    fn get(self) -> T:
        return self.value

fn main():
    let a = Box[Int](value: 1)
    let b = Box(value: \"hi\")
    let m = Marker()
    log.info(\"{a} {b} {a.get()} {b.get()} {m}\")
";
    let (out, logs) = run(src).unwrap();
    assert!(matches!(out, Out::Done(_)), "{}", dbg_out(&out));
    assert_eq!(
        logs,
        vec!["[info] Box(value: 1) Box(value: hi) 1 hi Marker()"]
    );
}
