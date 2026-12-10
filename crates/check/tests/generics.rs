//! 决策 #9 定案（无界泛型）：用户 fn / impl 方法的泛型参数真正多态——
//! type_params → 类型变量，调用点实例化统一；不做界约束（界语法推迟 RFC）。

use dyad_check::check_detailed;
use std::collections::HashMap;

fn check_src(src: &str) -> (Vec<String>, HashMap<String, String>) {
    let prog = dyad_syntax::parse(src).expect("解析失败");
    let (diags, bindings, _) = check_detailed(&prog);
    (diags.iter().map(|d| d.code.to_string()).collect(), bindings)
}

// ── 类型驱动实例化 ──

#[test]
fn generic_identity_instantiates() {
    // 调用点 T 与 Int 统一，返回值随之为 Int
    let (diags, b) = check_src(
        "fn pick[T](x: T) -> T:\n    return x\n\nfn main():\n    let n = pick(42)\n    let s = pick(\"hi\")\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.n"], "Int");
    assert_eq!(b["main.s"], "String");
}

#[test]
fn generic_two_params_pair() {
    // 双参数泛型：A/B 分别实例化（元组结果经解构验证）
    let (diags, b) = check_src(
        "fn pair[A, B](a: A, b: B) -> (A, B):\n    return (a, b)\n\nfn main():\n    let (p, q) = pair(1, \"x\")\n    let n: Int = p\n    let s: String = q\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn generic_container_types() {
    // 泛型参数出现在容器类型（Option[T] 返回）中：T=Int 随实例化单化
    let (diags, b) = check_src(
        "fn wrap[T](x: T) -> Option[T]:\n    return Some(x)\n\nfn main():\n    let x = wrap(11)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.x"], "Option[Int]");
}

#[test]
fn generic_arg_type_mismatch() {
    // T 参数类型不匹配 → D0101
    let (diags, _) = check_src(
        "fn expect[T](x: T) -> Unit:\n    log.info(\"{x}\")\n\nfn main():\n    expect(\"s\", \"t\")\n",
    );
    // arity 错误同样 D0101（实参多一个）
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn generic_body_internal_unify() {
    // 函数体内 T 的操作约束随实例化检查：T 与 Int 混用 → 统一为 Int
    let (diags, b) = check_src(
        "fn twice[T](x: T) -> T:\n    return x\n\nfn main():\n    let n = twice(3)\n    let m = n + 1\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.m"], "Int");
}

#[test]
fn generic_mismatch_across_params() {
    // A=String 与 B=Int 各自绑定；A 解构后注解 Int → D0101
    let (diags, _) = check_src(
        "fn pair[A, B](a: A, b: B) -> (A, B):\n    return (a, b)\n\nfn main():\n    let (p, q) = pair(\"s\", 2)\n    let bad: Int = p\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

// ── impl 方法泛型 ──

#[test]
fn impl_generic_method() {
    // impl 方法泛型（非泛型 struct + 方法级 type_params）：
    // 接收者 T=Int 由 self 单化，U 由返回值驱动
    let (diags, b) = check_src(
        "struct Holder:\n    v: Int\n\nimpl Holder:\n    fn map_to[U](self, f: fn(Int) -> U) -> U:\n        return f(self.v)\n\nfn main():\n    let h = Holder(v: 7)\n    let s = h.map_to(fn(x) { \"{x}?\" })\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.s"], "String");
}

// ── RFC-0008：泛型 struct / 空 struct ──

#[test]
fn generic_struct_explicit_and_inferred() {
    // 显式类型实参 Box[Int](...) 与从字段实参推断 Box(value: "hi")
    let (diags, b) = check_src(
        "struct Box[T]:\n    value: T\n\nfn main():\n    let a = Box[Int](value: 1)\n    let s = Box(value: \"hi\")\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.a"], "Box[Int]");
    assert_eq!(b["main.s"], "Box[String]");
}

#[test]
fn generic_struct_annotation() {
    // 注解 Box[Float] 钉住类型实参
    let (diags, b) = check_src(
        "struct Box[T]:\n    value: T\n\nfn main():\n    let c: Box[Float] = Box(value: 1.5)\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.c"], "Box[Float]");
}

#[test]
fn generic_struct_field_unify_conflict() {
    // 多字段共享 T：Int 与 String 冲突 → D0101（而非任选其一）
    let (diags, _) = check_src(
        "struct Pair[T]:\n    a: T\n    b: T\n\nfn main():\n    let p = Pair(a: 1, b: \"x\")\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn generic_struct_explicit_arg_conflict() {
    // 显式类型实参与字段实参不一致 → D0101
    let (diags, _) = check_src(
        "struct Box[T]:\n    value: T\n\nfn main():\n    let a = Box[Int](value: \"s\")\n",
    );
    assert_eq!(diags, vec!["D0101"]);
}

#[test]
fn unit_struct_construct_and_impl() {
    // 空 struct：无冒号声明、Marker() 构造、可挂 impl
    let (diags, b) = check_src(
        "struct Marker\n\nimpl Marker:\n    fn ok(self) -> Bool:\n        return true\n\nfn main():\n    let m = Marker()\n    let x = m.ok()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.m"], "Marker");
}

#[test]
fn generic_unit_struct_explicit_arg() {
    // 空泛型 struct 无法从字段推断 → 显式实参或注解
    let (diags, b) = check_src(
        "struct Tag[T]\n\nfn main():\n    let t = Tag[Int]()\n    let u: Tag[String] = Tag()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.t"], "Tag[Int]");
    assert_eq!(b["main.u"], "Tag[String]");
}

#[test]
fn impl_generic_struct_method_uses_t() {
    // impl Box[T] 方法体内可用 T（按实例化检查）；同一方法在两个实例上分别求值
    let (diags, b) = check_src(
        "struct Box[T]:\n    value: T\n\nimpl Box[T]:\n    fn get(self) -> T:\n        return self.value\n\nfn main():\n    let a = Box[Int](value: 1)\n    let s = Box(value: \"hi\")\n    let n = a.get()\n    let m = s.get()\n",
    );
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(b["main.n"], "Int");
    assert_eq!(b["main.m"], "String");
}

// ── 泛型名与内建名互不干扰 ──

#[test]
fn builtin_names_still_resolve_outside_gen_scope() {
    // 非泛型 fn 的类型名解析不受泛型作用域影响
    let (diags, _) =
        check_src("fn f(x: Int) -> Int:\n    return x\n\nfn main():\n    let n = f(1)\n");
    assert!(diags.is_empty(), "{diags:?}");
}
