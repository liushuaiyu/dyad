//! 依赖解析器（docs/包管理_v0.md §3/§4/§6）
//!
//! 流程：manifest → 锁快速路径（registry 版本钉住）→ 递归定位（DFS 拓扑序，依赖在前）
//! → 冲突/环检查 → 写 dyad.lock。

use crate::lock::{write_lock, LockEntry};
use crate::manifest::{load_manifest, DepSource, Manifest};
use crate::registry::registry_dir;
use crate::semver::Version;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// 解析后的依赖包（拓扑序，依赖在前；不含主项目自身）。
/// hash：registry 包的内容哈希 hex（锁文件 provenance；path/git 为 None）
#[derive(Debug, Clone)]
pub struct ResolvedPkg {
    pub name: String,
    pub version: Version,
    pub source: String, // registry | git | path
    pub hash: Option<String>,
    pub root: PathBuf,
    pub entry: String,
}

/// registry 定位：优先锁文件钉住的版本，否则取满足 req 的最高版本
fn locate_registry_pinned(
    name: &str,
    req: &crate::semver::Req,
    pinned: Option<&Version>,
) -> Result<(Version, PathBuf), String> {
    let pkg_dir = registry_dir().join(name);
    let entries = std::fs::read_dir(&pkg_dir).map_err(|e| {
        format!(
            "E_MISSING: registry 中找不到包 {name}（{}）：{e}",
            pkg_dir.display()
        )
    })?;
    let mut best: Option<(Version, PathBuf)> = None;
    let mut pinned_hit: Option<(Version, PathBuf)> = None;
    for ent in entries.flatten() {
        let vp = ent.path();
        let ver_name = match vp.file_name().and_then(|s| s.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        let ver = match crate::semver::parse_version(&ver_name) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if !req.matches(&ver) {
            continue;
        }
        if best.as_ref().map(|(b, _)| ver > *b).unwrap_or(true) {
            best = Some((ver.clone(), vp.clone()));
        }
        if pinned.map(|p| p == &ver).unwrap_or(false) {
            pinned_hit = Some((ver, vp));
        }
    }
    // 锁钉住且在 registry 中仍存在 → 用钉住版本；否则回退最高版本
    if let Some(hit) = pinned_hit {
        return Ok(hit);
    }
    best.ok_or_else(|| format!("E_MISSING: registry 中没有满足 {req:?} 的 {name}"))
}

/// registry 定位 + 哈希校验（sidecar 存在则比对；返回实际哈希供锁记录）
fn locate_registry_verified(
    name: &str,
    req: &crate::semver::Req,
    pinned: Option<&Version>,
) -> Result<(Version, PathBuf, String), String> {
    let (ver, root) = locate_registry_pinned(name, req, pinned)?;
    let hash = crate::hash::verify_registry_hash(name, &ver.to_string(), &root)?;
    Ok((ver, root, hash))
}

/// 解析整个依赖图（不含主项目），返回拓扑序包列表
fn resolve_graph(
    root_manifest: &Manifest,
    base_dir: &Path,
    locked: &HashMap<String, Version>,
) -> Result<Vec<ResolvedPkg>, String> {
    let mut order: Vec<ResolvedPkg> = Vec::new();
    let mut resolved: HashMap<String, Version> = HashMap::new();
    let mut visiting: Vec<String> = Vec::new();

    fn visit(
        name: &str,
        source: &DepSource,
        base: &Path,
        order: &mut Vec<ResolvedPkg>,
        resolved: &mut HashMap<String, Version>,
        visiting: &mut Vec<String>,
        locked: &HashMap<String, Version>,
    ) -> Result<(), String> {
        if let Some(prev) = resolved.get(name) {
            // 已解析：校验 req 兼容（registry 有版本要求；path/git 无 req 直接复用）
            if let DepSource::Registry { req } = source {
                if !req.matches(prev) {
                    return Err(format!(
                        "E_CONFLICT: 包 {name} 已解析为 {prev}，不满足 {req:?}"
                    ));
                }
            }
            return Ok(());
        }
        if visiting.iter().any(|n| n == name) {
            return Err(format!(
                "E_CYCLE: 依赖环：{} → {}",
                visiting.join(" → "),
                name
            ));
        }
        // 定位
        let (loc, src_kind, hash): (crate::registry::DepLocation, &str, Option<String>) =
            match source {
                DepSource::Path(p) => {
                    let root = base
                        .join(p)
                        .canonicalize()
                        .map_err(|e| format!("E_MISSING: 路径依赖 {name} 不存在：{e}"))?;
                    let m = load_manifest(&root)?;
                    if m.name != name {
                        return Err(format!(
                            "E_MANIFEST: 路径依赖 {name} 的 dyad.toml 包名为 {}",
                            m.name
                        ));
                    }
                    (
                        crate::registry::DepLocation { root, manifest: m },
                        "path",
                        None,
                    )
                }
                DepSource::Git { .. } => {
                    let loc = crate::registry::locate_dep(name, source, base)?;
                    (loc, "git", None)
                }
                DepSource::Registry { req } => {
                    // 锁钉住的版本仍满足 req 且存在于 registry → 用钉住版本；否则取最高。
                    // 定位后哈希校验（sidecar 缺失放行，篡改 → E_HASH）
                    let (_ver, root, h) = locate_registry_verified(name, req, locked.get(name))?;
                    let m = load_manifest(&root)?;
                    (
                        crate::registry::DepLocation { root, manifest: m },
                        "registry",
                        Some(h),
                    )
                }
            };
        let ver = loc.manifest.version.clone();
        // 同名不同版本冲突（v0 不支持菱形多版本）
        if let Some(prev) = resolved.get(name) {
            if *prev != ver {
                return Err(format!(
                    "E_CONFLICT: 包 {name} 被解析到两个版本：{prev} 与 {ver}"
                ));
            }
            return Ok(());
        }
        visiting.push(name.to_string());
        // 深依赖先解析（依赖在前）
        for d in &loc.manifest.deps {
            visit(
                &d.name, &d.source, &loc.root, order, resolved, visiting, locked,
            )?;
        }
        visiting.pop();
        resolved.insert(name.to_string(), ver.clone());
        order.push(ResolvedPkg {
            name: name.to_string(),
            version: ver,
            source: src_kind.to_string(),
            hash,
            root: loc.root,
            entry: loc.manifest.entry.clone(),
        });
        Ok(())
    }

    for d in &root_manifest.deps {
        visit(
            &d.name,
            &d.source,
            base_dir,
            &mut order,
            &mut resolved,
            &mut visiting,
            locked,
        )?;
    }
    Ok(order)
}

/// 锁快速路径判定：顶层依赖集合与锁一致（同名 + 同 source 种类 + registry 版本满足 req）
fn lock_usable(m: &Manifest, lock: &[LockEntry]) -> bool {
    if m.deps.is_empty() {
        return lock.is_empty();
    }
    for dep in &m.deps {
        let want_kind = match &dep.source {
            DepSource::Path(_) => "path",
            DepSource::Git { .. } => "git",
            DepSource::Registry { .. } => "registry",
        };
        let hit = lock.iter().find(|e| e.name == dep.name);
        match hit {
            Some(e) if e.source == want_kind => {
                if let DepSource::Registry { req } = &dep.source {
                    match crate::semver::parse_version(&e.version) {
                        Ok(v) if req.matches(&v) => {}
                        _ => return false,
                    }
                }
            }
            _ => return false,
        }
    }
    true
}

/// 解析项目（project_dir 含 dyad.toml）：返回 manifest + 拓扑序依赖 + 是否重写了锁
pub fn resolve_project(project_dir: &Path) -> Result<(Manifest, Vec<ResolvedPkg>, bool), String> {
    let manifest = load_manifest(project_dir)?;
    let lock_path = project_dir.join("dyad.lock");
    let locked: HashMap<String, Version> = crate::lock::read_lock(&lock_path)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| {
            crate::semver::parse_version(&e.version)
                .ok()
                .map(|v| (e.name, v))
        })
        .collect();

    // 锁快速路径：仅当顶层依赖集合与锁一致时信任锁钉住的版本（深依赖仍走确定性解析）
    let lock_ok = crate::lock::read_lock(&lock_path)
        .map(|entries| lock_usable(&manifest, &entries))
        .unwrap_or(false);
    let effective_locked: HashMap<String, Version> = if lock_ok { locked } else { HashMap::new() };

    let pkgs = resolve_graph(&manifest, project_dir, &effective_locked)?;

    // 写锁（含 path 依赖的落点提示；registry 包记录内容哈希）
    let entries: Vec<LockEntry> = pkgs
        .iter()
        .map(|p| LockEntry {
            name: p.name.clone(),
            version: p.version.to_string(),
            source: p.source.clone(),
            hash: p.hash.clone(),
        })
        .collect();
    let rewrote = write_lock(&lock_path, &entries)?;
    Ok((manifest, pkgs, rewrote))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semver::v;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dyad-res-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_pkg(root: &Path, name: &str, ver: &str, deps: &[(&str, &str)]) {
        std::fs::create_dir_all(root).unwrap();
        let mut toml_src = format!("[package]\nname = \"{name}\"\nversion = \"{ver}\"\n");
        if !deps.is_empty() {
            toml_src.push_str("\n[dependencies]\n");
            for (n, s) in deps {
                toml_src.push_str(&format!("{n} = {{ registry = \"{s}\" }}\n"));
            }
        }
        std::fs::write(root.join("dyad.toml"), toml_src).unwrap();
        std::fs::write(root.join("main.dyad"), "fn main():\n    return\n").unwrap();
    }

    /// registry 测试包工厂：返回 manifest 依赖表片段
    fn reg_dep(name: &str, req: &str) -> String {
        format!("{name} = {{ registry = \"{req}\" }}")
    }

    #[test]
    fn resolve_chain_toposort_and_lock() {
        let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tmpdir("chain");
        // registry: lib-0.2.0 依赖 base ^0.1；base-0.1.2 / 0.1.9
        let reg = tmp.join("registry");
        std::fs::create_dir_all(reg.join("lib").join("0.2.0")).unwrap();
        write_pkg(
            &reg.join("lib").join("0.2.0"),
            "lib",
            "0.2.0",
            &[("base", "0.1")],
        );
        std::fs::create_dir_all(reg.join("base").join("0.1.2")).unwrap();
        write_pkg(&reg.join("base").join("0.1.2"), "base", "0.1.2", &[]);
        std::fs::create_dir_all(reg.join("base").join("0.1.9")).unwrap();
        write_pkg(&reg.join("base").join("0.1.9"), "base", "0.1.9", &[]);
        std::env::set_var("DYAD_REGISTRY", &reg);

        // 主项目 lib ^0.2
        let app = tmp.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(
            app.join("dyad.toml"),
            format!(
                "[package]\nname=\"app\"\nversion=\"0.1.0\"\n\n[dependencies]\n{}\n",
                reg_dep("lib", "0.2")
            ),
        )
        .unwrap();
        std::fs::write(app.join("main.dyad"), "fn main():\n    return\n").unwrap();

        let (m, pkgs, rewrote) = resolve_project(&app).unwrap();
        assert_eq!(m.name, "app");
        assert_eq!(pkgs.len(), 2);
        // 拓扑序：base 在 lib 前
        assert_eq!(pkgs[0].name, "base");
        assert_eq!(pkgs[0].version, v(0, 1, 9)); // 取最高
        assert_eq!(pkgs[1].name, "lib");
        assert!(rewrote);
        // 锁文件已写
        let lock = crate::lock::read_lock(&app.join("dyad.lock")).unwrap();
        assert_eq!(lock.len(), 2);

        // 二次解析走锁快速路径：新版本出现也不升级
        std::fs::create_dir_all(reg.join("base").join("0.1.10")).unwrap();
        write_pkg(&reg.join("base").join("0.1.10"), "base", "0.1.10", &[]);
        let (_, pkgs2, rewrote2) = resolve_project(&app).unwrap();
        assert_eq!(pkgs2[0].version, v(0, 1, 9), "锁钉住 0.1.9 不应升级");
        assert!(!rewrote2, "锁内容不变不重写");
        std::env::remove_var("DYAD_REGISTRY");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_conflict_and_cycle_and_missing() {
        let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tmpdir("bad");
        let reg = tmp.join("registry");
        // a 依赖 base ^0.1，b 依赖 base ^0.9（交集为空 → E_CONFLICT via E_MISSING 之一）
        std::fs::create_dir_all(reg.join("a").join("0.1.0")).unwrap();
        write_pkg(
            &reg.join("a").join("0.1.0"),
            "a",
            "0.1.0",
            &[("base", "0.1")],
        );
        std::fs::create_dir_all(reg.join("b").join("0.1.0")).unwrap();
        write_pkg(
            &reg.join("b").join("0.1.0"),
            "b",
            "0.1.0",
            &[("base", "0.9")],
        );
        std::fs::create_dir_all(reg.join("base").join("0.1.0")).unwrap();
        write_pkg(&reg.join("base").join("0.1.0"), "base", "0.1.0", &[]);
        // 自环 c → c
        std::fs::create_dir_all(reg.join("c").join("0.1.0")).unwrap();
        write_pkg(&reg.join("c").join("0.1.0"), "c", "0.1.0", &[("c", "0.1")]);
        std::env::set_var("DYAD_REGISTRY", &reg);

        // 冲突：base ^0.1 与 ^0.9 → c 不存在 0.9 → E_MISSING（req 交集为空的表现形式）
        let app = tmp.join("app-conflict");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(
            app.join("dyad.toml"),
            format!(
                "[package]\nname=\"app\"\nversion=\"0.1.0\"\n\n[dependencies]\n{}\n{}\n",
                reg_dep("a", "0.1"),
                reg_dep("b", "0.1")
            ),
        )
        .unwrap();
        std::fs::write(app.join("main.dyad"), "fn main():\n    return\n").unwrap();
        let err = resolve_project(&app).unwrap_err();
        assert!(
            err.starts_with("E_MISSING") || err.starts_with("E_CONFLICT"),
            "{err}"
        );

        // 环
        let app2 = tmp.join("app-cycle");
        std::fs::create_dir_all(&app2).unwrap();
        std::fs::write(
            app2.join("dyad.toml"),
            format!(
                "[package]\nname=\"app\"\nversion=\"0.1.0\"\n\n[dependencies]\n{}\n",
                reg_dep("c", "0.1")
            ),
        )
        .unwrap();
        std::fs::write(app2.join("main.dyad"), "fn main():\n    return\n").unwrap();
        let err = resolve_project(&app2).unwrap_err();
        assert!(err.starts_with("E_CYCLE"), "{err}");

        // 缺包
        let app3 = tmp.join("app-missing");
        std::fs::create_dir_all(&app3).unwrap();
        std::fs::write(
            app3.join("dyad.toml"),
            format!(
                "[package]\nname=\"app\"\nversion=\"0.1.0\"\n\n[dependencies]\n{}\n",
                reg_dep("ghost", "0.1")
            ),
        )
        .unwrap();
        std::fs::write(app3.join("main.dyad"), "fn main():\n    return\n").unwrap();
        let err = resolve_project(&app3).unwrap_err();
        assert!(err.starts_with("E_MISSING"), "{err}");

        std::env::remove_var("DYAD_REGISTRY");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn path_dep_graph() {
        let tmp = tmpdir("pathgraph");
        let util = tmp.join("util");
        write_pkg(&util, "util", "0.2.0", &[]);
        let app = tmp.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(
            app.join("dyad.toml"),
            "[package]\nname=\"app\"\nversion=\"0.1.0\"\n\n[dependencies]\nutil = { path = \"../util\" }\n",
        )
        .unwrap();
        std::fs::write(app.join("main.dyad"), "fn main():\n    return\n").unwrap();
        let (_, pkgs, _) = resolve_project(&app).unwrap();
        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].name, "util");
        assert_eq!(pkgs[0].source, "path");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
