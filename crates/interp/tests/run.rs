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

    let src = format!(
        "fn main() -> Result[String, String]:\n    return fs.remove_all(\"{dir}/missing/tree\")?\n"
    );
    let (out, _) = run(&src).unwrap();
    let msg = match out {
        Out::Uncaught(s) => s,
        o => panic!("预期 Uncaught，实际 {}", dbg_out(&o)),
    };
    assert!(msg.starts_with("fs.remove_all 失败"), "{msg}");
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

    let src = r#"fn main() -> String:
    let r = match json.parse("[1]"):
        case Ok(_) => "ok"
        case Err(e) => e
    return r
"#;
    let (out, _) = run(src).unwrap();
    match out {
        Out::Done(s) => assert!(s.contains("仅支持顶层对象"), "{s}"),
        o => panic!("预期 Done，实际 {}", dbg_out(&o)),
    }

    let r = run(
        "struct P:\n    x: Int\n\nfn main():\n    let t = json.stringify(P(x: 1))\n    return\n",
    );
    let msg = r.err().unwrap();
    assert!(msg.contains("json.stringify 不支持 struct P"), "{msg}");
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
