//! 模块解析器（模块系统 v0）
//!
//! 职责：以入口为根递归解析本地 use（首段非 py/内建前缀即本地模块；
//! 同目录短名 `use utils` 与相对路径 `use ./sub/utils` 均支持，后者解析时
//! 剥除 `./` 前缀与短名同义），构建模块图（循环导入检测、按规范路径去重），
//! 校验 pub 导出（新码 D0115：符号不存在 / 未导出 / 与本文件声明冲突），
//! 将跨文件引用改写为定义方的最终名（跨模块重名时以 `模块__名` 前缀消歧），
//! 剥除本地 use 行后产出单一 Program——compile / interp / vm 三端零改动。
//!
//! 作用域规则：本文件可见 = 本文件顶层声明 + use 导入符号 + 内建。
//! 未导入的自由名称不做改写，交由 checker 的模块作用域过滤器报 D0102。
//! 已知限制（v0）：
//! - `pub impl` 语法与格式化已支持，方法级跨文件隐藏挂账（方法随类型可见）；
//! - 本地模块名不得与内建前缀（fs/json/http 等）同名（冲突时 D0119 告警；
//!   `use ./http` 显式相对导入可强制本地优先，fmt 保留 `./`）；
//! - `../` 上级目录寻址暂不支持，仅同目录短名与 `./` 前缀。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use dyad_diagnostics::{diagnostic, Diagnostic};
use dyad_syntax::ast::*;
use dyad_syntax::Program;

use dyad_check::checker::ModuleScope;

/// 内建前缀：use 首段命中即非本地模块（use 行原样保留，checker 走内建/外部路径）
const NON_LOCAL: &[&str] = &[
    "py",
    "std",
    "appdb",
    "log",
    "env",
    "fs",
    "csv",
    "json",
    "http",
    "concurrent",
    "zip",
];

/// use 首段是否指向本地文件模块
pub fn is_local_use(u: &UseDecl) -> bool {
    !u.is_py
        && (u.rel
            || u.path
                .first()
                .is_some_and(|s| !NON_LOCAL.contains(&s.as_str())))
}

/// use 首段是否为内建/外部依赖前缀（project 模式 use 条目校验复用同一表）
pub fn is_builtin_prefix(s: &str) -> bool {
    NON_LOCAL.contains(&s)
}

/// 模块输入：依赖包在前、入口最后（调用方保证顺序）；all_pub = 包拼接兼容语义
pub struct ModuleInput {
    pub name: String,
    pub path: PathBuf,
    pub src: String,
    pub all_pub: bool,
}

/// 解析产物：链接展开后的单程序 + 模块层诊断（D0115）+ 检查用作用域表
pub struct ModuleSet {
    pub program: Program,
    pub diags: Vec<Diagnostic>,
    pub scope: ModuleScope,
    /// 实际加载的源文件（依赖入口 + 入口 + 本地模块），CLI 孤儿告警用
    pub files: Vec<PathBuf>,
}

/// D0119：本地存在与内建前缀同名的 `.dyad`，但 use 未写 `./` → 被当外部依赖
/// 静默跳过（check/test 不加载）。返回告警级诊断（不阻断）；`dir` 为 use 所在目录。
pub fn builtin_shadow_diags(prog: &Program, dir: &Path) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for it in &prog.items {
        let Item::Use(u) = it else { continue };
        if u.is_py || u.rel {
            continue; // 显式相对导入（./x）已按本地模块处理
        }
        let Some(first) = u.path.first() else {
            continue;
        };
        if !NON_LOCAL.contains(&first.as_str()) {
            continue;
        }
        let mut p = dir.to_path_buf();
        p.push(first);
        p.set_extension("dyad");
        if !p.is_file() {
            continue;
        }
        let fname = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let mut d = diag_in(
            u.span,
            "D0119",
            format!(
                "本地存在 {fname}，但 `use {first}` 按内建/外部前缀解析，本地文件不会被加载（check/test 会跳过它）"
            ),
        );
        d.severity = dyad_diagnostics::Severity::Warning;
        out.push(d);
    }
    out
}

/// 模块单元：一个 .dyad 源文件（或依赖包入口）
struct Unit {
    name: String,
    path: PathBuf,
    dir: PathBuf,
    prog: Program,
    all_pub: bool,
    /// 所属依赖包名（包内本地模块继承入口的包名；主程序/本地模块为 None）
    pkg: Option<String>,
    /// 顶层符号名 → 是否 pub
    syms: HashMap<String, bool>,
    /// 重命名前缀（跨模块重名消歧用），全局唯一
    prefix: String,
    /// 本地 use 行下标 → 目标单元序号
    imports: HashMap<usize, usize>,
}

