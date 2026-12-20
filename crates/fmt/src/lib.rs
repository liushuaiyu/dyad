//! dyad-fmt：格式化器原型（Phase 2 第一项）
//!
//! AST → 规范文本渲染器。规范规则（v0.1）：
//! - 缩进：每层 4 空格
//! - 顶层 item 之间恰好一个空行；块内无空行
//! - 运算符两侧空格；逗号后空格；冒号后空格（类型标注 / 命名参数 / 块头）
//! - 二元表达式按优先级还原括号：解析时显式写的括号（左右子树优先级不符
//!   合结合律的形态）在渲染时补回，保证 fmt 输出重解析后 AST 形状不变
//! - 块终止符：全部用换行 + 缩进表达（Dyad 无块终结符 token）
//!
//! 幂等性：render(parse(render(ast))) == render(ast)，
//! 即 fmt 两遍零 diff（tests 有五示例断言）。
//!
//! 已知限制（原型）：
//! - `#` 行注释保留（lexer 旁路表：fmt 按语句/item 首行源行号插回，
//!   全行注释按原缩进复原、行尾注释附回语句首行；match/select 臂内
//!   注释提升到语句边界、块内空行仍不保留）
//! - `##` 文档注释保留（附着在 item / struct 字段 / impl 函数上）
//! - 闭包参数的类型标注不保留（parser 丢弃，AST 未记录）
//! - 不做行宽折行

use dyad_syntax::*;

/// 源码 → 规范文本（解析失败返回错误；含注释保留）
pub fn format_source(src: &str) -> Result<String, ParseError> {
    let prog = parse(src)?;
    let mut comments = match lex_tracked(src) {
        Ok(t) => t.comments,
        // 注释旁路失败（词法错误）不阻断 fmt——parse 已通过即输出无注释文本
        Err(_) => Vec::new(),
    };
    // C12：函数体内孤儿 doc 注释（Program.orphan_docs）与 `#` 行注释同通道
    // 复原——按源行号混入旁路表，flush_before 按原缩进插回
    for (line, col, text) in &prog.orphan_docs {
        comments.push(Comment {
            line: *line,
            col: *col,
            indent: col.saturating_sub(1),
            trailing: false,
            text: format!("##{}", text),
        });
    }
    comments.sort_by_key(|c| c.line);
    Ok(format_program_with(&prog, comments))
}

/// AST → 规范文本（无注释）
pub fn format_program(p: &Program) -> String {
    format_program_with(p, Vec::new())
}

/// AST + 注释旁路表 → 规范文本
pub fn format_program_with(p: &Program, comments: Vec<Comment>) -> String {
    let mut f = Fmt {
        out: String::new(),
        comments,
        ci: 0,
        pending_trail: String::new(),
    };
    let mut first = true;
    for item in &p.items {
        if !first {
            f.out.push('\n');
        }
        first = false;
        let anchor = item_line(item);
        f.flush_before(anchor, 0);
        f.arm_trail(anchor);
        f.item(item);
        f.pending_trail.clear();
    }
    // 文件尾剩余注释
    f.flush_before(usize::MAX, 0);
    f.out
}

/// item 首行源行号（注释插回锚点）
fn item_line(item: &Item) -> usize {
    match item {
        Item::Use(u) => u.span.line,
        Item::Struct(s) => s.span.line,
        Item::Enum(e) => e.span.line,
        Item::Impl(i) => i.span.line,
        Item::Fn(f) => f.span.line,
    }
}

