//! select 语句解析（示例 4 / 决策 #12，规格 §10.8）
//!
//! 覆盖：表达式臂 / 块臂 / default 兜底臂（`case _ =>` 与 `case _ :` 两种）、
//! 绑定臂 op 形态（Call{Path[接收者, 方法名]}）、default 臂 op 为 None。

use dyad_syntax::ast::{Item, MatchBody, Stmt};

fn select_arms(src: &str) -> Vec<(Option<String>, bool, Option<String>, bool)> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let mut out = Vec::new();
    for item in &prog.items {
        if let Item::Fn(f) = item {
            for s in &f.body.stmts {
                if let Stmt::Select { arms, .. } = s {
                    for a in arms {
                        let body_is_block = matches!(a.body, MatchBody::Block(_));
                        out.push((
                            a.bind.clone(),
                            a.default_,
                            a.op.as_ref().map(|e| format!("{e:?}")),
                            body_is_block,
                        ));
                    }
                }
            }
        }
    }
    out
}

#[test]
fn select_expression_and_default_arms() {
    let arms = select_arms(
        "fn main():\n    let ch = Channel(4)\n    select:\n        case r = ch.recv() => log.info(\"{r}\")\n        case _ => log.info(\"none\")\n",
    );
    assert_eq!(arms.len(), 2);
    assert_eq!(arms[0].0.as_deref(), Some("r"));
    assert!(!arms[0].1);
    assert!(arms[0]
        .2
        .as_deref()
        .unwrap()
        .contains("segs: [\"ch\", \"recv\"]"));
    assert!(!arms[0].3);
    // default 臂：bind/op 均为 None，单行表达式体
    assert_eq!(arms[1].0, None);
    assert!(arms[1].1);
    assert_eq!(arms[1].2, None);
    assert!(!arms[1].3);
}

#[test]
fn select_block_arms_with_block_default() {
    let arms = select_arms(
        "fn main():\n    let ch = Channel(4)\n    ch.send(1)\n    select:\n        case r = ch.recv():\n            log.info(\"{r}\")\n        case _:\n            log.info(\"none\")\n",
    );
    assert_eq!(arms.len(), 2);
    assert_eq!(arms[0].0.as_deref(), Some("r"));
    assert!(arms[0].3, "绑定臂块体");
    assert_eq!(arms[1].0, None);
    assert!(arms[1].1, "`case _ :` 块体 default 兜底臂");
    assert_eq!(arms[1].2, None);
    assert!(arms[1].3);
}

#[test]
fn select_unbound_and_join_arms() {
    let arms = select_arms(
        "fn job() -> Int:\n    return 1\n\nfn main():\n    let ch = Channel(4)\n    let t = spawn job()\n    select:\n        case ch.recv() => log.info(\"ready\")\n        case r = t.join() => log.info(\"{r}\")\n",
    );
    assert_eq!(arms.len(), 2);
    assert_eq!(arms[0].0, None);
    assert!(arms[0].2.as_deref().unwrap().contains("\"recv\""));
    assert_eq!(arms[1].0.as_deref(), Some("r"));
    assert!(arms[1].2.as_deref().unwrap().contains("\"join\""));
}
