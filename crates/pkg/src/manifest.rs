//! dyad.toml manifest 解析（docs/包管理_v0.md §1）

use crate::semver::{parse_req, parse_version, Req, Version};

/// 依赖来源（互斥）
#[derive(Debug, Clone, PartialEq)]
pub enum DepSource {
    Path(String),
    /// git 依赖：tag = 精确钉住（clone 该 tag）；req = 按 tags 枚举版本取满足的最高者。
    /// 两者都缺 → 默认分支（v0 旧行为）；两者同给 → tag 优先
    Git {
        url: String,
        tag: Option<String>,
        req: Option<Req>,
    },
    Registry {
        req: Req,
    },
}

#[derive(Debug, Clone)]
pub struct Dep {
    pub name: String,
    pub source: DepSource,
}

#[derive(Debug, Clone)]
pub struct Manifest {
    pub name: String,
    pub version: Version,
    pub entry: String,
    pub deps: Vec<Dep>,
}

/// 解析 manifest；TOML 语法错误 / 字段缺失 / source 互斥 → E_MANIFEST
pub fn parse_manifest(src: &str) -> Result<Manifest, String> {
    let root: toml::Value =
        toml::from_str(src).map_err(|e| format!("E_MANIFEST: dyad.toml 解析失败：{e}"))?;

    let pkg = root
        .get("package")
        .and_then(|v| v.as_table())
        .ok_or_else(|| "E_MANIFEST: 缺少 [package] 节".to_string())?;

    let name = pkg
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "E_MANIFEST: [package] 缺少 name".to_string())?
        .to_string();
    let ver_str = pkg
        .get("version")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "E_MANIFEST: [package] 缺少 version".to_string())?;
    let version = parse_version(ver_str).map_err(|e| e.replace("E_SEMVER", "E_MANIFEST"))?;
    let entry = pkg
        .get("entry")
        .and_then(|v| v.as_str())
        .unwrap_or("main.dyad")
        .to_string();

    let mut deps = Vec::new();
    if let Some(dep_table) = root.get("dependencies").and_then(|v| v.as_table()) {
        for (name, val) in dep_table {
            let t = val
                .as_table()
                .ok_or_else(|| format!("E_MANIFEST: 依赖 {name} 必须是表（{{ path = … }}）"))?;
            let path = t.get("path").and_then(|v| v.as_str());
            let git = t.get("git").and_then(|v| v.as_str());
            let reg = t.get("registry").and_then(|v| v.as_str());
            let tag = t.get("tag").and_then(|v| v.as_str());
            let req = t.get("req").and_then(|v| v.as_str());
            let hits = [path.is_some(), git.is_some(), reg.is_some()]
                .iter()
                .filter(|&&b| b)
                .count();
            if hits != 1 {
                return Err(format!(
                    "E_MANIFEST: 依赖 {name} 的 path/git/registry 必须恰好出现一个"
                ));
            }
            if t.get("features").is_some() {
                eprintln!("提示：依赖 {name} 的 features 在 v0 被忽略");
            }
            // tag/req 仅用于 git 依赖
            if (tag.is_some() || req.is_some()) && git.is_none() {
                return Err(format!(
                    "E_MANIFEST: 依赖 {name} 的 tag/req 键仅用于 git 依赖"
                ));
            }
            let source = if let Some(p) = path {
                DepSource::Path(p.to_string())
            } else if let Some(g) = git {
                let tag = tag.map(|s| s.to_string());
                let req = match req {
                    Some(r) => Some(
                        parse_req(r)
                            .map_err(|e| format!("E_MANIFEST: 依赖 {name} 的版本要求：{e}"))?,
                    ),
                    None => None,
                };
                DepSource::Git {
                    url: g.to_string(),
                    tag,
                    req,
                }
            } else {
                let req = parse_req(reg.unwrap())
                    .map_err(|e| format!("E_MANIFEST: 依赖 {name} 的版本要求：{e}"))?;
                DepSource::Registry { req }
            };
            deps.push(Dep {
                name: name.clone(),
                source,
            });
        }
    }

    Ok(Manifest {
        name,
        version,
        entry,
        deps,
    })
}

