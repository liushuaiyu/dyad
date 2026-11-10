//! dyad CLI（v0.1：check / run / repl 子命令）
//!
//! 用法：
//!   dyad check <file.dyad>          人读输出（码 + 位置 + 消息 + 怎么改）
//!   dyad check <file.dyad> --json   JSON 输出（供 AI Agent 程序化消费）
//!   dyad run <file.dyad>            类型检查通过后执行 main()
//!   dyad repl                       交互式求值（:quit 退出 / :reset 重置 / :help 帮助）
//!
//! 退出码：0 = 通过 / main 正常返回；1 = 诊断错误或运行失败；
//!         main 内 exit(n) → n；2 = 用法错误

use std::process::ExitCode;

use dyad_syntax::Program;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => ExitCode::from(code),
        Err(CliError::Usage(msg)) => {
            eprintln!("用法错误：{msg}");
            eprintln!("  dyad check <file.dyad> [--json]");
            eprintln!("  dyad run <file.dyad>");
            eprintln!("  dyad repl");
            ExitCode::from(2)
        }
        Err(CliError::Diagnostics(out)) => {
            println!("{out}");
            ExitCode::from(1)
        }
        Err(CliError::Runtime(msg)) => {
            eprintln!("{msg}");
            ExitCode::from(1)
        }
    }
}

enum CliError {
    Usage(String),
    /// 诊断输出（人读或 JSON），伴随退出码 1
    Diagnostics(String),
    /// 运行期错误（Panic / 未捕获错误），伴随退出码 1
    Runtime(String),
}

fn run(args: &[String]) -> Result<u8, CliError> {
    let strs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let (cmd, path, json) = match strs.as_slice() {
        ["check", p] => ("check", Some(*p), false),
        ["check", p, "--json"] => ("check", Some(*p), true),
        ["run", p] => ("run", Some(*p), false),
        ["repl"] => ("repl", None, false),
        _ => return Err(CliError::Usage("参数不合法".into())),
    };

    if cmd == "repl" {
        repl_loop();
        return Ok(0);
    }
    let path = path.unwrap();

    let src = std::fs::read_to_string(path)
        .map_err(|e| CliError::Usage(format!("无法读取 {path}: {e}")))?;

    // 词法 + 解析，首个诊断即返回（v0.1 不做错误恢复）
    let prog = match dyad_syntax::parse(&src) {
        Ok(p) => p,
        Err(e) => {
            let d = e.to_diagnostic();
            return Err(CliError::Diagnostics(if json {
                format!("[{}]", d.to_json())
            } else {
                d.render()
            }));
        }
    };

    // 类型检查（HM 推断原型，crates/check）
    let tdiags = dyad_check::check(&prog);
    if !tdiags.is_empty() {
        let out = if json {
            format!(
                "[{}]",
                tdiags.iter().map(|d| d.to_json()).collect::<Vec<_>>().join(",")
            )
        } else {
            tdiags.iter().map(|d| d.render()).collect::<Vec<_>>().join("\n")
        };
        return Err(CliError::Diagnostics(out));
    }

    if cmd == "check" {
        if json {
            println!("{{\"ok\":true,\"items\":{}}}", prog.items.len());
        } else {
            println!("OK {path}: 解析与类型检查通过（{} 个顶层声明）", prog.items.len());
        }
        return Ok(0);
    }
    exec(&prog)
}

/// 执行 main()，映射运行结果到进程退出码
fn exec(prog: &Program) -> Result<u8, CliError> {
    let mut it = dyad_interp::Interp::new(prog);
    match it.run().map_err(CliError::Runtime)? {
        dyad_interp::RunOutcome::Done(_) => Ok(0),
        dyad_interp::RunOutcome::Exit(code) => Ok((code as u32 & 0xFF) as u8),
        dyad_interp::RunOutcome::Uncaught(v) => Err(CliError::Runtime(format!(
            "未捕获错误: {}",
            dyad_interp::display(&v)
        ))),
    }
}

// ── REPL ────────────────────────────────────────────────────

/// 交互式求值循环
/// 单行（表达式/语句/let）立即求值；行尾 `:` 进入多行块，空行提交
fn repl_loop() {
    use std::io::{self, BufRead, Write};

    println!("Dyad REPL v0.1（:help 帮助，:quit 退出）");
    let mut it = dyad_interp::Interp::session();
    let stdin = io::stdin();
    let mut buf = String::new();
    loop {
        let cont = !buf.is_empty();
        print!("{}", if cont { "... " } else { "dyad> " });
        io::stdout().flush().ok();

        let mut line = String::new();
        if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
            break; // EOF（Ctrl-D）
        }
        let trimmed = line.trim().to_string();
        if !cont {
            match trimmed.as_str() {
                "" => continue,
                ":quit" | ":exit" => break,
                ":reset" => {
                    it = dyad_interp::Interp::session();
                    println!("会话已重置");
                    continue;
                }
                ":help" => {
                    println!("输入表达式或语句立即求值；输入 fn/struct/enum/impl/use 注册声明。");
                    println!("行尾以 `:` 结束进入多行块，空行提交。会话命令：:quit :reset :help");
                    continue;
                }
                _ => {}
            }
        }
        if trimmed.ends_with(':') {
            buf.push_str(&line);
        } else if cont {
            if trimmed.is_empty() {
                let input = std::mem::take(&mut buf);
                eval_line(&mut it, &input);
            } else {
                buf.push_str(&line);
            }
        } else {
            eval_line(&mut it, &trimmed);
        }
    }
}

/// 求值一条 REPL 输入并打印结果
fn eval_line(it: &mut dyad_interp::Interp, src: &str) {
    match it.eval_snippet(src) {
        Ok(dyad_interp::SnippetOut::Value(v)) => {
            let s = dyad_interp::display(&v);
            if s != "()" {
                println!("= {s}");
            }
        }
        Ok(dyad_interp::SnippetOut::Defined(names)) => {
            println!("已定义：{}", names.join(", "));
        }
        Ok(dyad_interp::SnippetOut::Exit(c)) => println!("exit({c})"),
        Err(msg) => println!("错误：{msg}"),
    }
}
