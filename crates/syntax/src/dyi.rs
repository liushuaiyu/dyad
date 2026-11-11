//! .dyi 接口文件解析（语法规格：docs/接口文件_dyi_v0.md）
//!
//! .dyi 为机器生成的严格格式（缩进 4 空格、一条 fn 一行），故采用行式解析：
//! - `py module <名>:` 块：模块级函数（fn 名可点分，如 `cuda.is_available`）
//! - `py class <全名>:` 块：实例方法（首参 `self`）与类级接口（无 self）
//! - fn 行：`fn 名(参数...) -> 类型 [throws]`；`throws` → 调用返回 Result[T, PyError]（决策 #19）
//!
//! [DyiRegistry] 供 checker（FFI 符号表）与 interp/vm（`as[T]()` 下转的类解析）共用。

use std::path::Path;

/// .dyi 类型（v0 子集：决策 #17——未标注/未知退化为不透明 Py）
#[derive(Debug, Clone, PartialEq)]
pub enum DyiType {
    Int,
    Float,
    Bool,
    String,
    Unit,
    List(Box<DyiType>),
    Map(Box<DyiType>, Box<DyiType>),
    /// T?
    Option(Box<DyiType>),
    /// 类引用（Tensor / Module 等，经 registry 短名解析）
    Named(String),
    /// 不透明 Py 句柄
    Py,
}

