//! 包管理项目模式（docs/包管理_v0.md §5/§6）
//!
//! 依赖语义 = 拼接：依赖包 entry 顶层声明拼进主程序（拓扑序，依赖在前），
//! 统一 check / compile / run，三端零改动。
//! use 条目校验：主程序 `use <pkg>.{item}` 的 pkg 须在依赖图或内建前缀中，
//! item 须在该包顶层声明中。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// 从 start（文件或目录）向上找含 dyad.toml 的目录
pub fn find_manifest_dir(start: &Path) -> Option<PathBuf> {
    let mut dir = if start.is_dir() {
        start.to_path_buf()
    } else {
        // 相对路径位于当前目录时 parent() 为空串，统一用 "."（否则 read_dir("") 失败）
        match start.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        }
    };
    loop {
        if dir.join("dyad.toml").is_file() {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// 加载完成的项目：manifest + 拓扑序依赖 + 拼接后的完整程序
pub struct Project {
    pub manifest: dyad_pkg::Manifest,
    pub pkgs: Vec<dyad_pkg::ResolvedPkg>,
    pub program: dyad_syntax::Program,
    /// 模块系统 v0：主程序含本地 use 时为 Some（检查走作用域过滤器；
    /// 依赖包以 all_pub 模块参与，保持 `use pkg.{item}` 兼容）
    pub scope: Option<dyad_check::checker::ModuleScope>,
    /// 模块层诊断（D0115 未导出等、D0119 内建前缀同名告警）
    pub module_diags: Vec<dyad_diagnostics::Diagnostic>,
    /// 本次加载实际覆盖的源文件（CLI 孤儿模块告警用）
    pub loaded: Vec<PathBuf>,
}

/// 项目统一检查：模块层诊断 + 类型检查（有作用域过滤器则走 scoped 入口）
pub fn check_project(
    p: &Project,
    dyi: &dyad_syntax::dyi::DyiRegistry,
) -> Vec<dyad_diagnostics::Diagnostic> {
    let mut diags = p.module_diags.clone();
    let tdiags = match &p.scope {
        Some(s) => dyad_check::check_detailed_scoped(&p.program, dyi, s.clone()).0,
        None => dyad_check::check_detailed_with_dyi(&p.program, dyi).0,
    };
    diags.extend(tdiags);
    diags
}

/// 顶层声明名（fn/struct/enum；impl 不占顶层名，方法挂类型）
fn decl_names(prog: &dyad_syntax::Program) -> Vec<String> {
    prog.items
        .iter()
        .filter_map(|it| match it {
            dyad_syntax::ast::Item::Fn(f) => Some(f.name.clone()),
            dyad_syntax::ast::Item::Struct(s) => Some(s.name.clone()),
            dyad_syntax::ast::Item::Enum(e) => Some(e.name.clone()),
            _ => None,
        })
        .collect()
}

fn parse_src(src: &str, what: &str, path: &Path) -> Result<dyad_syntax::Program, String> {
    dyad_syntax::parse_in_file(src, &path.display().to_string()).map_err(|e| {
        let d = e.to_diagnostic();
        format!("E_USE_ITEM 语法：{what} 解析失败：\n{}", d.render())
    })
}

/// 拼接前剥掉非 py 的 use 行：声明已扁平化，use 行若保留会被 checker 登记
/// 为外部符号（未知类型），遮蔽真实声明（E_USE_ITEM 校验在拼接前单独做）
fn flatten_items(prog: &dyad_syntax::Program) -> Vec<dyad_syntax::ast::Item> {
    prog.items
        .iter()
        .filter(|it| match it {
            dyad_syntax::ast::Item::Use(u) => u.is_py,
            _ => true,
        })
        .cloned()
        .collect()
}

/// 依赖包多文件支持（T-DM4-02）：沿包内本地 use 递归收集全部可达源文件的顶层声明名，
/// 供 `use <pkg>.<item>` 的 E_USE_ITEM 预校验（真实可见性由 modules 的 pub/D0115 判定）。
/// 返回 (全部声明名, 包内是否存在本地 use 模块)。
fn collect_pkg_decls(
    root: &Path,
    file: &Path,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<String>,
) -> Result<bool, String> {
    let canon = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    if !seen.insert(canon) {
        return Ok(false);
    }
    let src = std::fs::read_to_string(file)
        .map_err(|e| format!("E_MISSING: 读取依赖包源文件 {} 失败：{e}", file.display()))?;
    let prog = parse_src(&src, &format!("依赖包文件 {}", file.display()), file)?;
    for n in decl_names(&prog) {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    let mut has_local = false;
    for it in &prog.items {
        if let dyad_syntax::ast::Item::Use(u) = it {
            if u.is_py || u.path.is_empty() {
                continue;
            }
            if crate::modules::is_builtin_prefix(&u.path[0]) {
                continue;
            }
            has_local = true;
            let mut p = file.parent().unwrap_or(root).to_path_buf();
            for seg in &u.path {
                p.push(seg);
            }
            p.set_extension("dyad");
            if p.is_file() {
                let sub = collect_pkg_decls(root, &p, seen, out)?;
                has_local = has_local || sub;
            }
        }
    }
    Ok(has_local)
}

pub fn load_project(manifest_dir: &Path) -> Result<Project, String> {
    load_project_with_main(manifest_dir, None)
}

/// 加载项目；`main_override` = 用户在命令行指定的 `.dyad` 文件（项目模式尊重传入路径）。
/// 依赖发现仍按 manifest，主程序替换为 override（None → manifest entry）。
pub fn load_project_with_main(
    manifest_dir: &Path,
    main_override: Option<&Path>,
) -> Result<Project, String> {
    let (manifest, pkgs, _) = dyad_pkg::resolve_project(manifest_dir)?;

    // 依赖包先载入：拼接用 items，校验用 pkg_decls（两种模式共用）
    let mut dep_items: Vec<dyad_syntax::ast::Item> = Vec::new();
    let mut seen: HashMap<String, String> = HashMap::new(); // 声明名 → 来源包
    let mut pkg_decls: HashMap<String, Vec<String>> = HashMap::new();
    let mut pkg_has_local = false; // 任一依赖包入口含本地模块 use → 走模块化路径
                                   // C12：函数体内孤儿 doc 注释（依赖包 + 主程序合并，fmt 旁路复原用）
    let mut dep_orphan_docs: Vec<(usize, usize, String)> = Vec::new();
    for pkg in &pkgs {
        let entry_path = pkg.root.join(&pkg.entry);
        let src = std::fs::read_to_string(&entry_path).map_err(|e| {
            format!(
                "E_MISSING: 读取依赖包 {} 的 {} 失败：{e}",
                pkg.name,
                entry_path.display()
            )
        })?;
        let mut prog = parse_src(&src, &format!("依赖包 {}", pkg.name), &entry_path)?;
        // 多文件包：递归收集包内全部可达声明（入口 + 本地 use 模块）
        let mut names: Vec<String> = Vec::new();
        let mut seen_files: HashSet<PathBuf> = HashSet::new();
        let local = collect_pkg_decls(&pkg.root, &entry_path, &mut seen_files, &mut names)?;
        pkg_has_local = pkg_has_local || local;
        for n in &names {
            if let Some(prev) = seen.get(n) {
                return Err(format!(
                    "E_DUP: 顶层声明 {n} 重名：依赖包 {prev} 与 {}",
                    pkg.name
                ));
            }
            seen.insert(n.clone(), pkg.name.clone());
        }
        pkg_decls.insert(pkg.name.clone(), names);
        dep_orphan_docs.append(&mut prog.orphan_docs);
        dep_items.extend(flatten_items(&prog));
    }

    // 主程序先解析：有无本地 use 决定走模块语义还是拼接语义
    let main_path = match main_override {
        Some(p) => p.to_path_buf(),
        None => manifest_dir.join(&manifest.entry),
    };
    let main_src = std::fs::read_to_string(&main_path)
        .map_err(|e| format!("E_MANIFEST: 读取入口 {} 失败：{e}", main_path.display()))?;
    let main_stem = main_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("main")
        .to_string();
    let main_prog = parse_src(&main_src, &main_stem, &main_path)?;
    let has_local = pkg_has_local
        || main_prog.items.iter().any(
            |it| matches!(it, dyad_syntax::ast::Item::Use(u) if crate::modules::is_local_use(u)),
        );

    // use 条目校验（仅主程序；`py` 走 FFI，内建前缀跳过）：
    // 包依赖保持既有 E_USE_ITEM 语义；本地文件模块（模块系统 v0）交由解析器
    for it in &main_prog.items {
        if let dyad_syntax::ast::Item::Use(u) = it {
            if u.is_py || u.path.is_empty() {
                continue;
            }
            let pkg_name = &u.path[0];
            if crate::modules::is_builtin_prefix(pkg_name) {
                continue;
            }
            if pkg_name == &manifest.name || pkg_name == &main_stem {
                continue; // 自引用（同包内 use / 指定文件即自身）宽容
            }
            match pkg_decls.get(pkg_name) {
                Some(names) => {
                    if let Some(sel) = &u.selective {
                        for item in sel {
                            if !names.contains(item) {
                                return Err(format!(
                                    "E_USE_ITEM: {pkg_name} 中没有顶层声明 {item}（可用：{}）",
                                    names.join(", ")
                                ));
                            }
                        }
                    }
                }
                None => {
                    // 不在依赖中：本地文件模块且文件存在 → 模块解析器接管，否则报旧错
                    // （基准目录用主文件所在目录：项目模式可指向子目录中的文件）
                    let base = main_path.parent().unwrap_or(manifest_dir);
                    let mut p = base.to_path_buf();
                    for seg in &u.path {
                        p.push(seg);
                    }
                    p.set_extension("dyad");
                    if !(has_local && p.exists()) {
                        return Err(format!(
                            "E_USE_ITEM: use 的包 {pkg_name} 不在 [dependencies] 中（dyad add {pkg_name}）"
                        ));
                    }
                }
            }
        }
    }

    if has_local {
        let mut inputs: Vec<crate::modules::ModuleInput> = Vec::new();
        for pkg in &pkgs {
            let entry_path = pkg.root.join(&pkg.entry);
            let src = std::fs::read_to_string(&entry_path).map_err(|e| {
                format!(
                    "E_MISSING: 读取依赖包 {} 的 {} 失败：{e}",
                    pkg.name,
                    entry_path.display()
                )
            })?;
            inputs.push(crate::modules::ModuleInput {
                name: pkg.name.clone(),
                path: entry_path,
                src,
                all_pub: true,
            });
        }
        inputs.push(crate::modules::ModuleInput {
            // 指定文件时入口模块名取文件 stem（默认入口沿用包名，保持既有语义）
            name: if main_override.is_some() {
                main_stem.clone()
            } else {
                manifest.name.clone()
            },
            path: main_path,
            src: main_src,
            all_pub: false,
        });
        let ms = crate::modules::resolve(inputs)?;
        return Ok(Project {
            manifest,
            pkgs,
            program: ms.program,
            scope: Some(ms.scope),
            module_diags: ms.diags,
            loaded: ms.files,
        });
    }

    // 主程序声明与依赖去重（依赖间已查，此处补主程序侧）
    for n in decl_names(&main_prog) {
        if let Some(prev) = seen.get(&n) {
            return Err(format!("E_DUP: 顶层声明 {n} 重名：依赖包 {prev} 与主程序"));
        }
    }

    // 扁平常量路径（无本地 use）：已加载 = 依赖入口 + 主程序；
    // D0119 在此单独检查（有本地 use 时由 modules::resolve 覆盖）
    let module_diags = crate::modules::builtin_shadow_diags(
        &main_prog,
        main_path.parent().unwrap_or(Path::new(".")),
    );
    let mut loaded: Vec<PathBuf> = pkgs.iter().map(|p| p.root.join(&p.entry)).collect();
    loaded.push(main_path);

    let mut items = dep_items;
    items.extend(flatten_items(&main_prog));
    // C12：函数体内孤儿 doc 注释跨单元合并（依赖包 + 主程序），fmt 旁路复原用
    let mut orphan_docs = main_prog.orphan_docs;
    orphan_docs.append(&mut dep_orphan_docs);
    Ok(Project {
        manifest,
        pkgs,
        program: dyad_syntax::Program { items, orphan_docs },
        scope: None,
        module_diags,
        loaded,
    })
}

/// 包内未被本次加载覆盖的 `.dyad` 源文件（递归；跳过隐藏目录/target/node_modules）。
/// 项目模式 check/test 对入口不可达模块告警（D0120）：静默跳过会造成假绿。
pub fn orphan_sources(manifest_dir: &Path, loaded: &[PathBuf]) -> Vec<PathBuf> {
    let covered: HashSet<PathBuf> = loaded
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    let mut out: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![manifest_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if name.starts_with('.') || name == "target" || name == "node_modules" {
                    continue;
                }
                stack.push(p);
            } else if p.extension().and_then(|s| s.to_str()) == Some("dyad") {
                let canon = p.canonicalize().unwrap_or_else(|_| p.clone());
                if covered.contains(&canon) {
                    continue;
                }
                // 仅含注释/空行的占位模块（如 DM3 预留 stub）不告警；
                // 解析失败仍告警（无法确认其没有测试/声明）
                let empty = std::fs::read_to_string(&p)
                    .ok()
                    .and_then(|src| dyad_syntax::parse(&src).ok())
                    .is_some_and(|prog| prog.items.is_empty());
                if !empty {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    out
}

/// `dyad new <name>`：生成项目骨架
pub fn cmd_new(name: &str) -> Result<(), String> {
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        || name.is_empty()
        || name.chars().next().unwrap().is_ascii_digit()
    {
        return Err("E_MANIFEST: 项目名须为 snake_case 且不以数字开头".into());
    }
    let dir = PathBuf::from(name);
    if dir.exists() {
        return Err(format!("E_MANIFEST: 目录 {name} 已存在"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("E_LOCK: 创建 {name} 失败：{e}"))?;
    std::fs::write(
        dir.join("dyad.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
    )
    .map_err(|e| format!("E_LOCK: 写 dyad.toml 失败：{e}"))?;
    std::fs::write(
        dir.join("main.dyad"),
        "fn main():\n    log.info(\"hello from dyad\")\n",
    )
    .map_err(|e| format!("E_LOCK: 写 main.dyad 失败：{e}"))?;
    std::fs::write(dir.join(".gitignore"), "dyad.lock\n")
        .map_err(|e| format!("E_LOCK: 写 .gitignore 失败：{e}"))?;
    println!("已创建项目 {name}（dyad.toml + main.dyad）");
    Ok(())
}

/// `dyad add <pkg>[@req]` / `--path DIR` / `--git URL [--tag TAG]`：向 [dependencies] 追加一行。
/// @req 对 registry 依赖为版本要求；对 git 依赖为 tags 枚举的版本要求（req = "…" 键）
pub fn cmd_add(project_dir: &Path, args: &[&str]) -> Result<(), String> {
    let mut pkg: Option<(String, Option<String>)> = None; // (name, req)
    let mut path_dep: Option<String> = None;
    let mut git_dep: Option<String> = None;
    let mut tag: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--path" => {
                path_dep = Some(
                    args.get(i + 1)
                        .ok_or("E_MANIFEST: --path 需要目录参数")?
                        .to_string(),
                );
                i += 2;
            }
            "--git" => {
                git_dep = Some(
                    args.get(i + 1)
                        .ok_or("E_MANIFEST: --git 需要URL参数")?
                        .to_string(),
                );
                i += 2;
            }
            "--tag" => {
                tag = Some(
                    args.get(i + 1)
                        .ok_or("E_MANIFEST: --tag 需要标签名参数")?
                        .to_string(),
                );
                i += 2;
            }
            other => {
                if pkg.is_some() {
                    return Err("E_MANIFEST: add 只接受一个包名".into());
                }
                let (n, r) = match other.split_once('@') {
                    Some((n, r)) => (n.to_string(), Some(r.to_string())),
                    None => (other.to_string(), None),
                };
                pkg = Some((n, r));
                i += 1;
            }
        }
    }
    let (name, req) =
        pkg.ok_or("E_MANIFEST: 用法 dyad add <pkg>[@req] [--path DIR | --git URL [--tag TAG]]")?;
    let hits = [path_dep.is_some(), git_dep.is_some()]
        .iter()
        .filter(|&&b| b)
        .count();
    if hits > 1 {
        return Err("E_MANIFEST: --path 与 --git 互斥".into());
    }
    if tag.is_some() && path_dep.is_some() {
        return Err("E_MANIFEST: --tag 只用于 git 依赖".into());
    }
    if let Some(r) = &req {
        if path_dep.is_some() {
            return Err("E_MANIFEST: 版本要求只用于 registry/git 依赖".into());
        }
        dyad_pkg::parse_req(r)?; // 语法预检
    }

    // 依赖行
    let line = if let Some(p) = path_dep {
        format!("{name} = {{ path = \"{p}\" }}")
    } else if let Some(g) = git_dep {
        let mut parts = vec![format!("git = \"{g}\"")];
        if let Some(t) = &tag {
            parts.push(format!("tag = \"{t}\""));
        }
        if let Some(r) = &req {
            parts.push(format!("req = \"{r}\""));
        }
        format!("{name} = {{ {} }}", parts.join(", "))
    } else {
        let r = req.unwrap_or_else(|| "*".to_string());
        format!("{name} = {{ registry = \"{r}\" }}")
    };

    // manifest 文本：[dependencies] 存在 → 插到节头后；否则追加节
    let mp = project_dir.join("dyad.toml");
    let src = std::fs::read_to_string(&mp)
        .map_err(|e| format!("E_MANIFEST: 读取 {} 失败：{e}", mp.display()))?;
    // 同名依赖已存在 → 替换（否则 TOML 重复键报错）
    let existing = dyad_pkg::parse_manifest(&src)?;
    if existing.deps.iter().any(|d| d.name == name) {
        return Err(format!("E_MANIFEST: 依赖 {name} 已存在（先手工移除再加）"));
    }
    let new_src = if let Some(pos) = src.find("[dependencies]") {
        let after = pos + "[dependencies]".len();
        format!(
            "{}\n{}\n{}",
            &src[..after],
            line,
            &src[after..].trim_start_matches('\n')
        )
    } else {
        format!("{}\n[dependencies]\n{}\n", src.trim_end(), line)
    };
    dyad_pkg::parse_manifest(&new_src)?; // 回读校验
    std::fs::write(&mp, new_src).map_err(|e| format!("E_LOCK: 写 {} 失败：{e}", mp.display()))?;
    println!("已添加依赖 {name}（dyad.lock 将在下次 build/run 时更新）");
    Ok(())
}

/// 递归拷贝目录（exclude 为顶层条目名）
fn copy_dir_filtered(src: &Path, dest: &Path, exclude: &[&str]) -> Result<usize, String> {
    let mut copied = 0usize;
    let entries = std::fs::read_dir(src)
        .map_err(|e| format!("E_PUBLISH: 读取 {} 失败：{e}", src.display()))?;
    std::fs::create_dir_all(dest)
        .map_err(|e| format!("E_PUBLISH: 创建 {} 失败：{e}", dest.display()))?;
    for ent in entries.flatten() {
        let p = ent.path();
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if exclude.contains(&fname) {
            continue;
        }
        let q = dest.join(fname);
        if p.is_dir() {
            copied += copy_dir_filtered(&p, &q, &[])?;
        } else if p.is_file() {
            std::fs::copy(&p, &q)
                .map_err(|e| format!("E_PUBLISH: 拷贝 {} 失败：{e}", p.display()))?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// 从源文本剥掉顶层 `fn test_*`（含紧邻的 `##` 文档注释）：`dyad publish --strip-tests`
/// 用。Dyad 顶层项从列 0 开始，函数体缩进；因此遇到下一个列 0 非空行即测试函数结束。
/// 仅做语法形状剥离（不解析 AST），保持其余文本原样（含空行/注释/字符串）。
pub fn strip_test_fns(src: &str) -> String {
    let lines: Vec<&str> = src.split_inclusive('\n').collect();
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
    let is_test_fn = |line: &str| {
        let l = line.trim_end_matches(['\r', '\n']);
        let rest = l.strip_prefix("pub ").unwrap_or(l);
        rest.strip_prefix("fn test_")
            .map(|after| {
                after
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_alphanumeric() || c == '_')
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    };
    let is_top_level = |line: &str| {
        let l = line.trim_end_matches(['\r', '\n']);
        !l.is_empty() && !l.starts_with([' ', '\t'])
    };
    let mut i = 0;
    while i < lines.len() {
        if is_top_level(lines[i]) && is_test_fn(lines[i]) {
            // 回退移除紧邻的文档注释（属于该测试函数）
            while matches!(out.last(), Some(l) if l.starts_with("##")) {
                out.pop();
            }
            i += 1;
            // 跳过缩进函数体与空行，直到下一个顶层行
            while i < lines.len() {
                let l = lines[i].trim_end_matches(['\r', '\n']);
                if l.trim().is_empty() || l.starts_with([' ', '\t']) {
                    i += 1;
                } else {
                    break;
                }
            }
            continue;
        }
        out.push(lines[i]);
        i += 1;
    }
    out.concat()
}

/// 递归剥离目录下全部 `.dyad` 文件的顶层 `fn test_*`，返回被改写的文件数
fn strip_tests_in_dir(dir: &Path) -> Result<usize, String> {
    let mut changed = 0usize;
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("E_PUBLISH: 读取 {} 失败：{e}", dir.display()))?;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            changed += strip_tests_in_dir(&p)?;
        } else if p.extension().and_then(|s| s.to_str()) == Some("dyad") {
            let src = std::fs::read_to_string(&p)
                .map_err(|e| format!("E_PUBLISH: 读取 {} 失败：{e}", p.display()))?;
            let stripped = strip_test_fns(&src);
            if stripped != src {
                std::fs::write(&p, stripped)
                    .map_err(|e| format!("E_PUBLISH: 写 {} 失败：{e}", p.display()))?;
                changed += 1;
            }
        }
    }
    Ok(changed)
}

/// `dyad publish [dir] [--strip-tests]`（docs/包管理_v0.md §4 收口）：校验 → 全量检查 →
/// 拷入本地 registry `<name>/<version>/`（不允许覆盖）→ 写哈希 sidecar `<version>.sha256`。
/// `--strip-tests`：发布副本剥掉顶层 `fn test_*`（测试与发布产物分离，T-DM4-02）。
pub fn cmd_publish(dir_arg: &str, strip_tests: bool) -> Result<(), String> {
    let mdir = find_manifest_dir(Path::new(dir_arg))
        .ok_or("E_PUBLISH: 未找到 dyad.toml（dyad publish [dir]）")?;
    let manifest = dyad_pkg::manifest::load_manifest(&mdir)?;
    if manifest.name.is_empty()
        || !manifest
            .name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        || manifest
            .name
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(true)
    {
        return Err(format!(
            "E_PUBLISH: 包名 {} 须为 snake_case 且不以数字开头",
            manifest.name
        ));
    }

    // 发布前质量门：解析依赖 + 拼接 + 全量类型检查（与 dyad build 同管线）
    let p = load_project(&mdir)?;
    let entry = mdir.join(&p.manifest.entry);
    if !entry.is_file() {
        return Err(format!(
            "E_PUBLISH: 入口 {} 不存在（dyad.toml entry）",
            entry.display()
        ));
    }
    let dyi = dyad_syntax::dyi::registry_for_source(&entry);
    let tdiags = check_project(&p, &dyi);
    if tdiags
        .iter()
        .any(|d| matches!(d.severity, dyad_diagnostics::Severity::Error))
    {
        let out = tdiags
            .iter()
            .map(|d| d.render())
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!("E_PUBLISH: 类型检查未通过：\n{out}"));
    }
    // 仅提示级（如 D0110）不阻断发布
    for d in &tdiags {
        println!("{}", d.render());
    }
    // path 依赖不随包发布 → 提示
    for dep in &manifest.deps {
        if matches!(dep.source, dyad_pkg::DepSource::Path(_)) {
            eprintln!(
                "提示：path 依赖 {} 不会随包发布，消费者需自行提供",
                dep.name
            );
        }
    }

    // 拷入 registry（目标已存在 → 拒绝覆盖）
    let ver = manifest.version.to_string();
    let pkg_root = dyad_pkg::registry::registry_dir().join(&manifest.name);
    let dest = pkg_root.join(&ver);
    if dest.exists() {
        return Err(format!(
            "E_PUBLISH: registry 中已存在 {}@{ver}（不允许覆盖；新版本请先改 dyad.toml version）",
            manifest.name
        ));
    }
    std::fs::create_dir_all(&pkg_root)
        .map_err(|e| format!("E_PUBLISH: 创建 {} 失败：{e}", pkg_root.display()))?;
    let n_files = copy_dir_filtered(&mdir, &dest, &[".git", "dyad.lock"])?;
    let mut stripped_files = 0usize;
    if strip_tests {
        stripped_files = strip_tests_in_dir(&dest)?;
    }
    // 哈希针对发布副本（含 --strip-tests 后的内容），消费方校验口径一致
    let hash = dyad_pkg::hash::dir_hash(&dest, &[".git", "dyad.lock"])?;
    std::fs::write(pkg_root.join(format!("{ver}.sha256")), &hash)
        .map_err(|e| format!("E_PUBLISH: 写哈希 sidecar 失败：{e}"))?;
    let strip_note = if strip_tests {
        format!("，已剥离测试（{stripped_files} 个文件）")
    } else {
        String::new()
    };
    println!(
        "已发布 {}@{ver} → {}（{n_files} 个文件{strip_note}，sha256:{hash}）；\n依赖方：dyad add {}@\"{}\"",
        manifest.name,
        dest.display(),
        manifest.name,
        ver
    );
    Ok(())
}
