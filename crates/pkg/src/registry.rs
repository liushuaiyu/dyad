//! 依赖来源 → 本地目录定位（docs/包管理_v0.md §4）
//!
//! path 依赖直接用；registry 依赖查本地目录取满足 req 的最高版本；
//! git 依赖 clone --depth 1 到缓存（存在则跳过）。环境变量 DYAD_REGISTRY / DYAD_CACHE
//! 可覆盖默认目录（测试用）。

use crate::manifest::{load_manifest, DepSource, Manifest};
use crate::semver::{Req, Version};
use std::path::{Path, PathBuf};

/// 一个依赖包解析后的本地落点
#[derive(Debug, Clone)]
pub struct DepLocation {
    pub root: PathBuf,
    pub manifest: Manifest,
}

pub fn registry_dir() -> PathBuf {
    match std::env::var("DYAD_REGISTRY") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => dyad_home().join("registry"),
    }
}

pub fn cache_dir() -> PathBuf {
    match std::env::var("DYAD_CACHE") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => dyad_home().join("cache"),
    }
}

fn dyad_home() -> PathBuf {
    let base = std::env::var("DYAD_HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    Path::new(&base).join(".dyad")
}

/// 稳定哈希（DefaultHasher 固定密钥，跨进程一致），用于 git 缓存目录名
fn stable_hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// 定位一个依赖（不动锁文件，不做深依赖展开——那是 resolve 的职责）
pub fn locate_dep(
    name: &str,
    source: &DepSource,
    base_dir: &Path,
) -> Result<DepLocation, String> {
    match source {
        DepSource::Path(p) => {
            let root = base_dir.join(p);
            let root = root
                .canonicalize()
                .map_err(|e| format!("E_MISSING: 路径依赖 {name}（{}）不存在：{e}", root.display()))?;
            let manifest = load_manifest(&root)?;
            Ok(DepLocation { root, manifest })
        }
        DepSource::Registry { req } => {
            let pkg_dir = registry_dir().join(name);
            let mut best: Option<(Version, PathBuf)> = None;
            let entries = std::fs::read_dir(&pkg_dir)
                .map_err(|e| format!("E_MISSING: registry 中找不到包 {name}（{}）：{e}", pkg_dir.display()))?;
            for ent in entries.flatten() {
                let vp = ent.path();
                let ver_name = match vp.file_name().and_then(|s| s.to_str()) {
                    Some(n) => n.to_string(),
                    None => continue,
                };
                let ver = match crate::semver::parse_version(&ver_name) {
                    Ok(v) => v,
                    Err(_) => continue, // 非版本目录跳过
                };
                if req.matches(&ver) && best.as_ref().map(|(b, _)| ver > *b).unwrap_or(true) {
                    best = Some((ver, vp));
                }
            }
            let (ver, root) =
                best.ok_or_else(|| format!("E_MISSING: registry 中没有满足 {req:?} 的 {name}"))?;
            let manifest = load_manifest(&root)?;
            if manifest.name != name {
                return Err(format!(
                    "E_MANIFEST: registry 包 {name}/{} 的 dyad.toml 名为 {}",
                    ver, manifest.name
                ));
            }
            Ok(DepLocation { root, manifest })
        }
        DepSource::Git(url) => {
            let dir = cache_dir().join("git").join(format!(
                "{}-{:016x}",
                name,
                stable_hash(url)
            ));
            if !dir.exists() {
                std::fs::create_dir_all(&dir)
                    .map_err(|e| format!("E_MISSING: 无法创建 git 缓存目录：{e}"))?;
                let out = std::process::Command::new("git")
                    .args(["clone", "--depth", "1", url, dir.to_string_lossy().as_ref()])
                    .output()
                    .map_err(|e| format!("E_MISSING: git 不可用：{e}"))?;
                if !out.status.success() {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(format!(
                        "E_MISSING: git clone {url} 失败：{}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
            }
            let manifest = load_manifest(&dir)?;
            Ok(DepLocation { root: dir, manifest })
        }
    }
}

/// req 满足性检查（锁文件快速路径用）
pub fn req_satisfied(req: &Req, version: &Version) -> bool {
    req.matches(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semver::v;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "dyad-pkg-test-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_pkg(root: &Path, name: &str, ver: &str) {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(
            root.join("dyad.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"{ver}\"\n"),
        )
        .unwrap();
        std::fs::write(root.join("main.dyad"), "fn main():\n    return\n").unwrap();
    }

    #[test]
    fn path_dep_locates() {
        let tmp = tmpdir("path");
        let dep = tmp.join("appdb");
        write_pkg(&dep, "appdb", "0.1.0");
        let loc = locate_dep("appdb", &DepSource::Path("../appdb".into()), &tmp.join("app")).unwrap();
        assert_eq!(loc.manifest.name, "appdb");
        assert_eq!(loc.manifest.version.major, 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn path_dep_missing_is_e_missing() {
        let tmp = tmpdir("path-miss");
        std::fs::create_dir_all(tmp.join("app")).unwrap();
        let err = locate_dep("appdb", &DepSource::Path("../appdb".into()), &tmp.join("app"))
            .unwrap_err();
        assert!(err.starts_with("E_MISSING"), "{err}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn registry_pick_missing_and_mismatch() {
        let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tmpdir("reg");
        let reg = tmp.join("registry").join("appdb");
        std::fs::create_dir_all(&reg).unwrap();
        write_pkg(&reg.join("0.1.0"), "appdb", "0.1.0");
        write_pkg(&reg.join("0.1.4"), "appdb", "0.1.4");
        write_pkg(&reg.join("0.2.0"), "appdb", "0.2.0");
        write_pkg(&reg.join("not-a-version"), "appdb", "9.9.9"); // 非版本目录跳过
        // 包名不一致的坏包
        let reg2 = tmp.join("registry").join("wrong");
        write_pkg(&reg2.join("0.1.0"), "actual", "0.1.0");
        std::env::set_var("DYAD_REGISTRY", tmp.join("registry"));
        // 取满足 req 的最高版本
        let loc =
            locate_dep("appdb", &DepSource::Registry { req: Req::Caret(v(0, 1, 0), 3) }, Path::new("."))
                .unwrap();
        assert_eq!(loc.manifest.version, v(0, 1, 4));
        // 无满足版本 → E_MISSING
        let err = locate_dep(
            "appdb",
            &DepSource::Registry { req: Req::Caret(v(0, 9, 0), 3) },
            Path::new("."),
        )
        .unwrap_err();
        assert!(err.starts_with("E_MISSING"), "{err}");
        // registry 包名与目录名不一致 → E_MANIFEST
        let err = locate_dep("wrong", &DepSource::Registry { req: Req::Any }, Path::new("."))
            .unwrap_err();
        assert!(err.starts_with("E_MANIFEST"), "{err}");
        std::env::remove_var("DYAD_REGISTRY");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
