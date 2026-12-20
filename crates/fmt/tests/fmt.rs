//! fmt 测试：幂等性（fmt 两遍零 diff）+ 五示例验收 + 括号还原与渲染规则

use dyad_fmt::format_source;

/// 仓库 examples 目录绝对路径
fn example(name: &str) -> String {
    format!("{}/../../examples/{}", env!("CARGO_MANIFEST_DIR"), name)
}

/// 幂等性核心断言：fmt(out) == out（第二遍零 diff）
fn assert_idempotent(src: &str) -> String {
    let out1 = format_source(src).unwrap_or_else(|e| panic!("解析失败: {e}"));
    let out2 = format_source(&out1).unwrap_or_else(|e| panic!("二次解析失败: {e}\n---\n{out1}"));
    assert_eq!(out1, out2, "fmt 两遍出现 diff（非幂等）");
    out1
}

// ── 五示例验收：幂等 + 重解析稳定 ───────────────────────────

#[test]
fn bitwise_precedence_roundtrip() {
    // RFC-0013：| < ^ < & < 移位 < +- < */% < 一元 < 后缀
    let src = "fn main():\n    let x = 1 | 2 ^ 3 & 7 << 1 + 1 * 2\n";
    let out = assert_idempotent(src);
    assert_eq!(out, src);
    let grouped = "fn main():\n    let x = (1 | 2) & 3\n";
    let out2 = assert_idempotent(grouped);
    assert_eq!(out2, grouped);
}

#[test]
fn map_non_string_key_roundtrip() {
    let src = "fn f():\n    let a = {1: \"x\", 2 + 1: \"y\"}\n    let b: Map[Bool, Int] = {true: 1, false: 0}\n    let c: Map[Int, Int] = {}\n";
    let out = assert_idempotent(src);
    assert!(out.contains("{1: \"x\", 2 + 1: \"y\"}"), "{out}");
    assert!(
        out.contains("Map[Bool, Int] = {true: 1, false: 0}"),
        "{out}"
    );
    assert!(out.contains("Map[Int, Int] = {}"), "{out}");
}

#[test]
fn five_examples_idempotent() {
    for name in [
        "main.dyad",
        "infer.dyad",
        "batch.dyad",
        "demo_api.dyad",
        "demo_batch.dyad",
    ] {
        let src = std::fs::read_to_string(example(name))
            .unwrap_or_else(|e| panic!("读取 {name} 失败: {e}"));
        let out = assert_idempotent(&src);
        assert!(!out.is_empty(), "{name} 渲染为空");
    }
}

#[test]
fn five_examples_ast_shape_stable() {
    // fmt 输出重解析后的 item 数与原文件一致（结构等价的粗粒度快照）
    for name in [
        "main.dyad",
        "infer.dyad",
        "batch.dyad",
        "demo_api.dyad",
        "demo_batch.dyad",
    ] {
        let src = std::fs::read_to_string(example(name)).unwrap();
        let out = format_source(&src).unwrap();
        let a = dyad_syntax::parse(&src).unwrap();
        let b = dyad_syntax::parse(&out).unwrap();
        assert_eq!(a.items.len(), b.items.len(), "{name} 顶层 item 数变化");
    }
}

// ── 括号还原：显式括号被解析吃掉，渲染必须补回 ─────────────

#[test]
fn parens_binary_precedence() {
    // (a + b) * c：乘法优先级高，左子树加号需补括号
    let out = assert_idempotent("fn f():\n    return (a + b) * c\n");
    assert!(out.contains("(a + b) * c"), "缺少括号还原: {out}");
}

#[test]
fn parens_right_assoc_same_prec() {
    // a - (b - c)：右子树同优先级必须补括号，否则语义改变
    let out = assert_idempotent("fn f():\n    let x = a - (b - c)\n");
    assert!(out.contains("a - (b - c)"), "缺少括号还原: {out}");
}

#[test]
fn no_redundant_parens() {
    // a + b + c 与 a + b * c 本来就无需括号
    let out = assert_idempotent("fn f():\n    return a + b + c * d\n");
    assert!(out.contains("return a + b + c * d"), "{out}");
    assert!(!out.contains(") *"), "多余括号: {out}");
}

#[test]
fn parens_unary_neg_binary() {
    let out = assert_idempotent("fn f():\n    return -(a + b)\n");
    assert!(out.contains("-(a + b)"), "一元负号二元需括号: {out}");
}

#[test]
fn parens_grouped_recv_field() {
    // (-a).b：接收者加括号，否则解析为 -(a.b)
    let out = assert_idempotent("fn f():\n    return (-a).b\n");
    assert!(out.contains("(-a).b"), "接收者括号丢失: {out}");
}

