//! dyad CLI（v0.1：仅 check 子命令）
//!
//! 用法：
//!   dyad check <file.dyad>          人读输出（码 + 位置 + 消息 + 怎么改）
//!   dyad check <file.dyad> --json   JSON 输出（供 AI Agent 程序化消费）
//!
//! 退出码：0 = 解析通过；1 = 存在诊断错误；2 = 用法错误

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Usage(msg)) => {
            eprintln!("用法错误：{msg}");
            eprintln!("  dyad check <file.dyad> [--json]");
            ExitCode::from(2)
        }
        Err(CliError::Diagnostics(out)) => {
            println!("{out}");
            ExitCode::from(1)
        }
    }
}

enum CliError {
    Usage(String),
    /// 诊断输出（人读或 JSON），伴随退出码 1
    Diagnostics(String),
}

fn run(args: &[String]) -> Result<(), CliError> {
    let strs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let (path, json) = match strs.as_slice() {
        ["check", p] => (*p, false),
        ["check", p, "--json"] => (*p, true),
        _ => return Err(CliError::Usage("参数不合法".into())),
    };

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

    if json {
        println!("{{\"ok\":true,\"items\":{}}}", prog.items.len());
    } else {
        println!("OK {path}: 解析与类型检查通过（{} 个顶层声明）", prog.items.len());
    }
    Ok(())
}
