//! 依赖来源 → 本地目录定位（docs/包管理_v0.md §4）
//!
//! path 依赖直接用；registry 依赖查本地目录取满足 req 的最高版本（哈希校验）；
//! git 依赖三种形态：tag= 精确钉住、req= 按 `git ls-remote --tags` 枚举取最高、
//! 缺省 clone --depth 1 默认分支。缓存按 tag 区分。环境变量 DYAD_REGISTRY / DYAD_CACHE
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
pub fn locate_dep(name: &str, source: &DepSource, base_dir: &Path) -> Result<DepLocation, String> {
    match source {
        DepSource::Path(p) => {
            let root = base_dir.join(p);
            let root = root.canonicalize().map_err(|e| {
                format!(
                    "E_MISSING: 路径依赖 {name}（{}）不存在：{e}",
                    root.display()
                )
            })?;
            let manifest = load_manifest(&root)?;
            Ok(DepLocation { root, manifest })
        }
        DepSource::Registry { req } => {
            let pkg_dir = registry_dir().join(name);
            let mut best: Option<(Version, PathBuf)> = None;
            let entries = std::fs::read_dir(&pkg_dir).map_err(|e| {
                format!(
                    "E_MISSING: registry 中找不到包 {name}（{}）：{e}",
                    pkg_dir.display()
                )
            })?;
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
            // 哈希校验（sidecar 存在时比对，缺失则放行）
            crate::hash::verify_registry_hash(name, &ver.to_string(), &root)?;
            Ok(DepLocation { root, manifest })
        }
        DepSource::Git { url, tag, req } => {
            locate_git_dep(name, url, tag.as_deref(), req.as_ref())
        }
    }
}

/// `git ls-remote --tags` 枚举远端 tags（剔除 peeled `^{}` 行）
fn ls_remote_tags(url: &str) -> Result<Vec<String>, String> {
    let out = std::process::Command::new("git")
        .args(["ls-remote", "--tags", url])
        .output()
        .map_err(|e| format!("E_MISSING: git 不可用：{e}"))?;
    if !out.status.success() {
        return Err(format!(
            "E_MISSING: git ls-remote {url} 失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let mut tags = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Some((_sha, t)) = line.split_once('\t') else {
            continue;
        };
        let Some(tag) = t.strip_prefix("refs/tags/") else {
            continue;
        };
        if tag.ends_with("^{}") {
            continue;
        }
        tags.push(tag.to_string());
    }
    Ok(tags)
}

/// tag 名 → 版本（剥 `v`/`V` 前缀后按 semver 解析；非版本 tag 跳过）
fn tag_version(tag: &str) -> Option<Version> {
    let t = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag);
    crate::semver::parse_version(t).ok()
}

