//! dyad.lock 锁文件（docs/包管理_v0.md §2）

use std::path::Path;

/// 锁文件条目（hash：registry 包的内容哈希 hex，publish 时生成、解析时校验；
/// path/git 依赖为 None）
#[derive(Debug, Clone, PartialEq)]
pub struct LockEntry {
    pub name: String,
    pub version: String,
    pub source: String, // registry | git | path
    pub hash: Option<String>,
}

/// 读取锁文件；不存在或损坏 → None（按无锁处理）
pub fn read_lock(path: &Path) -> Option<Vec<LockEntry>> {
    let src = std::fs::read_to_string(path).ok()?;
    let root: toml::Value = toml::from_str(&src).ok()?;
    let arr = root.get("packages")?.as_array()?;
    let mut out = Vec::new();
    for it in arr {
        out.push(LockEntry {
            name: it.get("name")?.as_str()?.to_string(),
            version: it.get("version")?.as_str()?.to_string(),
            source: it.get("source")?.as_str()?.to_string(),
            hash: it
                .get("hash")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
        });
    }
    Some(out)
}

/// 写锁文件（内容变化才写；写入失败 → Err；返回是否真的写盘）
pub fn write_lock(path: &Path, entries: &[LockEntry]) -> Result<bool, String> {
    let mut buf = String::new();
    buf.push_str(
        "# 此文件由 dyad 自动生成：依赖解析结果（docs/包管理_v0.md §2）。请提交进版本库。\n",
    );
    for e in entries {
        buf.push_str("[[packages]]\n");
        buf.push_str(&format!("name = \"{}\"\n", e.name));
        buf.push_str(&format!("version = \"{}\"\n", e.version));
        buf.push_str(&format!("source = \"{}\"\n", e.source));
        if let Some(h) = &e.hash {
            buf.push_str(&format!("hash = \"{}\"\n", h));
        }
    }
    if let Ok(old) = std::fs::read_to_string(path) {
        if old == buf {
            return Ok(false);
        }
    }
    std::fs::write(path, buf)
        .map(|_| true)
        .map_err(|e| format!("E_LOCK: 写入 {} 失败：{e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_roundtrip() {
        let p = std::env::temp_dir().join(format!("dyad-lock-{}.toml", std::process::id()));
        let entries = vec![
            LockEntry {
                name: "appdb".into(),
                version: "0.1.4".into(),
                source: "registry".into(),
                hash: Some("abc123".into()),
            },
            LockEntry {
                name: "util".into(),
                version: "0.1.0".into(),
                source: "path".into(),
                hash: None,
            },
        ];
        write_lock(&p, &entries).unwrap();
        // 幂等：内容不变不重写
        let mtime1 = std::fs::metadata(&p).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!write_lock(&p, &entries).unwrap(), "内容不变不应重写");
        assert_eq!(std::fs::metadata(&p).unwrap().modified().unwrap(), mtime1);
        // 读回
        let got = read_lock(&p).unwrap();
        assert_eq!(got, entries);
        // 损坏 → None
        std::fs::write(&p, "not [[valid").unwrap();
        assert!(read_lock(&p).is_none());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn lock_missing_is_none() {
        let p = std::env::temp_dir().join("dyad-lock-certainly-missing.toml");
        let _ = std::fs::remove_file(&p);
        assert!(read_lock(&p).is_none());
    }
}
