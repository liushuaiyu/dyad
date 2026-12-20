//! 解析器：递归下降 + Pratt（优先级表 = 规格 §7.1）
//!
//! token 流来自 lexer（含 INDENT/DEDENT/NEWLINE 结构）。
//! 错误信息带"怎么改"建议（定位主张 #1，诊断框架 v0 的雏形）。

use crate::ast::*;
use crate::lexer::lex;
use crate::token::{Tk, Token};

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    /// 错误码（dyad-diagnostics 错误码表，如 "D0007"）
    pub code: &'static str,
    pub line: usize,
    pub col: usize,
    pub msg: String,
}

impl ParseError {
    pub fn to_diagnostic(&self) -> dyad_diagnostics::Diagnostic {
        dyad_diagnostics::diagnostic(self.code, self.line, self.col, self.msg.clone())
    }
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{}] 语法错误 {}:{}: {}",
            self.code, self.line, self.col, self.msg
        )
    }
}

impl From<crate::lexer::LexError> for ParseError {
    fn from(e: crate::lexer::LexError) -> Self {
        ParseError {
            code: e.code,
            line: e.line,
            col: e.col,
            msg: e.msg,
        }
    }
}

/// 源码 → token 流 → AST（一步到位的便捷入口）
pub fn parse(src: &str) -> Result<Program, ParseError> {
    let toks = lex(src)?;
    parse_tokens(toks)
}

/// 源码 → token 流 → AST，span 挂到注册的源文件（C11 多文件诊断定位：
/// 模块系统/依赖拼接各单元独立解析，行列须带文件名才不误导）
pub fn parse_in_file(src: &str, file_name: &str) -> Result<Program, ParseError> {
    let file_id = register_source_file(file_name);
    let toks = lex(src)?;
    parse_tokens_in(toks, file_id)
}

/// token 流 → AST
pub fn parse_tokens(toks: Vec<Token>) -> Result<Program, ParseError> {
    Parser::new(toks, 0).program()
}

/// token 流 → AST（file_id = 源文件表下标，C11）
pub fn parse_tokens_in(toks: Vec<Token>, file_id: u32) -> Result<Program, ParseError> {
    Parser::new(toks, file_id).program()
}

struct Parser {
    toks: Vec<Token>,
    pos: usize,
    /// 源文件表下标（span_here 采集点统一注入；0 = 单文件/未知）
    file_id: u32,
    /// 函数体内孤儿 doc 注释（C12，body_orphan_docs 采集）
    orphan_docs: Vec<(usize, usize, String)>,
}

impl Parser {
    fn new(toks: Vec<Token>, file_id: u32) -> Self {
        Parser {
            toks,
            pos: 0,
            file_id,
            orphan_docs: Vec::new(),
        }
    }

    // ── 基础工具 ────────────────────────────────────────────

    fn peek(&self) -> &Token {
        &self.toks[self.pos.min(self.toks.len() - 1)]
    }

    fn peek2_kind(&self) -> Tk {
        self.toks.get(self.pos + 1).map_or(Tk::Eof, |t| t.kind)
    }

    fn peek3_kind(&self) -> Tk {
        self.toks.get(self.pos + 2).map_or(Tk::Eof, |t| t.kind)
    }

    fn at(&self, k: Tk) -> bool {
        self.peek().kind == k
    }

    fn at2(&self, k: Tk) -> bool {
        self.peek2_kind() == k
    }

    fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    /// 当前 token 的源码位置（AST 节点 span 采集点）
    fn span_here(&self) -> Span {
        Span {
            line: self.peek().line,
            col: self.peek().col,
            file: self.file_id,
        }
    }

    fn eat(&mut self, k: Tk) -> bool {
        if self.at(k) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, k: Tk) -> Result<Token, ParseError> {
        if self.at(k) {
            Ok(self.bump())
        } else {
            let t = self.peek();
            Err(ParseError {
                code: "D0006",
                line: t.line,
                col: t.col,
                msg: format!("此处应为 {:?}，实际是 '{}'", k, t.text),
            })
        }
    }

    fn err_here(&self, msg: impl Into<String>) -> ParseError {
        self.err_code("D0006", msg)
    }

    fn err_code(&self, code: &'static str, msg: impl Into<String>) -> ParseError {
        let t = self.peek();
        ParseError {
            code,
            line: t.line,
            col: t.col,
            msg: msg.into(),
        }
    }

    fn skip_newlines(&mut self) {
        while self.eat(Tk::Newline) {}
    }

    /// 收集连续的文档注释（附着到下一个 item/字段/fn）
    fn collect_docs(&mut self) -> Vec<String> {
        let mut docs = Vec::new();
        while self.at(Tk::DocComment) {
            docs.push(self.bump().text);
        }
        docs
    }

    /// 函数体内的文档注释降级（C12）：`##` 仅声明前合法（Rust 同模型），
    /// 体位置无处附着——记录 (行, 列, 文本) 进 Program.orphan_docs，
    /// fmt 经注释旁路按原缩进插回
    fn body_orphan_docs(&mut self) {
        while self.at(Tk::DocComment) {
            let t = self.bump();
            self.orphan_docs.push((t.line, t.col, t.text.clone()));
        }
    }

    /// 语句结束：必须换行；以缩进块收尾的语句（if/guard/for/match）可省略
    fn end_of_stmt(&mut self, block_ended: bool) -> Result<(), ParseError> {
        if self.eat(Tk::Newline) {
            return Ok(());
        }
        if block_ended {
            return Ok(());
        }
        if matches!(self.peek().kind, Tk::Dedent | Tk::Eof) {
            return Ok(());
        }
        Err(self.err_code("D0011", "语句后应为换行"))
    }

    /// `:` NEWLINE INDENT <elem>* DEDENT，元素由 f 解析（不吞换行）
    fn indented_block<T>(
        &mut self,
        mut f: impl FnMut(&mut Parser) -> Result<T, ParseError>,
    ) -> Result<Vec<T>, ParseError> {
        self.expect(Tk::Newline)?;
        self.expect(Tk::Indent)?;
        let mut out = Vec::new();
        loop {
            self.skip_newlines();
            if self.eat(Tk::Dedent) {
                break;
            }
            out.push(f(self)?);
        }
        Ok(out)
    }

    /// 语句块：`:` NEWLINE INDENT stmt* DEDENT
    fn std_block(&mut self) -> Result<Block, ParseError> {
        self.expect(Tk::Colon)?;
        self.plain_block()
    }

    /// 仅块体：NEWLINE INDENT stmt* DEDENT（冒号已由调用方消费，如 match 块臂）
    fn plain_block(&mut self) -> Result<Block, ParseError> {
        self.expect(Tk::Newline)?;
        self.expect(Tk::Indent)?;
        let mut stmts = Vec::new();
        loop {
            self.body_orphan_docs(); // 函数体内的文档注释降级旁路（C12），不静默丢失
            self.skip_newlines();
            if self.eat(Tk::Dedent) {
                break;
            }
            if self.at(Tk::Eof) {
                return Err(self.err_code("D0010", "块未闭合：缺少对应的 DEDENT（缩进不一致？）"));
            }
            stmts.push(self.parse_stmt()?);
        }
        Ok(Block { stmts, tail: None })
    }

    /// 块形式臂（match/select `case P:`）：末尾纯表达式提升为臂值（C14 探针
    /// 撞出——plain_block 恒 tail=None 使块臂在值上下文只能得 Unit；编译层
    /// Block.tail 四端早已支持）。区别于 fn/控制流块：不引入隐式返回语义。
    /// 仅当末条是纯表达式语句才提升（赋值等语句保持 Stmt 形态，不可 pop 丢弃）
    fn arm_block(&mut self) -> Result<Block, ParseError> {
        let mut b = self.plain_block()?;
        if matches!(b.stmts.last(), Some(Stmt::Expr(_, _))) {
            if let Some(Stmt::Expr(e, _)) = b.stmts.pop() {
                b.tail = Some(Box::new(e));
            }
        }
        Ok(b)
    }

    // ── 程序与顶层声明 ──────────────────────────────────────

