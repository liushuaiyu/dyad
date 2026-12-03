//! dyad doc 子命令（待办清单补漏 P2「文档注释 + 文档生成器」，2026-12-03）：
//! 从源码提取 `##` 文档注释 + 声明签名，生成 markdown 参考文档（文档站生成通路）。
//!
//! 用法：
//!   dyad doc <file.dyad> [-o OUTDIR]     单文件 → <OUTDIR>/<stem>.md
//!   dyad doc <dir>      [-o OUTDIR]      递归收集 *.dyad，每源文件一个 <stem>.md（平铺）
//!
//! 设计要点：
//! - 签名行复用 dyad_fmt 的公开渲染函数（struct_head/field_line/enum_head/variant_line/
//!   impl_head/fn_signature）——与 fmt 同源，防「文档签名 ≠ 实际语法」漂移
//! - 解析失败的文件直接报错退出 1，不生成半可信文档（文档站只收可信签名）
//! - 工具定位 = 静态提取器（非检查器）：解析成功即可生成，不做类型检查
//!
//! 已知边界：doc 注释若写在行尾（`foo()  ## 注释`）会附着到下一声明（lexer 行级发射语义）
use std::path::{Path, PathBuf};

use dyad_syntax::{parse, Item};

/// 递归收集 .dyad 源文件（跳过隐藏目录 / target / 生成产物目录）
fn collect_dyad_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for e in entries.flatten() {
        let p = e.path();
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            if name == "target" || name == "doc_out" {
                continue;
            }
            collect_dyad_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "dyad") {
            out.push(p);
        }
    }
}

/// 文档正文行（lexer text 保留 `##` 后的前导空格，与 fmt 渲染行为一致，不 trim）
fn doc_lines(doc: &[String]) -> String {
    doc.iter()
        .map(|d| d.trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 嵌套成员（字段/变体/方法）的文档注释 → 代码块内 `##` 行（忠实反映源码形态）
fn push_doc_lines(body: &mut String, doc: &[String], indent: &str) {
    for d in doc {
        body.push_str(&format!("\n{indent}##{}", d.trim_end()));
    }
}

/// 单个声明 → markdown 小节
fn item_md(item: &Item) -> Option<String> {
    match item {
        Item::Use(_) => None, // use 是导入面，不进参考文档
        Item::Struct(s) => {
            let mut body = String::from("```dyad\n");
            body.push_str(&dyad_fmt::struct_head(s));
            for f in &s.fields {
                push_doc_lines(&mut body, &f.doc, "    ");
                body.push_str(&format!("\n    {}", dyad_fmt::field_line(f)));
            }
            body.push_str("\n```");
            Some(format!(
                "## struct {}{}\n\n{}",
                s.name,
                vis(s.is_pub),
                body_with(&doc_lines(&s.doc), &body)
            ))
        }
        Item::Enum(e) => {
            let mut body = String::from("```dyad\n");
            body.push_str(&dyad_fmt::enum_head(e));
            for v in &e.variants {
                push_doc_lines(&mut body, &v.doc, "    ");
                body.push_str(&format!("\n    {}", dyad_fmt::variant_line(v)));
            }
            body.push_str("\n```");
            Some(format!(
                "## enum {}{}\n\n{}",
                e.name,
                vis(e.is_pub),
                body_with(&doc_lines(&e.doc), &body)
            ))
        }
        Item::Impl(i) => {
            let mut body = String::from("```dyad\n");
            body.push_str(&dyad_fmt::impl_head(i));
            for f in &i.fns {
                push_doc_lines(&mut body, &f.doc, "    ");
                body.push_str(&format!("\n    {}", dyad_fmt::fn_signature(f, f.is_pub)));
            }
            body.push_str("\n```");
            Some(format!(
                "## impl {}{}\n\n{}",
                impl_name(i),
                vis(i.is_pub),
                body_with(&doc_lines(&i.doc), &body)
            ))
        }
        Item::Fn(f) => {
            let body = format!("```dyad\n{}\n```", dyad_fmt::fn_signature(f, f.is_pub));
            Some(format!(
                "## fn {}{}\n\n{}",
                f.name,
                vis(f.is_pub),
                body_with(&doc_lines(&f.doc), &body)
            ))
        }
    }
}

fn vis(is_pub: bool) -> String {
    if is_pub {
        " `pub`".to_string()
    } else {
        String::new()
    }
}

/// impl 目标名（标题用）
fn impl_name(i: &dyad_syntax::ImplDef) -> String {
    match &i.target {
        dyad_syntax::ImplTarget::Inherent { name, .. } => name.clone(),
        dyad_syntax::ImplTarget::From { for_name, .. } => for_name.clone(),
    }
}

/// 正文组装：有文档注释则正文在前、签名块在后；无则仅签名块
fn body_with(doc: &str, code: &str) -> String {
    if doc.is_empty() {
        code.to_string()
    } else {
        format!("{doc}\n\n{code}")
    }
}

/// 单文件 → markdown 文本（解析失败返回 Err）
fn file_md(path: &Path) -> Result<String, String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("读取 {path:?} 失败：{e}"))?;
    let prog = parse(&src).map_err(|e| {
        format!(
            "{}: 文档生成要求源码可解析（{} 行 {} 列：{}）",
            path.display(),
            e.line,
            e.col,
            e.msg
        )
    })?;
    let mut md = format!(
        "# {} — 参考文档\n\n> 由 `dyad doc` 生成（源：{}）。签名经 dyad_fmt 渲染，与实际语法同源。\n",
        path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        path.display()
    );
    let mut n = 0;
    for item in &prog.items {
        if let Some(sec) = item_md(item) {
            md.push_str("\n\n");
            md.push_str(&sec);
            n += 1;
        }
    }
    if n == 0 {
        md.push_str("\n\n（无可文档声明）");
    }
    Ok(md)
}

/// dyad doc 入口：返回退出码（0 成功）
pub fn cmd_doc(target: &str, outdir: &str) -> Result<u8, String> {
    let out = PathBuf::from(outdir);
    let root = Path::new(target);
    let files: Vec<PathBuf> = if root.is_file() {
        vec![root.to_path_buf()]
    } else if root.is_dir() {
        let mut v = Vec::new();
        collect_dyad_files(root, &mut v);
        v.sort();
        if v.is_empty() {
            return Err(format!("{target}: 目录下没有 .dyad 文件"));
        }
        v
    } else {
        return Err(format!("{target}: 文件或目录不存在"));
    };

    std::fs::create_dir_all(&out).map_err(|e| format!("创建 {outdir:?} 失败：{e}"))?;
    // 平铺命名：stem.md；跨目录同名 → 报错拒绝（不静默覆盖）
    let mut used: std::collections::HashMap<String, PathBuf> = std::collections::HashMap::new();
    let mut written = 0;
    for f in &files {
        let stem = f
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unnamed".into());
        if let Some(prev) = used.get(&stem) {
            return Err(format!(
                "重名冲突：{prev:?} 与 {f:?} 都生成 {stem}.md（-o 目录平铺命名不覆盖，请分开生成）"
            ));
        }
        used.insert(stem.clone(), f.clone());
        let md = file_md(f)?;
        let out_path = out.join(format!("{stem}.md"));
        std::fs::write(&out_path, &md).map_err(|e| format!("写 {out_path:?} 失败：{e}"))?;
        println!("  {} → {}", f.display(), out_path.display());
        written += 1;
    }
    println!("文档生成完成：{written} 个文件 → {outdir}/");
    Ok(0)
}