/// 整模块/命名空间导入：ns 名 → 目标单元（selective 也登记 ns，支持 ns.符号 调用）
#[derive(Clone)]
struct NsEdge {
    target: usize,
    /// selective 符号清单；None = 整模块（全部 pub 符号可经 ns 访问）
    selective: Option<Vec<String>>,
}

/// 单元改写计划：改写所需的全静态信息（先算计划，后改写 AST，避免借用冲突）
#[derive(Clone)]
struct RwPlan {
    /// 本文件顶层符号：原名 → 最终名
    own: HashMap<String, String>,
    /// 选择性导入：裸名 → 最终名
    sel: HashMap<String, String>,
    /// 命名空间：ns → 目标符号表（Some(final) = 可用；None = 存在但未导出）
    ns: HashMap<String, HashMap<String, Option<String>>>,
    /// 作用域过滤器符号集：本文件最终名 + 导入符号最终名（checker 用）
    allowed: Rc<HashSet<String>>,
}

/// 诊断注入文件名（C11：span.file → 源文件表；0 = 单文件/未知保持空）
fn diag_in(span: Span, code: &'static str, msg: impl Into<String>) -> Diagnostic {
    let mut d = diagnostic(code, span.line, span.col, msg);
    if span.file != 0 {
        d.file = dyad_syntax::source_file_name(span.file);
    }
    d
}

/// 重命名：模块前缀 __ 符号名
fn mangle_name(prefix: &str, name: &str) -> String {
    format!("{}__{}", prefix, name)
}

/// 模块重命名前缀：sanitize + 全局唯一
fn unique_prefix(name: &str, used: &mut HashSet<String>) -> String {
    let mut base: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if base.is_empty() || base.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        base = format!("m_{base}");
    }
    let mut cand = base.clone();
    let mut n = 1;
    while !used.insert(cand.clone()) {
        cand = format!("{}_{}", base, n);
        n += 1;
    }
    cand
}

/// 加载一个本地文件模块单元（按规范路径去重；循环导入在建图后统一检测）
fn load_file(
    path: &Path,
    units: &mut Vec<Unit>,
    by_canon: &mut HashMap<PathBuf, usize>,
    prefixes: &mut HashSet<String>,
    importer: usize,
) -> Result<usize, String> {
    let canon = path.canonicalize().map_err(|e| {
        format!(
            "E_USE: 找不到模块 {}（被 {} 引用）：{e}",
            path.display(),
            units[importer].path.display()
        )
    })?;
    if let Some(&idx) = by_canon.get(&canon) {
        return Ok(idx);
    }
    let src = std::fs::read_to_string(path)
        .map_err(|e| format!("E_USE: 读取模块 {} 失败：{e}", path.display()))?;
    let prog = dyad_syntax::parse_in_file(&src, &path.display().to_string()).map_err(|e| {
        format!(
            "E_PARSE: {} 解析失败：\n{}",
            path.display(),
            e.to_diagnostic().render()
        )
    })?;
    let idx = units.len();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("mod")
        .to_string();
    let pkg = units[importer].pkg.clone();
    units.push(Unit {
        name: stem.clone(),
        path: path.to_path_buf(),
        dir: path.parent().unwrap_or(Path::new(".")).to_path_buf(),
        prog,
        all_pub: false,
        pkg,
        syms: HashMap::new(),
        prefix: unique_prefix(&stem, prefixes),
        imports: HashMap::new(),
    });
    by_canon.insert(canon, idx);
    Ok(idx)
}

/// 模块图环检测：返回环路径文案（如 "a.dyad → b.dyad → a.dyad"）
fn dfs_cycle(
    i: usize,
    imports: &[HashMap<usize, usize>],
    names: &[String],
    color: &mut Vec<u8>,
    stack: &mut Vec<usize>,
) -> Option<String> {
    color[i] = 1;
    stack.push(i);
    for (_, &t) in imports[i].iter() {
        match color[t] {
            1 => {
                let pos = stack.iter().position(|&x| x == t).unwrap_or(0);
                let mut cyc: Vec<String> = stack[pos..].iter().map(|&x| names[x].clone()).collect();
                cyc.push(names[t].clone());
                return Some(cyc.join(" → "));
            }
            0 => {
                if let Some(c) = dfs_cycle(t, imports, names, color, stack) {
                    return Some(c);
                }
            }
            _ => {}
        }
    }
    stack.pop();
    color[i] = 2;
    None
}