/// 语句首行源行号（注释插回锚点）
fn stmt_line(s: &Stmt) -> usize {
    match s {
        Stmt::Let { span, .. }
        | Stmt::Guard { span, .. }
        | Stmt::If { span, .. }
        | Stmt::For { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::Select { span, .. } => span.line,
        Stmt::Return(_, sp) | Stmt::Defer(_, sp) | Stmt::Break(sp) => sp.line,
        Stmt::Expr(e, _) => e.span().line,
    }
}

struct Fmt {
    out: String,
    /// 注释旁路表（源码顺序）
    comments: Vec<Comment>,
    /// 下一条待插回注释的下标
    ci: usize,
    /// 待附着到下一个语句/item 首行行尾的注释文本（" # …" 或空）
    pending_trail: String,
}

impl Fmt {
    /// 输出一行（level 层缩进 + 文本 + 换行）。
    /// 文本内可含换行（match 表达式的多行渲染），续行同样加缩进——
    /// 多行文本内的相对缩进已由嵌套 line() 调用生成。
    fn line(&mut self, level: usize, s: &str) {
        let ind = "    ".repeat(level);
        let mut parts = s.split('\n');
        if let Some(first) = parts.next() {
            self.out.push_str(&ind);
            self.out.push_str(first);
        }
        for p in parts {
            self.out.push('\n');
            self.out.push_str(&ind);
            self.out.push_str(p);
        }
        self.out.push('\n');
    }

    /// 输出一行并附着行尾注释
    fn line_trail(&mut self, level: usize, s: &str, trail: &str) {
        if trail.is_empty() {
            self.line(level, s);
            return;
        }
        let mut text = String::with_capacity(s.len() + trail.len());
        match s.split_once('\n') {
            Some((a, b)) => {
                text.push_str(a);
                text.push_str(trail);
                text.push('\n');
                text.push_str(b);
            }
            None => {
                text.push_str(s);
                text.push_str(trail);
            }
        }
        self.line(level, &text);
    }

    /// 消费待附着的行尾注释（语句/item 首行输出统一走此入口）
    fn head_line(&mut self, level: usize, s: &str) {
        let trail = std::mem::take(&mut self.pending_trail);
        self.line_trail(level, s, &trail);
    }

    /// 把源行号早于 anchor 的注释插回：全行注释按原缩进复原，
    /// 多行语句内部错过的行尾注释按当前层级降级为独立注释行
    fn flush_before(&mut self, anchor_line: usize, level: usize) {
        while self.ci < self.comments.len() && self.comments[self.ci].line < anchor_line {
            let c = &self.comments[self.ci];
            let (text, indent, trailing) = (c.text.clone(), c.indent, c.trailing);
            self.ci += 1;
            if trailing {
                self.line(level, &text);
            } else {
                self.line(indent / 4, &text);
            }
        }
    }

    /// 取 anchor 行的行尾注释挂到 pending（随下一个 head_line 附着）
    fn arm_trail(&mut self, anchor_line: usize) {
        self.pending_trail.clear();
        if let Some(c) = self.comments.get(self.ci) {
            if c.line == anchor_line && c.trailing {
                self.pending_trail = format!(" {}", c.text);
                self.ci += 1;
            }
        }
    }

    // ── 顶层声明 ────────────────────────────────────────────

    fn docs(&mut self, level: usize, doc: &[String]) {
        for d in doc {
            self.line(level, &format!("##{}", d));
        }
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Use(u) => self.use_decl(u),
            Item::Struct(s) => self.struct_def(s),
            Item::Enum(e) => self.enum_def(e),
            Item::Impl(i) => self.impl_def(i),
            Item::Fn(f) => self.fn_def(f, 0),
        }
    }

    fn use_decl(&mut self, u: &UseDecl) {
        self.docs(0, &u.doc);
        // 显式相对导入保留 `./`：否则 fmt 会把内建前缀同名模块的本地优先语义改坏
        let mut s = format!("use {}{}", if u.rel { "./" } else { "" }, u.path.join("."));
        if let Some(sel) = &u.selective {
            s.push_str(&format!(".{{{}}}", sel.join(", ")));
        }
        if let Some(a) = &u.alias {
            s.push_str(&format!(" as {a}"));
        }
        self.head_line(0, &s);
    }

    fn struct_def(&mut self, s: &StructDef) {
        self.docs(0, &s.doc);
        self.head_line(0, &struct_head(s));
        for f in &s.fields {
            self.docs(1, &f.doc);
            self.line(1, &field_line(f));
        }
    }

    fn enum_def(&mut self, e: &EnumDef) {
        self.docs(0, &e.doc);
        self.head_line(0, &enum_head(e));
        for v in &e.variants {
            self.docs(1, &v.doc);
            self.line(1, &variant_line(v));
        }
    }

    fn impl_def(&mut self, i: &ImplDef) {
        self.docs(0, &i.doc);
        self.head_line(0, &impl_head(i));
        for f in &i.fns {
            self.fn_def(f, 1);
        }
    }

    fn fn_def(&mut self, f: &FnDef, level: usize) {
        self.docs(level, &f.doc);
        let l = fn_signature(f, f.is_pub && level == 0);
        self.head_line(level, &l);
        self.block(&f.body, level + 1);
    }

    // ── 语句块 ──────────────────────────────────────────────

    fn block(&mut self, b: &Block, level: usize) {
        for s in &b.stmts {
            self.stmt(s, level);
        }
        if let Some(t) = &b.tail {
            let anchor = t.span().line;
            self.flush_before(anchor, level);
            self.arm_trail(anchor);
            let text = expr(t);
            self.head_line(level, &text);
            self.pending_trail.clear();
        }
    }

    /// 语句渲染入口：先插回锚点行前的注释，行尾注释挂 pending
    fn stmt(&mut self, s: &Stmt, level: usize) {
        let anchor = stmt_line(s);
        self.flush_before(anchor, level);
        self.arm_trail(anchor);
        self.stmt_inner(s, level);
        self.pending_trail.clear();
    }

    fn stmt_inner(&mut self, s: &Stmt, level: usize) {
        match s {
            Stmt::Let {
                pat,
                mutable,
                ty: t,
                value,
                ..
            } => {
                let mut l = String::from("let ");
                if *mutable {
                    l.push_str("mut ");
                }
                l.push_str(&pattern(pat));
                if let Some(t) = t {
                    l.push_str(&format!(": {}", ty(t)));
                }
                l.push_str(&format!(" = {}", expr(value)));
                self.head_line(level, &l);
            }
            Stmt::Guard {
                pat,
                expr: e,
                else_body,
                ..
            } => {
                let mut l = String::from("guard ");
                if let Some(p) = pat {
                    l.push_str(&format!("let {} = ", pattern(p)));
                }
                l.push_str(&format!("{} else:", expr(e)));
                self.head_line(level, &l);
                self.block(else_body, level + 1);
            }
            Stmt::If {
                cond, then, else_, ..
            } => self.if_chain(level, "", cond, then, else_.as_ref()),
            Stmt::For {
                pat, iter, body, ..
            } => {
                self.head_line(level, &format!("for {} in {}:", pattern(pat), expr(iter)));
                self.block(body, level + 1);
            }
            Stmt::While { cond, body, .. } => {
                // C4 批：while 条件循环（与 if 同款块形态）
                self.head_line(level, &format!("while {}:", expr(cond)));
                self.block(body, level + 1);
            }
            Stmt::Break(_) => self.head_line(level, "break"),
            Stmt::Return(v, _) => {
                let l = match v {
                    None => "return".to_string(),
                    Some(e) => format!("return {}", expr(e)),
                };
                self.head_line(level, &l);
            }
            Stmt::Defer(e, _) => self.head_line(level, &format!("defer {}", expr(e))),
            Stmt::Assign {
                target, op, value, ..
            } => {
                self.head_line(
                    level,
                    &format!("{} {} {}", expr(target), assign_op(op), expr(value)),
                );
            }
            Stmt::Expr(e, _) => self.head_line(level, &expr(e)),
            Stmt::Select { arms, .. } => {
                self.head_line(level, "select:");
                for arm in arms {
                    self.select_arm(arm, level + 1);
                }
            }
        }
    }

    /// select 臂渲染（示例 4 / 决策 #12）
    fn select_arm(&mut self, arm: &SelectArm, level: usize) {
        let head = if arm.default_ {
            "case _".to_string()
        } else {
            let op = expr(arm.op.as_ref().expect("非 default 臂必有 op"));
            match &arm.bind {
                Some(b) => format!("case {b} = {op}"),
                None => format!("case {op}"),
            }
        };
        match &arm.body {
            MatchBody::Expr(e) => {
                self.line(level, &format!("{head} => {}", expr(e)));
            }
            MatchBody::Block(b) => {
                self.line(level, &format!("{head}:"));
                self.block(b, level + 1);
            }
        }
    }

    /// if / else if / else 链（prefix 为 "else " 时内联渲染 else if）
    fn if_chain(
        &mut self,
        level: usize,
        prefix: &str,
        cond: &Expr,
        then: &Block,
        else_: Option<&ElseBranch>,
    ) {
        self.head_line(level, &format!("{prefix}if {}:", expr(cond)));
        self.block(then, level + 1);
        match else_ {
            Some(ElseBranch::If(inner)) => {
                if let Stmt::If {
                    cond, then, else_, ..
                } = inner.as_ref()
                {
                    self.if_chain(level, "else ", cond, then, else_.as_ref());
                }
            }
            Some(ElseBranch::Block(b)) => {
                self.line(level, "else:");
                self.block(b, level + 1);
            }
            None => {}
        }
    }
}