impl DyiType {
    /// 人读显示（诊断用）
    pub fn display(&self) -> String {
        match self {
            Self::Int => "Int".into(),
            Self::Float => "Float".into(),
            Self::Bool => "Bool".into(),
            Self::String => "String".into(),
            Self::Unit => "Unit".into(),
            Self::List(t) => format!("List[{}]", t.display()),
            Self::Map(k, v) => format!("Map[{}, {}]", k.display(), v.display()),
            Self::Option(t) => format!("{}?", t.display()),
            Self::Named(n) => n.clone(),
            Self::Py => "Py".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DyiParam {
    pub name: String,
    /// None = self（无类型标注）
    pub ty: Option<DyiType>,
    /// 字面量默认值（已渲染串；None = 必传）
    pub default: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DyiFn {
    /// 渲染名：module 块内可点分（cuda.is_available），class 块内为末段
    pub name: String,
    /// 全名（torch.load / torch.Tensor.softmax），诊断与日志用
    pub full: String,
    pub params: Vec<DyiParam>,
    pub ret: DyiType,
    pub throws: bool,
}

impl DyiFn {
    /// 实例方法判定：首参为无类型的 self
    pub fn has_self(&self) -> bool {
        self.params.first().is_some_and(|p| p.ty.is_none() && p.name == "self")
    }

    /// self 之外的参数个数
    pub fn arity(&self) -> usize {
        self.params.len() - usize::from(self.has_self())
    }
}

#[derive(Debug, Clone)]
pub enum DyiBlock {
    Module { module: String, fns: Vec<DyiFn> },
    Class { full_name: String, fns: Vec<DyiFn> },
}

#[derive(Debug, Clone, Default)]
pub struct DyiFile {
    pub blocks: Vec<DyiBlock>,
}

/// 解析失败（行式解析，v0 不做错误恢复）
#[derive(Debug)]
pub struct DyiError {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for DyiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, ".dyi 第 {} 行：{}", self.line, self.message)
    }
}

pub fn parse_dyi(src: &str) -> Result<DyiFile, DyiError> {
    let mut blocks: Vec<DyiBlock> = Vec::new();
    // 当前打开的块：(块标识 "module torch", 头缩进, fns)
    let mut cur: Option<(String, usize, Vec<DyiFn>)> = None;
    for (i, raw) in src.lines().enumerate() {
        let lineno = i + 1;
        let trimmed = raw.trim();
        // 注释与空行
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        if let Some((header, header_indent, mut fns)) = cur.take() {
            if indent <= header_indent {
                // 块结束：落盘，并把当前行当新块头处理
                blocks.push(finish_block(&header, fns));
                let (kind, name) = parse_header(trimmed, lineno)?;
                cur = Some((format!("{kind} {name}"), indent, Vec::new()));
                continue;
            }
            fns.push(parse_fn_line(trimmed, lineno, &header)?);
            cur = Some((header, header_indent, fns));
        } else {
            let (kind, name) = parse_header(trimmed, lineno)?;
            cur = Some((format!("{kind} {name}"), indent, Vec::new()));
        }
    }
    if let Some((header, _, fns)) = cur {
        blocks.push(finish_block(&header, fns));
    }
    Ok(DyiFile { blocks })
}

fn finish_block(header: &str, fns: Vec<DyiFn>) -> DyiBlock {
    let mut it = header.splitn(2, ' ');
    let kind = it.next().unwrap_or("");
    let name = it.next().unwrap_or("").to_string();
    match kind {
        "module" => DyiBlock::Module { module: name, fns },
        _ => DyiBlock::Class { full_name: name, fns },
    }
}

fn parse_header(line: &str, lineno: usize) -> Result<(&'static str, String), DyiError> {
    let err = |m: &str| DyiError { line: lineno, message: m.into() };
    let (kind, rest) = if let Some(r) = line.strip_prefix("py module ") {
        ("module", r)
    } else if let Some(r) = line.strip_prefix("py class ") {
        ("class", r)
    } else {
        return Err(err("块头应为 `py module <名>:` 或 `py class <名>:`"));
    };
    let name = rest
        .strip_suffix(':')
        .ok_or_else(|| err("块头应以 `:` 结尾"))?
        .trim()
        .to_string();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '_') {
        return Err(err("块名应为点分标识符"));
    }
    Ok((kind, name))
}

fn parse_fn_line(line: &str, lineno: usize, header: &str) -> Result<DyiFn, DyiError> {
    let err = |m: &str| DyiError { line: lineno, message: m.into() };
    let body = line.strip_prefix("fn ").ok_or_else(|| err("块内应为一行 fn 声明"))?;
    let (name, rest) = body
        .split_once('(')
        .ok_or_else(|| err("fn 声明缺少参数列表"))?;
    let name = name.trim().to_string();
    let (params_src, rest) = rest
        .split_once(')')
        .ok_or_else(|| err("参数列表未闭合"))?;
    // -> 类型 [throws]
    let rest = rest.trim();
    let rest = rest.strip_prefix("->").ok_or_else(|| err("缺少 `-> 返回类型`"))?;
    let mut throws = false;
    let mut ret_src = rest.trim();
    if ret_src == "throws" || ret_src.ends_with(" throws") {
        throws = true;
        ret_src = ret_src.trim_end_matches("throws").trim();
    }
    let ret = parse_type(ret_src, lineno)?;

    // 参数：self | 名: 类型 [= 字面量]
    let mut params = Vec::new();
    let params_src = params_src.trim();
    if !params_src.is_empty() {
        for p in params_src.split(',') {
            let p = p.trim();
            if p.is_empty() {
                continue;
            }
            if p == "self" {
                params.push(DyiParam { name: "self".into(), ty: None, default: None });
                continue;
            }
            let (n, ty_src) = p.split_once(':').ok_or_else(|| err("参数缺少 `: 类型`"))?;
            let n = n.trim().to_string();
            let (ty_src, default) = match ty_src.split_once('=') {
                Some((t, d)) => (t.trim(), Some(d.trim().to_string())),
                None => (ty_src.trim(), None),
            };
            params.push(DyiParam { name: n, ty: Some(parse_type(ty_src, lineno)?), default });
        }
    }

    // 全名：class 块 → 全名.末段；module 块 → 模块.渲染名
    let full = match header.split_once(' ') {
        Some(("class", cls)) => format!("{cls}.{name}"),
        Some(("module", m)) => format!("{m}.{name}"),
        _ => name.clone(),
    };
    Ok(DyiFn { name, full, params, ret, throws })
}

/// 类型串：Int/Float/Bool/String/Unit/Py/List[T]/Map[K,V]/T?/类短名
pub fn parse_type(src: &str, lineno: usize) -> Result<DyiType, DyiError> {
    let s = src.trim();
    let err = |m: &str| DyiError { line: lineno, message: m.into() };
    if s.is_empty() {
        return Err(err("类型为空"));
    }
    // T?
    if let Some(inner) = s.strip_suffix('?') {
        return Ok(DyiType::Option(Box::new(parse_type(inner, lineno)?)));
    }
    // 泛型 List[T] / Map[K, V]
    if let Some(args_src) = s.strip_suffix(']') {
        let (head, inner) = args_src
            .split_once('[')
            .ok_or_else(|| err("类型缺 `]` 闭合"))?;
        let head = head.trim();
        let args: Vec<&str> = inner.split(',').map(|x| x.trim()).collect();
        return match head {
            "List" if args.len() == 1 => {
                Ok(DyiType::List(Box::new(parse_type(args[0], lineno)?)))
            }
            "Map" if args.len() == 2 => Ok(DyiType::Map(
                Box::new(parse_type(args[0], lineno)?),
                Box::new(parse_type(args[1], lineno)?),
            )),
            _ => Err(err(&format!("未知泛型类型 {s}"))),
        };
    }
    match s {
        "Int" => Ok(DyiType::Int),
        "Float" => Ok(DyiType::Float),
        "Bool" => Ok(DyiType::Bool),
        "String" => Ok(DyiType::String),
        "Unit" => Ok(DyiType::Unit),
        "Py" => Ok(DyiType::Py),
        other => {
            if other.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') {
                Ok(DyiType::Named(other.to_string()))
            } else {
                Err(err(&format!("非法类型 {other}")))
            }
        }
    }
}

