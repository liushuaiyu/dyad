//! dyad CLI（v0.1：check / run / repl / fmt / lsp 子命令）
//!
//! 用法：
//!   dyad check <file.dyad>          人读输出（码 + 位置 + 消息 + 怎么改）
//!   dyad check <file.dyad> --json   JSON 输出（供 AI Agent 程序化消费）
//!   dyad run <file.dyad>            类型检查通过后执行 main()
//!   dyad run <file.dyad> --backend vm|interp|native|wasm  选择执行后端（默认 interp）
//!   dyad test <file.dyad>           运行 test_ 前缀无参函数（主张 #4 测试脚手架；
//!                                   每个测试全新运行时实例隔离，默认后端 vm）
//!   dyad build [dir] --target wasm   解析依赖 + 全量检查后产出 .wasm 模块文件
//!   dyad doc <file|dir> [-o OUTDIR]  ## 文档注释 + 签名 → markdown 参考文档
//!   dyad repl                       交互式求值（:quit 退出 / :reset 重置 / :help 帮助）
//!   dyad fmt <file.dyad>            规范化格式并写回（已是规范格式则不动）
//!   dyad fmt <file.dyad> --check    只检查不写回：未按规范格式则退出 1（CI 用）
//!   dyad publish [dir] [--strip-tests]  发布到本地 registry：校验+检查+拷入+哈希 sidecar
//!                                   --strip-tests 发布副本剥掉顶层 fn test_*（测试与产物分离）
//!
//! 退出码：0 = 通过 / main 正常返回；1 = 诊断错误或运行失败或未按规范格式；
//!         main 内 exit(n) → n；2 = 用法错误
//!
//! 已知限制：fmt 基于 AST 渲染，空行不保留（`#` 行注释与 `##` 文档注释保留）

mod doc;
mod modules;
mod project;

use std::process::ExitCode;

use dyad_syntax::Program;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => ExitCode::from(code),
        Err(CliError::Usage(msg)) => {
            eprintln!("用法错误：{msg}");
            eprintln!("  dyad version                        打印版本号（--version / -V 同义）");
            eprintln!("  dyad check <file.dyad> [--json]");
            eprintln!("  dyad run <file.dyad>");
            eprintln!("  dyad test <file.dyad> [--backend vm|interp]   运行 test_ 前缀测试函数");
            eprintln!("  dyad repl");
            eprintln!("  dyad fmt <file.dyad> [--check]");
            eprintln!("  dyad lsp                            启动语言服务器（stdio，编辑器用）");
            eprintln!(
                "  dyad new <name>                     创建项目骨架（dyad.toml + main.dyad）"
            );
            eprintln!("  dyad add <pkg>[@req] [--path DIR | --git URL [--tag TAG]]    添加依赖");
            eprintln!(
                "  dyad publish [dir] [--strip-tests]  发布当前包到本地 registry（校验+哈希；--strip-tests 剥离测试函数）"
            );
            eprintln!("  dyad build [dir] [--target wasm]    解析依赖 + 全量检查（写 dyad.lock）；--target wasm 额外产出 .wasm");
            eprintln!(
                "  dyad doc <file|dir> [-o OUTDIR]     文档注释 + 签名 → markdown（默认 doc_out/）"
            );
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

/// JSON 顶层信封：Agent 消费的稳定 schema
/// 通过: {"ok":true,"file":"…","items":N,"diagnostics":[]}
/// 失败: {"ok":false,"file":"…","diagnostics":[{code,severity,line,col,message,hint,notes},…]}
fn json_envelope(
    ok: bool,
    path: &str,
    items: Option<usize>,
    diags: &[dyad_diagnostics::Diagnostic],
) -> String {
    let items_part = match items {
        Some(n) => format!("\"items\":{},", n),
        None => String::new(),
    };
    let diags_json = diags
        .iter()
        .map(|d| d.to_json())
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"ok\":{},\"file\":\"{}\",{}\"diagnostics\":[{}]}}",
        ok,
        dyad_diagnostics::json_escape(path),
        items_part,
        diags_json
    )
}

