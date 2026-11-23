//! 手写最小 semver（包管理 v0，docs/包管理_v0.md §3）
//!
//! 版本 `x.y.z`（尾段省略按 0 补齐）；req 四种写法：`=x.y.z` 精确、`^x.y.z`、
//! 省略 `^` 的裸版本、`*`（任意）。caret 上界按 cargo 惯例：major>0 锁 major，
//! major=0 锁 minor，major=minor=0 锁 patch。

/// 版本三元组
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

/// 版本要求：Exact 逐段相等；Caret(下界, 指定段数) 下界含、上界不含；Any 任意
#[derive(Debug, Clone, PartialEq)]
pub enum Req {
    Exact(Version),
    /// 第二个元素 = 版本字面量指定的段数（1~3），决定 major=0 时的上界锁定层级
    Caret(Version, u8),
    Any,
}

/// 解析数字段，非数字/越界 → Err
fn parse_num(s: &str, what: &str) -> Result<u32, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("E_SEMVER: {what}「{s}」不是数字"));
    }
    s.parse::<u32>()
        .map_err(|_| format!("E_SEMVER: {what}「{s}」超出范围"))
}

/// 解析版本 `x.y.z` / `x.y` / `x`（尾段省略按 0 补齐），返回 (版本, 指定段数)
pub fn parse_version_segs(s: &str) -> Result<(Version, u8), String> {
    let s = s.trim();
    let parts: Vec<&str> = s.split('.').collect();
    match parts.len() {
        1 => Ok((
            Version {
                major: parse_num(parts[0], "版本")?,
                minor: 0,
                patch: 0,
            },
            1,
        )),
        2 => Ok((
            Version {
                major: parse_num(parts[0], "版本")?,
                minor: parse_num(parts[1], "版本")?,
                patch: 0,
            },
            2,
        )),
        3 => Ok((
            Version {
                major: parse_num(parts[0], "版本")?,
                minor: parse_num(parts[1], "版本")?,
                patch: parse_num(parts[2], "版本")?,
            },
            3,
        )),
        _ => Err(format!("E_SEMVER: 版本「{s}」超过三段")),
    }
}

/// 解析版本 `x.y.z` / `x.y` / `x`（尾段省略按 0 补齐）
pub fn parse_version(s: &str) -> Result<Version, String> {
    parse_version_segs(s).map(|(v, _)| v)
}

/// 解析版本要求；`*` → Any，`=` 前缀精确，`^` 前缀或裸版本 → caret
pub fn parse_req(s: &str) -> Result<Req, String> {
    let s = s.trim();
    if s == "*" || s.is_empty() {
        return Ok(Req::Any);
    }
    if let Some(rest) = s.strip_prefix('=') {
        return Ok(Req::Exact(parse_version(rest)?));
    }
    let rest = s.strip_prefix('^').unwrap_or(s);
    let (ver, segs) = parse_version_segs(rest)?;
    Ok(Req::Caret(ver, segs))
}

/// caret 上界（不含）；段数决定 major=0 时的锁定层级（对齐 cargo：^0→<1、^0.3→<0.4、^0.0.3→<0.0.4）
fn caret_upper(v: &Version, segs: u8) -> Version {
    match segs {
        1 if v.major > 0 => Version {
            major: v.major + 1,
            minor: 0,
            patch: 0,
        },
        1 => Version {
            major: 1,
            minor: 0,
            patch: 0,
        },
        2 if v.major > 0 => Version {
            major: v.major + 1,
            minor: 0,
            patch: 0,
        },
        2 => Version {
            major: 0,
            minor: v.minor + 1,
            patch: 0,
        },
        _ if v.major > 0 => Version {
            major: v.major + 1,
            minor: 0,
            patch: 0,
        },
        _ if v.minor > 0 => Version {
            major: 0,
            minor: v.minor + 1,
            patch: 0,
        },
        _ => Version {
            major: 0,
            minor: 0,
            patch: v.patch + 1,
        },
    }
}

impl Req {
    pub fn matches(&self, v: &Version) -> bool {
        match self {
            Req::Any => true,
            Req::Exact(e) => e == v,
            Req::Caret(c, segs) => *v >= *c && *v < caret_upper(c, *segs),
        }
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[cfg(test)]
pub(crate) fn v(major: u32, minor: u32, patch: u32) -> Version {
    Version {
        major,
        minor,
        patch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(m: u32, n: u32, p: u32) -> Version {
        Version {
            major: m,
            minor: n,
            patch: p,
        }
    }

    #[test]
    fn version_parse_shapes() {
        assert_eq!(parse_version("1.2.3").unwrap(), v(1, 2, 3));
        assert_eq!(parse_version("0.4").unwrap(), v(0, 4, 0));
        assert_eq!(parse_version("2").unwrap(), v(2, 0, 0));
        assert!(parse_version("1.2.3.4").is_err());
        assert!(parse_version("a.b").is_err());
        assert!(parse_version("1..3").is_err());
    }

    #[test]
    fn req_parse_forms() {
        assert_eq!(parse_req("*").unwrap(), Req::Any);
        assert_eq!(parse_req("").unwrap(), Req::Any);
        assert_eq!(parse_req("=1.2.3").unwrap(), Req::Exact(v(1, 2, 3)));
        assert_eq!(parse_req("^0.3").unwrap(), Req::Caret(v(0, 3, 0), 2));
        assert_eq!(parse_req("0.3").unwrap(), Req::Caret(v(0, 3, 0), 2));
    }

    #[test]
    fn caret_major_positive_locks_major() {
        let r = parse_req("2.1.0").unwrap();
        assert!(r.matches(&v(2, 1, 0)));
        assert!(r.matches(&v(2, 9, 7)));
        assert!(!r.matches(&v(3, 0, 0)));
        assert!(!r.matches(&v(2, 0, 0)));
    }

    #[test]
    fn caret_zero_major_locks_minor() {
        let r = parse_req("0.3").unwrap();
        assert!(r.matches(&v(0, 3, 9)));
        assert!(!r.matches(&v(0, 4, 0)));
        assert!(!r.matches(&v(0, 2, 9)));
    }

    #[test]
    fn caret_zero_zero_locks_patch() {
        let r = parse_req("0.0.3").unwrap();
        assert!(r.matches(&v(0, 0, 3)));
        assert!(!r.matches(&v(0, 0, 4)));
        assert!(!r.matches(&v(0, 1, 0)));
        // 裸 "0" → <1.0.0（major=0 仍锁 major）
        let r0 = parse_req("0").unwrap();
        assert!(r0.matches(&v(0, 9, 9)));
        assert!(!r0.matches(&v(1, 0, 0)));
    }

    #[test]
    fn exact_and_any() {
        let r = parse_req("=1.2.3").unwrap();
        assert!(r.matches(&v(1, 2, 3)));
        assert!(!r.matches(&v(1, 2, 4)));
        let any = parse_req("*").unwrap();
        assert!(any.matches(&v(99, 0, 0)));
    }

    #[test]
    fn req_bare_name_is_error() {
        assert!(parse_req("abc").is_err());
        assert!(parse_req("1.x").is_err());
    }
}
