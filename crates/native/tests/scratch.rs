//! 临时隔离测试（第 2 步调错用，验证后删除）

use std::rc::Rc;

use dyad_interp::{RunOutcome, Value};
use dyad_syntax::dyi::DyiRegistry;
use dyad_native::NativeBackend;

fn native_run(src: &str) -> Result<Value, String> {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let dyi = Rc::new(
        DyiRegistry::load_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .expect("加载 .dyi 失败"),
    );
    let mut nb = NativeBackend::new(Rc::new(compiled), dyi).expect("native 装配失败");
    match nb.run() {
        Ok(RunOutcome::Done(v)) => Ok(v),
        other => Err(format!("{other:?}")),
    }
}

#[test]
fn scratch_make_list_len() {
    let r = native_run("fn main() -> Int:\n    let xs = [1, 2, 3]\n    return xs.len()\n");
    eprintln!("A make_list+len: {r:?}");
    assert!(matches!(r, Ok(Value::Int(3))));
}

#[test]
fn scratch_closure_indirect_call() {
    let r = native_run(
        "fn main() -> Int:\n    let mut total = 0\n    for i in 0..10:\n        let f = fn(v) { v + i }\n        total = total + f(1)\n    return total\n",
    );
    eprintln!("B closure+indirect: {r:?}");
    assert!(matches!(r, Ok(Value::Int(55))));
}

#[test]
fn scratch_map() {
    let r = native_run(
        "fn main() -> Int:\n    let xs = [1, 2, 3]\n    let ys = xs.map(fn(v) { v * 2 })\n    return ys.len()\n",
    );
    eprintln!("C map: {r:?}");
    assert!(matches!(r, Ok(Value::Int(3))));
}

#[test]
fn scratch_range_builtin() {
    let r = native_run(
        "fn main() -> Int:\n    let r = range(1..4)\n    let mut n = 0\n    for _ in r:\n        n += 1\n    return n\n",
    );
    eprintln!("D range builtin: {r:?}");
    assert!(matches!(r, Ok(Value::Int(3))));
}

#[test]
fn scratch_zip_tuple_for() {
    let r = native_run(
        "fn main() -> Int:\n    let mut acc = 0\n    for (a, b) in zip([1, 2], [3, 4]):\n        acc += a + b\n    return acc\n",
    );
    eprintln!("E zip tuple for: {r:?}");
    assert!(matches!(r, Ok(Value::Int(10))));
}

#[test]
fn scratch_dump_bytecode() {
    let src = "fn main():\n    for x in [1, 2, \"a\", true]:\n        match x:\n            case 1 => log.info(\"one\")\n            case 2 => log.info(\"two\")\n            case \"a\" => log.info(\"str\")\n            case v => log.info(\"other {v}\")\n";
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let compiled = dyad_compiler::compile(&prog).expect("编译失败");
    let rc = std::rc::Rc::new(compiled);
    for (i, c) in rc.code_objects.iter().enumerate() {
        eprintln!("== code {i} {} n_locals={}", c.name, c.n_locals);
        for (j, ins) in c.code.iter().enumerate() {
            eprintln!("  {j:3} {ins:?}");
        }
    }
    let sizes = dyad_native::lower::buf_sizes(&rc);
    eprintln!("buf_sizes: {sizes:?}");
    let mut out = String::new();
    for (i, c) in rc.code_objects.iter().enumerate() {
        out.push_str(&format!("== code {i} {} n_locals={}\n", c.name, c.n_locals));
        for (j, ins) in c.code.iter().enumerate() {
            out.push_str(&format!("  {j:3} {ins:?}\n"));
        }
    }
    std::fs::write("dump_bc.txt", &out).unwrap();
}

#[test]
fn scratch_str_item_no_match() {
    let r = native_run(
        "fn main():\n    for x in [1, \"a\", true]:\n        log.info(\"{x}\")\n",
    );
    eprintln!("F str item no match: {r:?}");
}

#[test]
fn scratch_match_str_only() {
    let r = native_run(
        "fn main():\n    for x in [1, \"a\"]:\n        match x:\n            case \"a\" => log.info(\"str\")\n            case v => log.info(\"other {v}\")\n",
    );
    eprintln!("G match str only: {r:?}");
}

#[test]
fn scratch_match_bool_only() {
    let r = native_run(
        "fn main():\n    for x in [1, true]:\n        match x:\n            case v => log.info(\"other {v}\")\n",
    );
    eprintln!("H match bool only: {r:?}");
}

#[test]
fn scratch_variant_no_call() {
    let r = native_run(
        "enum E:\n    A(Int, Int)\n    B(String)\n    Empty\n\nfn main():\n    let e = E.A(1, 0)\n    let s = match e:\n        case A(x, 0) => \"A zero {x}\"\n        case A(_, y) => \"A other {y}\"\n        case B(s) => \"B {s}\"\n        case Empty => \"none\"\n    log.info(s)\n",
    );
    eprintln!("I variant no call: {r:?}");
}

#[test]
fn scratch_variant_with_call() {
    let r = native_run(
        "enum E:\n    A(Int, Int)\n    B(String)\n    Empty\n\nfn pick(e: E) -> String:\n    return match e:\n        case A(x, 0) => \"A zero {x}\"\n        case A(_, y) => \"A other {y}\"\n        case B(s) => \"B {s}\"\n        case Empty => \"none\"\n\nfn main():\n    log.info(pick(E.A(1, 0)))\n",
    );
    eprintln!("J variant with call: {r:?}");
}