/// git 依赖定位：tag 精确钉住 / req 按 tags 枚举取最高 / 缺省走默认分支（v0 旧行为）。
/// 缓存目录按 tag 区分（`<name>-<hash(url)>-<tag>`）；req 枚举每次 resolve 都 ls-remote
/// （v0 不缓存 tag 列表，tag= 可精确钉住避免）。
fn locate_git_dep(
    name: &str,
    url: &str,
    tag: Option<&str>,
    req: Option<&Req>,
) -> Result<DepLocation, String> {
    // 选定 tag：显式 tag 优先；否则有 req 时枚举远端 tags 取满足的最高版本
    let chosen_tag: Option<String> = if let Some(t) = tag {
        Some(t.to_string())
    } else if let Some(req) = req {
        let tags = ls_remote_tags(url)?;
        let mut best: Option<(Version, String)> = None;
        for t in tags {
            if let Some(v) = tag_version(&t) {
                if req.matches(&v) && best.as_ref().map(|(b, _)| v > *b).unwrap_or(true) {
                    best = Some((v, t));
                }
            }
        }
        Some(
            best.ok_or_else(|| {
                format!("E_MISSING: git {url} 的 tags 中没有满足 {req:?} 的版本")
            })?
            .1,
        )
    } else {
        None
    };

    let dir_name = match &chosen_tag {
        Some(t) => format!("{}-{:016x}-{}", name, stable_hash(url), t),
        None => format!("{}-{:016x}", name, stable_hash(url)),
    };
    let dir = cache_dir().join("git").join(dir_name);
    if !dir.exists() {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("E_MISSING: 无法创建 git 缓存目录：{e}"))?;
        let mut args: Vec<&str> = vec!["clone", "--depth", "1"];
        if let Some(t) = &chosen_tag {
            args.extend(["--branch", t]);
        }
        args.push(url);
        let dir_str = dir.to_string_lossy().to_string();
        args.push(&dir_str);
        let out = std::process::Command::new("git")
            .args(&args)
            .output()
            .map_err(|e| format!("E_MISSING: git 不可用：{e}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_dir_all(&dir);
            let hint = if chosen_tag.is_some() {
                "（tag 可能不存在）"
            } else {
                ""
            };
            return Err(format!(
                "E_MISSING: git clone {url} 失败{hint}：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    let manifest = load_manifest(&dir)?;
    // req 枚举结果与包 manifest 版本一致性兜底（tag 指向的包版本不满足 req → 报错）
    if let Some(req) = req {
        if !req.matches(&manifest.version) {
            return Err(format!(
                "E_MISSING: git 包 {name}@{}（{url}）不满足 {req:?}",
                manifest.version
            ));
        }
    }
    Ok(DepLocation {
        root: dir,
        manifest,
    })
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
        let d = std::env::temp_dir().join(format!("dyad-pkg-test-{}-{}", tag, std::process::id()));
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
        // canonicalize 要求路径全部组件存在，base_dir 必须真实创建
        std::fs::create_dir_all(tmp.join("app")).unwrap();
        let loc = locate_dep(
            "appdb",
            &DepSource::Path("../appdb".into()),
            &tmp.join("app"),
        )
        .unwrap();
        assert_eq!(loc.manifest.name, "appdb");
        assert_eq!(loc.manifest.version.major, 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn path_dep_missing_is_e_missing() {
        let tmp = tmpdir("path-miss");
        std::fs::create_dir_all(tmp.join("app")).unwrap();
        let err = locate_dep(
            "appdb",
            &DepSource::Path("../appdb".into()),
            &tmp.join("app"),
        )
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
        let loc = locate_dep(
            "appdb",
            &DepSource::Registry {
                req: Req::Caret(v(0, 1, 0), 3),
            },
            Path::new("."),
        )
        .unwrap();
        assert_eq!(loc.manifest.version, v(0, 1, 4));
        // 无满足版本 → E_MISSING
        let err = locate_dep(
            "appdb",
            &DepSource::Registry {
                req: Req::Caret(v(0, 9, 0), 3),
            },
            Path::new("."),
        )
        .unwrap_err();
        assert!(err.starts_with("E_MISSING"), "{err}");
        // registry 包名与目录名不一致 → E_MANIFEST
        let err = locate_dep(
            "wrong",
            &DepSource::Registry { req: Req::Any },
            Path::new("."),
        )
        .unwrap_err();
        assert!(err.starts_with("E_MANIFEST"), "{err}");
        std::env::remove_var("DYAD_REGISTRY");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 在 dir 建一个本地 git 仓库：base 提交 + 每个 tag 一个提交并打 tag
    fn make_git_repo(dir: &Path, tags: &[&str]) {
        std::fs::create_dir_all(dir).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?} 失败：{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@dyad.local"]);
        git(&["config", "user.name", "dyad-test"]);
        std::fs::write(dir.join("dyad.toml"), "[package]\nname = \"g\"\nversion = \"0.0.0\"\n").unwrap();
        std::fs::write(dir.join("main.dyad"), "fn main():\n    return\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "base"]);
        for (i, tag) in tags.iter().enumerate() {
            let ver = tag.trim_start_matches('v');
            std::fs::write(
                dir.join("dyad.toml"),
                format!("[package]\nname = \"g\"\nversion = \"{ver}\"\n"),
            )
            .unwrap();
            git(&["add", "."]);
            git(&["commit", "-q", "-m", tag]);
            git(&["tag", tag]);
            let _ = i;
        }
    }

    #[test]
    fn git_dep_tag_pin_and_req_enumeration() {
        let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tmpdir("git");
        let repo = tmp.join("repo");
        make_git_repo(&repo, &["v0.1.0", "v0.2.0", "v0.2.1", "not-a-version"]);
        std::env::set_var("DYAD_CACHE", tmp.join("cache"));

        // tag 精确钉住：clone v0.1.0，manifest 版本 0.1.0
        let loc = locate_dep(
            "g",
            &DepSource::Git {
                url: repo.to_string_lossy().into(),
                tag: Some("v0.1.0".into()),
                req: None,
            },
            Path::new("."),
        )
        .unwrap();
        assert_eq!(loc.manifest.version, v(0, 1, 0));

        // req 枚举：0.2 → tags 中取最高 v0.2.1（not-a-version 跳过）
        let loc = locate_dep(
            "g",
            &DepSource::Git {
                url: repo.to_string_lossy().into(),
                tag: None,
                req: Some(Req::Caret(v(0, 2, 0), 2)),
            },
            Path::new("."),
        )
        .unwrap();
        assert_eq!(loc.manifest.version, v(0, 2, 1));

        // req 无满足 tag → E_MISSING
        let err = locate_dep(
            "g",
            &DepSource::Git {
                url: repo.to_string_lossy().into(),
                tag: None,
                req: Some(Req::Caret(v(0, 9, 0), 3)),
            },
            Path::new("."),
        )
        .unwrap_err();
        assert!(err.starts_with("E_MISSING"), "{err}");

        // 不存在的 tag → clone 失败 E_MISSING
        let err = locate_dep(
            "g",
            &DepSource::Git {
                url: repo.to_string_lossy().into(),
                tag: Some("v9.9.9".into()),
                req: None,
            },
            Path::new("."),
        )
        .unwrap_err();
        assert!(err.starts_with("E_MISSING"), "{err}");

        std::env::remove_var("DYAD_CACHE");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn registry_hash_verify_and_tamper() {
        let _g = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tmpdir("hash");
        let reg = tmp.join("registry");
        let pkg_dir = reg.join("util").join("0.1.0");
        write_pkg(&pkg_dir, "util", "0.1.0");
        std::env::set_var("DYAD_REGISTRY", &reg);

        // 无 sidecar → 放行（手工拷入的旧包）
        locate_dep(
            "util",
            &DepSource::Registry {
                req: Req::Caret(v(0, 1, 0), 3),
            },
            Path::new("."),
        )
        .unwrap();

        // 写 sidecar（正确哈希）→ 放行
        let h = crate::hash::dir_hash(&pkg_dir, &[".git", "dyad.lock"]).unwrap();
        std::fs::write(reg.join("util").join("0.1.0.sha256"), &h).unwrap();
        locate_dep(
            "util",
            &DepSource::Registry {
                req: Req::Caret(v(0, 1, 0), 3),
            },
            Path::new("."),
        )
        .unwrap();

        // 篡改内容 → E_HASH
        std::fs::write(pkg_dir.join("main.dyad"), "fn main():\n    return 1\n").unwrap();
        let err = locate_dep(
            "util",
            &DepSource::Registry {
                req: Req::Caret(v(0, 1, 0), 3),
            },
            Path::new("."),
        )
        .unwrap_err();
        assert!(err.starts_with("E_HASH"), "{err}");

        std::env::remove_var("DYAD_REGISTRY");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
