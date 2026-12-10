//! 包管理项目模式（docs/包管理_v0.md §5/§6）
//!
//! 依赖语义 = 拼接：依赖包 entry 顶层声明拼进主程序（拓扑序，依赖在前），
//! 统一 check / compile / run，三端零改动。
//! use 条目校验：主程序 `use <pkg>.{item}` 的 pkg 须在依赖图或内建前缀中，
//! item 须在该包顶层声明中。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// 内建两段路径前缀（use 行不按包名校验）
const BUILTIN_PREFIXES: &[&str] = &["log", "env", "fs", "csv", "json", "zip"];

/// 从 start（文件或目录）向上找含 dyad.toml 的目录
pub fn find_manifest_dir(start: &Path) -> Option<PathBuf> {
    let mut dir = if start.is_dir() {
        start.to_path_buf()
    } else {
        start.parent()?.to_path_buf()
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
    /// 模块层诊断（D0115 未导出等）
    pub module_diags: Vec<dyad_diagnostics::Diagnostic>,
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

pub fn load_project(manifest_dir: &Path) -> Result<Project, String> {
    let (manifest, pkgs, _) = dyad_pkg::resolve_project(manifest_dir)?;

    // 依赖包先载入：拼接用 items，校验用 pkg_decls（两种模式共用）
    let mut dep_items: Vec<dyad_syntax::ast::Item> = Vec::new();
    let mut seen: HashMap<String, String> = HashMap::new(); // 声明名 → 来源包
    let mut pkg_decls: HashMap<String, Vec<String>> = HashMap::new();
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
        let names = decl_names(&prog);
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
    let main_path = manifest_dir.join(&manifest.entry);
    let main_src = std::fs::read_to_string(&main_path)
        .map_err(|e| format!("E_MANIFEST: 读取入口 {} 失败：{e}", main_path.display()))?;
    let main_prog = parse_src(&main_src, &manifest.entry, &main_path)?;
    let has_local = main_prog
        .items
        .iter()
        .any(|it| matches!(it, dyad_syntax::ast::Item::Use(u) if crate::modules::is_local_use(u)));

    // use 条目校验（仅主程序；`py` 走 FFI，内建前缀跳过）：
    // 包依赖保持既有 E_USE_ITEM 语义；本地文件模块（模块系统 v0）交由解析器
    for it in &main_prog.items {
        if let dyad_syntax::ast::Item::Use(u) = it {
            if u.is_py || u.path.is_empty() {
                continue;
            }
            let pkg_name = &u.path[0];
            if BUILTIN_PREFIXES.contains(&pkg_name.as_str()) {
                continue;
            }
            if pkg_name == &manifest.name {
                continue; // 自引用（同包内 use）宽容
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
                    let mut p = manifest_dir.to_path_buf();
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
            name: manifest.name.clone(),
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
        });
    }

    // 主程序声明与依赖去重（依赖间已查，此处补主程序侧）
    for n in decl_names(&main_prog) {
        if let Some(prev) = seen.get(&n) {
            return Err(format!("E_DUP: 顶层声明 {n} 重名：依赖包 {prev} 与主程序"));
        }
    }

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
        module_diags: Vec::new(),
    })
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

/// `dyad publish [dir]`（docs/包管理_v0.md §4 收口）：校验 → 全量检查 →
/// 拷入本地 registry `<name>/<version>/`（不允许覆盖）→ 写哈希 sidecar `<version>.sha256`
pub fn cmd_publish(dir_arg: &str) -> Result<(), String> {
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
    let hash = dyad_pkg::hash::dir_hash(&mdir, &[".git", "dyad.lock"])?;
    let n_files = copy_dir_filtered(&mdir, &dest, &[".git", "dyad.lock"])?;
    std::fs::write(pkg_root.join(format!("{ver}.sha256")), &hash)
        .map_err(|e| format!("E_PUBLISH: 写哈希 sidecar 失败：{e}"))?;
    println!(
        "已发布 {}@{ver} → {}（{n_files} 个文件，sha256:{hash}）；\n依赖方：dyad add {}@\"{}\"",
        manifest.name,
        dest.display(),
        manifest.name,
        ver
    );
    Ok(())
}