#[test]
fn not_bang_normalize_and_rem() {
    // C5 批：! 规范化为 not；% 同 */ 优先级；嵌套需括号还原
    let out = assert_idempotent("fn f():\n    let a = !b\n    let c = d % e\n    let g = not (h and i)\n    let j = -(not k)\n");
    assert!(out.contains("let a = not b"), "{out}");
    assert!(out.contains("let c = d % e"), "{out}");
    assert!(out.contains("let g = not (h and i)"), "{out}");
    assert!(out.contains("let j = -(not k)"), "{out}");
}

#[test]
fn control_chars_reescaped_on_writeback() {
    // C7 批：AST 内真实换行/制表/回车写回必须重新转义（字面量禁跨行 D0002，
    // 原样写回会撕裂源码），且 fmt 幂等
    let out = assert_idempotent("fn f():\n    let s = \"a\\nb\\tc\"\n    return s\n");
    assert!(
        out.contains("let s = \"a\\nb\\tc\""),
        "控制字符未转义: {out}"
    );
    // 每一物理行都完整（转义后的 \n 不撕裂 let 行）
    assert!(
        out.lines().any(|l| l.contains("let s = \"a\\nb\\tc\"")),
        "写回撕裂了源码: {out}"
    );
}

#[test]
fn tuple_index_field_roundtrip() {
    // C8 批：t.0 / xs[1].1 fmt 幂等
    let out = assert_idempotent("fn f():\n    let a = t.0\n    let b = xs[1].1\n");
    assert!(out.contains("let a = t.0"), "{out}");
    assert!(out.contains("let b = xs[1].1"), "{out}");
}

// ── 渲染规则：关键语法形态 ─────────────────────────────────

#[test]
fn spacing_canonicalization() {
    let out = assert_idempotent("fn   f( x : Int , y:String ) -> Int :\n    return  x+y  *  2\n");
    assert!(out.contains("fn f(x: Int, y: String) -> Int:"), "{out}");
    assert!(out.contains("return x + y * 2"), "{out}");
}

#[test]
fn closure_and_spawn() {
    let out = assert_idempotent(
        "fn main():\n    let t = spawn fn() { run(cfg, p) }\n    let g = fn(p) { p + 1 }\n",
    );
    assert!(out.contains("spawn fn() { run(cfg, p) }"), "{out}");
    assert!(out.contains("fn(p) { p + 1 }"), "{out}");
}

#[test]
fn spawn_named_canonical_form() {
    // 决策 #15：命名任务规范形 spawn(f, name: "…")；幂等
    let out =
        assert_idempotent("fn main():\n    let t = spawn( worker(1) , name: \"producer\" )\n");
    assert!(
        out.contains("spawn(worker(1), name: \"producer\")"),
        "{out}"
    );
}

#[test]
fn match_expr_arms_and_blocks() {
    let src = "\
fn f(x: Int) -> Int:
    return match x:
        case 1 => 10
        case _:
            let y = x * 2
            return y
";
    let out = assert_idempotent(src);
    assert!(out.contains("case 1 => 10"), "{out}");
    assert!(out.contains("case _:"), "{out}");
    assert!(out.contains("            return y"), "{out}");
}

#[test]
fn match_in_let_indentation() {
    // match 嵌在 let 值位置：臂必须比 let 深一层，否则重解析失败
    let src = "\
fn f(x: Int) -> Int:
    let r = match x:
        case Ok(n) => n
        case Err(e) => 0
    return r
";
    let out = assert_idempotent(src);
    assert!(
        out.contains("    let r = match x:\n        case Ok(n) => n"),
        "{out}"
    );
}

#[test]
fn guard_if_else_chain_for() {
    let src = "\
fn f(x: Int?):
    guard let v = x else:
        return 0
    if v > 10:
        return 1
    else if v > 5:
        return 2
    else:
        return 3
";
    let out = assert_idempotent(src);
    assert!(out.contains("guard let v = x else:"), "{out}");
    assert!(out.contains("else if v > 5:"), "{out}");
    assert!(out.contains("    else:"), "{out}");
}

#[test]
fn string_interpolation_preserved() {
    let out = assert_idempotent("fn f():\n    log.info(\"user {u.id} ok: {a + b}\")\n");
    assert!(out.contains("\"user {u.id} ok: {a + b}\""), "{out}");
}

#[test]
fn string_escapes_preserved() {
    let out = assert_idempotent("fn f():\n    log.info(\"a\\\"b\\\\c\")\n");
    assert!(out.contains("\"a\\\"b\\\\c\""), "转义序列被改写: {out}");
}

