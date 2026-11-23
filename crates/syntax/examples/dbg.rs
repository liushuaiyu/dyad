//! 调试工具：lex + parse 指定文件，打印结果
//! 用法：cargo run -p dyad-syntax --example dbg -- <文件路径>
fn main() {
    let path = std::env::args().nth(1).expect("用法: dbg <文件路径>");
    let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {path} 失败: {e}"));
    let toks = match dyad_syntax::lex(&src) {
        Ok(t) => t,
        Err(e) => {
            println!("{e}");
            return;
        }
    };
    println!("── token 流（{} 个）──", toks.len());
    for t in &toks {
        println!("{:>4}:{:<3} {:?} {:?}", t.line, t.col, t.kind, t.text);
    }
    println!("── 解析 ──");
    match dyad_syntax::parse_tokens(toks) {
        Ok(p) => {
            println!("OK: {} 个顶层 item", p.items.len());
            for it in &p.items {
                match it {
                    dyad_syntax::ast::Item::Use(u) => {
                        println!(
                            "  use {} alias={:?} sel={:?}",
                            u.path.join("."),
                            u.alias,
                            u.selective
                        )
                    }
                    dyad_syntax::ast::Item::Struct(s) => {
                        println!("  struct {} ({} 字段)", s.name, s.fields.len())
                    }
                    dyad_syntax::ast::Item::Enum(e) => {
                        println!("  enum {} ({} 变体)", e.name, e.variants.len())
                    }
                    dyad_syntax::ast::Item::Impl(i) => match &i.target {
                        dyad_syntax::ast::ImplTarget::Inherent { name, .. } => {
                            println!("  impl {name} ({} fn)", i.fns.len())
                        }
                        dyad_syntax::ast::ImplTarget::From { for_name, .. } => {
                            println!("  impl From for {for_name} ({} fn)", i.fns.len())
                        }
                    },
                    dyad_syntax::ast::Item::Fn(f) => {
                        println!("  fn {} ({} 参数)", f.name, f.params.len())
                    }
                }
            }
        }
        Err(e) => println!("{e}"),
    }
}