/// 是否存在阻断级诊断（Error）；Warning/Hint（如 D0110 spawn 未 join）不阻断
fn has_errors(diags: &[dyad_diagnostics::Diagnostic]) -> bool {
    diags
        .iter()
        .any(|d| matches!(d.severity, dyad_diagnostics::Severity::Error))
}

fn run(args: &[String]) -> Result<u8, CliError> {
    // --version / version：发布产物与 install.sh 安装后校验用（跨平台发布工程，2026-12-03）
    if args.len() == 1 && matches!(args[0].as_str(), "--version" | "-V" | "version") {
        println!("dyad {}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }
    let strs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    // --backend vm|interp|native|wasm（run 默认 interp / test 默认 vm）
    let mut backend = "interp";
    let mut backend_set = false;
    let mut filtered: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < strs.len() {
        if strs[i] == "--backend" {
            match strs.get(i + 1) {
                Some(&b @ ("vm" | "interp" | "native" | "wasm")) => {
                    backend = b;
                    backend_set = true;
                    i += 2;
                    continue;
                }
                _ => {
                    return Err(CliError::Usage(
                        "--backend 只接受 vm、interp、native 或 wasm".into(),
                    ))
                }
            }
        }
        filtered.push(strs[i]);
        i += 1;
    }
    // ── 包管理子命令（docs/包管理_v0.md §6）——须在子命令表之前拦截 ──
    if filtered.first().copied() == Some("new") {
        if filtered.len() != 2 {
            return Err(CliError::Usage("dyad new <name>".into()));
        }
        return project::cmd_new(&filtered[1])
            .map_err(CliError::Runtime)
            .map(|_| 0);
    }
    if filtered.first().copied() == Some("add") {
        if filtered.len() < 2 {
            return Err(CliError::Usage(
                "dyad add <pkg>[@req] [--path DIR | --git URL]".into(),
            ));
        }
        let dir = std::path::PathBuf::from(".");
        let mdir = project::find_manifest_dir(&dir).ok_or_else(|| {
            CliError::Runtime("当前目录不在 dyad 项目内（未找到 dyad.toml）".into())
        })?;
        return project::cmd_add(&mdir, &filtered[1..])
            .map_err(CliError::Runtime)
            .map(|_| 0);
    }
    if filtered.first().copied() == Some("publish") {
        // dyad publish [dir] [--strip-tests]：校验 + 检查 + 拷入本地 registry + 哈希 sidecar
        // （docs/包管理_v0.md §4；--strip-tests 发布副本剥掉顶层 fn test_*）
        let mut dir: Option<&str> = None;
        let mut strip_tests = false;
        for arg in &filtered[1..] {
            if *arg == "--strip-tests" {
                strip_tests = true;
            } else if arg.starts_with("--") {
                return Err(CliError::Usage(format!(
                    "dyad publish [dir] [--strip-tests]（未知选项 {arg}）"
                )));
            } else if dir.is_none() {
                dir = Some(arg);
            } else {
                return Err(CliError::Usage("dyad publish [dir] [--strip-tests]".into()));
            }
        }
        let dir = dir.unwrap_or(".");
        return project::cmd_publish(dir, strip_tests)
            .map_err(CliError::Runtime)
            .map(|_| 0);
    }
    if filtered.first().copied() == Some("build") {
        // dyad build [dir] [--target wasm]：默认仅检查；--target wasm 额外产出 .wasm
        let mut dir: &str = ".";
        let mut target_wasm = false;
        let mut i = 1;
        while i < filtered.len() {
            match filtered.get(i) {
                Some(&"--target") => match filtered.get(i + 1) {
                    Some(&"wasm") => {
                        target_wasm = true;
                        i += 2;
                    }
                    Some(&other) => {
                        return Err(CliError::Usage(format!(
                            "--target 只接受 wasm（收到 {other}）"
                        )))
                    }
                    None => return Err(CliError::Usage("--target 缺少值（只接受 wasm）".into())),
                },
                Some(&d) => {
                    dir = d;
                    i += 1;
                }
                None => break,
            }
        }
        let dir = std::path::PathBuf::from(dir);
        return if target_wasm {
            build_wasm(&dir)
        } else {
            build_project(&dir)
        };
    }

    if filtered.first().copied() == Some("doc") {
        // dyad doc <file|dir> [-o OUTDIR]：## 文档注释 + 签名 → markdown（文档站生成通路）
        let mut target: &str = "";
        let mut outdir: &str = "doc_out";
        let mut i = 1;
        while i < filtered.len() {
            match filtered.get(i) {
                Some(&"-o") => match filtered.get(i + 1) {
                    Some(&d) => {
                        outdir = d;
                        i += 2;
                    }
                    None => return Err(CliError::Usage("-o 缺少输出目录".into())),
                },
                Some(&t) if target.is_empty() => {
                    target = t;
                    i += 1;
                }
                Some(_) => {
                    return Err(CliError::Usage(
                        "dyad doc <file.dyad|dir> [-o OUTDIR]".into(),
                    ))
                }
                None => break,
            }
        }
        if target.is_empty() {
            return Err(CliError::Usage(
                "dyad doc <file.dyad|dir> [-o OUTDIR]".into(),
            ));
        }
        return doc::cmd_doc(target, outdir)
            .map_err(CliError::Runtime)
            .map(|_| 0);
    }

    let (cmd, path, json, check_only) = match filtered.as_slice() {
        ["check", p] => ("check", Some(*p), false, false),
        ["check", p, "--json"] => ("check", Some(*p), true, false),
        ["run", p] => ("run", Some(*p), false, false),
        ["test", p] => ("test", Some(*p), false, false),
        ["repl"] => ("repl", None, false, false),
        ["fmt", p] => ("fmt", Some(*p), false, false),
        ["fmt", p, "--check"] => ("fmt", Some(*p), false, true),
        ["lsp"] => ("lsp", None, false, false),
        _ => return Err(CliError::Usage("参数不合法".into())),
    };

    if cmd == "lsp" {
        dyad_lsp::run_stdio();
        return Ok(0);
    }
    if cmd == "repl" {
        repl_loop();
        return Ok(0);
    }
    let path = path.unwrap();

    // 项目模式：文件位于含 dyad.toml 的目录树 → 依赖拼接后统一检查/执行（docs/包管理_v0.md §5）
    if cmd == "check" || cmd == "run" || cmd == "test" {
        if let Some(mdir) = project::find_manifest_dir(std::path::Path::new(path)) {
            return run_project(path, &mdir, cmd, backend, backend_set, json);
        }
    }

    let src = std::fs::read_to_string(path)
        .map_err(|e| CliError::Usage(format!("无法读取 {path}: {e}")))?;

    // 词法 + 解析，首个诊断即返回（v0.1 不做错误恢复）
    let mut prog = match dyad_syntax::parse(&src) {
        Ok(p) => p,
        Err(e) => {
            let d = e.to_diagnostic();
            return Err(CliError::Diagnostics(if json {
                json_envelope(false, path, None, std::slice::from_ref(&d))
            } else {
                d.render()
            }));
        }
    };

    // fmt 只依赖语法层：格式化不要求类型检查通过
    if cmd == "fmt" {
        // 走 format_source 携带注释旁路表（format_program 不含注释，仅测试用）
        let formatted = match dyad_fmt::format_source(&src) {
            Ok(f) => f,
            Err(e) => return Err(CliError::Diagnostics(e.to_diagnostic().render())),
        };
        if check_only {
            if formatted == src {
                println!("OK {path}: 已是规范格式");
                return Ok(0);
            }
            println!("{path} 未按规范格式（运行 dyad fmt {path} 写回）");
            return Ok(1);
        }
        if formatted == src {
            println!("{path} 已是规范格式");
        } else {
            std::fs::write(path, &formatted)
                .map_err(|e| CliError::Runtime(format!("写入 {path} 失败: {e}")))?;
            println!("已格式化 {path}");
        }
        return Ok(0);
    }

    // 模块系统 v0：入口含本地 use → 多文件模块解析（pub 导出 / D0115 / 循环检测），
    // 产出链接展开后的单程序 + 作用域过滤器；无本地 use 保持单文件路径（零回归）
    let has_local = prog
        .items
        .iter()
        .any(|it| matches!(it, dyad_syntax::ast::Item::Use(u) if modules::is_local_use(u)));
    let module_diags: Vec<dyad_diagnostics::Diagnostic>;
    let scope = if has_local {
        let input = modules::ModuleInput {
            name: std::path::Path::new(path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("main")
                .to_string(),
            path: std::path::PathBuf::from(path),
            src: src.clone(),
            all_pub: false,
        };
        let ms = modules::resolve(vec![input]).map_err(CliError::Runtime)?;
        if has_errors(&ms.diags) {
            return Err(CliError::Diagnostics(if json {
                json_envelope(false, path, None, &ms.diags)
            } else {
                ms.diags
                    .iter()
                    .map(|d| d.render())
                    .collect::<Vec<_>>()
                    .join("\n")
            }));
        }
        // 模块层告警（D0119 等）随最终诊断一并输出（JSON 信封/人读统一在此后处理）
        module_diags = ms.diags;
        prog = ms.program;
        Some(ms.scope)
    } else {
        // 单文件：本地存在与内建前缀同名文件 → D0119 告警（不阻断）
        module_diags = modules::builtin_shadow_diags(
            &prog,
            std::path::Path::new(path)
                .parent()
                .unwrap_or(std::path::Path::new(".")),
        );
        None
    };

    // 类型检查（HM 推断原型，crates/check）；.dyi 注册表与源文件同目录（FFI 接口）
    let dyi = dyad_syntax::dyi::registry_for_source(std::path::Path::new(path));
    let mut tdiags = match &scope {
        Some(s) => dyad_check::check_detailed_scoped(&prog, &dyi, s.clone()).0,
        None => dyad_check::check_detailed_with_dyi(&prog, &dyi).0,
    };
    tdiags.extend(module_diags);
    if !tdiags.is_empty() {
        let out = if json {
            json_envelope(false, path, None, &tdiags)
        } else {
            tdiags
                .iter()
                .map(|d| d.render())
                .collect::<Vec<_>>()
                .join("\n")
        };
        if has_errors(&tdiags) {
            return Err(CliError::Diagnostics(out));
        }
        // 仅提示级（如 D0110）：不阻断 check/run；JSON 由最终信封携带
        if !json {
            println!("{out}");
        }
    }

    if cmd == "check" {
        if json {
            println!(
                "{}",
                json_envelope(true, path, Some(prog.items.len()), &tdiags)
            );
        } else {
            println!(
                "OK {path}: 解析与类型检查通过（{} 个顶层声明）",
                prog.items.len()
            );
        }
        return Ok(0);
    }
    if cmd == "test" {
        return run_tests(&prog, backend, backend_set, std::rc::Rc::new(dyi));
    }
    exec(&prog, backend, std::rc::Rc::new(dyi))
}

/// 执行 main()，映射运行结果到进程退出码
fn exec(
    prog: &Program,
    backend: &str,
    dyi: std::rc::Rc<dyad_syntax::dyi::DyiRegistry>,
) -> Result<u8, CliError> {
    fn map_outcome(r: dyad_interp::RunOutcome) -> Result<u8, CliError> {
        match r {
            dyad_interp::RunOutcome::Done(_) => Ok(0),
            dyad_interp::RunOutcome::Exit(code) => Ok((code as u32 & 0xFF) as u8),
            dyad_interp::RunOutcome::Uncaught(v) => Err(CliError::Runtime(format!(
                "未捕获错误: {}",
                dyad_interp::display(&v)
            ))),
        }
    }
    match backend {
        "vm" => {
            let compiled = dyad_compiler::compile(prog).map_err(CliError::Runtime)?;
            let mut vm = dyad_vm::Vm::with_dyi(std::rc::Rc::new(compiled), dyi);
            map_outcome(vm.run().map_err(CliError::Runtime)?)
        }
        "native" => {
            // RFC-0004：进程内先全量编译（Cranelift JIT）后执行；Panic 映射 Runtime 错误
            let compiled = dyad_compiler::compile(prog).map_err(CliError::Runtime)?;
            let mut nb = dyad_native::NativeBackend::new(std::rc::Rc::new(compiled), dyi)
                .map_err(CliError::Runtime)?;
            map_outcome(nb.run().map_err(CliError::Runtime)?)
        }
        "wasm" => {
            // RFC-0005：进程内 wasmtime 宿主——emit 模块 + JIT 编译后执行
            let compiled = dyad_compiler::compile(prog).map_err(CliError::Runtime)?;
            let mut wb = dyad_wasm::WasmBackend::new(std::rc::Rc::new(compiled), dyi)
                .map_err(CliError::Runtime)?;
            map_outcome(wb.run().map_err(CliError::Runtime)?)
        }
        _ => {
            let mut it = dyad_interp::Interp::with_dyi(prog, dyi);
            map_outcome(it.run().map_err(CliError::Runtime)?)
        }
    }
}

/// `dyad build [dir]`：解析依赖（写 dyad.lock）+ 拼接后全量检查
fn build_project(dir: &std::path::Path) -> Result<u8, CliError> {
    let mdir = project::find_manifest_dir(dir)
        .ok_or_else(|| CliError::Runtime("未找到 dyad.toml（dyad build [dir]）".into()))?;
    let p = project::load_project(&mdir).map_err(CliError::Diagnostics)?;
    let entry = mdir.join(&p.manifest.entry);
    let dyi = dyad_syntax::dyi::registry_for_source(&entry);
    let tdiags = project::check_project(&p, &dyi);
    if !tdiags.is_empty() {
        let out = tdiags
            .iter()
            .map(|d| d.render())
            .collect::<Vec<_>>()
            .join("\n");
        if has_errors(&tdiags) {
            return Err(CliError::Diagnostics(out));
        }
        // 仅提示级：不阻断构建
        println!("{out}");
    }
    let deps: Vec<String> = p
        .pkgs
        .iter()
        .map(|k| format!("{}@{}", k.name, k.version))
        .collect();
    println!(
        "构建成功：{} 个依赖（{}）、{} 个顶层声明；dyad.lock 已就绪",
        p.pkgs.len(),
        deps.join(", "),
        p.program.items.len()
    );
    Ok(0)
}

/// `dyad build [dir] --target wasm`：检查通过后编译字节码并 emit wasm 模块，
/// 产出 `<入口文件名>.wasm`（RFC-0005 第 2 步 MVP 产物形态）
fn build_wasm(dir: &std::path::Path) -> Result<u8, CliError> {
    let mdir = project::find_manifest_dir(dir)
        .ok_or_else(|| CliError::Runtime("未找到 dyad.toml（dyad build [dir]）".into()))?;
    let p = project::load_project(&mdir).map_err(CliError::Diagnostics)?;
    let entry = mdir.join(&p.manifest.entry);
    let dyi = dyad_syntax::dyi::registry_for_source(&entry);
    let tdiags = dyad_check::check_detailed_with_dyi(&p.program, &dyi).0;
    if !tdiags.is_empty() {
        let out = tdiags
            .iter()
            .map(|d| d.render())
            .collect::<Vec<_>>()
            .join("\n");
        if has_errors(&tdiags) {
            return Err(CliError::Diagnostics(out));
        }
        // 仅提示级：不阻断 wasm 产出
        println!("{out}");
    }
    let compiled = std::rc::Rc::new(dyad_compiler::compile(&p.program).map_err(CliError::Runtime)?);
    let n_fns = compiled.code_objects.len();
    // .dyi 按目标过滤（决策 #10 拍板：警告仍产出）：wasm 产物的 py FFI 走
    // PushPy/CallPy/AsPy host import（宿主侧 VM 承接），脱离 dyad 宿主不可
    // 独立运行——提示而非阻断，对齐 hint 级诊断不拦 wasm 产出的口径
    let py_uses: Vec<String> = p
        .program
        .items
        .iter()
        .filter_map(|it| match it {
            dyad_syntax::Item::Use(u) if u.is_py => Some(format!("use {}", u.path.join("."))),
            _ => None,
        })
        .collect();
    if !py_uses.is_empty() {
        println!(
            "警告：--target wasm 检测到 py 模块依赖（{}）——产物经 host import 依赖宿主 py 环境，不可独立运行",
            py_uses.join("、")
        );
    }
    let emitted = dyad_wasm::emit_module(&compiled).map_err(CliError::Runtime)?;
    let stem = entry
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("main")
        .to_string();
    let out_path = mdir.join(format!("{stem}.wasm"));
    std::fs::write(&out_path, &emitted.wasm)
        .map_err(|e| CliError::Runtime(format!("写入 {} 失败: {e}", out_path.display())))?;
    println!(
        "wasm 模块已产出：{}（{} 字节，{} 个函数导出）",
        out_path.display(),
        emitted.wasm.len(),
        n_fns
    );
    println!(
        "注意：模块依赖 dyad 宿主契约——{n_h} 个 \"dyad\" 前缀 host import + memory 导出；\n\
         常量池镜像需宿主写入线性内存 0 号区（{f} 字节/条，共 {n} 条），主帧偏移 {off}。\n\
         可经 WasmBackend（wasmtime 宿主）装载运行：dyad run {entry} --backend wasm",
        n_h = emitted.used_helpers.len(),
        f = 80,
        n = emitted.consts.len(),
        off = emitted.fb_off,
        entry = entry.display(),
    );
    Ok(0)
}

/// 项目模式的 check / run / test：加载（解析+拼接+use 校验）→ 统一检查 → 执行
fn run_project(
    path: &str,
    mdir: &std::path::Path,
    cmd: &str,
    backend: &str,
    backend_set: bool,
    json: bool,
) -> Result<u8, CliError> {
    let p = {
        // 项目模式尊重传入的 .dyad 文件：作为主程序加载（依赖仍按 manifest 发现）
        let passed = std::path::Path::new(path);
        let override_main =
            if passed.is_file() && passed.extension().and_then(|s| s.to_str()) == Some("dyad") {
                Some(passed)
            } else {
                None
            };
        let p =
            project::load_project_with_main(mdir, override_main).map_err(CliError::Diagnostics)?;
        (p, override_main.map(|f| f.to_path_buf()))
    };
    let (p, override_main) = p;
    let entry = match &override_main {
        Some(f) => f.clone(),
        None => mdir.join(&p.manifest.entry),
    };
    let dyi = dyad_syntax::dyi::registry_for_source(&entry);
    let mut tdiags = project::check_project(&p, &dyi);
    // D0120：按 manifest 入口加载时（含传入入口文件的常见写法），对入口不可达的
    // 包内模块告警；显式指定其他文件时不告警（其余文件本就不在本次范围内）
    let as_default_entry = match &override_main {
        Some(f) => {
            let a = f.canonicalize().ok();
            let b = mdir.join(&p.manifest.entry).canonicalize().ok();
            a.is_some() && a == b
        }
        None => true,
    };
    if as_default_entry && matches!(cmd, "check" | "test") {
        for f in project::orphan_sources(mdir, &p.loaded) {
            let rel = f.strip_prefix(mdir).unwrap_or(&f).display().to_string();
            let mut d = dyad_diagnostics::diagnostic(
                "D0120",
                1,
                1,
                format!(
                    "{rel} 未被任何模块导入：check/test 只覆盖入口可达模块，本文件（含 test_*）不会被检查/运行"
                ),
            );
            d.file = rel;
            d.severity = dyad_diagnostics::Severity::Warning;
            tdiags.push(d);
        }
    }
    if !tdiags.is_empty() {
        let out = if json {
            json_envelope(false, path, None, &tdiags)
        } else {
            tdiags
                .iter()
                .map(|d| d.render())
                .collect::<Vec<_>>()
                .join("\n")
        };
        if has_errors(&tdiags) {
            return Err(CliError::Diagnostics(out));
        }
        // 仅提示级：不阻断 check/run；JSON 由最终信封携带
        if !json {
            println!("{out}");
        }
    }
    if cmd == "check" {
        if json {
            println!(
                "{}",
                json_envelope(true, path, Some(p.program.items.len()), &tdiags)
            );
        } else {
            println!(
                "OK {path}: 解析与类型检查通过（{} 个依赖、{} 个顶层声明）",
                p.pkgs.len(),
                p.program.items.len()
            );
        }
        return Ok(0);
    }
    if cmd == "test" {
        return run_tests(&p.program, backend, backend_set, std::rc::Rc::new(dyi));
    }
    exec(&p.program, backend, std::rc::Rc::new(dyi))
}

/// `dyad test`：运行 test_ 前缀无参函数（主张 #4 测试脚手架）。
/// 每个测试用全新运行时实例隔离（全局帧/日志/FFI 模块互不污染）；
/// 输出逐项 PASS/FAIL + 汇总，任一失败退出码 1。
/// 断言失败 = Panic = FAIL（文案即失败原因）；exit/未捕获错误同样计失败。
fn run_tests(
    prog: &Program,
    backend: &str,
    backend_set: bool,
    dyi: std::rc::Rc<dyad_syntax::dyi::DyiRegistry>,
) -> Result<u8, CliError> {
    if backend_set && !matches!(backend, "vm" | "interp") {
        return Err(CliError::Usage(
            "dyad test 仅支持 --backend vm 或 interp".into(),
        ));
    }
    // 默认后端 vm（真实并发语义与生产一致；vm 编译层零宽容校验更严）
    let backend = if backend_set { backend } else { "vm" };
    let mut names: Vec<String> = prog
        .items
        .iter()
        .filter_map(|it| match it {
            dyad_syntax::Item::Fn(f) if f.name.starts_with("test_") && f.params.is_empty() => {
                Some(f.name.clone())
            }
            _ => None,
        })
        .collect();
    names.sort();
    if names.is_empty() {
        println!(
            "未发现测试：文件内无 test_ 前缀无参函数（测试 = 命名约定，如 fn test_add(): ...）"
        );
        return Ok(0);
    }
    // vm 后端只编译一次，逐测试全新 Vm 实例复用编译产物
    let compiled = if backend == "vm" {
        Some(std::rc::Rc::new(
            dyad_compiler::compile(prog).map_err(CliError::Runtime)?,
        ))
    } else {
        None
    };
    let mut failed: Vec<String> = Vec::new();
    for name in &names {
        let result: Result<dyad_interp::RunOutcome, String> = match backend {
            "vm" => {
                let mut vm = dyad_vm::Vm::with_dyi(compiled.clone().unwrap(), dyi.clone());
                vm.run_fn(name)
            }
            _ => {
                let mut it = dyad_interp::Interp::with_dyi(prog, dyi.clone());
                it.run_fn(name)
            }
        };
        match result {
            Ok(dyad_interp::RunOutcome::Done(v)) => {
                if v.is_err_side() {
                    let e = dyad_interp::unwrap_err(v);
                    println!("FAIL {name}: 返回错误侧值 {}", dyad_interp::display(&e));
                    failed.push(name.clone());
                } else {
                    println!("PASS {name}");
                }
            }
            Ok(dyad_interp::RunOutcome::Exit(c)) => {
                println!("FAIL {name}: 测试内调用 exit({c})");
                failed.push(name.clone());
            }
            Ok(dyad_interp::RunOutcome::Uncaught(v)) => {
                println!("FAIL {name}: 未捕获错误 {}", dyad_interp::display(&v));
                failed.push(name.clone());
            }
            Err(msg) => {
                println!("FAIL {name}: {msg}");
                failed.push(name.clone());
            }
        }
    }
    println!(
        "测试汇总：{} 通过，{} 失败（共 {} 项，后端 {backend}）",
        names.len() - failed.len(),
        failed.len(),
        names.len()
    );
    if failed.is_empty() {
        Ok(0)
    } else {
        Ok(1)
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
