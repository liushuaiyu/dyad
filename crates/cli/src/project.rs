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

fn parse_src(src: &str, what: &str) -> Result<dyad_syntax::Program, String> {
    dyad_syntax::parse(src).map_err(|e| {
        let d = e.to_diagnostic();
        format!("E_USE_ITEM 语法：{what} 解析失败：\n{}", d.render())
    })
}

/// 拼接前剥掉非 py 的 use 行：声明已扁平化，use 行若保留会被 checker 登记
/// 为外部符号（未知类型），遮蔽真实声明（E_USE_ITEM 校验在拼接前单独做）
fn flatten_items(prog: dyad_syntax::Program) -> Vec<dyad_syntax::ast::Item> {
    prog.items
        .into_iter()
        .filter(|it| match it {
            dyad_syntax::ast::Item::Use(u) => u.is_py,
            _ => true,
        })
        .collect()
}

/// 加载项目：解析依赖图 → 逐包拼接 → 主程序 use 条目校验 → 合成完整 Program
pub fn load_project(manifest_dir: &Path) -> Result<Project, String> {
    let (manifest, pkgs, _) = dyad_pkg::resolve_project(manifest_dir)?;

    let mut items: Vec<dyad_syntax::ast::Item> = Vec::new();
    let mut seen: HashMap<String, String> = HashMap::new(); // 声明名 → 来源包
    let mut pkg_decls: HashMap<String, Vec<String>> = HashMap::new();

    for pkg in &pkgs {
        let entry_path = pkg.root.join(&pkg.entry);
        let src = std::fs::read_to_string(&entry_path)
            .map_err(|e| format!("E_MISSING: 读取依赖包 {} 的 {} 失败：{e}", pkg.name, entry_path.display()))?;
        let prog = parse_src(&src, &format!("依赖包 {}", pkg.name))?;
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
        items.extend(flatten_items(prog));
    }

    // 主程序
    let main_path = manifest_dir.join(&manifest.entry);
    let main_src = std::fs::read_to_string(&main_path)
        .map_err(|e| format!("E_MANIFEST: 读取入口 {} 失败：{e}", main_path.display()))?;
    let main_prog = parse_src(&main_src, &manifest.entry)?;

    // 主程序声明与依赖去重（依赖间已查，此处补主程序侧）
    for n in decl_names(&main_prog) {
        if let Some(prev) = seen.get(&n) {
            return Err(format!(
                "E_DUP: 顶层声明 {n} 重名：依赖包 {prev} 与主程序"
            ));
        }
    }

    // use 条目校验（仅主程序；`py` 走 FFI，内建前缀跳过）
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
            let names = pkg_decls.get(pkg_name).ok_or_else(|| {
                format!(
                    "E_USE_ITEM: use 的包 {pkg_name} 不在 [dependencies] 中（dyad add {pkg_name}）"
                )
            })?;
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
    }

    items.extend(flatten_items(main_prog));
    Ok(Project { manifest, pkgs, program: dyad_syntax::Program { items } })
}

/// `dyad new <name>`：生成项目骨架
pub fn cmd_new(name: &str) -> Result<(), String> {
    if !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        || name.is_empty()
        || name.chars().next().unwrap().is_ascii_digit()
    {
        return Err("E_MANIFEST: 项目名须为 snake_case 且不以数字开头".into());
    }
    let dir = PathBuf::from(name);
    if dir.exists() {
        return Err(format!("E_MANIFEST: 目录 {name} 已存在"));
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("E_LOCK: 创建 {name} 失败：{e}"))?;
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

/// `dyad add <pkg>[@req]` / `--path DIR` / `--git URL`：向 [dependencies] 追加一行
pub fn cmd_add(project_dir: &Path, args: &[&str]) -> Result<(), String> {
    let mut pkg: Option<(String, Option<String>)> = None; // (name, req)
    let mut path_dep: Option<String> = None;
    let mut git_dep: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--path" => {
                path_dep = Some(args.get(i + 1).ok_or("E_MANIFEST: --path 需要目录参数")?.to_string());
                i += 2;
            }
            "--git" => {
                git_dep = Some(args.get(i + 1).ok_or("E_MANIFEST: --git 需要URL参数")?.to_string());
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
    let (name, req) = pkg.ok_or("E_MANIFEST: 用法 dyad add <pkg>[@req] [--path DIR | --git URL]")?;
    let hits = [path_dep.is_some(), git_dep.is_some()].iter().filter(|&&b| b).count();
    if hits > 1 {
        return Err("E_MANIFEST: --path 与 --git 互斥".into());
    }
    if let Some(r) = &req {
        if path_dep.is_some() || git_dep.is_some() {
            return Err("E_MANIFEST: 版本要求只用于 registry 依赖".into());
        }
        dyad_pkg::parse_req(r)?; // 语法预检
    }

    // 依赖行
    let line = if let Some(p) = path_dep {
        format!("{name} = {{ path = \"{p}\" }}")
    } else if let Some(g) = git_dep {
        format!("{name} = {{ git = \"{g}\" }}")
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
        format!("{}\n{}\n{}", &src[..after], line, &src[after..].trim_start_matches('\n'))
    } else {
        format!("{}\n[dependencies]\n{}\n", src.trim_end(), line)
    };
    dyad_pkg::parse_manifest(&new_src)?; // 回读校验
    std::fs::write(&mp, new_src)
        .map_err(|e| format!("E_LOCK: 写 {} 失败：{e}", mp.display()))?;
    println!("已添加依赖 {name}（dyad.lock 将在下次 build/run 时更新）");
    Ok(())
}