#[test]
fn struct_enum_must_and_docs() {
    let src = "\
## 请求体。
struct Req:
    ## 名称。
    name: String must len(1..=50) must fs.exists

enum E[T, E2]:
    A(Int)
    B()
    C
";
    let out = assert_idempotent(src);
    assert!(out.contains("## 请求体。"), "文档注释丢失: {out}");
    assert!(out.contains("## 名称。"), "字段文档丢失: {out}");
    assert!(
        out.contains("name: String must len(1..=50) must fs.exists"),
        "{out}"
    );
    assert!(out.contains("enum E[T, E2]:"), "{out}");
    assert!(out.contains("    A(Int)"), "{out}");
    // AST 中空 payload Vec 无法区分 `B()` 与 `B`，规范形式渲染为裸变体（语义等价）
    assert!(out.contains("    B"), "{out}");
    assert!(out.contains("    C"), "{out}");
}

#[test]
fn use_selective_and_alias() {
    let src = "\
use std.http.{Server, Status}
use py.torch as torch
";
    let out = assert_idempotent(src);
    assert!(out.contains("use std.http.{Server, Status}"), "{out}");
    assert!(out.contains("use py.torch as torch"), "{out}");
}

#[test]
fn range_closed() {
    let out = assert_idempotent(
        "fn f():\n    for i in 0..10:\n        pass_ok(i)\n    let n = 5\n    return n\n",
    );
    assert!(out.contains("for i in 0..10:"), "{out}");
}

#[test]
fn question_and_chains() {
    let out = assert_idempotent(
        "fn f():\n    let x = g(1)?\n    let y = x.as[T]()?\n    return y.len()\n",
    );
    assert!(out.contains("let x = g(1)?"), "{out}");
    assert!(out.contains("let y = x.as[T]()?"), "{out}");
}

#[test]
fn blank_lines_between_items_canonical() {
    let src = "fn a():\n    return 1\n\n\n\nfn b():\n    return 2\n";
    let out = assert_idempotent(src);
    assert_eq!(out, "fn a():\n    return 1\n\nfn b():\n    return 2\n");
}

#[test]
fn named_args_and_defaults() {
    let out = assert_idempotent("fn f(a: Int = 1):\n    g(x: a, y: 2)\n");
    assert!(out.contains("fn f(a: Int = 1):"), "{out}");
    assert!(out.contains("g(x: a, y: 2)"), "{out}");
}

#[test]
fn assign_ops_and_defer() {
    let out = assert_idempotent(
        "fn f():\n    let mut n = 0\n    n += 1\n    n *= 2\n    defer log.info(\"{n}\")\n",
    );
    assert!(out.contains("n += 1"), "{out}");
    assert!(out.contains("n *= 2"), "{out}");
    assert!(out.contains("defer log.info(\"{n}\")"), "{out}");
}

#[test]
fn tuple_pattern_for_and_zip() {
    let out = assert_idempotent("fn f():\n    for (a, b) in zip(xs, ys):\n        ok(a, b)\n");
    assert!(out.contains("for (a, b) in zip(xs, ys):"), "{out}");
}

#[test]
fn impl_from_and_inherent() {
    let src = "\
impl From[PyError] for PipelineError:
    fn from(e: PyError) -> PipelineError:
        return PipelineError.Py(e)

impl ApiError[Foo]:
    fn message(self) -> String:
        return \"x\"
";
    let out = assert_idempotent(src);
    assert!(
        out.contains("impl From[PyError] for PipelineError:"),
        "{out}"
    );
    assert!(out.contains("impl ApiError[Foo]:"), "{out}");
    assert!(out.contains("    fn message(self) -> String:"), "{out}");
}

#[test]
fn fn_param_and_ret_musts() {
    // RFC-0001 方案 A：参数级/返回级 must 的渲染与幂等
    let out = assert_idempotent(
        "fn norm(n: Int must range(1..)) -> Int must range(0..=100):\n    return n * 2\n",
    );
    assert!(
        out.contains("fn norm(n: Int must range(1..)) -> Int must range(0..=100):"),
        "{out}"
    );
    // 多约束参数与下一参数的逗号分隔
    let out = assert_idempotent(
        "fn tag(s: String must len(1..=10), n: Int must range(0..)) -> String:\n    return \"{s}-{n}\"\n",
    );
    assert!(
        out.contains("fn tag(s: String must len(1..=10), n: Int must range(0..)) -> String:"),
        "{out}"
    );
}

// ── 注释保留（lexer 旁路表） ────────────────────────────────

#[test]
fn comments_full_line_before_stmt() {
    let src = "\
fn f():
    # 准备阶段
    let x = 1
    # 返回前说明
    return x
";
    let out = assert_idempotent(src);
    assert!(out.contains("    # 准备阶段\n    let x = 1"), "{out}");
    assert!(out.contains("    # 返回前说明\n    return x"), "{out}");
}

#[test]
fn comments_trailing_on_stmt() {
    let src = "fn f():\n    let x = 1 # 行尾说明\n    return x\n";
    let out = assert_idempotent(src);
    assert!(out.contains("let x = 1 # 行尾说明"), "{out}");
}