    fn program(&mut self) -> Result<Program, ParseError> {
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            let docs = self.collect_docs();
            if self.at(Tk::Eof) {
                break;
            }
            let item = match self.peek().kind {
                // pub 前缀（模块系统 v0）：pub fn / pub struct / pub enum / pub impl
                Tk::Ident if self.peek().text == "pub" && self.is_pub_item() => {
                    self.bump(); // pub
                    match self.peek().kind {
                        Tk::Struct => Item::Struct(self.parse_struct(docs, true)?),
                        Tk::Enum => Item::Enum(self.parse_enum(docs, true)?),
                        Tk::Impl => Item::Impl(self.parse_impl(docs, true)?),
                        Tk::Fn => Item::Fn(self.parse_fn(docs, true)?),
                        _ => unreachable!("is_pub_item 已保证后随四种声明"),
                    }
                }
                Tk::Use => Item::Use(self.parse_use(docs)?),
                Tk::Struct => Item::Struct(self.parse_struct(docs, false)?),
                Tk::Enum => Item::Enum(self.parse_enum(docs, false)?),
                Tk::Impl => Item::Impl(self.parse_impl(docs, false)?),
                Tk::Fn => Item::Fn(self.parse_fn(docs, false)?),
                k => {
                    return Err(self.err_here(format!(
                        "顶层此处应为声明（use/struct/enum/impl/fn），实际是 '{k:?}'"
                    )))
                }
            };
            items.push(item);
        }
        Ok(Program {
            items,
            orphan_docs: std::mem::take(&mut self.orphan_docs),
        })
    }

    /// `pub` 后是否紧跟四种可导出声明（区分以 pub 作名字的标识符）
    fn is_pub_item(&self) -> bool {
        matches!(self.peek2_kind(), Tk::Struct | Tk::Enum | Tk::Impl | Tk::Fn)
    }

    /// 解析 use 声明。相对路径前缀 `./`（词法为 Dot Slash）仅是书写形式，
    /// 语义与同目录短名一致，解析后直接剥除（fmt 归一化为短名）。
    fn parse_use(&mut self, doc: Vec<String>) -> Result<UseDecl, ParseError> {
        let sp = self.span_here();
        self.expect(Tk::Use)?;
        // `use ./x`：显式相对导入（rel=true 保留信息，本地文件模块优先于内建前缀）
        let rel = self.at(Tk::Dot) && self.peek2_kind() == Tk::Slash;
        if rel {
            self.bump(); // Dot
            self.bump(); // Slash
        }
        let mut path = vec![self.expect(Tk::Ident)?.text];
        let mut selective = None;
        loop {
            // 分隔符：`.` 或 `/`（相对路径 `use ./a/b` 与短名 `use a.b` 归一化同义）
            if !self.at(Tk::Dot) && !self.at(Tk::Slash) {
                break;
            }
            // use x.{A, B}：选择性导入
            if self.at(Tk::Dot) && self.at2(Tk::LBrace) {
                self.bump(); // Dot
                self.bump(); // LBrace
                let mut sel = Vec::new();
                loop {
                    if self.eat(Tk::RBrace) {
                        break;
                    }
                    sel.push(self.expect(Tk::Ident)?.text);
                    if !self.eat(Tk::Comma) {
                        self.expect(Tk::RBrace)?;
                        break;
                    }
                }
                selective = Some(sel);
                break;
            }
            self.bump(); // Dot
            path.push(self.expect(Tk::Ident)?.text);
        }
        let alias = if self.eat(Tk::As) {
            Some(self.expect(Tk::Ident)?.text)
        } else {
            None
        };
        self.end_of_stmt(false)?;
        let is_py = path.first().map_or(false, |s| s == "py");
        Ok(UseDecl {
            doc,
            span: sp,
            is_py,
            rel,
            path,
            alias,
            selective,
        })
    }

    fn parse_struct(&mut self, doc: Vec<String>, s_pub: bool) -> Result<StructDef, ParseError> {
        let sp = self.span_here();
        self.expect(Tk::Struct)?;
        let name = self.expect(Tk::Ident)?.text;
        // RFC-0008：类型参数（镜像 enum/fn），如 `struct Box[T]:`
        let type_params = self.parse_type_params()?;
        // 无冒号形态 = 空 struct（unit struct），如 `struct Marker`
        let fields = if self.eat(Tk::Colon) {
            self.indented_block(|p| {
                let fdoc = p.collect_docs();
                let fsp = p.span_here();
                let fname = p.expect(Tk::Ident)?.text;
                p.expect(Tk::Colon)?;
                let ty = p.parse_type()?;
                let mut constraints = Vec::new();
                while p.eat(Tk::Must) {
                    constraints.push(p.parse_constraint()?);
                }
                p.end_of_stmt(false)?;
                Ok(Field {
                    doc: fdoc,
                    name: fname,
                    ty,
                    constraints,
                    span: fsp,
                })
            })?
        } else {
            // `struct Marker` 后必须是行尾（避免吞掉后续声明）
            if !matches!(self.peek().kind, Tk::Newline | Tk::Dedent | Tk::Eof) {
                return Err(self.err_here(
                    "空 struct 声明应为 `struct 名称`（无冒号）；带字段请写 `struct 名称:`",
                ));
            }
            Vec::new()
        };
        Ok(StructDef {
            doc,
            span: sp,
            is_pub: s_pub,
            name,
            type_params,
            fields,
        })
    }

    /// must 路径[(参数...)]，如 `must len(1..=50)` / `must fs.exists`
    fn parse_constraint(&mut self) -> Result<Constraint, ParseError> {
        let mut path = vec![self.expect(Tk::Ident)?.text];
        while self.at(Tk::Dot) && self.peek2_kind() == Tk::Ident {
            self.bump();
            path.push(self.expect(Tk::Ident)?.text);
        }
        let args = if self.eat(Tk::LParen) {
            let a = self.parse_args()?;
            self.expect(Tk::RParen)?;
            a.into_iter().map(|arg| arg.value).collect()
        } else {
            Vec::new()
        };
        Ok(Constraint { path, args })
    }

    fn parse_enum(&mut self, doc: Vec<String>, e_pub: bool) -> Result<EnumDef, ParseError> {
        let sp = self.span_here();
        self.expect(Tk::Enum)?;
        let name = self.expect(Tk::Ident)?.text;
        let type_params = self.parse_type_params()?;
        self.expect(Tk::Colon)?;
        let variants = self.indented_block(|p| {
            let vdoc = p.collect_docs();
            let vsp = p.span_here();
            let vname = p.expect(Tk::Ident)?.text;
            let (payload, fields) = if p.eat(Tk::LParen) {
                if p.eat(Tk::RParen) {
                    (Vec::new(), Vec::new())
                } else if p.at(Tk::Ident) && p.at2(Tk::Colon) {
                    // RFC-0007 命名载荷：V(limit: Int, got: Int)
                    let mut fields = Vec::new();
                    loop {
                        let fsp = p.span_here();
                        let fname = p.expect(Tk::Ident)?.text;
                        p.expect(Tk::Colon)?;
                        let fty = p.parse_type()?;
                        fields.push(VariantField {
                            name: fname,
                            span: fsp,
                            ty: fty,
                        });
                        if !p.eat(Tk::Comma) {
                            p.expect(Tk::RParen)?;
                            break;
                        }
                    }
                    (Vec::new(), fields)
                } else {
                    let ts = p.parse_type_list()?;
                    p.expect(Tk::RParen)?;
                    (ts, Vec::new())
                }
            } else {
                (Vec::new(), Vec::new())
            };
            p.end_of_stmt(false)?;
            Ok(Variant {
                name: vname,
                span: vsp,
                payload,
                fields,
                doc: vdoc,
            })
        })?;
        Ok(EnumDef {
            doc,
            span: sp,
            is_pub: e_pub,
            name,
            type_params,
            variants,
        })
    }

    /// [T, E] 泛型参数列表（fn / enum）
    fn parse_type_params(&mut self) -> Result<Vec<String>, ParseError> {
        let mut tps = Vec::new();
        if self.eat(Tk::LBracket) {
            loop {
                if self.eat(Tk::RBracket) {
                    break;
                }
                tps.push(self.expect(Tk::Ident)?.text);
                if !self.eat(Tk::Comma) {
                    self.expect(Tk::RBracket)?;
                    break;
                }
            }
        }
        Ok(tps)
    }

    fn parse_impl(&mut self, doc: Vec<String>, i_pub: bool) -> Result<ImplDef, ParseError> {
        let sp = self.span_here();
        self.expect(Tk::Impl)?;
        let target = if self.at(Tk::Ident) && self.peek().text == "From" && self.at2(Tk::LBracket) {
            self.bump(); // From
            self.expect(Tk::LBracket)?;
            let from = self.parse_type()?;
            self.expect(Tk::RBracket)?;
            self.expect(Tk::For)?;
            let for_name = self.expect(Tk::Ident)?.text;
            ImplTarget::From { from, for_name }
        } else {
            let name = self.expect(Tk::Ident)?.text;
            let type_args = if self.eat(Tk::LBracket) {
                let ts = self.parse_type_list()?;
                self.expect(Tk::RBracket)?;
                ts
            } else {
                Vec::new()
            };
            ImplTarget::Inherent { name, type_args }
        };
        self.expect(Tk::Colon)?;
        let fns = self.indented_block(|p| {
            let fdoc = p.collect_docs();
            p.parse_fn(fdoc, false)
        })?;
        Ok(ImplDef {
            doc,
            span: sp,
            is_pub: i_pub,
            target,
            fns,
        })
    }

    fn parse_fn(&mut self, doc: Vec<String>, f_pub: bool) -> Result<FnDef, ParseError> {
        let sp = self.span_here();
        self.expect(Tk::Fn)?;
        let name = self.expect(Tk::Ident)?.text;
        let type_params = self.parse_type_params()?;

        self.expect(Tk::LParen)?;
        let mut params = Vec::new();
        loop {
            if self.eat(Tk::RParen) {
                break;
            }
            if self.eat(Tk::Comma) {
                continue;
            }
            if self.eat(Tk::SelfKw) {
                params.push(Param {
                    self_: true,
                    mutable: false,
                    name: "self".into(),
                    ty: Type::Path {
                        path: vec![],
                        args: vec![],
                    },
                    default: None,
                    musts: Vec::new(),
                });
            } else {
                // 2026-12-19（D0121）：`mut` 参数标注（fn f(mut xs: List[Int])）
                let mutable = self.eat(Tk::Mut);
                let pname = self.expect(Tk::Ident)?.text;
                self.expect(Tk::Colon)?;
                let ty = self.parse_type()?;
                // 参数级 must 约束（RFC-0001 前置条件）：紧跟类型、在默认值之前。
                // 逗号续接约束仅当下一段呈约束形态（Ident( / Ident.）——否则 ',' 是参数分隔符
                let mut musts = Vec::new();
                if self.at(Tk::Must) {
                    self.bump();
                    musts.push(self.parse_constraint()?);
                    while self.at(Tk::Comma)
                        && self.peek2_kind() == Tk::Ident
                        && matches!(self.peek3_kind(), Tk::LParen | Tk::Dot)
                    {
                        self.bump();
                        musts.push(self.parse_constraint()?);
                    }
                }
                let default = if self.eat(Tk::Eq) {
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                params.push(Param {
                    self_: false,
                    mutable,
                    name: pname,
                    ty,
                    default,
                    musts,
                });
            }
            if !self.eat(Tk::Comma) {
                self.expect(Tk::RParen)?;
                break;
            }
        }

        let ret = if self.eat(Tk::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        // 返回类型级 must 约束（RFC-0001 后置条件）
        let mut ret_musts = Vec::new();
        while self.at(Tk::Must) {
            self.bump();
            ret_musts.push(self.parse_constraint()?);
        }
        let body = self.std_block()?;
        Ok(FnDef {
            doc,
            span: sp,
            is_pub: f_pub,
            name,
            type_params,
            params,
            ret,
            ret_musts,
            body,
        })
    }

    // ── 类型表达式 ──────────────────────────────────────────

    fn parse_type(&mut self) -> Result<Type, ParseError> {
        let t = self.parse_type_atom()?;
        if self.eat(Tk::Question) {
            Ok(Type::Option(Box::new(t)))
        } else {
            Ok(t)
        }
    }

    fn parse_type_atom(&mut self) -> Result<Type, ParseError> {
        match self.peek().kind {
            // fn(T) -> R 函数类型
            Tk::Fn => {
                self.bump();
                self.expect(Tk::LParen)?;
                let params = self.parse_type_list()?;
                self.expect(Tk::RParen)?;
                let ret = if self.eat(Tk::Arrow) {
                    Some(Box::new(self.parse_type()?))
                } else {
                    None
                };
                Ok(Type::Fn { params, ret })
            }
            // (A, B) 元组 / (A) 透明分组
            Tk::LParen => {
                self.bump();
                let first = self.parse_type()?;
                if self.eat(Tk::Comma) {
                    let mut ts = vec![first];
                    loop {
                        if self.eat(Tk::RParen) {
                            break;
                        }
                        ts.push(self.parse_type()?);
                        if !self.eat(Tk::Comma) {
                            self.expect(Tk::RParen)?;
                            break;
                        }
                    }
                    Ok(Type::Tuple(ts))
                } else {
                    self.expect(Tk::RParen)?;
                    Ok(first)
                }
            }
            Tk::Ident => {
                let mut path = vec![self.bump().text];
                while self.at(Tk::Dot) && self.peek2_kind() == Tk::Ident {
                    self.bump();
                    path.push(self.expect(Tk::Ident)?.text);
                }
                let args = if self.eat(Tk::LBracket) {
                    let ts = self.parse_type_list()?;
                    if !self.eat(Tk::RBracket) {
                        if self.at(Tk::Gt) {
                            return Err(self.err_here(
                                "类型实参须用方括号闭合：此处应为 ']'，实际是 '>'（Dyad 泛型不支持尖括号 <>）",
                            ));
                        }
                        self.expect(Tk::RBracket)?;
                    }
                    ts
                } else if self.at(Tk::Lt) {
                    // 2026-12-19（解析定位精度）：尖括号误写直接定位到 '<' 并给出期望 token
                    return Err(self.err_here(
                        "类型实参须用方括号：此处应为 '['，实际是 '<'（Dyad 泛型不支持尖括号 <>，如 List[T]）",
                    ));
                } else {
                    Vec::new()
                };
                Ok(Type::Path { path, args })
            }
            _ => Err(self.err_here("此处应为类型")),
        }
    }

    /// 逗号分隔的类型列表（不含外层括号，允许尾逗号）
    fn parse_type_list(&mut self) -> Result<Vec<Type>, ParseError> {
        let mut ts = Vec::new();
        loop {
            if self.eat(Tk::Comma) {
                continue;
            }
            if matches!(self.peek().kind, Tk::RParen | Tk::RBracket) {
                break;
            }
            ts.push(self.parse_type()?);
            if !self.eat(Tk::Comma) {
                break;
            }
        }
        Ok(ts)
    }

    // ── 语句 ────────────────────────────────────────────────

    fn parse_stmt(&mut self) -> Result<Stmt, ParseError> {
        let block_ended;
        let sp = self.span_here();
        let stmt = match self.peek().kind {
            Tk::Let => {
                self.bump();
                let mutable = self.eat(Tk::Mut);
                let pat = self.parse_pattern(false)?;
                let ty = if self.eat(Tk::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect(Tk::Eq)?;
                let value = self.parse_expr()?;
                block_ended = expr_ends_block(&value);
                Stmt::Let {
                    pat,
                    mutable,
                    ty,
                    value,
                    span: sp,
                }
            }
            Tk::Guard => {
                self.bump();
                let pat = if self.at(Tk::Let) {
                    self.bump();
                    let p = self.parse_pattern(false)?;
                    self.expect(Tk::Eq)?;
                    Some(p)
                } else {
                    None
                };
                let expr = self.parse_expr()?;
                self.expect(Tk::Else)?;
                let else_body = self.std_block()?;
                block_ended = true;
                Stmt::Guard {
                    pat,
                    expr,
                    else_body,
                    span: sp,
                }
            }
            Tk::If => {
                let s = self.parse_if()?;
                block_ended = true;
                s
            }
            Tk::For => {
                self.bump();
                let pat = self.parse_pattern(false)?;
                self.expect(Tk::In)?;
                let iter = self.parse_expr()?;
                let body = self.std_block()?;
                block_ended = true;
                Stmt::For {
                    pat,
                    iter,
                    body,
                    span: sp,
                }
            }
            Tk::While => {
                // C4 批：`while <cond>:` + 缩进块（与 if 同款块形态）
                self.bump();
                let cond = self.parse_expr()?;
                let body = self.std_block()?;
                block_ended = true;
                Stmt::While {
                    cond,
                    body,
                    span: sp,
                }
            }
            Tk::Break => {
                self.bump();
                block_ended = false;
                Stmt::Break(sp)
            }
            Tk::Return => {
                self.bump();
                let value = if matches!(self.peek().kind, Tk::Newline | Tk::Dedent | Tk::Eof) {
                    None
                } else {
                    Some(Box::new(self.parse_expr()?))
                };
                block_ended = value.as_ref().map_or(false, |e| expr_ends_block(e));
                Stmt::Return(value, sp)
            }
            Tk::Defer => {
                self.bump();
                let e = self.parse_expr()?;
                block_ended = expr_ends_block(&e);
                Stmt::Defer(Box::new(e), sp)
            }
            Tk::Select => {
                let s = self.parse_select()?;
                block_ended = true;
                s
            }
            _ => {
                let e = self.parse_expr()?;
                match self.peek().kind {
                    Tk::Eq | Tk::PlusEq | Tk::MinusEq | Tk::StarEq | Tk::SlashEq => {
                        let op = match self.peek().kind {
                            Tk::PlusEq => AssignOp::PlusEq,
                            Tk::MinusEq => AssignOp::MinusEq,
                            Tk::StarEq => AssignOp::StarEq,
                            Tk::SlashEq => AssignOp::SlashEq,
                            _ => AssignOp::Eq,
                        };
                        self.bump();
                        let value = self.parse_expr()?;
                        block_ended = expr_ends_block(&value);
                        Stmt::Assign {
                            target: e,
                            op,
                            value,
                            span: sp,
                        }
                    }
                    _ => {
                        block_ended = expr_ends_block(&e);
                        Stmt::Expr(e, sp)
                    }
                }
            }
        };
        self.end_of_stmt(block_ended)?;
        Ok(stmt)
    }

    fn parse_if(&mut self) -> Result<Stmt, ParseError> {
        let sp = self.span_here();
        self.expect(Tk::If)?;
        let cond = self.parse_expr()?;
        let then = self.std_block()?;
        let else_ = if self.eat(Tk::Else) {
            if self.at(Tk::If) {
                Some(ElseBranch::If(Box::new(self.parse_if()?)))
            } else {
                Some(ElseBranch::Block(self.std_block()?))
            }
        } else {
            None
        };
        Ok(Stmt::If {
            cond,
            then,
            else_,
            span: sp,
        })
    }

    /// 模式。allow_variant=true（match 语境）允许 路径(载荷) 变体模式。
    fn parse_pattern(&mut self, allow_variant: bool) -> Result<Pattern, ParseError> {
        match self.peek().kind {
            Tk::LParen => {
                self.bump();
                let mut ps = Vec::new();
                loop {
                    if self.eat(Tk::RParen) {
                        break;
                    }
                    ps.push(self.parse_pattern(true)?);
                    if !self.eat(Tk::Comma) {
                        self.expect(Tk::RParen)?;
                        break;
                    }
                }
                if ps.len() == 1 {
                    Ok(ps.pop().unwrap()) // (x) = 括号绑定
                } else {
                    Ok(Pattern::Tuple(ps))
                }
            }
            Tk::Ident | Tk::SelfKw => {
                let text = self.bump().text;
                if allow_variant && (self.at(Tk::Dot) || self.at(Tk::LParen)) {
                    let mut path = vec![text];
                    while self.at(Tk::Dot) && self.peek2_kind() == Tk::Ident {
                        self.bump();
                        path.push(self.expect(Tk::Ident)?.text);
                    }
                    let mut named = None;
                    let payloads = if self.eat(Tk::LParen) {
                        if self.eat(Tk::RParen) {
                            Some(Vec::new())
                        } else if self.at(Tk::Ident) && self.at2(Tk::Colon) {
                            // RFC-0007 命名载荷模式：V(limit: n, got: g)
                            let mut ns = Vec::new();
                            loop {
                                let fname = self.expect(Tk::Ident)?.text;
                                self.expect(Tk::Colon)?;
                                let fp = self.parse_pattern(true)?;
                                ns.push((fname, fp));
                                if !self.eat(Tk::Comma) {
                                    self.expect(Tk::RParen)?;
                                    break;
                                }
                            }
                            named = Some(ns);
                            None
                        } else {
                            let mut ps = Vec::new();
                            loop {
                                if self.eat(Tk::RParen) {
                                    break;
                                }
                                ps.push(self.parse_pattern(true)?);
                                if !self.eat(Tk::Comma) {
                                    self.expect(Tk::RParen)?;
                                    break;
                                }
                            }
                            Some(ps)
                        }
                    } else {
                        None
                    };
                    Ok(Pattern::Variant {
                        path,
                        payloads,
                        named,
                    })
                } else {
                    match text.as_str() {
                        "_" => Ok(Pattern::Wildcard),
                        "true" => Ok(Pattern::Literal(Lit::Bool(true))),
                        "false" => Ok(Pattern::Literal(Lit::Bool(false))),
                        _ => Ok(Pattern::Binding(text)),
                    }
                }
            }
            Tk::Int => Ok(Pattern::Literal(Lit::Int(self.bump().text))),
            Tk::Float => Ok(Pattern::Literal(Lit::Float(self.bump().text))),
            Tk::Str => Ok(Pattern::Literal(Lit::Str(unescape_lit(&self.bump().text)))),
            _ => Err(self.err_here("此处应为模式（绑定 / 元组 / 变体 / 字面量 / _）")),
        }
    }

    // ── 表达式：Pratt ───────────────────────────────────────

    fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        self.parse_binary(1)
    }

    /// 优先级：or(1) < and(2) < cmp(3,不可链) < range(4,不可链) < +-(5) < */(6) < 一元-(7) < 后缀(8)
    fn parse_binary(&mut self, min_prec: u8) -> Result<Expr, ParseError> {
        let start = self.span_here();
        let mut lhs = self.parse_unary()?;
        loop {
            let k = self.peek().kind;
            // range（优先级 4，不可链）：`a..b` / `a..=b` / `a..`（右端可省）
            if matches!(k, Tk::DotDot | Tk::DotDotEq) {
                if 4 < min_prec {
                    break;
                }
                let inclusive = k == Tk::DotDotEq;
                self.bump();
                let to = if self.starts_expr() {
                    Some(Box::new(self.parse_binary(5)?))
                } else {
                    None // 开区间，如 range(0..)
                };
                lhs = Expr::Range {
                    from: Box::new(lhs),
                    to,
                    inclusive,
                    span: start,
                };
                continue;
            }
            let (op, prec): (BinOp, u8) = match k {
                Tk::Or => (BinOp::Or, 1),
                Tk::OrElse => (BinOp::OrElse, 1),
                Tk::And => (BinOp::And, 2),
                Tk::EqEq => (BinOp::Eq, 3),
                Tk::Ne => (BinOp::Ne, 3),
                Tk::Lt => (BinOp::Lt, 3),
                Tk::Le => (BinOp::Le, 3),
                Tk::Gt => (BinOp::Gt, 3),
                Tk::Ge => (BinOp::Ge, 3),
                Tk::Pipe => (BinOp::BitOr, 5),
                Tk::Caret => (BinOp::BitXor, 6),
                Tk::Amp => (BinOp::BitAnd, 7),
                Tk::Shl => (BinOp::Shl, 8),
                Tk::Shr => (BinOp::Shr, 8),
                Tk::Plus => (BinOp::Add, 9),
                Tk::Minus => (BinOp::Sub, 9),
                Tk::Star => (BinOp::Mul, 10),
                Tk::Slash => (BinOp::Div, 10),
                Tk::Percent => (BinOp::Rem, 10),
                _ => break,
            };
            if prec < min_prec {
                break;
            }
            self.bump();
            // cmp 不可链：右操作数以 prec+1 起解析
            let rhs = self.parse_binary(prec + 1)?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span: start,
            };
            // 仅比较运算符（prec 3）不可链：`a < b < c` 拒绝；算术后接比较合法
            //（`1 + 1 == 2`），比较的操作数经 prec+1 已排除裸比较
            if prec == 3
                && matches!(
                    self.peek().kind,
                    Tk::EqEq | Tk::Ne | Tk::Lt | Tk::Le | Tk::Gt | Tk::Ge
                )
            {
                return Err(self.err_code(
                    "D0007",
                    "比较运算符不可链式（如 a < b < c）；请用 and 显式连接",
                ));
            }
        }
        Ok(lhs)
    }

    /// 当前 token 能否开始一个表达式
    fn starts_expr(&self) -> bool {
        matches!(
            self.peek().kind,
            Tk::Int
                | Tk::Float
                | Tk::Duration
                | Tk::Str
                | Tk::Ident
                | Tk::SelfKw
                | Tk::LParen
                | Tk::LBracket
                | Tk::Minus
                | Tk::Fn
                | Tk::Match
                | Tk::Spawn
        )
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        if self.at(Tk::Minus) {
            let sp = self.span_here();
            self.bump();
            Ok(Expr::UnaryNeg {
                inner: Box::new(self.parse_unary()?),
                span: sp,
            })
        } else if self.at(Tk::Not) || self.at(Tk::Bang) {
            // C5 批：逻辑非双形态 not / !（同 AST，fmt 规范化为 not）
            let sp = self.span_here();
            self.bump();
            Ok(Expr::UnaryNot {
                inner: Box::new(self.parse_unary()?),
                span: sp,
            })
        } else {
            self.parse_postfix()
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.parse_primary()?;
        loop {
            let sp = self.span_here();
            match self.peek().kind {
                Tk::Dot => {
                    self.bump();
                    // `.as[T]()` 下转语法：as 是保留字，此处充当泛型方法名
                    let name = if self.at(Tk::As) && self.at2(Tk::LBracket) {
                        self.bump();
                        "as".to_string()
                    } else if self.at(Tk::Int) {
                        // C8 批：元组下标字段 `t.0` / `t.1`（Field.name 存十进制文本，
                        // checker 按 Ty::Tuple 分派、执行端按下标取元素）
                        let tok = self.bump();
                        tok.text
                    } else {
                        self.expect(Tk::Ident)?.text
                    };
                    // 泛型方法类型实参只在 `[...]` 后紧跟 `(` 时成立；
                    // 否则回退为下标表达式（`X[i].field[j]` → Index(Field(Index(X,i)),j)）。
                    // 特例：`.as[T]` 无调用括号仍报 D0012（保留既有诊断契约）。
                    let mut type_args = Vec::new();
                    if self.at(Tk::LBracket) {
                        let save = self.pos;
                        self.bump();
                        let mut parsed: Option<Vec<Type>> = None;
                        if let Ok(ts) = self.parse_type_list() {
                            if !ts.is_empty() && self.eat(Tk::RBracket) && self.at(Tk::LParen) {
                                parsed = Some(ts);
                            }
                        }
                        match parsed {
                            Some(ts) => type_args = ts,
                            None => {
                                self.pos = save;
                                if name == "as" {
                                    return Err(self.err_code(
                                        "D0012",
                                        "泛型方法必须带调用括号，如 .as[Tensor]()；若为字段访问请去掉 [T]",
                                    ));
                                }
                            }
                        }
                    }
                    if self.eat(Tk::LParen) {
                        let args = self.parse_args()?;
                        self.expect(Tk::RParen)?;
                        e = Expr::Method {
                            recv: Box::new(e),
                            name,
                            type_args,
                            args,
                            span: sp,
                        };
                    } else {
                        e = Expr::Field {
                            recv: Box::new(e),
                            name,
                            span: sp,
                        };
                    }
                }
                Tk::LParen => {
                    self.bump(); // 吃掉 '('，parse_args 从第一个实参开始
                    let args = self.parse_args()?;
                    self.expect(Tk::RParen)?;
                    e = Expr::Call {
                        callee: Box::new(e),
                        type_args: Vec::new(),
                        args,
                        span: sp,
                    };
                }
                Tk::LBracket => {
                    // `Name[T, ...](args)`：显式类型实参调用（如 `Channel[Int](1)`）。
                    // 仅当左值为单段名字、`[...]` 可按类型解析且紧跟 `(` 时启用；
                    // 否则回退为下标表达式（xs[i]），不改变既有语义。
                    if matches!(&e, Expr::Path { segs, .. } if segs.len() == 1) {
                        let save = self.pos;
                        self.bump(); // '['
                        if let Ok(ts) = self.parse_type_list() {
                            if !ts.is_empty() && self.eat(Tk::RBracket) && self.at(Tk::LParen) {
                                self.bump();
                                let args = self.parse_args()?;
                                self.expect(Tk::RParen)?;
                                e = Expr::Call {
                                    callee: Box::new(e),
                                    type_args: ts,
                                    args,
                                    span: sp,
                                };
                                continue;
                            }
                        }
                        self.pos = save; // 还原：按普通下标解析
                    }
                    self.bump();
                    let idx = self.parse_expr()?;
                    self.expect(Tk::RBracket)?;
                    e = Expr::Index {
                        recv: Box::new(e),
                        idx: Box::new(idx),
                        span: sp,
                    };
                }
                Tk::Question => {
                    self.bump();
                    e = Expr::Question {
                        inner: Box::new(e),
                        span: sp,
                    };
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        // 先采集起点位置：各原子变体的 span 均指向首个 token（1 起始行列）
        let sp = self.span_here();
        match self.peek().kind {
            Tk::Int => Ok(Expr::Int {
                text: self.bump().text,
                span: sp,
            }),
            Tk::Float => Ok(Expr::Float {
                text: self.bump().text,
                span: sp,
            }),
            Tk::Duration => Ok(Expr::Duration {
                text: self.bump().text,
                span: sp,
            }),
            Tk::Str => {
                let raw = self.bump().text;
                Ok(Expr::Str {
                    parts: self.split_interp(&raw)?,
                    span: sp,
                })
            }
            Tk::SelfKw => {
                self.bump();
                Ok(Expr::Path {
                    segs: vec!["self".into()],
                    span: sp,
                })
            }
            Tk::Ident => {
                let tok = self.bump();
                match tok.text.as_str() {
                    "true" => Ok(Expr::Bool {
                        value: true,
                        span: sp,
                    }),
                    "false" => Ok(Expr::Bool {
                        value: false,
                        span: sp,
                    }),
                    "None" => Ok(Expr::NoneLit { span: sp }),
                    _ => {
                        // 点链各段并入同一个 Path 节点，span 起点为首段 Ident
                        let mut segs = vec![tok.text];
                        while self.at(Tk::Dot) && self.peek2_kind() == Tk::Ident {
                            self.bump();
                            segs.push(self.expect(Tk::Ident)?.text);
                        }
                        Ok(Expr::Path { segs, span: sp })
                    }
                }
            }
            Tk::LParen => {
                self.bump();
                if self.eat(Tk::RParen) {
                    return Ok(Expr::Tuple {
                        items: vec![],
                        span: sp,
                    });
                }
                let first = self.parse_expr()?;
                if self.eat(Tk::Comma) {
                    let mut es = vec![first];
                    loop {
                        if self.eat(Tk::RParen) {
                            break;
                        }
                        es.push(self.parse_expr()?);
                        if !self.eat(Tk::Comma) {
                            self.expect(Tk::RParen)?;
                            break;
                        }
                    }
                    Ok(Expr::Tuple {
                        items: es,
                        span: sp,
                    })
                } else {
                    self.expect(Tk::RParen)?;
                    Ok(first) // (e) 透明分组：不加节点，span 随内层表达式
                }
            }
            Tk::LBracket => {
                self.bump();
                let mut es = Vec::new();
                loop {
                    if self.eat(Tk::RBracket) {
                        break;
                    }
                    es.push(self.parse_expr()?);
                    if !self.eat(Tk::Comma) {
                        self.expect(Tk::RBracket)?;
                        break;
                    }
                }
                Ok(Expr::List {
                    items: es,
                    span: sp,
                })
            }
            // RFC-0009：Map 字面量 `{"k": v, ...}`（表达式起始位置的 `{` 此后不再报错）
            Tk::LBrace => self.parse_map_literal(),
            Tk::Fn => self.parse_closure(),
            Tk::Match => self.parse_match(),
            Tk::Spawn => {
                let sp = self.span_here();
                self.bump();
                // 带括号命名形式：spawn(f, name: "…")（决策 #15 任务命名）
                // spawn(f) 与 spawn(f, name: x) 均合法；其余形态报错
                if self.at(Tk::LParen) {
                    self.expect(Tk::LParen)?;
                    let args = self.parse_args()?;
                    self.expect(Tk::RParen)?;
                    if args.is_empty() || args[0].name.is_some() {
                        return Err(self.err_code(
                            "D0008",
                            "spawn 括号形式第一个实参必须是任务表达式：spawn(f) 或 spawn(f, name: \"...\")",
                        ));
                    }
                    let mut named: Option<Expr> = None;
                    for a in &args[1..] {
                        match &a.name {
                            Some(n) if n == "name" => {
                                if named.is_some() {
                                    return Err(
                                        self.err_code("D0008", "spawn 的 name 实参只能出现一次")
                                    );
                                }
                                named = Some(a.value.clone());
                            }
                            _ => return Err(self.err_code(
                                "D0008",
                                "spawn 只接受任务表达式与可选 name 实参：spawn(f, name: \"...\")",
                            )),
                        }
                    }
                    return Ok(Expr::Spawn {
                        inner: Box::new(args[0].value.clone()),
                        name: named.map(Box::new),
                        span: sp,
                    });
                }
                let target = if self.at(Tk::Fn) {
                    self.parse_closure()?
                } else {
                    self.parse_postfix()?
                };
                Ok(Expr::Spawn {
                    inner: Box::new(target),
                    name: None,
                    span: sp,
                })
            }
            _ => Err(self.err_here("此处应为表达式")),
        }
    }

    /// 调用 / 约束 / 命名结构的实参列表（不含外层括号）
    fn parse_args(&mut self) -> Result<Vec<Arg>, ParseError> {
        let mut args = Vec::new();
        let mut seen_named = false;
        loop {
            if self.eat(Tk::Comma) {
                continue; // 尾逗号 / 连续逗号
            }
            if self.at(Tk::RParen) {
                break;
            }
            if self.at(Tk::Ident) && self.at2(Tk::Colon) {
                seen_named = true;
                let name = self.bump().text;
                self.expect(Tk::Colon)?;
                let value = self.parse_expr()?;
                args.push(Arg {
                    name: Some(name),
                    value,
                });
            } else {
                if seen_named {
                    return Err(
                        self.err_code("D0008", "位置参数不能出现在命名参数之后；请调整参数顺序")
                    );
                }
                let value = self.parse_expr()?;
                args.push(Arg { name: None, value });
            }
            if !self.eat(Tk::Comma) {
                break;
            }
        }
        Ok(args)
    }

    /// Map 字面量（RFC-0015）：`{}` 或 `{key: value, ...}`，键/值均为表达式。
    /// 键支持非字符串标量（Int/Bool/Float）与计算表达式；重复键保留源序，运行期后写覆盖。
    /// 括号内换行已被词法抑制（depth > 0），故支持多行布局。
    fn parse_map_literal(&mut self) -> Result<Expr, ParseError> {
        let sp = self.span_here();
        self.expect(Tk::LBrace)?;
        let mut entries = Vec::new();
        loop {
            self.skip_newlines();
            if self.eat(Tk::RBrace) {
                break;
            }
            let key = self.parse_expr()?;
            self.expect(Tk::Colon)?;
            let value = self.parse_expr()?;
            entries.push((key, value));
            if self.eat(Tk::Comma) {
                continue; // 允许尾随逗号
            }
            self.expect(Tk::RBrace)?;
            break;
        }
        Ok(Expr::Map { entries, span: sp })
    }

    /// match 表达式（规格 §7.4）
    fn parse_match(&mut self) -> Result<Expr, ParseError> {
        let sp = self.span_here();
        self.expect(Tk::Match)?;
        let scrutinee = self.parse_binary(1)?;
        self.expect(Tk::Colon)?;
        self.expect(Tk::Newline)?;
        self.expect(Tk::Indent)?;
        let mut arms = Vec::new();
        loop {
            self.skip_newlines();
            if self.eat(Tk::Dedent) {
                break;
            }
            self.expect(Tk::Case)?;
            let pat = self.parse_pattern(true)?;
            let arrow = self.peek().clone();
            let body = if self.eat(Tk::FatArrow) {
                // P1（2026-12-18）：`=>` 臂体支持三种形态：
                // 1) 同行单表达式（含 return）；2) 同行单条赋值（T-DM2 反复踩坑）；
                // 3) 后接换行缩进块（等价块形式，臂值取块尾表达式）
                if self.at(Tk::Newline) {
                    MatchBody::Block(self.arm_block()?)
                } else if matches!(self.peek().kind, Tk::Dedent | Tk::Eof) {
                    return Err(ParseError {
                        code: "D0006",
                        line: arrow.line,
                        col: arrow.col,
                        msg: "`case P =>` 后缺少臂体：请写同行表达式，或用块形式 `case P:`".into(),
                    });
                } else if self.at(Tk::Return) {
                    // 臂内表达式允许 return（规格修订 #4）
                    let rsp = self.span_here();
                    self.bump();
                    let value = if matches!(self.peek().kind, Tk::Newline | Tk::Dedent) {
                        None
                    } else {
                        Some(Box::new(self.parse_binary(1)?))
                    };
                    MatchBody::Expr(Expr::Return { value, span: rsp })
                } else {
                    let bsp = self.span_here();
                    let e = self.parse_binary(1)?;
                    if matches!(
                        self.peek().kind,
                        Tk::Eq | Tk::PlusEq | Tk::MinusEq | Tk::StarEq | Tk::SlashEq
                    ) {
                        let op = match self.peek().kind {
                            Tk::PlusEq => AssignOp::PlusEq,
                            Tk::MinusEq => AssignOp::MinusEq,
                            Tk::StarEq => AssignOp::StarEq,
                            Tk::SlashEq => AssignOp::SlashEq,
                            _ => AssignOp::Eq,
                        };
                        self.bump();
                        let value = self.parse_expr()?;
                        MatchBody::Block(Block {
                            stmts: vec![Stmt::Assign {
                                target: e,
                                op,
                                value,
                                span: bsp,
                            }],
                            tail: None,
                        })
                    } else {
                        MatchBody::Expr(e)
                    }
                }
            } else {
                self.expect(Tk::Colon)?;
                MatchBody::Block(self.arm_block()?)
            };
            arms.push(MatchArm { pat, body });
        }
        Ok(Expr::Match {
            scrutinee: Box::new(scrutinee),
            arms,
            span: sp,
        })
    }

    /// select 语句（示例 4 / 决策 #12，规格 §10.8）：
    /// select: / 缩进块 / 每臂 `case` 开头。臂形态：
    ///   case r = ch.recv() => expr      绑定完整 Result
    ///   case ch.recv() => expr          不绑定
    ///   case r = t.join():  <块>        块臂（对齐 match 两种臂体）
    ///   case _ => expr                  default 兜底（无就绪臂时立即执行）
    fn parse_select(&mut self) -> Result<Stmt, ParseError> {
        let sp = self.span_here();
        self.expect(Tk::Select)?;
        self.expect(Tk::Colon)?;
        self.expect(Tk::Newline)?;
        self.expect(Tk::Indent)?;
        let mut arms = Vec::new();
        let mut defaults = 0;
        loop {
            self.skip_newlines();
            if self.eat(Tk::Dedent) {
                break;
            }
            self.expect(Tk::Case)?;
            let arm_sp = self.span_here();
            // default 臂：`case _ =>` / `case _ :`（_ 不可绑定）
            let is_default = matches!(self.peek().kind, Tk::Ident)
                && self.peek().text == "_"
                && matches!(self.peek2_kind(), Tk::FatArrow | Tk::Colon);
            let (bind, op, default_) = if is_default {
                self.bump(); // _
                defaults += 1;
                (None, None, true)
            } else {
                let bind = if matches!(self.peek().kind, Tk::Ident) && self.peek2_kind() == Tk::Eq {
                    let name = self.bump().text;
                    self.expect(Tk::Eq)?;
                    if name == "_" {
                        return Err(self.err_code(
                            "D0002",
                            "select 臂绑定名不可为 `_`（通配请用 `case _ =>` 兜底臂）",
                        ));
                    }
                    Some(name)
                } else {
                    None
                };
                let op = self.parse_binary(1)?;
                (bind, Some(op), false)
            };
            let arrow = self.peek().clone();
            let body = if self.eat(Tk::FatArrow) {
                // 同 match 臂：=> 后接换行/赋值定位到 => 处并给块形式改法（T-DM1-03）
                if matches!(self.peek().kind, Tk::Newline | Tk::Dedent | Tk::Eof) {
                    return Err(ParseError {
                        code: "D0006",
                        line: arrow.line,
                        col: arrow.col,
                        msg: "`case P =>` 臂体应为单表达式且与 => 同行；多语句或含赋值的臂请用块形式 `case P:`"
                            .into(),
                    });
                }
                // 臂内表达式允许 return（对齐 match 臂，规格修订 #4）
                if self.at(Tk::Return) {
                    let rsp = self.span_here();
                    self.bump();
                    let value = if matches!(self.peek().kind, Tk::Newline | Tk::Dedent) {
                        None
                    } else {
                        Some(Box::new(self.parse_binary(1)?))
                    };
                    MatchBody::Expr(Expr::Return { value, span: rsp })
                } else {
                    MatchBody::Expr(self.parse_binary(1)?)
                }
            } else {
                self.expect(Tk::Colon)?;
                // select 臂为语句上下文（Stmt::Select），臂值无人消费且
                // compile_select 臂体不编译 tail——保持 plain_block 防尾语句丢失
                MatchBody::Block(self.plain_block()?)
            };
            arms.push(SelectArm {
                bind,
                op,
                default_,
                body,
                span: arm_sp,
            });
        }
        if defaults > 1 {
            return Err(self.err_code("D0002", "select 至多一个 `case _` 兜底臂"));
        }
        Ok(Stmt::Select { arms, span: sp })
    }

    /// 闭包（v0.1：空体或单表达式体；多语句体见规格修订 #3）
    fn parse_closure(&mut self) -> Result<Expr, ParseError> {
        let sp = self.span_here();
        self.expect(Tk::Fn)?;
        self.expect(Tk::LParen)?;
        let mut params = Vec::new();
        loop {
            if self.eat(Tk::RParen) {
                break;
            }
            if self.eat(Tk::Comma) {
                continue;
            }
            let name = self.expect(Tk::Ident)?.text;
            if self.eat(Tk::Colon) {
                self.parse_type()?; // 可选类型标注，推断为准
            }
            params.push(name);
            if !self.eat(Tk::Comma) {
                self.expect(Tk::RParen)?;
                break;
            }
        }
        self.expect(Tk::LBrace)?;
        if self.eat(Tk::RBrace) {
            return Ok(Expr::Closure {
                params,
                body: Block {
                    stmts: vec![],
                    tail: None,
                },
                span: sp,
            });
        }
        if matches!(
            self.peek().kind,
            Tk::Let | Tk::Guard | Tk::If | Tk::For | Tk::Return | Tk::Defer
        ) {
            return Err(self.err_code(
                "D0009",
                "闭包体 v0.1 仅支持空体或单表达式体（{ } 内不支持多语句）；\
                 需要多语句请用具名函数或提取函数",
            ));
        }
        let tail = self.parse_binary(1)?;
        self.expect(Tk::RBrace)?;
        Ok(Expr::Closure {
            params,
            body: Block {
                stmts: vec![],
                tail: Some(Box::new(tail)),
            },
            span: sp,
        })
    }

    /// 字符串插值切分：`"user {id} done"` → [Lit("user "), Interp(id), Lit(" done")]
    fn split_interp(&self, raw: &str) -> Result<Vec<StrPart>, ParseError> {
        let mut parts = Vec::new();
        let bytes = raw.as_bytes();
        let mut i = 0;
        let mut lit_start = 0;
        while i < bytes.len() {
            if bytes[i] == b'{' && bytes.get(i + 1) == Some(&b'{') {
                // "{{" → 字面 '{'（转义，v0.2 决策：源码可内嵌 JSON 等花括号文本）
                if lit_start <= i {
                    parts.push(StrPart::Lit(unescape_lit(&format!(
                        "{}{{",
                        &raw[lit_start..i]
                    ))));
                }
                i += 2;
                lit_start = i;
            } else if bytes[i] == b'}' && bytes.get(i + 1) == Some(&b'}') {
                // "}}" → 字面 '}'
                if lit_start <= i {
                    parts.push(StrPart::Lit(unescape_lit(&format!(
                        "{}}}",
                        &raw[lit_start..i]
                    ))));
                }
                i += 2;
                lit_start = i;
            } else if bytes[i] == b'{' {
                if lit_start < i {
                    parts.push(StrPart::Lit(unescape_lit(&raw[lit_start..i])));
                }
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] != b'}' {
                    j += 1;
                }
                if j >= bytes.len() {
                    return Err(ParseError {
                        code: "D0013",
                        line: self.peek().line,
                        col: self.peek().col,
                        msg: "字符串插值未闭合：缺少 '}'".into(),
                    });
                }
                let inner = &raw[i + 1..j];
                if inner.trim().is_empty() {
                    return Err(ParseError {
                        code: "D0013",
                        line: self.peek().line,
                        col: self.peek().col,
                        msg: "空插值不合法：字面 '{' 应写作 '{{'，字面 '}' 应写作 '}}'".into(),
                    });
                }
                if inner.contains('{') || inner.contains('"') || inner.contains('\n') {
                    return Err(ParseError {
                        code: "D0013",
                        line: self.peek().line,
                        col: self.peek().col,
                        msg: "插值内不允许嵌套花括号、字符串或换行".into(),
                    });
                }
                let expr = interp_expr(inner, self.file_id)?;
                parts.push(StrPart::Interp(Box::new(expr)));
                i = j + 1;
                lit_start = i;
            } else {
                i += 1;
            }
        }
        if lit_start < raw.len() {
            parts.push(StrPart::Lit(unescape_lit(&raw[lit_start..])));
        }
        Ok(parts)
    }
}

/// 字符串字面量 Lit 段反转义（lexer 保留原文；序列：\" → " 、\\ → \ 、
/// \n → 换行、\t → 制表、\r → 回车（C7 批 2026-12-09：语言级换行表达，
/// 替代 T-DM1-02 的 JSON `\n` 转义夹具绕行）。
/// {{ / }} 在 split_interp 定界阶段已消化为字面花括号，不进本函数）
fn unescape_lit(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut it = raw.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.peek() {
                Some('"') => {
                    it.next();
                    out.push('"');
                }
                Some('\\') => {
                    it.next();
                    out.push('\\');
                }
                Some('n') => {
                    it.next();
                    out.push('\n');
                }
                Some('t') => {
                    it.next();
                    out.push('\t');
                }
                Some('r') => {
                    it.next();
                    out.push('\r');
                }
                _ => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 插值子表达式：独立 lexer + parser 解析（file_id 继承当前解析单元，C11）
fn interp_expr(inner: &str, file_id: u32) -> Result<Expr, ParseError> {
    let toks = lex(inner)?;
    let mut p = Parser::new(toks, file_id);
    let e = p.parse_binary(1)?;
    // 子 lexer 的 finish() 会为无换行结尾的输入补发 NEWLINE，跳过它
    while p.eat(Tk::Newline) {}
    p.expect(Tk::Eof)?;
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(src: &str) -> Program {
        parse(src).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn closure_single_expr() {
        let p = parse_ok("fn f():\n    let g = fn(p) { spawn run_one(cfg, p) }\n");
        let f = match &p.items[0] {
            Item::Fn(f) => f,
            _ => panic!("应为 fn"),
        };
        match &f.body.stmts[0] {
            Stmt::Let {
                value: Expr::Closure { params, body, .. },
                ..
            } => {
                assert_eq!(params, &["p".to_string()]);
                assert!(body.tail.is_some());
            }
            _ => panic!("应为闭包"),
        }
    }

    #[test]
    fn named_args_must_follow_positional() {
        let toks = lex("fn f():\n    log.info(a, b: 1, c)\n").unwrap();
        let err = parse_tokens(toks).unwrap_err();
        assert!(err.msg.contains("命名参数"));
    }

    #[test]
    fn chained_comparison_rejected() {
        let toks = lex("fn f():\n    if a < b < c:\n        return 1\n").unwrap();
        let err = parse_tokens(toks).unwrap_err();
        assert!(err.msg.contains("不可链式"));
    }

    #[test]
    fn orelse_same_level_as_or_left_assoc() {
        // 决策 #4：orelse 与 or 同级（1）左结合 → (a orelse b) or c
        let p = parse_ok("fn f():\n    let x = a orelse b or c\n");
        let f = match &p.items[0] {
            Item::Fn(f) => f,
            _ => panic!("应为 fn"),
        };
        match &f.body.stmts[0] {
            Stmt::Let {
                value: Expr::Binary { op, lhs, rhs, .. },
                ..
            } => {
                assert_eq!(*op, BinOp::Or);
                assert!(matches!(
                    lhs.as_ref(),
                    Expr::Binary {
                        op: BinOp::OrElse,
                        ..
                    }
                ));
                assert!(matches!(rhs.as_ref(), Expr::Path { .. }));
            }
            _ => panic!("应为二元表达式"),
        }
    }

    #[test]
    fn let_with_type_annotation() {
        let p = parse_ok("fn f():\n    let mut out: List[Label] = []\n");
        let f = match &p.items[0] {
            Item::Fn(f) => f,
            _ => panic!("应为 fn"),
        };
        assert!(matches!(&f.body.stmts[0], Stmt::Let { mutable: true, .. }));
    }

    #[test]
    fn field_index_chain() {
        // `xs[0].field[1]`：字段后的 `[1]` 是下标而非泛型类型实参
        let p = parse_ok("fn f():\n    let v = xs[0].field[1]\n");
        let f = match &p.items[0] {
            Item::Fn(f) => f,
            _ => panic!("应为 fn"),
        };
        match &f.body.stmts[0] {
            Stmt::Let {
                value: Expr::Index { recv, .. },
                ..
            } => match recv.as_ref() {
                Expr::Field {
                    recv: inner, name, ..
                } => {
                    assert_eq!(name, "field");
                    assert!(matches!(inner.as_ref(), Expr::Index { .. }));
                }
                _ => panic!("应为字段访问"),
            },
            _ => panic!("应为下标表达式"),
        }
    }

    #[test]
    fn interp_parts() {
        let p = parse_ok("fn f():\n    log.info(\"{summary.ok} ok, {summary.failed} failed\")\n");
        let f = match &p.items[0] {
            Item::Fn(f) => f,
            _ => panic!("应为 fn"),
        };
        let s = match &f.body.stmts[0] {
            Stmt::Expr(e, _) => match e {
                Expr::Call { args, .. } => match &args[0].value {
                    Expr::Str { parts, .. } => parts.clone(),
                    _ => panic!("应为 Str"),
                },
                _ => panic!("应为调用"),
            },
            _ => panic!("应为表达式语句"),
        };
        assert_eq!(s.len(), 4); // Interp, Lit(" ok, "), Interp, Lit(" failed")
    }

    #[test]
    fn match_arms_expr_and_block() {
        let src = "\
fn status(self) -> Status:
    return match self:
        case NotFound(_)   => Status.NotFound
        case BadRequest(_):
            log.info(\"bad\")
            return Status.BadRequest
";
        let p = parse_ok(src);
        let f = match &p.items[0] {
            Item::Fn(f) => f,
            _ => panic!("应为 fn"),
        };
        match &f.body.stmts[0] {
            Stmt::Return(Some(e), _) => match e.as_ref() {
                Expr::Match { arms, .. } => {
                    assert_eq!(arms.len(), 2);
                    assert!(matches!(arms[0].body, MatchBody::Expr(_)));
                    assert!(matches!(arms[1].body, MatchBody::Block(_)));
                }
                _ => panic!("应为 match"),
            },
            _ => panic!("应为 return"),
        }
    }

    #[test]
    fn match_arrow_arm_block_and_assign() {
        // P1（2026-12-18）：`case P =>` 支持同行赋值与换行缩进块
        let src1 = "fn f(n: Int) -> Int:\n    return match n:\n        case 1 =>\n            let x = 2\n            x\n";
        let p1 = parse_ok(src1);
        let f1 = match &p1.items[0] {
            Item::Fn(f) => f,
            _ => panic!("应为 fn"),
        };
        match &f1.body.stmts[0] {
            Stmt::Return(Some(e), _) => match e.as_ref() {
                Expr::Match { arms, .. } => {
                    assert!(matches!(arms[0].body, MatchBody::Block(_)));
                }
                _ => panic!("应为 match"),
            },
            _ => panic!("应为 return"),
        }
        let src2 = "fn f(n: Int) -> Int:\n    let r = 0\n    return match n:\n        case 1 => r = 2\n        case _ => r\n";
        let p2 = parse_ok(src2);
        let f2 = match &p2.items[0] {
            Item::Fn(f) => f,
            _ => panic!("应为 fn"),
        };
        match &f2.body.stmts[1] {
            Stmt::Return(Some(e), _) => match e.as_ref() {
                Expr::Match { arms, .. } => match &arms[0].body {
                    MatchBody::Block(b) => {
                        assert!(matches!(b.stmts[0], Stmt::Assign { .. }));
                    }
                    _ => panic!("应为赋值块臂"),
                },
                _ => panic!("应为 match"),
            },
            _ => panic!("应为 return"),
        }
    }

    #[test]
    fn spawn_call_and_closure() {
        let src = "\
fn main():
    let t = spawn fn() { run_pipeline(cfg, p) }
    let u = spawn run_one(cfg, p)
";
        parse_ok(src);
    }

    #[test]
    fn struct_fields_with_must() {
        let src = "\
struct CreateUser:
    name  : String   must len(1..=50)
    age   : Int?     must range(0..=150)
";
        let p = parse_ok(src);
        let s = match &p.items[0] {
            Item::Struct(s) => s,
            _ => panic!("应为 struct"),
        };
        assert_eq!(s.fields.len(), 2);
        assert_eq!(s.fields[0].constraints.len(), 1);
    }

    #[test]
    fn impl_from() {
        let src = "\
impl From[PyError] for PipelineError:
    fn from(e: PyError) -> PipelineError:
        return PipelineError.Py(e)
";
        let p = parse_ok(src);
        match &p.items[0] {
            Item::Impl(i) => {
                assert!(matches!(i.target, ImplTarget::From { .. }));
                assert_eq!(i.fns.len(), 1);
            }
            _ => panic!("应为 impl"),
        }
    }

    #[test]
    fn range_open_and_tuple_destructure() {
        let src = "\
fn f():
    guard let (a, b) = pair() else:
        return None
    for x in range(0..):
        return x
";
        parse_ok(src);
    }
}