// ── 辅助：声明级片段 ────────────────────────────────────────

/// 泛型参数列表渲染（dyad doc 复用）：`[T, E]` / 空
pub fn type_params(tps: &[String]) -> String {
    if tps.is_empty() {
        String::new()
    } else {
        format!("[{}]", tps.join(", "))
    }
}

fn assign_op(op: &AssignOp) -> &'static str {
    match op {
        AssignOp::Eq => "=",
        AssignOp::PlusEq => "+=",
        AssignOp::MinusEq => "-=",
        AssignOp::StarEq => "*=",
        AssignOp::SlashEq => "/=",
    }
}

/// must 契约渲染（dyad doc 复用）：`len(1..=50)` / `fs.exists`
pub fn constraint(c: &Constraint) -> String {
    let mut s = c.path.join(".");
    if !c.args.is_empty() {
        s.push_str(&format!(
            "({})",
            c.args.iter().map(expr).collect::<Vec<_>>().join(", ")
        ));
    }
    s
}

// ── 模式 ────────────────────────────────────────────────────

fn pattern(p: &Pattern) -> String {
    match p {
        Pattern::Wildcard => "_".to_string(),
        Pattern::Binding(n) => n.clone(),
        Pattern::Tuple(ps) => format!(
            "({})",
            ps.iter().map(pattern).collect::<Vec<_>>().join(", ")
        ),
        Pattern::Variant {
            path,
            payloads,
            named,
        } => {
            let mut s = path.join(".");
            if let Some(ns) = named {
                s.push_str(&format!(
                    "({})",
                    ns.iter()
                        .map(|(n, p)| format!("{n}: {}", pattern(p)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            } else if let Some(ps) = payloads {
                s.push_str(&format!(
                    "({})",
                    ps.iter().map(pattern).collect::<Vec<_>>().join(", ")
                ));
            }
            s
        }
        Pattern::Literal(l) => literal(l),
    }
}

fn literal(l: &Lit) -> String {
    match l {
        Lit::Int(s) | Lit::Float(s) => s.clone(),
        // AST 中的字符串已是反转义后的运行时文本，写回需重新转义（v0.2 转义语义）
        Lit::Str(s) => format!("\"{}\"", escape_str_lit(s)),
        Lit::Bool(b) => b.to_string(),
    }
}

/// Lit 文本写回转义：\ → \\ 、" → \" 、{ → {{ 、} → }} 、
/// \n → \n 、\t → \t 、\r → \r（C7 批：控制字符必须转义——字面量禁跨行 D0002，
/// 原样写回会撕裂源码；与 parser unescape_lit / split_interp 对偶）
fn escape_str_lit(t: &str) -> String {
    let mut out = String::with_capacity(t.len() + 8);
    for c in t.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '{' => out.push_str("{{"),
            '}' => out.push_str("}}"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

// ── 类型 ────────────────────────────────────────────────────

/// 类型渲染（dyad doc 复用）：路径/泛型/Option?/元组/fn(T)->R
pub fn ty(t: &Type) -> String {
    match t {
        Type::Path { path, args } => {
            let mut s = path.join(".");
            if !args.is_empty() {
                s.push_str(&format!(
                    "[{}]",
                    args.iter().map(ty).collect::<Vec<_>>().join(", ")
                ));
            }
            s
        }
        Type::Option(inner) => format!("{}?", ty(inner)),
        Type::Tuple(ts) => format!("({})", ts.iter().map(ty).collect::<Vec<_>>().join(", ")),
        Type::Fn { params, ret } => {
            let mut s = format!(
                "fn({})",
                params.iter().map(ty).collect::<Vec<_>>().join(", ")
            );
            if let Some(r) = ret {
                s.push_str(&format!(" -> {}", ty(r)));
            }
            s
        }
    }
}

// ── 表达式（含优先级括号还原） ──────────────────────────────

/// 节点自身的优先级（规格 §7.1：or(1) < and(2) < cmp(3) < range(4)
/// < |(5) < ^(6) < &(7) < 移位(8) < +- (9) < */ (10) < 一元(11) < 后缀(12)；
/// 原子与后缀链按最高处理）
fn prec(e: &Expr) -> u8 {
    match e {
        Expr::Binary { op, .. } => op_prec(op),
        Expr::Range { .. } => 4,
        Expr::UnaryNeg { .. } | Expr::UnaryNot { .. } => 11,
        _ => 100,
    }
}

fn op_prec(op: &BinOp) -> u8 {
    match op {
        BinOp::Or | BinOp::OrElse => 1,
        BinOp::And => 2,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 3,
        BinOp::BitOr => 5,
        BinOp::BitXor => 6,
        BinOp::BitAnd => 7,
        BinOp::Shl | BinOp::Shr => 8,
        BinOp::Add | BinOp::Sub => 9,
        BinOp::Mul | BinOp::Div | BinOp::Rem => 10,
    }
}

fn op_str(op: &BinOp) -> &'static str {
    match op {
        BinOp::Or => "or",
        BinOp::OrElse => "orelse",
        BinOp::And => "and",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
    }
}

/// 以最小优先级 min 渲染子表达式：子节点优先级不足则加括号。
/// 左结合运算符的左子树用 min=p（同优先级不用括号），
/// 右子树用 min=p+1（同优先级必须括号，否则树形改变）。
fn at_least(e: &Expr, min: u8) -> String {
    if prec(e) < min {
        format!("({})", expr(e))
    } else {
        expr(e)
    }
}

fn args_str(args: &[Arg]) -> String {
    args.iter()
        .map(|a| match &a.name {
            Some(n) => format!("{}: {}", n, expr(&a.value)),
            None => expr(&a.value),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn expr(e: &Expr) -> String {
    match e {
        Expr::Int { text, .. } | Expr::Float { text, .. } | Expr::Duration { text, .. } => {
            text.clone()
        }
        Expr::Bool { value, .. } => value.to_string(),
        Expr::NoneLit { .. } => "None".to_string(),
        Expr::Str { parts, .. } => {
            let mut s = String::from("\"");
            for p in parts {
                match p {
                    StrPart::Lit(t) => s.push_str(&escape_str_lit(t)),
                    StrPart::Interp(inner) => s.push_str(&format!("{{{}}}", expr(inner))),
                }
            }
            s.push('"');
            s
        }
        Expr::List { items, .. } => {
            format!(
                "[{}]",
                items.iter().map(expr).collect::<Vec<_>>().join(", ")
            )
        }
        Expr::Tuple { items, .. } => {
            format!(
                "({})",
                items.iter().map(expr).collect::<Vec<_>>().join(", ")
            )
        }
        // RFC-0015：Map 字面量规范形 `{k: v, ...}`；键值均为表达式；保留键序
        Expr::Map { entries, .. } => {
            format!(
                "{{{}}}",
                entries
                    .iter()
                    .map(|(k, v)| format!("{}: {}", expr(k), expr(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        Expr::Path { segs, .. } => segs.join("."),
        Expr::Field { recv, name, .. } => format!("{}.{}", at_least(recv, 12), name),
        Expr::Method {
            recv,
            name,
            type_args,
            args,
            ..
        } => {
            let mut s = format!("{}.{}", at_least(recv, 12), name);
            if !type_args.is_empty() {
                s.push_str(&format!(
                    "[{}]",
                    type_args.iter().map(ty).collect::<Vec<_>>().join(", ")
                ));
            }
            s.push_str(&format!("({})", args_str(args)));
            s
        }
        Expr::Call {
            callee,
            type_args,
            args,
            ..
        } => {
            // 显式类型实参（Channel[Int](1)）必须保留，否则 fmt 改变语义/类型推断
            let mut s = at_least(callee, 12);
            if !type_args.is_empty() {
                s.push_str(&format!(
                    "[{}]",
                    type_args.iter().map(ty).collect::<Vec<_>>().join(", ")
                ));
            }
            s.push_str(&format!("({})", args_str(args)));
            s
        }
        Expr::Index { recv, idx, .. } => format!("{}[{}]", at_least(recv, 12), expr(idx)),
        Expr::Question { inner, .. } => format!("{}?", expr(inner)),
        Expr::UnaryNeg { inner, .. } => format!("-{}", at_least(inner, 12)),
        // C5 批：not / ! 双形态规范化为 not（操作数阈值 12：同为一元时补括号，如 -(not k)）
        Expr::UnaryNot { inner, .. } => format!("not {}", at_least(inner, 12)),
        Expr::Binary { op, lhs, rhs, .. } => {
            let p = op_prec(op);
            format!(
                "{} {} {}",
                at_least(lhs, p),
                op_str(op),
                at_least(rhs, p + 1)
            )
        }
        Expr::Range {
            from,
            to,
            inclusive,
            ..
        } => {
            let mut s = at_least(from, 5);
            s.push_str(if *inclusive { "..=" } else { ".." });
            if let Some(t) = to {
                s.push_str(&at_least(t, 5));
            }
            s
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            // 嵌套缩进由调用方 block/line 处理不了——match 是多行结构，
            // 这里渲染为带回车的多行文本交给 stmt 层逐行输出
            let mut f = Fmt {
                out: String::new(),
                comments: Vec::new(),
                ci: 0,
                pending_trail: String::new(),
            };
            f.line(0, &format!("match {}:", expr(scrutinee)));
            for arm in arms {
                f.match_arm(arm, 1);
            }
            // 去掉末尾换行，交给上层 line() 统一处理
            f.out.pop();
            f.out
        }
        Expr::Closure { params, body, .. } => {
            let mut s = format!("fn({}) {{", params.join(", "));
            if let Some(t) = &body.tail {
                s.push(' ');
                s.push_str(&expr(t));
                s.push(' ');
            }
            s.push('}');
            s
        }
        Expr::Spawn { inner, name, .. } => match name {
            // 决策 #15：命名任务规范形 spawn(f, name: "…")
            Some(n) => format!("spawn({}, name: {})", expr(inner), expr(n)),
            None => format!("spawn {}", expr(inner)),
        },
        Expr::Return { value, .. } => match value {
            None => "return".to_string(),
            Some(v) => format!("return {}", expr(v)),
        },
    }
}

impl Fmt {
    fn match_arm(&mut self, arm: &MatchArm, level: usize) {
        match &arm.body {
            MatchBody::Expr(e) => {
                self.line(level, &format!("case {} => {}", pattern(&arm.pat), expr(e)));
            }
            MatchBody::Block(b) => {
                self.line(level, &format!("case {}:", pattern(&arm.pat)));
                self.block(b, level + 1);
            }
        }
    }
}

// ── 声明签名渲染（dyad doc 生成器复用；与 fmt 同源防"文档签名 ≠ 实际语法"漂移） ──

/// struct 头行：`pub? struct Name[TP]:`；空 struct 无冒号 `pub? struct Name`
pub fn struct_head(s: &StructDef) -> String {
    let pub_ = if s.is_pub { "pub " } else { "" };
    let head = format!("{pub_}struct {}{}", s.name, type_params(&s.type_params));
    if s.fields.is_empty() {
        head
    } else {
        format!("{head}:")
    }
}

/// struct 字段行：`name: Type must ...`（不含缩进与文档注释）
pub fn field_line(f: &Field) -> String {
    let mut l = format!("{}: {}", f.name, ty(&f.ty));
    for c in &f.constraints {
        l.push_str(&format!(" must {}", constraint(c)));
    }
    l
}

/// enum 头行：`pub? enum Name[TP]:`
pub fn enum_head(e: &EnumDef) -> String {
    let pub_ = if e.is_pub { "pub " } else { "" };
    format!("{pub_}enum {}{}:", e.name, type_params(&e.type_params))
}

/// enum 变体行：`Name(limit: Int, got: Int)` / `Name(T, ...)` / 无载荷（不含缩进与文档注释）
pub fn variant_line(v: &Variant) -> String {
    if !v.fields.is_empty() {
        format!(
            "{}({})",
            v.name,
            v.fields
                .iter()
                .map(|f| format!("{}: {}", f.name, ty(&f.ty)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    } else if v.payload.is_empty() {
        v.name.clone()
    } else {
        format!(
            "{}({})",
            v.name,
            v.payload.iter().map(ty).collect::<Vec<_>>().join(", ")
        )
    }
}

/// impl 头行：`pub? impl Name[T]:` / `pub? impl From[F] for X:`
pub fn impl_head(i: &ImplDef) -> String {
    let pub_ = if i.is_pub { "pub " } else { "" };
    match &i.target {
        ImplTarget::Inherent { name, type_args } => {
            let args = if type_args.is_empty() {
                String::new()
            } else {
                format!(
                    "[{}]",
                    type_args.iter().map(ty).collect::<Vec<_>>().join(", ")
                )
            };
            format!("{pub_}impl {name}{args}:")
        }
        ImplTarget::From { from, for_name } => {
            format!("{pub_}impl From[{}] for {for_name}:", ty(from))
        }
    }
}

/// fn 签名行（不含文档注释与函数体）：`pub? fn name[TP](p: T must ..., self) -> R must ...:`
/// with_pub 控制 `pub` 前缀（fmt：仅顶层 fn 输出 pub；doc 生成器按 is_pub 输出）
pub fn fn_signature(f: &FnDef, with_pub: bool) -> String {
    let pub_ = if with_pub { "pub " } else { "" };
    let mut l = format!("{pub_}fn {}{}(", f.name, type_params(&f.type_params));
    let ps: Vec<String> = f
        .params
        .iter()
        .map(|p| {
            if p.self_ {
                "self".to_string()
            } else {
                let mut s = match &p.default {
                    Some(d) => format!("{}: {} = {}", p.name, ty(&p.ty), expr(d)),
                    None => format!("{}: {}", p.name, ty(&p.ty)),
                };
                // 参数级 must 约束（RFC-0001 前置条件）
                for c in &p.musts {
                    s.push_str(&format!(" must {}", constraint(c)));
                }
                s
            }
        })
        .collect();
    l.push_str(&ps.join(", "));
    l.push(')');
    if let Some(r) = &f.ret {
        l.push_str(&format!(" -> {}", ty(r)));
    }
    // 返回类型级 must 约束（RFC-0001 后置条件）
    for c in &f.ret_musts {
        l.push_str(&format!(" must {}", constraint(c)));
    }
    l.push(':');
    l
}