#[test]
fn comments_nested_block_indent() {
    let src = "\
fn f(a: Int) -> Int:
    if a > 0:
        # 正数分支
        return a
    # 兜底
    return 0
";
    let out = assert_idempotent(src);
    assert!(
        out.contains("        # 正数分支\n        return a"),
        "{out}"
    );
    assert!(out.contains("    # 兜底\n    return 0"), "{out}");
}

#[test]
fn comments_file_header_and_tail() {
    let src = "# 文件头说明\nfn f():\n    return 1\n# 文件尾说明\n";
    let out = assert_idempotent(src);
    assert!(out.starts_with("# 文件头说明\n"), "{out}");
    assert!(out.contains("# 文件尾说明"), "{out}");
}

#[test]
fn comments_between_items() {
    let src = "fn a():\n    return 1\n# 计算 b\nfn b():\n    return 2\n";
    let out = assert_idempotent(src);
    assert!(
        out.contains("# 计算 b\nfn b():"),
        "注释应附着到下一个 item 前: {out}"
    );
}

#[test]
fn comments_inside_match_arms_order_kept() {
    // match 臂内注释提升到语句边界（已知限制），但顺序保留且不丢失
    let src = "\
fn f(x: Int) -> Int:
    return match x:
        case 1 => 10 # 特例
        case _ => 0
";
    let out = assert_idempotent(src);
    assert!(out.contains("case 1 => 10"), "{out}");
    assert!(out.contains("# 特例"), "注释丢失: {out}");
}

#[test]
fn comments_no_comments_source_unchanged() {
    // 无注释源码不受影响（回归保护）
    let out = assert_idempotent("fn f():\n    return 1\n");
    assert_eq!(out, "fn f():\n    return 1\n");
}

#[test]
fn orelse_operator_render() {
    let out = assert_idempotent("fn f(o: Int?):\n    return o orelse 1\n");
    assert!(out.contains("o orelse 1"), "{out}");
}

#[test]
fn body_doc_comments_kept() {
    // C12（T-DM1-01 残余缺口）：函数体内 `##` doc 注释无处附着声明——
    // parser 降级 Program.orphan_docs，fmt 经旁路按原缩进复原（原先静默丢失）；
    // 声明前 doc（顶层/字段）仍走 AST doc 通道，不受影响
    let out = assert_idempotent(
        "struct P:\n    ## 字段 doc\n    x: Int\n\nfn f(p: P) -> Int:\n    ## fn doc\n    if p.x > 0:\n        # 普通注释\n        return p.x\n    return 0\n",
    );
    assert!(out.contains("## 字段 doc"), "{out}");
    assert!(out.contains("## fn doc"), "体 doc 被丢弃：{out}");
    assert!(out.contains("# 普通注释"), "{out}");
}

#[test]
fn enum_named_fields_and_patterns_idempotent() {
    // RFC-0007：命名变体声明 / 命名模式规范化且幂等；位置形态保持原样
    let src = "\
enum Capacity:
    Exceeded(limit:Int,got : Int)
    P(Int)
    Empty

fn f(c: Capacity) -> Int:
    return match c:
        case Exceeded(limit: l, got:g) => l - g
        case P(n) => n
        case Empty => 0
";
    let out = assert_idempotent(src);
    assert!(out.contains("Exceeded(limit: Int, got: Int)"), "{out}");
    assert!(out.contains("case Exceeded(limit: l, got: g)"), "{out}");
    assert!(out.contains("case P(n)"), "{out}");
    assert!(out.contains("case Empty"), "{out}");
}

#[test]
fn generic_and_unit_struct_format() {
    // RFC-0008：`struct Box[T]:` 保留类型参数；空 struct 无冒号且幂等
    let src = "\
struct Box[T]:
    value: T

struct Marker

struct Tag[T]

fn f():
    let a = Box[Int](value: 1)
    let m = Marker()
    let t = Tag[Int]()
";
    let out = assert_idempotent(src);
    assert!(out.contains("struct Box[T]:"), "{out}");
    assert!(out.contains("struct Marker\n"), "{out}");
    assert!(out.contains("struct Tag[T]\n"), "{out}");
    assert!(out.contains("Box[Int](value: 1)"), "{out}");
    assert!(out.contains("Tag[Int]()"), "{out}");
}

#[test]
fn map_literal_format() {
    // RFC-0009：单行规范空格、空表 `{}`、键保留源序并反转义/再转义
    let src = "\
fn f():
    let m={\"a\":1,\"b c\":2,\"br{{ace\":3}
    let e: Map[String, Int]={}
";
    let out = assert_idempotent(src);
    assert!(
        out.contains("{\"a\": 1, \"b c\": 2, \"br{{ace\": 3}"),
        "{out}"
    );
    assert!(out.contains("= {}"), "{out}");
}
