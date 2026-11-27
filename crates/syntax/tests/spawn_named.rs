//! 决策 #15：spawn 括号命名形式的解析（spawn(f, name: "…") / spawn(f)）

#[test]
fn paren_named_spawn_parses() {
    let prog = dyad_syntax::parse(
        "fn w(n: Int):\n    log.info(\"{n}\")\n\nfn main():\n    let t = spawn(w(1), name: \"producer\")\n    match t.join():\n        case _ => ()\n",
    )
    .expect("应解析成功");
    let main_fn = prog
        .items
        .iter()
        .find(|i| matches!(i, dyad_syntax::ast::Item::Fn(f) if f.name == "main"))
        .expect("main");
    let dyad_syntax::ast::Item::Fn(f) = main_fn else {
        unreachable!()
    };
    let stmt = &f.body.stmts[0];
    let dyad_syntax::ast::Stmt::Let { value, .. } = stmt else {
        panic!("应为 let")
    };
    let dyad_syntax::ast::Expr::Spawn { inner, name, .. } = value else {
        panic!("应为 spawn");
    };
    assert!(name.is_some(), "应有 name 实参");
    assert!(matches!(&**inner, dyad_syntax::ast::Expr::Call { .. }));
}

#[test]
fn paren_unnamed_spawn_parses() {
    let prog = dyad_syntax::parse("fn main():\n    let t = spawn(fn() { 1 })\n")
        .expect("spawn(f) 应解析成功");
    let dyad_syntax::ast::Item::Fn(f) = &prog.items[0] else {
        panic!()
    };
    let dyad_syntax::ast::Stmt::Let { value, .. } = &f.body.stmts[0] else {
        panic!("应为 let")
    };
    let dyad_syntax::ast::Expr::Spawn { name, .. } = value else {
        panic!("应为 spawn")
    };
    assert!(name.is_none());
}

#[test]
fn legacy_bare_spawn_still_parses() {
    let prog = dyad_syntax::parse(
        "fn w():\n    log.info(\"x\")\n\nfn main():\n    let t = spawn w()\n    match t.join():\n        case _ => ()\n",
    )
    .expect("裸 spawn 应解析成功");
    let dyad_syntax::ast::Item::Fn(f) = &prog.items[1] else {
        panic!()
    };
    let dyad_syntax::ast::Stmt::Let { value, .. } = &f.body.stmts[0] else {
        panic!("应为 let")
    };
    let dyad_syntax::ast::Expr::Spawn { name, .. } = value else {
        panic!("应为 spawn")
    };
    assert!(name.is_none());
}

#[test]
fn malformed_spawn_forms_rejected() {
    // 首实参缺失 / 首实参带名 / 非 name 具名实参 / name 重复
    for src in [
        "fn main():\n    let t = spawn()\n",
        "fn main():\n    let t = spawn(name: \"x\")\n",
        "fn main():\n    let t = spawn(fn() { 1 }, other: 2)\n",
        "fn main():\n    let t = spawn(fn() { 1 }, name: \"a\", name: \"b\")\n",
    ] {
        assert!(dyad_syntax::parse(src).is_err(), "应报解析错误：{src}");
    }
}
