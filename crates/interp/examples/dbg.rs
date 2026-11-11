//! 临时调试程序（验收后删除）
use dyad_interp::{display, Interp};

fn run(src: &str) {
    println!("── 源码 ──\n{src}");
    let prog = match dyad_syntax::parse(src) {
        Ok(p) => p,
        Err(e) => {
            println!("解析失败: {}", e.to_diagnostic().render());
            return;
        }
    };
    let mut it = Interp::new(&prog);
    match it.run() {
        Ok(r) => match r {
            dyad_interp::RunOutcome::Done(v) => println!("Done({})", display(&v)),
            dyad_interp::RunOutcome::Exit(c) => println!("Exit({c})"),
            dyad_interp::RunOutcome::Uncaught(v) => println!("Uncaught({})", display(&v)),
        },
        Err(e) => println!("Panic: {e}"),
    }
    for l in &it.logs {
        println!("log: {l}");
    }
}

fn main() {
    run("fn find():\n    return Some(\"Ada\")\n\nfn main():\n    return find()\n");
    run("fn find():\n    return Some(\"Ada\")\n\nfn name_of():\n    guard let s = find() else:\n        return \"unknown\"\n    return s\n\nfn main():\n    return name_of()\n");
    run("fn main():\n    let c = Counter(n: 0)\n    return c.n\n");
    run(
        "struct Counter:\n    n: Int\n\nimpl Counter:\n    fn bump(self) -> Int:\n        self.n = self.n + 1\n        return self.n\n\nfn main() -> Int:\n    let c = Counter(n: 0)\n    c.bump()\n    return c.n\n",
    );
}