pub fn resolve(inputs: Vec<ModuleInput>) -> Result<ModuleSet, String> {
    let mut units: Vec<Unit> = Vec::new();
    let mut by_canon: HashMap<PathBuf, usize> = HashMap::new();
    let mut prefixes: HashSet<String> = HashSet::new();
    let mut pending: Vec<usize> = Vec::new();

    // 1. 输入 → 单元（依赖包在前；入口最后，main 名受特例保护）
    for input in inputs {
        let prog = dyad_syntax::parse_in_file(&input.src, &input.path.display().to_string())
            .map_err(|e| {
                format!(
                    "E_PARSE: {} 解析失败：\n{}",
                    input.path.display(),
                    e.to_diagnostic().render()
                )
            })?;
        let canon = input
            .path
            .canonicalize()
            .unwrap_or_else(|_| input.path.clone());
        let idx = units.len();
        let prefix = unique_prefix(&input.name, &mut prefixes);
        units.push(Unit {
            name: input.name.clone(),
            path: input.path.clone(),
            dir: input.path.parent().unwrap_or(Path::new(".")).to_path_buf(),
            prog,
            all_pub: input.all_pub,
            pkg: if input.all_pub {
                Some(input.name)
            } else {
                None
            },
            syms: HashMap::new(),
            prefix,
            imports: HashMap::new(),
        });
        by_canon.insert(canon, idx);
        pending.push(idx);
    }
    let entry_idx = units.len() - 1;

    // 2. 依赖包入口内部的本地 use：T-DM4-02 起支持多文件包（包内模块继承入口包名，
    //    由步骤 3 递归加载；宿主选择性导入按包内定义单元解析）

    // 3. 工作表：逐单元解析本地 use 边（文件模块递归加载；processed 防重复入队）
    let mut processed: HashSet<usize> = HashSet::new();
    while let Some(idx) = pending.pop() {
        if !processed.insert(idx) {
            continue;
        }
        let uses: Vec<(usize, UseDecl)> = units[idx]
            .prog
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match it {
                Item::Use(u) if is_local_use(u) => Some((i, u.clone())),
                _ => None,
            })
            .collect();
        for (item_idx, u) in uses {
            let target =
                if let Some(t) = units.iter().position(|x| x.all_pub && x.name == u.path[0]) {
                    t
                } else {
                    let mut p = units[idx].dir.clone();
                    for seg in &u.path {
                        p.push(seg);
                    }
                    p.set_extension("dyad");
                    let t = load_file(&p, &mut units, &mut by_canon, &mut prefixes, idx)?;
                    if !processed.contains(&t) {
                        pending.push(t);
                    }
                    t
                };
            units[idx].imports.insert(item_idx, target);
        }
    }

    // 3.5 循环导入检测：模块图 DFS 染色（GRAY=在栈中，BLACK=完成）
    {
        let imports: Vec<HashMap<usize, usize>> = units.iter().map(|u| u.imports.clone()).collect();
        let names: Vec<String> = units.iter().map(|u| u.path.display().to_string()).collect();
        let mut color = vec![0u8; units.len()];
        if let Some(cyc) = dfs_cycle(0, &imports, &names, &mut color, &mut Vec::new()) {
            return Err(format!(
                "E_CYCLE: 循环导入：{cyc}（Dyad 模块图不允许环，请把共享符号下沉到独立模块）"
            ));
        }
    }

    // 4. 收集顶层符号 + use 的 ns/选择性绑定
    for u in units.iter_mut() {
        for it in &u.prog.items {
            match it {
                Item::Fn(f) => {
                    u.syms.insert(f.name.clone(), f.is_pub);
                }
                Item::Struct(s) => {
                    u.syms.insert(s.name.clone(), s.is_pub);
                }
                Item::Enum(e) => {
                    u.syms.insert(e.name.clone(), e.is_pub);
                }
                _ => {}
            }
        }
    }
    // ns/选择性绑定：HashMap<单元, HashMap<ns, NsEdge>> 暂存
    let mut ns_edges: Vec<HashMap<String, NsEdge>> = vec![HashMap::new(); units.len()];
    let mut sel_edges: Vec<HashMap<String, (usize, String, Span)>> =
        vec![HashMap::new(); units.len()];
    for (idx, u) in units.iter().enumerate() {
        for (item_idx, &target) in &u.imports {
            let Item::Use(use_) = &u.prog.items[*item_idx] else {
                continue;
            };
            let ns = use_
                .alias
                .clone()
                .unwrap_or_else(|| use_.path.last().cloned().unwrap_or_default());
            let edge = NsEdge {
                target,
                selective: use_.selective.clone(),
            };
            // 同 ns 指向不同模块 → 歧义错误；同模块 → 合并 selective 清单
            match ns_edges[idx].get(&ns).map(|e| e.target) {
                Some(prev) if prev != target => {
                    return Err(format!(
                        "E_USE: {} 中命名空间 {ns} 指向了两个模块（{} 与 {}）",
                        u.path.display(),
                        units[prev].path.display(),
                        units[target].path.display()
                    ));
                }
                Some(_) => {
                    let e = ns_edges[idx].get_mut(&ns).unwrap();
                    match (&mut e.selective, use_.selective.clone()) {
                        (_, None) => e.selective = None,
                        (None, _) => {}
                        (Some(a), Some(b)) => a.extend(b),
                    }
                }
                None => {
                    ns_edges[idx].insert(ns, edge);
                }
            }
            if let Some(names) = &use_.selective {
                for n in names {
                    // 多文件包（T-DM4-02）：入口未声明该符号时，在包内各模块中定位定义单元
                    let mut sym_target = target;
                    if !units[target].syms.contains_key(n) && units[target].all_pub {
                        if let Some(pk) = &units[target].pkg {
                            for (j, uj) in units.iter().enumerate() {
                                if j != target
                                    && uj.pkg.as_deref() == Some(pk.as_str())
                                    && uj.syms.contains_key(n)
                                {
                                    sym_target = j;
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(prev) = sel_edges[idx].get(n) {
                        if prev.0 != sym_target {
                            return Err(format!(
                                "E_USE: {} 中符号 {n} 同时导入自两个模块",
                                u.path.display()
                            ));
                        }
                    } else {
                        sel_edges[idx].insert(n.clone(), (sym_target, n.clone(), use_.span));
                    }
                }
            }
        }
    }
    // 选择性导入与本文件顶层声明冲突 → 歧义错误；未导出/不存在 → D0115
    let mut diags: Vec<Diagnostic> = Vec::new();
    // D0119：逐单元检查「本地文件与内建前缀同名但 use 未写 ./」
    for u in &units {
        diags.extend(builtin_shadow_diags(&u.prog, &u.dir));
    }
    for (idx, sel) in sel_edges.iter().enumerate() {
        for (n, (t, _, span)) in sel {
            if units[idx].syms.contains_key(n) {
                return Err(format!(
                    "E_USE: {} 中导入符号 {n} 与本文件顶层声明重名（重命名一方或改用 ns.符号 调用）",
                    units[idx].path.display()
                ));
            }
            // D0115：选择性导入的符号必须存在且已导出（span 定位到 use 行）；
            // all_pub（依赖包拼接兼容语义）视为全导出
            let tu = &units[*t];
            match tu.syms.get(n) {
                None if tu.all_pub => {}
                None => diags.push(diag_in(
                    *span,
                    "D0115",
                    format!("模块 {} 没有顶层符号 {n}", tu.name),
                )),
                Some(false) if !tu.all_pub => diags.push(diag_in(
                    *span,
                    "D0115",
                    format!("符号 {n} 未导出：在 {} 加 pub 前缀（模块系统 v0）", tu.name),
                )),
                _ => {}
            }
        }
    }

    // 5. 跨模块重名判定：全为「扁平单元」（依赖包 + 入口）→ E_DUP（保持拼接语义）；
    //    涉及本地文件模块 → 重命名消歧（入口的 main 受特例保护，永不重命名）
    let mut count: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, u) in units.iter().enumerate() {
        for n in u.syms.keys() {
            count.entry(n).or_default().push(i);
        }
    }
    let mut mangled: HashSet<(usize, String)> = HashSet::new();
    for (n, owners) in &count {
        if owners.len() < 2 {
            continue;
        }
        let all_flat = owners.iter().all(|&i| units[i].all_pub || i == entry_idx);
        if all_flat {
            let names: Vec<String> = owners
                .iter()
                .map(|&i| {
                    if i == entry_idx {
                        "主程序".to_string()
                    } else {
                        format!("依赖包 {}", units[i].name)
                    }
                })
                .collect();
            return Err(format!(
                "E_DUP: 顶层声明 {n} 重名：{}（本地文件模块引入命名空间后可同名，\
                 请为一方加前缀或改用模块化组织）",
                names.join(" 与 ")
            ));
        }
        for &i in owners {
            if i == entry_idx && *n == "main" {
                continue; // 入口 main 永不重命名（CLI/compile 按名查找）
            }
            mangled.insert((i, n.to_string()));
        }
    }

    // 6. 改写计划：每单元的 own/sel/ns 最终名映射 + 过滤器符号集
    let mut plans: Vec<RwPlan> = Vec::with_capacity(units.len());
    for (idx, u) in units.iter().enumerate() {
        let mut own = HashMap::new();
        for n in u.syms.keys() {
            let fin = if mangled.contains(&(idx, n.clone())) {
                mangle_name(&u.prefix, n)
            } else {
                n.clone()
            };
            own.insert(n.clone(), fin);
        }
        let mut sel = HashMap::new();
        for (bare, (t, sym, _)) in &sel_edges[idx] {
            let tp = &units[*t];
            let fin = if mangled.contains(&(*t, sym.clone())) {
                mangle_name(&tp.prefix, sym)
            } else {
                sym.clone()
            };
            sel.insert(bare.clone(), fin);
        }
        // ns 表：目标符号 → Some(final) / None(存在但未导出，引用时报 D0115)
        let mut ns = HashMap::new();
        for (ns_name, edge) in &ns_edges[idx] {
            let mut table = HashMap::new();
            // 多文件包（T-DM4-02）：命名空间表并入包内各模块的导出符号
            let mut owners: Vec<usize> = vec![edge.target];
            if units[edge.target].all_pub {
                if let Some(pk) = &units[edge.target].pkg {
                    for (j, uj) in units.iter().enumerate() {
                        if j != edge.target && uj.pkg.as_deref() == Some(pk.as_str()) {
                            owners.push(j);
                        }
                    }
                }
            }
            for &oi in &owners {
                for (sym, &pub_) in &units[oi].syms {
                    if table.contains_key(sym) {
                        continue;
                    }
                    let exported = pub_ || units[oi].all_pub;
                    let fin = if mangled.contains(&(oi, sym.clone())) {
                        mangle_name(&units[oi].prefix, sym)
                    } else {
                        sym.clone()
                    };
                    // selective 限定可见清单
                    let visible = match &edge.selective {
                        Some(list) => list.contains(sym),
                        None => true,
                    };
                    table.insert(
                        sym.clone(),
                        if exported && visible { Some(fin) } else { None },
                    );
                }
            }
            ns.insert(ns_name.clone(), table);
        }
        let mut allowed: HashSet<String> = own.values().cloned().collect();
        allowed.extend(sel.values().cloned());
        for table in ns.values() {
            for v in table.values().flatten() {
                allowed.insert(v.clone());
            }
        }
        plans.push(RwPlan {
            own,
            sel,
            ns,
            allowed: Rc::new(allowed),
        });
    }

    // 8. 作用域表：顶层函数最终名 / impl 方法名 → 单元可见符号集（重名方法并集）
    let mut scope: ModuleScope = HashMap::new();
    for (idx, u) in units.iter().enumerate() {
        let allowed = plans[idx].allowed.clone();
        let mut names: Vec<String> = Vec::new();
        for it in &u.prog.items {
            match it {
                Item::Fn(f) => {
                    if let Some(n) = plans[idx].own.get(&f.name) {
                        names.push(n.clone());
                    }
                }
                Item::Impl(im) => {
                    for f in &im.fns {
                        names.push(f.name.clone());
                    }
                }
                _ => {}
            }
        }
        for name in names {
            match scope.get_mut(&name) {
                Some(set) => {
                    let s = Rc::make_mut(set);
                    s.extend(allowed.iter().cloned());
                }
                None => {
                    scope.insert(name, allowed.clone());
                }
            }
        }
    }

    // 7. 逐单元改写 + 链接（本地 use 行剥除；py use 去重）
    let mut items: Vec<Item> = Vec::new();
    // 已加载文件快照（units 随后被消费）：CLI 孤儿模块告警用
    let files: Vec<PathBuf> = units.iter().map(|u| u.path.clone()).collect();
    // C12：函数体内孤儿 doc 注释跨单元合并，fmt 旁路复原用
    let mut orphan_docs: Vec<(usize, usize, String)> = Vec::new();
    let mut py_seen: HashSet<(String, String)> = HashSet::new();
    for (idx, u) in units.into_iter().enumerate() {
        let plan = plans[idx].clone();
        orphan_docs.extend(u.prog.orphan_docs);
        let mut rw = Rw {
            plan: &plan,
            module: u.name.clone(),
            diags: &mut diags,
            cur_span: ZERO_SPAN,
        };
        for (i, mut it) in u.prog.items.into_iter().enumerate() {
            if u.imports.contains_key(&i) {
                continue; // 本地 use 行：已展开，剥除
            }
            if let Item::Use(use_) = &it {
                // py use 去重（多模块重复声明只保留一条）；其余原样保留
                if use_.is_py {
                    let alias = use_
                        .alias
                        .clone()
                        .unwrap_or_else(|| use_.path.last().cloned().unwrap_or_default());
                    let key = (alias.clone(), use_.path[1..].join("."));
                    if !py_seen.insert(key) {
                        continue;
                    }
                }
                items.push(it);
                continue;
            }
            rw.item(&mut it);
            items.push(it);
        }
    }

    Ok(ModuleSet {
        program: Program { items, orphan_docs },
        diags,
        scope,
        files,
    })
}

// ── AST 改写 ────────────────────────────────────────────────

struct Rw<'p> {
    plan: &'p RwPlan,
    module: String,
    diags: &'p mut Vec<Diagnostic>,
    cur_span: Span,
}

impl<'p> Rw<'p> {
    fn report_d0115(&mut self, msg: String) {
        self.diags.push(diag_in(
            self.cur_span,
            "D0115",
            format!("[{}] {}", self.module, msg),
        ));
    }

    /// ns.符号 解析 → 最终名；缺失/未导出报 D0115，None = 不改写
    fn ns_resolve(&mut self, ns: &str, sym: &str) -> Option<String> {
        let Some(table) = self.plan.ns.get(ns) else {
            return None;
        };
        match table.get(sym) {
            Some(Some(fin)) => Some(fin.clone()),
            Some(None) => {
                self.report_d0115(format!(
                    "符号 {ns}.{sym} 未导出：在其定义文件加 pub 前缀（模块系统 v0）"
                ));
                None
            }
            None => {
                self.report_d0115(format!("模块 {ns} 没有顶层符号 {sym}"));
                None
            }
        }
    }

    /// 本文件符号 / 导入符号 → 最终名（不改写返回 None）
    fn resolve_name(&self, name: &str, sc: &Scopes) -> Option<String> {
        if sc.shadowed(name) {
            return None;
        }
        if let Some(f) = self.plan.own.get(name) {
            return Some(f.clone());
        }
        if let Some(f) = self.plan.sel.get(name) {
            return Some(f.clone());
        }
        None
    }

    fn item(&mut self, it: &mut Item) {
        match it {
            Item::Struct(s) => {
                if let Some(f) = self.plan.own.get(&s.name) {
                    s.name = f.clone();
                }
                // RFC-0008：类型参数入作用域，字段类型中的 T 不被当作顶层符号改写
                let mut sc = Scopes::default();
                sc.tys.push(s.type_params.iter().cloned().collect());
                for fl in &mut s.fields {
                    self.ty(&mut fl.ty, &mut sc);
                }
            }
            Item::Enum(e) => {
                if let Some(f) = self.plan.own.get(&e.name) {
                    e.name = f.clone();
                }
                for v in &mut e.variants {
                    for t in &mut v.payload {
                        self.ty(t, &mut Scopes::default());
                    }
                }
            }
            Item::Impl(im) => {
                match &mut im.target {
                    ImplTarget::Inherent { name, type_args } => {
                        if let Some(f) = self.plan.own.get(name) {
                            *name = f.clone();
                        }
                        let mut sc = Scopes::default();
                        for t in type_args {
                            self.ty(t, &mut sc);
                        }
                    }
                    ImplTarget::From { from, for_name } => {
                        self.ty(from, &mut Scopes::default());
                        if let Some(f) = self.plan.own.get(for_name) {
                            *for_name = f.clone();
                        }
                    }
                }
                for f in &mut im.fns {
                    self.fn_def(f);
                }
            }
            Item::Fn(f) => {
                if let Some(nf) = self.plan.own.get(&f.name) {
                    f.name = nf.clone();
                }
                self.fn_def(f);
            }
            Item::Use(_) => {}
        }
    }

    /// 单个函数（含 impl 方法）：签名 + 函数体
    fn fn_def(&mut self, f: &mut FnDef) {
        self.cur_span = f.span;
        let mut sc = Scopes::default();
        sc.tys.push(f.type_params.iter().cloned().collect());
        let mut ps: HashSet<String> = HashSet::new();
        for p in &mut f.params {
            self.ty(&mut p.ty, &mut sc);
            ps.insert(p.name.clone());
        }
        sc.vals.push(ps);
        for p in &mut f.params {
            if let Some(d) = &mut p.default {
                self.expr(d, &mut sc);
            }
        }
        if let Some(r) = &mut f.ret {
            self.ty(r, &mut sc);
        }
        self.block(&mut f.body, &mut sc);
    }

    fn block(&mut self, b: &mut Block, sc: &mut Scopes) {
        sc.vals.push(HashSet::new());
        for s in &mut b.stmts {
            self.stmt(s, sc);
        }
        if let Some(t) = &mut b.tail {
            self.expr(t, sc);
        }
        sc.vals.pop();
    }

    fn stmt(&mut self, s: &mut Stmt, sc: &mut Scopes) {
        match s {
            Stmt::Let { pat, ty, value, .. } => {
                if let Some(t) = ty {
                    self.ty(t, sc);
                }
                self.expr(value, sc);
                self.pat(pat, sc);
            }
            Stmt::Guard {
                pat,
                expr,
                else_body,
                ..
            } => {
                self.expr(expr, sc);
                if let Some(p) = pat {
                    self.pat(p, sc);
                }
                self.block(else_body, sc);
            }
            Stmt::If {
                cond, then, else_, ..
            } => {
                self.expr(cond, sc);
                self.block(then, sc);
                match else_ {
                    Some(ElseBranch::If(inner)) => self.stmt(inner, sc),
                    Some(ElseBranch::Block(b)) => self.block(b, sc),
                    None => {}
                }
            }
            Stmt::For {
                pat, iter, body, ..
            } => {
                self.expr(iter, sc);
                sc.vals.push(HashSet::new());
                self.pat(pat, sc);
                self.block(body, sc);
                sc.vals.pop();
            }
            Stmt::While { cond, body, .. } => {
                // C4 批：条件与循环体同层分析（while 无绑定模式）
                self.expr(cond, sc);
                self.block(body, sc);
            }
            Stmt::Break(_) => {}
            Stmt::Return(v, _) => {
                if let Some(e) = v {
                    self.expr(e, sc);
                }
            }
            Stmt::Defer(e, _) => self.expr(e, sc),
            Stmt::Assign { target, value, .. } => {
                self.expr(target, sc);
                self.expr(value, sc);
            }
            Stmt::Select { arms, .. } => {
                for arm in arms {
                    if let Some(op) = &mut arm.op {
                        self.expr(op, sc);
                    }
                    sc.vals.push(HashSet::new());
                    if let Some(b) = &arm.bind {
                        if let Some(set) = sc.vals.last_mut() {
                            set.insert(b.clone());
                        }
                    }
                    match &mut arm.body {
                        MatchBody::Expr(e) => self.expr(e, sc),
                        MatchBody::Block(b) => self.block(b, sc),
                    }
                    sc.vals.pop();
                }
            }
            Stmt::Expr(e, _) => self.expr(e, sc),
        }
    }

    /// 模式改写：变体路径前缀改写，绑定名进当前作用域（遮蔽后续改写）
    fn pat(&mut self, p: &mut Pattern, sc: &mut Scopes) {
        match p {
            Pattern::Wildcard | Pattern::Literal(_) => {}
            Pattern::Binding(n) => {
                if let Some(set) = sc.vals.last_mut() {
                    set.insert(n.clone());
                }
            }
            Pattern::Tuple(ps) => {
                for p2 in ps {
                    self.pat(p2, sc);
                }
            }
            Pattern::Variant {
                path,
                payloads,
                named,
            } => {
                self.variant_path(path, sc);
                if let Some(ps) = payloads {
                    for p2 in ps {
                        self.pat(p2, sc);
                    }
                }
                if let Some(ns) = named {
                    for (_, p2) in ns {
                        self.pat(p2, sc);
                    }
                }
            }
        }
    }

    /// 变体路径：[Color, Red] / [utils, Color, Red] → 首段改写为最终名
    fn variant_path(&mut self, path: &mut Vec<String>, sc: &mut Scopes) {
        if path.is_empty() {
            return;
        }
        if sc.shadowed(&path[0]) {
            return;
        }
        // ns.枚举.变体：[ns, Enum, Variant, ...]
        if path.len() >= 3 {
            if !sc.shadowed(&path[0]) && self.plan.ns.contains_key(&path[0]) {
                let ns = path[0].clone();
                let sym = path[1].clone();
                if let Some(fin) = self.ns_resolve(&ns, &sym) {
                    path[0] = fin;
                    path.remove(1);
                }
                return;
            }
        }
        if let Some(f) = self.resolve_name(&path[0], sc) {
            path[0] = f;
        }
    }

    fn ty(&mut self, t: &mut Type, sc: &mut Scopes) {
        match t {
            Type::Path { path, args } => {
                for a in args {
                    self.ty(a, sc);
                }
                if path.is_empty() {
                    return;
                }
                if sc.ty_shadowed(&path[0]) {
                    return;
                }
                // ns.类型：[ns, Sym] → [final]
                if path.len() >= 2 && self.plan.ns.contains_key(&path[0]) {
                    let ns = path[0].clone();
                    let sym = path[1].clone();
                    if let Some(fin) = self.ns_resolve(&ns, &sym) {
                        path[0] = fin;
                        path.remove(1);
                    }
                    return;
                }
                if let Some(f) = self.resolve_name(&path[0], sc) {
                    path[0] = f;
                }
            }
            Type::Option(inner) => self.ty(inner, sc),
            Type::Tuple(ts) => {
                for t2 in ts {
                    self.ty(t2, sc);
                }
            }
            Type::Fn { params, ret } => {
                for p in params {
                    self.ty(p, sc);
                }
                if let Some(r) = ret {
                    self.ty(r, sc);
                }
            }
        }
    }

    fn expr(&mut self, e: &mut Expr, sc: &mut Scopes) {
        match e {
            Expr::Int { .. }
            | Expr::Float { .. }
            | Expr::Duration { .. }
            | Expr::Bool { .. }
            | Expr::NoneLit { .. } => {}
            Expr::Str { parts, .. } => {
                for p in parts {
                    if let StrPart::Interp(x) = p {
                        self.expr(x, sc);
                    }
                }
            }
            Expr::List { items, .. } | Expr::Tuple { items, .. } => {
                for it in items {
                    self.expr(it, sc);
                }
            }
            Expr::Map { entries, .. } => {
                for (_, v) in entries {
                    self.expr(v, sc);
                }
            }
            Expr::Path { segs, span } => self.path(segs, *span, sc),
            Expr::Field { recv, .. } => self.expr(recv, sc),
            Expr::Method {
                recv,
                type_args,
                args,
                ..
            } => {
                self.expr(recv, sc);
                for t in type_args {
                    self.ty(t, sc);
                }
                for a in args {
                    self.expr(&mut a.value, sc);
                }
            }
            Expr::Call { callee, args, .. } => {
                self.expr(callee, sc);
                for a in args {
                    self.expr(&mut a.value, sc);
                }
            }
            Expr::Index { recv, idx, .. } => {
                self.expr(recv, sc);
                self.expr(idx, sc);
            }
            Expr::Question { inner, .. }
            | Expr::UnaryNeg { inner, .. }
            | Expr::UnaryNot { inner, .. } => self.expr(inner, sc),
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs, sc);
                self.expr(rhs, sc);
            }
            Expr::Range { from, to, .. } => {
                self.expr(from, sc);
                if let Some(t) = to {
                    self.expr(t, sc);
                }
            }
            Expr::Match {
                scrutinee,
                arms,
                span,
            } => {
                self.cur_span = *span;
                self.expr(scrutinee, sc);
                for arm in arms {
                    sc.vals.push(HashSet::new());
                    self.pat(&mut arm.pat, sc);
                    match &mut arm.body {
                        MatchBody::Expr(x) => self.expr(x, sc),
                        MatchBody::Block(b) => self.block(b, sc),
                    }
                    sc.vals.pop();
                }
            }
            Expr::Closure { params, body, .. } => {
                sc.vals.push(params.iter().cloned().collect());
                self.block(body, sc);
                sc.vals.pop();
            }
            Expr::Spawn { inner, name, .. } => {
                self.expr(inner, sc);
                if let Some(n) = name {
                    self.expr(n, sc);
                }
            }
            Expr::Return { value, .. } => {
                if let Some(v) = value {
                    self.expr(v, sc);
                }
            }
        }
    }

    /// 路径引用改写（值 / 调用共用）：
    /// - 单段：本文件符号 / 选择性导入 → 最终名（局部遮蔽 / 内建 / 未知不动）
    /// - 多段 ns.符号：解析 ns → [final]（函数/struct 字面量收拢为单段），
    ///   [ns, Enum, Variant, ...] → [final, Variant, ...]
    /// - 多段本文件枚举：[Color, Red] → [final, Red]
    fn path(&mut self, segs: &mut Vec<String>, span: Span, sc: &mut Scopes) {
        if span.line != 0 {
            self.cur_span = span;
        }
        if segs.is_empty() || sc.shadowed(&segs[0]) {
            return;
        }
        if segs.len() == 1 {
            if let Some(f) = self.resolve_name(&segs[0], sc) {
                segs[0] = f;
            }
            return;
        }
        // ns.符号（可能带后缀字段/变体链）
        if self.plan.ns.contains_key(&segs[0]) {
            let ns = segs[0].clone();
            let sym = segs[1].clone();
            if let Some(fin) = self.ns_resolve(&ns, &sym) {
                segs[0] = fin;
                segs.remove(1);
            }
            return;
        }
        if let Some(f) = self.resolve_name(&segs[0], sc) {
            segs[0] = f;
        }
    }
}

/// 改写期作用域：值名（遮蔽顶层符号）+ 类型参数名
#[derive(Default)]
struct Scopes {
    vals: Vec<HashSet<String>>,
    tys: Vec<HashSet<String>>,
}

impl Scopes {
    fn shadowed(&self, name: &str) -> bool {
        self.vals.iter().any(|s| s.contains(name))
    }
    fn ty_shadowed(&self, name: &str) -> bool {
        self.tys.iter().any(|s| s.contains(name))
    }
}