/// 从目录读取并解析 dyad.toml（不做目录名校验——registry 的包目录是版本号）
pub fn load_manifest(dir: &std::path::Path) -> Result<Manifest, String> {
    let mp = dir.join("dyad.toml");
    let src = std::fs::read_to_string(&mp)
        .map_err(|e| format!("E_MANIFEST: 无法读取 {}：{e}", mp.display()))?;
    parse_manifest(&src)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semver::v;

    #[test]
    fn parse_full_manifest() {
        let src = r#"
[package]
name = "demo-api"
version = "0.1.0"
entry = "src/main.dyad"

[dependencies]
appdb = { path = "../appdb" }
webutil = { git = "https://example.com/x.git" }
serde = { registry = "0.3" }
"#;
        let m = parse_manifest(src).unwrap();
        assert_eq!(m.name, "demo-api");
        assert_eq!(m.version, v(0, 1, 0));
        assert_eq!(m.entry, "src/main.dyad");
        assert_eq!(m.deps.len(), 3);
        assert_eq!(m.deps[0].source, DepSource::Path("../appdb".into()));
        // toml 表按键字母序返回：appdb / serde / webutil
        assert_eq!(
            m.deps[1].source,
            DepSource::Registry {
                req: Req::Caret(v(0, 3, 0), 2)
            }
        );
        assert_eq!(
            m.deps[2].source,
            DepSource::Git {
                url: "https://example.com/x.git".into(),
                tag: None,
                req: None
            }
        );
    }

    #[test]
    fn manifest_git_tag_and_req() {
        let src = r#"
[package]
name = "x"
version = "0.1.0"

[dependencies]
a = { git = "https://example.com/a.git", tag = "v0.1.2" }
b = { git = "https://example.com/b.git", req = "0.2" }
"#;
        let m = parse_manifest(src).unwrap();
        assert_eq!(
            m.deps[0].source,
            DepSource::Git {
                url: "https://example.com/a.git".into(),
                tag: Some("v0.1.2".into()),
                req: None
            }
        );
        assert_eq!(
            m.deps[1].source,
            DepSource::Git {
                url: "https://example.com/b.git".into(),
                tag: None,
                req: Some(Req::Caret(v(0, 2, 0), 2))
            }
        );
        // tag/req 用在非 git 依赖 → E_MANIFEST
        let bad =
            "[package]\nname=\"x\"\nversion=\"1.0\"\n[dependencies]\na={path=\"p\",tag=\"v1\"}\n";
        assert!(parse_manifest(bad).is_err());
        let bad2 = "[package]\nname=\"x\"\nversion=\"1.0\"\n[dependencies]\na={registry=\"0.1\",tag=\"v1\"}\n";
        assert!(parse_manifest(bad2).is_err());
        // req 语法非法 → E_MANIFEST
        let bad3 =
            "[package]\nname=\"x\"\nversion=\"1.0\"\n[dependencies]\na={git=\"u\",req=\"x.y\"}\n";
        assert!(parse_manifest(bad3).is_err());
    }

    #[test]
    fn manifest_defaults_and_errors() {
        let m = parse_manifest("[package]\nname=\"x\"\nversion=\"1.0\"\n").unwrap();
        assert_eq!(m.entry, "main.dyad");
        assert!(m.deps.is_empty());
        // 互斥
        assert!(parse_manifest(
            "[package]\nname=\"x\"\nversion=\"1.0\"\n[dependencies]\na={path=\"p\",git=\"g\"}\n"
        )
        .unwrap_err()
        .contains("恰好出现一个"));
        // 缺 name
        assert!(parse_manifest("[package]\nversion=\"1.0\"\n").is_err());
        // 版本非法
        assert!(parse_manifest("[package]\nname=\"x\"\nversion=\"a.b\"\n").is_err());
    }
}