// ── 注册表：checker / interp / vm 共用 ─────────────────────

#[derive(Debug, Clone, Default)]
pub struct DyiRegistry {
    /// 文件路径 → 解析结果（保序）
    pub files: Vec<(String, DyiFile)>,
}

impl DyiRegistry {
    pub fn load_dir(dir: &Path) -> Result<Self, String> {
        let mut reg = Self::default();
        let mut paths: Vec<_> = match std::fs::read_dir(dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "dyi"))
                .collect(),
            Err(_) => Vec::new(),
        };
        paths.sort();
        for p in paths {
            let src = std::fs::read_to_string(&p)
                .map_err(|e| format!("读取 {} 失败: {e}", p.display()))?;
            let file = parse_dyi(&src)
                .map_err(|e| format!("解析 {} 失败: {e}", p.display()))?;
            reg.files.push((p.display().to_string(), file));
        }
        Ok(reg)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// 模块函数查找：`torch.load` → module torch, fn load
    pub fn module_fn(&self, module: &str, fn_path: &[String]) -> Option<&DyiFn> {
        self.files.iter().flat_map(|(_, f)| &f.blocks).find_map(|b| match b {
            DyiBlock::Module { module: m, fns } if m == module => {
                let joined = fn_path.join(".");
                fns.iter().find(|f| f.name == joined)
            }
            _ => None,
        })
    }

    /// 类方法查找：类全名（torch.Tensor）或短名（Tensor）+ 方法名
    pub fn class_method(&self, class_name: &str, method: &str) -> Option<&DyiFn> {
        let full = self.resolve_class(class_name).unwrap_or_else(|| class_name.to_string());
        self.files.iter().flat_map(|(_, f)| &f.blocks).find_map(|b| match b {
            DyiBlock::Class { full_name, fns } if *full_name == full => {
                fns.iter().find(|f| f.name == method)
            }
            _ => None,
        })
    }

    /// 短名 → 类全名（Tensor → torch.Tensor）；已在全名形式时原样返回
    pub fn resolve_class(&self, name: &str) -> Option<String> {
        for (_, f) in &self.files {
            for b in &f.blocks {
                if let DyiBlock::Class { full_name, .. } = b {
                    if full_name == name {
                        return Some(full_name.clone());
                    }
                    // 短名匹配：末段一致（同短名冲突时取首个，v0 约定）
                    if full_name.rsplit('.').next() == Some(name) {
                        return Some(full_name.clone());
                    }
                }
            }
        }
        None
    }

    /// 不透明 Py 句柄的方法池：方法名 → 全部声明（跨类，按文件序）
    pub fn method_pool(&self, method: &str) -> Vec<&DyiFn> {
        let mut out = Vec::new();
        for (_, f) in &self.files {
            for b in &f.blocks {
                if let DyiBlock::Class { fns, .. } = b {
                    for m in fns {
                        if m.name == method {
                            out.push(m);
                        }
                    }
                }
            }
        }
        out
    }

    /// 所有类短名（checker 严格模式预留 + as[T] 合法性检查）
    pub fn class_short_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (_, f) in &self.files {
            for b in &f.blocks {
                if let DyiBlock::Class { full_name, .. } = b {
                    out.push(full_name.rsplit('.').next().unwrap_or(full_name).to_string());
                }
            }
        }
        out
    }
}

/// 从 .dyad 源文件目录加载注册表（约定：.dyi 与源文件同目录）
pub fn registry_for_source(src_path: &Path) -> DyiRegistry {
    let dir = src_path.parent().unwrap_or(Path::new("."));
    DyiRegistry::load_dir(dir).unwrap_or_default()
}
