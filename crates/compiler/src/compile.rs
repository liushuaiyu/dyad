//! AST → 字节码编译（docs/字节码指令集_v0.md §3~§4）
//!
//! 只做语法层符号解析，不重做类型检查（check 流水线不变）。
//! 语义基准：crates/interp——所有内建名称、错误文案、求值顺序逐字对齐。

use std::collections::{HashMap, HashSet};

use dyad_syntax::ast::*;
use dyad_syntax::Program;

use crate::instr::{CodeObj, CompiledProgram, Const, FromConv, Instr, ParamInfo};

/// 内建单段/两段注册表单源化（T-DM3-01）：来自 `dyad_syntax::std_registry`
use dyad_syntax::std_registry::{is_builtin_single, is_builtin_two};

/// 内建空载荷变体裸引用（对齐 interp lookup 兜底）
const BARE_VARIANTS: [&str; 3] = ["None", "Elapsed", "Cancelled"];

pub fn compile(prog: &Program) -> Result<CompiledProgram, String> {
    let mut cx = Compiler {
        consts: Vec::new(),
        code_objects: Vec::new(),
        fns: HashMap::new(),
        methods: HashMap::new(),
        from_pool: HashMap::new(),
        structs: HashMap::new(),
        struct_musts: HashMap::new(),
        enums: HashMap::new(),
        py_aliases: HashSet::new(),
        pending_breaks: Vec::new(),
        py_imports: Vec::new(),
    };
    // 2026-12-19（DM3/DM4 缺口 P1）：内建 JsonValue 枚举变体构造（对齐 checker enums）
    cx.enums.insert(
        "JsonValue".into(),
        vec![
            ("Null".into(), 0, vec![]),
            ("Bool".into(), 1, vec![]),
            ("Int".into(), 1, vec![]),
            ("Float".into(), 1, vec![]),
            ("Str".into(), 1, vec![]),
            ("Array".into(), 1, vec![]),
            ("Object".into(), 1, vec![]),
        ],
    );
    // pass 1：登记符号表 + 预留 code object 槽位（前向引用）
    let mut pending: Vec<(u32, &FnDef, bool)> = Vec::new();
    for item in &prog.items {
        match item {
            Item::Use(u) if u.is_py && u.path.len() >= 2 => {
                // FFI：use py.<模块> [as 别名]（决策 #16）
                // 别名入符号解析（PushPy），模块名随产物交给 VM 运行时导入
                let alias = u
                    .alias
                    .clone()
                    .unwrap_or_else(|| u.path.last().cloned().unwrap_or_default());
                cx.py_aliases.insert(alias.clone());
                cx.py_imports.push((alias, u.path[1..].join(".")));
            }
            Item::Use(_) => {}
            Item::Struct(s) => {
                let mut musts = HashMap::new();
                for f in &s.fields {
                    if !f.constraints.is_empty() {
                        musts.insert(f.name.clone(), f.constraints.clone());
                    }
                }
                cx.structs.insert(
                    s.name.clone(),
                    s.fields.iter().map(|f| f.name.clone()).collect(),
                );
                if !musts.is_empty() {
                    cx.struct_musts.insert(s.name.clone(), musts);
                }
            }
            Item::Enum(e) => {
                cx.enums.insert(
                    e.name.clone(),
                    e.variants
                        .iter()
                        .map(|v| {
                            let arity = if v.fields.is_empty() {
                                v.payload.len()
                            } else {
                                v.fields.len()
                            };
                            (
                                v.name.clone(),
                                arity,
                                v.fields.iter().map(|f| f.name.clone()).collect(),
                            )
                        })
                        .collect(),
                );
            }
            Item::Impl(imp) => {
                match &imp.target {
                    ImplTarget::Inherent { name, .. } => {
                        let table = cx.methods.entry(name.clone()).or_default();
                        for f in &imp.fns {
                            let idx = cx.code_objects.len() as u32;
                            cx.code_objects.push(Some(placeholder_obj(f, true)));
                            table.insert(f.name.clone(), idx);
                            pending.push((idx, f, true));
                        }
                    }
                    // impl From[PyError] for E：from 注册到 methods[E]["from"] 与
                    // from_pool[E]（多 impl 共存，待办 #20）；无 self 参数
                    ImplTarget::From { for_name, .. } => {
                        let table = cx.methods.entry(for_name.clone()).or_default();
                        let pool = cx.from_pool.entry(for_name.clone()).or_default();
                        for f in &imp.fns {
                            let idx = cx.code_objects.len() as u32;
                            cx.code_objects.push(Some(placeholder_obj(f, false)));
                            table.insert(f.name.clone(), idx);
                            pool.push(FromConv {
                                param: f.params.first().and_then(|p| type_last_name(&p.ty)),
                                idx,
                            });
                            pending.push((idx, f, false));
                        }
                    }
                }
            }
            Item::Fn(f) => {
                let idx = cx.code_objects.len() as u32;
                cx.code_objects.push(Some(placeholder_obj(f, false)));
                cx.fns.insert(f.name.clone(), idx);
                pending.push((idx, f, false));
            }
        }
    }
    // pass 2：编译函数体（闭包/defer 块编译期间追加到 code_objects）
    for (idx, f, is_method) in &pending {
        let obj = cx.compile_fn(f, *is_method)?;
        cx.code_objects[*idx as usize] = Some(obj);
    }
    let code_objects: Vec<CodeObj> = cx
        .code_objects
        .into_iter()
        .map(|o| o.expect("编译器内部错误：code object 未填充"))
        .collect();
    let main = cx.fns.get("main").copied();
    Ok(CompiledProgram {
        consts: cx.consts,
        code_objects,
        main,
        fns: cx.fns,
        methods: cx.methods,
        from_pool: cx.from_pool,
        structs: cx.structs,
        struct_musts: cx.struct_musts,
        enums: cx.enums,
        py_imports: cx.py_imports,
    })
}

// ── 编译器状态 ─────────────────────────────────────────────

/// pass1 预留槽位用占位 code object：仅携带形参表。
/// 必须带参数表——pass2 编译函数体时可能出现自递归调用
/// （compile_direct_args 查本函数 code object），若参数表为空会误判
/// 「实参个数超出参数表」并编译出 Panic（fib 基准暴露的 bug）。
/// pass2 完成后整体替换，占位对象不会进入最终产物。
fn placeholder_obj(f: &FnDef, is_method: bool) -> CodeObj {
    CodeObj {
        name: f.name.clone(),
        is_method,
        params: f
            .params
            .iter()
            .map(|p| ParamInfo {
                name: p.name.clone(),
                musts: p.musts.clone(),
                ty: Some(p.ty.clone()),
                default_code: None,
            })
            .collect(),
        n_locals: 0,
        code: Vec::new(),
        captures: Vec::new(),
        ret_musts: Vec::new(),
        defers: Vec::new(),
        names: HashMap::new(),
        err_ty: None,
    }
}

/// FFI：从返回类型提取错误类型名（`?` From 转换判据，决策 #19）：
/// Result[.., E] → E 末段；JoinError[E] → "JoinError"
fn err_type_name(ret: &Option<Type>) -> Option<String> {
    if let Some(Type::Path { path, args }) = ret {
        match path.last().map(|s| s.as_str()) {
            Some("Result") if args.len() == 2 => type_last_name(&args[1]),
            Some("JoinError") if args.len() == 1 => Some("JoinError".to_string()),
            _ => None,
        }
    } else {
        None
    }
}

fn type_last_name(t: &Type) -> Option<String> {
    match t {
        Type::Path { path, .. } => path.last().cloned(),
        Type::Option(inner) => type_last_name(inner),
        _ => None,
    }
}

struct Compiler {
    consts: Vec<Const>,
    code_objects: Vec<Option<CodeObj>>,
    fns: HashMap<String, u32>,
    methods: HashMap<String, HashMap<String, u32>>,
    from_pool: HashMap<String, Vec<FromConv>>,
    structs: HashMap<String, Vec<String>>,
    struct_musts: HashMap<String, HashMap<String, Vec<Constraint>>>,
    enums: HashMap<String, Vec<(String, usize, Vec<String>)>>,
    /// FFI：use py 的别名集合（PushPy 压栈与路径可达性判定）
    py_aliases: HashSet<String>,
    /// FFI：(别名, 模块名)，随产物交给 VM 运行时导入
    py_imports: Vec<(String, String)>,
    /// break 跳转占位栈（C4 批）：每进入一层循环压入空表，break 的 Jump 目标
    /// 在该循环结束时统一 patch 到循环出口；栈顶 = 当前最内层循环
    pending_breaks: Vec<Vec<usize>>,
}

impl Compiler {
    fn const_idx(&mut self, c: Const) -> u32 {
        if let Some(i) = self.consts.iter().position(|x| *x == c) {
            return i as u32;
        }
        self.consts.push(c);
        (self.consts.len() - 1) as u32
    }

    fn name_idx(&mut self, s: &str) -> u32 {
        self.const_idx(Const::Name(s.to_string()))
    }

    fn str_idx(&mut self, s: &str) -> u32 {
        self.const_idx(Const::Str(s.to_string()))
    }

    // ── 函数 / 闭包 / defer ──

    fn compile_fn(&mut self, f: &FnDef, is_method: bool) -> Result<CodeObj, String> {
        let has_defer = block_has_defer(&f.body);
        let mut fc = FnComp::new(has_defer);
        let mut params = Vec::new();
        for p in &f.params {
            fc.slots.alloc(&p.name);
            let default_code = match &p.default {
                Some(d) => {
                    let mut dfc = FnComp::new(false);
                    self.compile_expr(&mut dfc, d)?;
                    dfc.emit(Instr::Ret);
                    self.finish_fn(&mut dfc);
                    let idx = self.code_objects.len() as u32;
                    self.code_objects.push(Some(CodeObj {
                        name: "<default>".into(),
                        is_method: false,
                        params: Vec::new(),
                        n_locals: dfc.slots.next,
                        code: dfc.code,
                        captures: Vec::new(),
                        ret_musts: Vec::new(),
                        defers: dfc.defers,
                        names: dfc.slots.names,
                        err_ty: None,
                    }));
                    Some(idx)
                }
                None => None,
            };
            params.push(ParamInfo {
                name: p.name.clone(),
                musts: p.musts.clone(),
                ty: Some(p.ty.clone()),
                default_code,
            });
        }
        self.compile_block_stmts(&mut fc, &f.body)?;
        match &f.body.tail {
            Some(t) => self.compile_expr(&mut fc, t)?,
            None => {
                fc.emit(Instr::PushUnit);
            }
        }
        fc.emit(Instr::Ret);
        self.finish_fn(&mut fc);
        Ok(CodeObj {
            name: f.name.clone(),
            is_method,
            params,
            n_locals: fc.slots.next,
            code: fc.code,
            captures: Vec::new(),
            ret_musts: f.ret_musts.clone(),
            defers: fc.defers,
            names: fc.slots.names,
            err_ty: err_type_name(&f.ret),
        })
    }

    /// `?` epilogue：压入 err_slot → RetErr（仅函数用过 `?` 时生成）
    fn finish_fn(&mut self, fc: &mut FnComp) {
        if let Some(es) = fc.err_slot {
            let epi = fc.here();
            let fix = std::mem::take(&mut fc.question_fix);
            for q in fix {
                fc.patch(q, epi);
            }
            fc.emit(Instr::PushLocal(es));
            fc.emit(Instr::RetErr);
        }
    }

    fn compile_closure(
        &mut self,
        fc: &mut FnComp,
        params: &[String],
        body: &Block,
    ) -> Result<u32, String> {
        let caps = fc.slots.live_captures();
        let mut cfc = FnComp::new(false);
        let mut scope = HashMap::new();
        for (i, (n, _)) in caps.iter().enumerate() {
            scope.insert(n.clone(), i as u16);
            cfc.slots.names.insert(n.clone(), i as u16);
        }
        // 捕获占用 slot 0..caps.len()（未推进 next 会导致 n_locals 偏小、resize 截断 locals）
        cfc.slots.next = caps.len() as u16;
        cfc.slots.scopes = vec![scope];
        for p in params {
            cfc.slots.alloc(p);
        }
        match &body.tail {
            Some(t) => self.compile_expr(&mut cfc, t)?,
            None => {
                self.compile_block_stmts(&mut cfc, body)?;
                cfc.emit(Instr::PushUnit);
            }
        }
        cfc.emit(Instr::Ret);
        self.finish_fn(&mut cfc);
        let idx = self.code_objects.len() as u32;
        self.code_objects.push(Some(CodeObj {
            name: "<closure>".into(),
            is_method: false,
            params: params
                .iter()
                .map(|p| ParamInfo {
                    name: p.clone(),
                    musts: Vec::new(),
                    ty: None,
                    default_code: None,
                })
                .collect(),
            n_locals: cfc.slots.next,
            code: cfc.code,
            captures: caps.iter().map(|(_, s)| *s).collect(),
            ret_musts: Vec::new(),
            defers: cfc.defers,
            names: cfc.slots.names,
            err_ty: None,
        }));
        fc.emit(Instr::MakeClosure {
            code: idx,
            captures: caps.iter().map(|(_, s)| *s).collect(),
        });
        Ok(idx)
    }

    /// defer 体编译为独立 code object（与所属函数共享槽位布局）；
    /// defer 内 `?`/调用产生的临时槽位并入函数槽位空间（不碰撞）
    fn compile_defer(&mut self, fc: &mut FnComp, e: &Expr) -> Result<u32, String> {
        let mut dfc = FnComp::from_live(fc, false);
        self.compile_expr(&mut dfc, e)?;
        dfc.emit(Instr::Ret);
        self.finish_fn(&mut dfc);
        fc.slots.next = fc.slots.next.max(dfc.slots.next);
        let idx = self.code_objects.len() as u32;
        self.code_objects.push(Some(CodeObj {
            name: "<defer>".into(),
            is_method: false,
            params: Vec::new(),
            n_locals: dfc.slots.next,
            code: dfc.code,
            captures: Vec::new(),
            ret_musts: Vec::new(),
            defers: dfc.defers,
            names: dfc.slots.names,
            err_ty: None,
        }));
        Ok(idx)
    }

    // ── 语句 ──

    fn compile_block_stmts(&mut self, fc: &mut FnComp, b: &Block) -> Result<(), String> {
        for s in &b.stmts {
            self.compile_stmt(fc, s)?;
        }
        Ok(())
    }

    fn compile_stmt(&mut self, fc: &mut FnComp, s: &Stmt) -> Result<(), String> {
        match s {
            Stmt::Let { pat, value, .. } => {
                self.compile_expr(fc, value)?;
                let h = fc.slots.alloc_anon();
                fc.emit(Instr::StoreLocal(h));
                let mut fails = Vec::new();
                self.compile_pattern(fc, pat, h, &mut fails)?;
                // 模式成功路径越过 PanicShow；失败路径跳到 PanicShow
                let skip = fc.emit(Instr::Jump(0));
                let pf = fc.here();
                for f in fails {
                    fc.patch(f, pf);
                }
                let prefix = self.str_idx("let 模式不匹配 ");
                fc.emit(Instr::PanicShow { slot: h, prefix });
                let end = fc.here();
                fc.patch(skip, end);
            }
            Stmt::Guard {
                pat,
                expr,
                else_body,
                ..
            } => {
                self.compile_expr(fc, expr)?;
                let mut to_else = Vec::new();
                let mut fails = Vec::new();
                match pat {
                    None => {
                        // 无 let：条件值直接由 JumpIfFalse 弹出（勿存隐藏槽）
                        to_else.push(fc.emit(Instr::JumpIfFalse { target: 0, kind: 1 }));
                    }
                    Some(p) => {
                        let h = fc.slots.alloc_anon();
                        fc.emit(Instr::StoreLocal(h));
                        to_else.push(fc.emit(Instr::GuardPayload { slot: h, fail: 0 }));
                        let b = fc.slots.alloc_anon();
                        fc.emit(Instr::StoreLocal(b));
                        self.compile_pattern(fc, p, b, &mut fails)?;
                    }
                }
                // 成功路径跳过 else body；失败路径跳到 skip_else 之后（else body 起点）
                let skip_else = fc.emit(Instr::Jump(0));
                let else_at = fc.here() as u32;
                for f in to_else.iter().chain(fails.iter()) {
                    fc.patch(*f, else_at);
                }
                self.compile_block_stmts(fc, else_body)?;
                let main_at = fc.here();
                fc.patch(skip_else, main_at);
            }
            Stmt::If {
                cond, then, else_, ..
            } => {
                self.compile_expr(fc, cond)?;
                let to_else = fc.emit(Instr::JumpIfFalse { target: 0, kind: 0 });
                self.compile_block_stmts(fc, then)?;
                let mut to_end = None;
                if else_.is_some() {
                    to_end = Some(fc.emit(Instr::Jump(0)));
                }
                let else_at = fc.here();
                fc.patch(to_else, else_at);
                if let Some(e) = else_ {
                    match e {
                        ElseBranch::If(s) => self.compile_stmt(fc, s)?,
                        ElseBranch::Block(blk) => self.compile_block_stmts(fc, blk)?,
                    }
                }
                if let Some(j) = to_end {
                    let end = fc.here();
                    fc.patch(j, end);
                }
            }
            Stmt::For {
                pat, iter, body, ..
            } => {
                self.compile_expr(fc, iter)?;
                fc.emit(Instr::IterMake);
                let iter_s = fc.slots.alloc_anon();
                fc.emit(Instr::StoreLocal(iter_s));
                let idx_s = fc.slots.alloc_anon();
                let zero = self.const_idx(Const::Int(0));
                fc.emit(Instr::PushConst(zero));
                fc.emit(Instr::StoreLocal(idx_s));
                let item_s = fc.slots.alloc_anon();
                let loop_start = fc.here();
                let done = fc.emit(Instr::IterNext {
                    iter_slot: iter_s,
                    idx_slot: idx_s,
                    item_slot: item_s,
                    done: 0,
                });
                fc.slots.push_scope();
                // C4 批：for 体也是 break 的合法作用域，出口 = IterNext done 点
                self.pending_breaks.push(Vec::new());
                let mut fails = Vec::new();
                self.compile_pattern(fc, pat, item_s, &mut fails)?;
                // 模式成功路径越过 PanicShow；失败路径跳到 PanicShow
                let skip = fc.emit(Instr::Jump(0));
                let pf = fc.here();
                for f in fails {
                    fc.patch(f, pf);
                }
                let prefix = self.str_idx("for 模式不匹配 ");
                fc.emit(Instr::PanicShow {
                    slot: item_s,
                    prefix,
                });
                let pat_end = fc.here();
                fc.patch(skip, pat_end);
                self.compile_block_stmts(fc, body)?;
                let breaks = self.pending_breaks.pop().unwrap();
                fc.slots.pop_scope();
                fc.emit(Instr::Jump(loop_start));
                let done_at = fc.here();
                fc.patch(done, done_at);
                for b in breaks {
                    fc.patch(b, done_at);
                }
            }
            Stmt::While { cond, body, .. } => {
                // C4 批：while 条件循环——Jump 组合形态：
                // loop_start → cond → JumpIfFalse(end) → body → Jump(loop_start)
                let loop_start = fc.here();
                self.compile_expr(fc, cond)?;
                let to_end = fc.emit(Instr::JumpIfFalse { target: 0, kind: 2 });
                fc.slots.push_scope();
                self.pending_breaks.push(Vec::new());
                self.compile_block_stmts(fc, body)?;
                let breaks = self.pending_breaks.pop().unwrap();
                fc.slots.pop_scope();
                fc.emit(Instr::Jump(loop_start));
                let end = fc.here();
                fc.patch(to_end, end);
                for b in breaks {
                    fc.patch(b, end);
                }
            }
            Stmt::Break(_) => {
                // C4 批：break 跳出最内层循环（checker D0118 保证在循环体内）
                let j = fc.emit(Instr::Jump(0));
                self.pending_breaks
                    .last_mut()
                    .expect("break 在循环体外已被 checker 拒绝（D0118）")
                    .push(j);
            }
            Stmt::Return(value, _) => {
                match value {
                    Some(e) => self.compile_expr(fc, e)?,
                    None => {
                        fc.emit(Instr::PushUnit);
                    }
                }
                fc.emit(Instr::Ret);
            }
            Stmt::Defer(e, _) => {
                let d = self.compile_defer(fc, e)?;
                fc.defers.push(d);
                fc.emit(Instr::RegisterDefer(d));
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                self.compile_assign(fc, target, *op, value)?;
            }
            Stmt::Expr(e, _) => {
                self.compile_expr(fc, e)?;
                fc.emit(Instr::Pop);
            }
            Stmt::Select { arms, .. } => {
                self.compile_select(fc, arms)?;
            }
        }
        Ok(())
    }

    /// select 语句（示例 4 / 决策 #12，规格 §10.8）：
    /// 各臂接收者先求值一次入隐藏槽（SelectPoll 期间共享，臂体重跑 op 复用）→
    /// SelectPoll 压就绪臂序 k（default → -1）→ 跳转表分派臂体 →
    /// 臂体重跑 op（recv 取值 / join 收结果，协作式调度下刚探测过必成功）→
    /// 绑定（完整 Result）入臂内作用域 → 臂体 → Jump 汇合点
    fn compile_select(&mut self, fc: &mut FnComp, arms: &[SelectArm]) -> Result<(), String> {
        let mut slots: Vec<u16> = Vec::new();
        let mut has_default = false;
        for arm in arms {
            if arm.default_ {
                has_default = true;
                continue;
            }
            let Some((recv_expr, _)) = select_op_parts(arm.op.as_ref().unwrap()) else {
                let m = self.str_idx("select 臂操作须为 ch.recv() / task.join() 方法调用");
                fc.emit(Instr::Panic(m));
                return Ok(());
            };
            self.compile_expr(fc, &recv_expr)?;
            let s = fc.slots.alloc_anon();
            fc.emit(Instr::StoreLocal(s));
            slots.push(s);
        }
        fc.emit(Instr::SelectPoll {
            slots: slots.clone(),
            has_default,
        });
        let idx_s = fc.slots.alloc_anon();
        fc.emit(Instr::StoreLocal(idx_s));
        let neg1 = self.const_idx(Const::Int(-1));
        let mut to_end = Vec::new();
        // 待补丁的「不匹配跳转」：假分支目标 = 下一臂测试起始（补丁时机=下一臂开始发射）
        let mut pending_skips = Vec::new();
        let mut k = 0usize;
        for arm in arms {
            // 上一臂不匹配 → 跳到这里（本臂测试起始）
            let test_at = fc.here();
            for j in pending_skips.drain(..) {
                fc.patch(j, test_at);
            }
            if arm.default_ {
                // -1 → default 臂（SelectPoll 仅在 has_default 时返回 -1）
                fc.emit(Instr::PushLocal(idx_s));
                fc.emit(Instr::PushConst(neg1));
                fc.emit(Instr::Cmp(0));
                pending_skips.push(fc.emit(Instr::JumpIfFalse { target: 0, kind: 0 }));
                self.compile_arm_body(fc, arm, None)?;
                to_end.push(fc.emit(Instr::Jump(0)));
                continue;
            }
            // k → 臂体
            let ck = self.const_idx(Const::Int(k as i64));
            fc.emit(Instr::PushLocal(idx_s));
            fc.emit(Instr::PushConst(ck));
            fc.emit(Instr::Cmp(0));
            pending_skips.push(fc.emit(Instr::JumpIfFalse { target: 0, kind: 0 }));
            self.compile_arm_body(fc, arm, Some(slots[k]))?;
            to_end.push(fc.emit(Instr::Jump(0)));
            k += 1;
        }
        // 兜底：idx 异常（VM 内部错误）→ Panic，防 fall-through；
        // 最后不匹配臂与 default 不匹配也落到这里
        let m = self.str_idx("VM 内部错误：select 未选中任何臂");
        let panic_at = fc.here();
        for j in pending_skips.drain(..) {
            fc.patch(j, panic_at);
        }
        fc.emit(Instr::Panic(m));
        let end = fc.here();
        for j in to_end {
            fc.patch(j, end);
        }
        Ok(())
    }

    /// select 臂体：重跑 op（接收者用已存槽位）→ 绑定 → 臂体语句
    fn compile_arm_body(
        &mut self,
        fc: &mut FnComp,
        arm: &SelectArm,
        recv_slot: Option<u16>,
    ) -> Result<(), String> {
        fc.slots.push_scope();
        if let (Some(op), Some(slot)) = (&arm.op, recv_slot) {
            // op 形态已由 checker D0113 保证：无实参 recv()/join() 方法调用
            let Some((_, name)) = select_op_parts(op) else {
                unreachable!("checker D0113 已拦截非方法调用臂");
            };
            fc.emit(Instr::PushLocal(slot));
            let empty: Vec<Arg> = Vec::new();
            let args: &[Arg] = match op {
                Expr::Method { args, .. } | Expr::Call { args, .. } => args,
                _ => &empty,
            };
            for a in args {
                self.compile_expr(fc, &a.value)?;
            }
            let n = self.name_idx(&name);
            fc.emit(Instr::CallMethod {
                name: n,
                argc: args.len() as u16,
                names: vec![],
            });
            if let Some(b) = &arm.bind {
                let s = fc.slots.alloc(b);
                fc.emit(Instr::StoreLocal(s));
            } else {
                fc.emit(Instr::Pop);
            }
        }
        match &arm.body {
            MatchBody::Expr(e) => {
                self.compile_expr(fc, e)?;
                fc.emit(Instr::Pop);
            }
            MatchBody::Block(b) => {
                self.compile_block_stmts(fc, b)?;
            }
        }
        fc.slots.pop_scope();
        Ok(())
    }

    /// 赋值：`c.n = v` 求值顺序对齐 interp——rhs 先求值，再求接收者
    fn compile_assign(
        &mut self,
        fc: &mut FnComp,
        target: &Expr,
        op: AssignOp,
        value: &Expr,
    ) -> Result<(), String> {
        if op != AssignOp::Eq {
            // 复合赋值：先读目标（对齐 interp cur 先求值），再算 rhs，最后写回
            self.compile_expr(fc, target)?;
            self.compile_expr(fc, value)?;
            let instr = match op {
                AssignOp::PlusEq => Instr::Add,
                AssignOp::MinusEq => Instr::Sub,
                AssignOp::StarEq => Instr::Mul,
                AssignOp::SlashEq => Instr::Div,
                AssignOp::Eq => unreachable!(),
            };
            fc.emit(instr);
            return self.compile_assign_store(fc, target);
        }
        self.compile_expr(fc, value)?;
        self.compile_assign_store(fc, target)
    }

    /// 值已在栈上（复合赋值）或尚待编译（Eq）
    fn compile_assign_store(&mut self, fc: &mut FnComp, target: &Expr) -> Result<(), String> {
        match target {
            Expr::Path { segs, .. } if segs.len() == 1 => {
                let name = &segs[0];
                match fc.slots.resolve(name) {
                    Some(slot) => {
                        fc.emit(Instr::StoreLocal(slot));
                    }
                    None => {
                        fc.emit(Instr::Pop);
                        let m = self.str_idx(&format!("不能对未绑定变量赋值：{name}"));
                        fc.emit(Instr::Panic(m));
                    }
                }
            }
            Expr::Path { segs, .. } => {
                self.compile_path(fc, &segs[..segs.len() - 1])?;
                let last = self.name_idx(segs.last().unwrap());
                fc.emit(Instr::SetField(last));
            }
            Expr::Field { recv, name, .. } => {
                self.compile_expr(fc, recv)?;
                let n = self.name_idx(name);
                fc.emit(Instr::SetField(n));
            }
            Expr::Index { recv, idx, .. } => {
                self.compile_expr(fc, recv)?;
                self.compile_expr(fc, idx)?;
                fc.emit(Instr::IndexSet);
            }
            _ => {
                fc.emit(Instr::Pop);
                let m = self.str_idx("赋值目标不合法");
                fc.emit(Instr::Panic(m));
            }
        }
        Ok(())
    }

    // ── 表达式 ──

    fn compile_expr(&mut self, fc: &mut FnComp, e: &Expr) -> Result<(), String> {
        match e {
            Expr::Int { text, .. } => {
                let c = self.const_idx(Const::Int(text.parse().unwrap_or(0)));
                fc.emit(Instr::PushConst(c));
            }
            Expr::Float { text, .. } => {
                let c = self.const_idx(Const::Float(text.parse().unwrap_or(0.0)));
                fc.emit(Instr::PushConst(c));
            }
            Expr::Duration { text, .. } => {
                let c = self.const_idx(Const::Duration(duration_us(text)));
                fc.emit(Instr::PushConst(c));
            }
            Expr::Bool { value, .. } => {
                let c = self.const_idx(Const::Bool(*value));
                fc.emit(Instr::PushConst(c));
            }
            Expr::NoneLit { .. } => {
                fc.emit(Instr::PushBare(0));
            }
            Expr::Str { parts, .. } => {
                let all_lit = parts.iter().all(|p| matches!(p, StrPart::Lit(_)));
                if all_lit {
                    let joined: String = parts
                        .iter()
                        .map(|p| match p {
                            StrPart::Lit(s) => s.clone(),
                            _ => unreachable!(),
                        })
                        .collect();
                    let c = self.str_idx(&joined);
                    fc.emit(Instr::PushConst(c));
                } else {
                    // 模板段数 = n_interp + 1：相邻 Lit 合并入位，lits[k] 位于第 k 个插值之后
                    let mut texts: Vec<String> = vec![String::new()];
                    let mut n_interp = 0u16;
                    for p in parts {
                        match p {
                            StrPart::Lit(s) => {
                                texts.last_mut().unwrap().push_str(s);
                            }
                            StrPart::Interp(x) => {
                                self.compile_expr(fc, x)?;
                                texts.push(String::new());
                                n_interp += 1;
                            }
                        }
                    }
                    let lits: Vec<u32> = texts.iter().map(|s| self.str_idx(s)).collect();
                    fc.emit(Instr::StrBuild { lits, n_interp });
                }
            }
            Expr::List { items, .. } => {
                for i in items {
                    self.compile_expr(fc, i)?;
                }
                fc.emit(Instr::MakeList(items.len() as u16));
            }
            Expr::Tuple { items, .. } => {
                for i in items {
                    self.compile_expr(fc, i)?;
                }
                fc.emit(Instr::MakeTuple(items.len() as u16));
            }
            Expr::Map { entries, .. } => {
                // RFC-0015：键/值表达式按源序压栈 → 内部内建 __map_new 配对构造
                for (ke, ve) in entries {
                    self.compile_expr(fc, ke)?;
                    self.compile_expr(fc, ve)?;
                }
                let p = self.name_idx("__map_new");
                fc.emit(Instr::CallBuiltin {
                    path: p,
                    argc: (entries.len() * 2) as u16,
                });
            }
            Expr::Path { segs, .. } => self.compile_path(fc, segs)?,
            Expr::Field { recv, name, .. } => {
                self.compile_expr(fc, recv)?;
                let n = self.name_idx(name);
                fc.emit(Instr::GetField(n));
            }
            Expr::Method {
                recv,
                name,
                type_args,
                args,
                ..
            } => {
                // FFI：x.as[T]() 显式下转（决策 #18）→ AsPy（Py 句柄 isinstance → Option[T]）
                if name == "as" && !type_args.is_empty() {
                    if let Type::Path { path, .. } = &type_args[0] {
                        self.compile_expr(fc, recv)?;
                        let short = path.last().cloned().unwrap_or_default();
                        let c = self.name_idx(&short);
                        fc.emit(Instr::AsPy { class: c });
                        return Ok(());
                    }
                }
                // 对齐 interp：位置实参按源序在前、命名实参值随后（解析器保证命名在后）；
                // 内建方法带命名实参 → 运行时 Panic；impl 方法由 VM 按签名绑定
                self.compile_expr(fc, recv)?;
                let mut argc = 0u16;
                let mut names = Vec::new();
                for a in args {
                    if a.name.is_none() {
                        self.compile_expr(fc, &a.value)?;
                        argc += 1;
                    }
                }
                for a in args {
                    if let Some(n) = &a.name {
                        names.push(self.name_idx(n));
                        self.compile_expr(fc, &a.value)?;
                    }
                }
                let n = self.name_idx(name);
                fc.emit(Instr::CallMethod {
                    name: n,
                    argc,
                    names,
                });
            }
            Expr::Call { callee, args, .. } => self.compile_call(fc, callee, args)?,
            Expr::Index { recv, idx, .. } => {
                self.compile_expr(fc, recv)?;
                self.compile_expr(fc, idx)?;
                fc.emit(Instr::IndexGet);
            }
            Expr::Question { inner, .. } => {
                self.compile_expr(fc, inner)?;
                let es = match fc.err_slot {
                    Some(s) => s,
                    None => {
                        let s = fc.slots.alloc_anon();
                        fc.err_slot = Some(s);
                        s
                    }
                };
                let q = fc.emit(Instr::Question {
                    err_slot: es,
                    epilogue: 0,
                });
                fc.question_fix.push(q);
            }
            Expr::UnaryNeg { inner, .. } => {
                self.compile_expr(fc, inner)?;
                fc.emit(Instr::Neg);
            }
            Expr::UnaryNot { inner, .. } => {
                // C5 批：not / ! 逻辑非
                self.compile_expr(fc, inner)?;
                fc.emit(Instr::Not);
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                self.compile_expr(fc, lhs)?;
                match op {
                    BinOp::Or => {
                        let j = fc.emit(Instr::OrJump(0));
                        self.compile_expr(fc, rhs)?;
                        let end = fc.here();
                        fc.patch(j, end);
                    }
                    BinOp::OrElse => {
                        let j = fc.emit(Instr::OrElseJump(0));
                        self.compile_expr(fc, rhs)?;
                        let end = fc.here();
                        fc.patch(j, end);
                    }
                    BinOp::And => {
                        let j = fc.emit(Instr::AndJump(0));
                        self.compile_expr(fc, rhs)?;
                        let end = fc.here();
                        fc.patch(j, end);
                    }
                    _ => {
                        self.compile_expr(fc, rhs)?;
                        let instr = match op {
                            BinOp::Eq => Instr::Cmp(0),
                            BinOp::Ne => Instr::Cmp(1),
                            BinOp::Lt => Instr::Cmp(2),
                            BinOp::Le => Instr::Cmp(3),
                            BinOp::Gt => Instr::Cmp(4),
                            BinOp::Ge => Instr::Cmp(5),
                            BinOp::Add => Instr::Add,
                            BinOp::Sub => Instr::Sub,
                            BinOp::Mul => Instr::Mul,
                            BinOp::Div => Instr::Div,
                            BinOp::Rem => Instr::Rem,
                            BinOp::BitAnd => {
                                let p = self.name_idx("__bit_and");
                                fc.emit(Instr::CallBuiltin { path: p, argc: 2 });
                                return Ok(());
                            }
                            BinOp::BitOr => {
                                let p = self.name_idx("__bit_or");
                                fc.emit(Instr::CallBuiltin { path: p, argc: 2 });
                                return Ok(());
                            }
                            BinOp::BitXor => {
                                let p = self.name_idx("__bit_xor");
                                fc.emit(Instr::CallBuiltin { path: p, argc: 2 });
                                return Ok(());
                            }
                            BinOp::Shl => {
                                let p = self.name_idx("__bit_shl");
                                fc.emit(Instr::CallBuiltin { path: p, argc: 2 });
                                return Ok(());
                            }
                            BinOp::Shr => {
                                let p = self.name_idx("__bit_shr");
                                fc.emit(Instr::CallBuiltin { path: p, argc: 2 });
                                return Ok(());
                            }
                            BinOp::Or | BinOp::OrElse | BinOp::And => unreachable!(),
                        };
                        fc.emit(instr);
                    }
                }
            }
            Expr::Range {
                from,
                to,
                inclusive,
                ..
            } => {
                self.compile_expr(fc, from)?;
                match to {
                    Some(t) => {
                        self.compile_expr(fc, t)?;
                        fc.emit(Instr::MakeRange {
                            inclusive: *inclusive,
                        });
                    }
                    None => {
                        let m1 = self.str_idx("range 起点应为 Int");
                        fc.emit(Instr::CheckInt(m1));
                        fc.emit(Instr::Pop);
                        let m2 = self.str_idx("开区间 range 暂不支持运行时迭代");
                        fc.emit(Instr::Panic(m2));
                    }
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => self.compile_match(fc, scrutinee, arms)?,
            Expr::Closure { params, body, .. } => {
                self.compile_closure(fc, params, body)?;
            }
            Expr::Spawn { inner, name, .. } => {
                // 决策 #15：可选任务名先求值入命名槽位（下一个 SpawnSeq/SpawnCall 消费）
                if let Some(n) = name {
                    self.compile_expr(fc, n)?;
                    fc.emit(Instr::SpawnName);
                }
                match &**inner {
                    // spawn fn(){...}：闭包值入栈，SpawnSeq 建任务（延迟执行）
                    Expr::Closure { .. } => {
                        self.compile_expr(fc, inner)?;
                        fc.emit(Instr::SpawnSeq);
                    }
                    // spawn f(a, b)：被调 + 实参入栈，SpawnCall 建任务（参数在 spawn 时求值）
                    // v0 限制：仅 1 段函数/局部值调用（方法调用走 Panic 提示）
                    Expr::Call { callee, args, .. } => {
                        let spawnable =
                            matches!(&**callee, Expr::Path { segs, .. } if segs.len() == 1);
                        if !spawnable {
                            let m = self.str_idx("spawn 暂不支持方法调用形式的任务体");
                            fc.emit(Instr::Panic(m));
                        } else {
                            self.compile_expr(fc, callee)?;
                            let mut argc = 0u16;
                            for x in args {
                                self.compile_expr(fc, &x.value)?;
                                if x.name.is_some() {
                                    let m = self.str_idx("spawn 暂不支持命名实参");
                                    fc.emit(Instr::Panic(m));
                                } else {
                                    argc += 1;
                                }
                            }
                            fc.emit(Instr::SpawnCall { argc });
                        }
                    }
                    // 其他表达式：spawn 时求值，结果包装为即时 Task
                    _ => {
                        self.compile_expr(fc, inner)?;
                        fc.emit(Instr::SpawnSeq);
                    }
                }
            }
            Expr::Return { value, .. } => {
                match value {
                    Some(x) => self.compile_expr(fc, x)?,
                    None => {
                        fc.emit(Instr::PushUnit);
                    }
                }
                fc.emit(Instr::Ret);
            }
        }
        Ok(())
    }

    /// match 表达式：scrutinee 存隐藏槽位，逐臂判定失败跳下一臂
    fn compile_match(
        &mut self,
        fc: &mut FnComp,
        scrutinee: &Expr,
        arms: &[MatchArm],
    ) -> Result<(), String> {
        self.compile_expr(fc, scrutinee)?;
        let s = fc.slots.alloc_anon();
        fc.emit(Instr::StoreLocal(s));
        let mut fails = Vec::new();
        let mut ends = Vec::new();
        for arm in arms {
            let start = fc.here();
            for f in &fails {
                fc.patch(*f, start);
            }
            fails.clear();
            fc.slots.push_scope();
            self.compile_pattern(fc, &arm.pat, s, &mut fails)?;
            match &arm.body {
                MatchBody::Expr(x) => self.compile_expr(fc, x)?,
                MatchBody::Block(b) => {
                    self.compile_block_stmts(fc, b)?;
                    match &b.tail {
                        Some(t) => self.compile_expr(fc, t)?,
                        None => {
                            fc.emit(Instr::PushUnit);
                        }
                    }
                }
            }
            fc.slots.pop_scope();
            ends.push(fc.emit(Instr::Jump(0)));
        }
        let no_match = fc.here();
        for f in &fails {
            fc.patch(*f, no_match);
        }
        let prefix = self.str_idx("match 无匹配分支：");
        fc.emit(Instr::PanicShow { slot: s, prefix });
        let end = fc.here();
        for j in ends {
            fc.patch(j, end);
        }
        Ok(())
    }

    /// 路径表达式（值语义）：单段查名；两段先查 enum 空载荷变体；多段字段链
    fn compile_path(&mut self, fc: &mut FnComp, segs: &[String]) -> Result<(), String> {
        match segs.len() {
            1 => self.compile_name_value(fc, &segs[0]),
            2 => {
                let (a, b) = (&segs[0], &segs[1]);
                if let Some(vs) = self.enums.get(a) {
                    if vs.iter().any(|(v, n, _)| v == b && *n == 0) {
                        let ea = self.name_idx(a);
                        let vb = self.name_idx(b);
                        fc.emit(Instr::MakeVariant {
                            enum_: ea,
                            variant: vb,
                            argc: 0,
                        });
                        return Ok(());
                    }
                }
                if self.compile_first_seg(fc, a) {
                    let n = self.name_idx(b);
                    fc.emit(Instr::GetField(n));
                    Ok(())
                } else {
                    let m = self.str_idx(&format!("未知名称：{}", segs.join(".")));
                    fc.emit(Instr::Panic(m));
                    Ok(())
                }
            }
            _ => {
                if self.compile_first_seg(fc, &segs[0]) {
                    for s in &segs[1..] {
                        let n = self.name_idx(s);
                        fc.emit(Instr::GetField(n));
                    }
                    Ok(())
                } else {
                    let m = self.str_idx(&format!("未知名称：{}", segs.join(".")));
                    fc.emit(Instr::Panic(m));
                    Ok(())
                }
            }
        }
    }

    /// 前缀首段压栈（局部 → fn → 内建裸变体 → py 模块别名）；返回 false = 不可解析
    fn compile_first_seg(&mut self, fc: &mut FnComp, name: &str) -> bool {
        if let Some(slot) = fc.slots.resolve(name) {
            fc.emit(Instr::PushLocal(slot));
            return true;
        }
        if self.fns.contains_key(name) {
            let n = self.name_idx(name);
            fc.emit(Instr::PushFn(n));
            return true;
        }
        if let Some(k) = bare_kind(name) {
            fc.emit(Instr::PushBare(k));
            return true;
        }
        if self.py_aliases.contains(name) {
            // FFI：use py 导入的模块别名（决策 #16）
            let n = self.name_idx(name);
            fc.emit(Instr::PushPy(n));
            return true;
        }
        false
    }

    fn compile_name_value(&mut self, fc: &mut FnComp, name: &str) -> Result<(), String> {
        if self.compile_first_seg(fc, name) {
            return Ok(());
        }
        let m = self.str_idx(&format!("未知名称：{name}"));
        fc.emit(Instr::Panic(m));
        Ok(())
    }

    // ── 调用 ──

    fn compile_call(&mut self, fc: &mut FnComp, callee: &Expr, args: &[Arg]) -> Result<(), String> {
        match callee {
            Expr::Path { segs, .. } => self.compile_call_path(fc, segs, args),
            _ => {
                // 间接调用：先位置后命名求值（近似 interp 源序）；闭包带命名实参运行时报错
                self.compile_expr(fc, callee)?;
                let mut pos = 0u16;
                for a in args {
                    if a.name.is_none() {
                        self.compile_expr(fc, &a.value)?;
                        pos += 1;
                    }
                }
                let mut names = Vec::new();
                for a in args {
                    if let Some(n) = &a.name {
                        names.push(self.name_idx(n));
                        self.compile_expr(fc, &a.value)?;
                    }
                }
                fc.emit(Instr::CallIndirect { argc: pos, names });
                Ok(())
            }
        }
    }

    fn compile_call_path(
        &mut self,
        fc: &mut FnComp,
        segs: &[String],
        args: &[Arg],
    ) -> Result<(), String> {
        if segs.len() == 1 {
            let name = segs[0].clone();
            if is_builtin_single(&name) {
                // Server(addr:, state:) 命名实参：重排为位置实参（VM/native/wasm 协议只传 argc 个栈值）
                if name == "Server" && args.iter().any(|a| a.name.is_some()) {
                    let mut slots: Vec<u16> = Vec::new();
                    for a in args {
                        self.compile_expr(fc, &a.value)?;
                        let s = fc.slots.alloc_anon();
                        fc.emit(Instr::StoreLocal(s));
                        slots.push(s);
                    }
                    let mut used = vec![false; args.len()];
                    let mut ordered: Vec<Option<u16>> = Vec::new();
                    for key in ["addr", "state"] {
                        if let Some(i) = (0..args.len())
                            .find(|&i| !used[i] && args[i].name.as_deref() == Some(key))
                        {
                            used[i] = true;
                            ordered.push(Some(slots[i]));
                        } else if let Some(i) =
                            (0..args.len()).find(|&i| !used[i] && args[i].name.is_none())
                        {
                            used[i] = true;
                            ordered.push(Some(slots[i]));
                        } else {
                            ordered.push(None);
                        }
                    }
                    for s in ordered {
                        match s {
                            Some(s) => fc.emit(Instr::PushLocal(s)),
                            None => fc.emit(Instr::PushUnit),
                        };
                    }
                    let p = self.name_idx("Server");
                    fc.emit(Instr::CallBuiltin { path: p, argc: 2 });
                    return Ok(());
                }
                // 位置实参按源序；命名实参求值后丢弃（interp 计入 require_args 总数但不进载荷）
                let mut argc = 0u16;
                for a in args {
                    if a.name.is_none() {
                        self.compile_expr(fc, &a.value)?;
                        argc += 1;
                    }
                }
                for a in args {
                    if a.name.is_some() {
                        self.compile_expr(fc, &a.value)?;
                        fc.emit(Instr::Pop);
                    }
                }
                let p = self.name_idx(&name);
                fc.emit(Instr::CallBuiltin { path: p, argc });
                return Ok(());
            }
            if self.structs.contains_key(&name) {
                // struct 字面量：位置实参求值丢弃（has_pos 标记），命名实参值按源序压栈
                let mut has_pos = false;
                for a in args {
                    if a.name.is_none() {
                        self.compile_expr(fc, &a.value)?;
                        fc.emit(Instr::Pop);
                        has_pos = true;
                    }
                }
                let mut fields = Vec::new();
                for a in args {
                    if let Some(n) = &a.name {
                        fields.push(self.name_idx(n));
                        self.compile_expr(fc, &a.value)?;
                    }
                }
                let n = self.name_idx(&name);
                fc.emit(Instr::MakeStruct {
                    name: n,
                    fields,
                    has_pos,
                });
                return Ok(());
            }
            if let Some(slot) = fc.slots.resolve(&name) {
                // 局部函数值/闭包调用
                fc.emit(Instr::PushLocal(slot));
                self.emit_indirect_args(fc, args)?;
                return Ok(());
            }
            if let Some(&code) = self.fns.get(&name) {
                // 直接调用：按形参序静态重排命名实参
                self.compile_direct_args(fc, code, args)?;
                let argc = self.code_objects[code as usize]
                    .as_ref()
                    .map(|c| c.params.len() as u16)
                    .unwrap_or(0);
                fc.emit(Instr::Call { code, argc });
                return Ok(());
            }
            // 未知调用目标（实参先求值，对齐 interp）
            self.eval_drop_args(fc, args)?;
            let m = self.str_idx(&format!("未知调用目标：{name}"));
            fc.emit(Instr::Panic(m));
            return Ok(());
        }
        if segs.len() == 2 {
            let (a, b) = (segs[0].as_str(), segs[1].as_str());
            if is_builtin_two(a, b) {
                let mut argc = 0u16;
                for x in args {
                    if x.name.is_none() {
                        self.compile_expr(fc, &x.value)?;
                        argc += 1;
                    }
                }
                for x in args {
                    if x.name.is_some() {
                        self.compile_expr(fc, &x.value)?;
                        fc.emit(Instr::Pop);
                    }
                }
                let p = self.name_idx(&segs.join("."));
                fc.emit(Instr::CallBuiltin { path: p, argc });
                return Ok(());
            }
            let variant = self
                .enums
                .get(a)
                .and_then(|vs| vs.iter().find(|(v, _, _)| v == b))
                .cloned();
            if let Some((_, _arity, fields)) = variant {
                let mut argc = 0u16;
                if fields.is_empty() {
                    for x in args {
                        if x.name.is_none() {
                            self.compile_expr(fc, &x.value)?;
                            argc += 1;
                        }
                    }
                    for x in args {
                        if x.name.is_some() {
                            self.compile_expr(fc, &x.value)?;
                            fc.emit(Instr::Pop);
                        }
                    }
                } else {
                    // RFC-0007：命名载荷按字段声明序编译（checker 已做完整校验）
                    let mut seen: Vec<String> = Vec::new();
                    for x in args {
                        let Some(n) = &x.name else {
                            return Err(format!(
                                "变体 {} 使用命名字段，构造请写字段名",
                                segs.join(".")
                            ));
                        };
                        if !fields.iter().any(|f| f == n) {
                            return Err(format!("变体 {} 没有字段 {n}", segs.join(".")));
                        }
                        if seen.iter().any(|s| s == n) {
                            return Err(format!("变体 {} 字段 {n} 重复赋值", segs.join(".")));
                        }
                        seen.push(n.clone());
                    }
                    for f in &fields {
                        let x = args
                            .iter()
                            .find(|x| x.name.as_deref() == Some(f.as_str()))
                            .expect("checker 已校验字段齐全");
                        self.compile_expr(fc, &x.value)?;
                        argc += 1;
                    }
                }
                let ea = self.name_idx(a);
                let vb = self.name_idx(b);
                fc.emit(Instr::MakeVariant {
                    enum_: ea,
                    variant: vb,
                    argc,
                });
                return Ok(());
            }
        }
        // FFI：py 模块前缀调用（torch.load / torch.cuda.is_available /
        // transformers.AutoTokenizer.from_pretrained）→ CallPy；
        // 运行时属性链 + call，throws 按 .dyi 声明包装 Ok（决策 #16/#18/#19）
        if self.py_aliases.contains(&segs[0]) && segs.len() >= 2 {
            let mut argc = 0u16;
            let mut names = Vec::new();
            for x in args {
                if x.name.is_none() {
                    self.compile_expr(fc, &x.value)?;
                    argc += 1;
                }
            }
            for x in args {
                if let Some(nm) = &x.name {
                    names.push(self.name_idx(nm));
                    self.compile_expr(fc, &x.value)?;
                }
            }
            let p = self.name_idx(&segs.join("."));
            fc.emit(Instr::CallPy {
                path: p,
                argc,
                names,
            });
            return Ok(());
        }
        // 方法分派兜底：前缀=接收者（字段链）、末段=方法名（xs.len() / b.items.push(v)）
        let (last, prefix) = segs.split_last().unwrap();
        if self.prefix_resolvable(fc, prefix) {
            self.compile_path(fc, prefix)?;
            let mut argc = 0u16;
            let mut names = Vec::new();
            for x in args {
                if x.name.is_none() {
                    self.compile_expr(fc, &x.value)?;
                    argc += 1;
                }
            }
            for x in args {
                if let Some(nm) = &x.name {
                    names.push(self.name_idx(nm));
                    self.compile_expr(fc, &x.value)?;
                }
            }
            let n = self.name_idx(last);
            fc.emit(Instr::CallMethod {
                name: n,
                argc,
                names,
            });
            return Ok(());
        }
        self.eval_drop_args(fc, args)?;
        let m = self.str_idx(&format!("未知调用目标：{}", segs.join(".")));
        fc.emit(Instr::Panic(m));
        Ok(())
    }

    /// 前缀路径是否可静态解析（对齐 compile_path 的可达性）：
    /// 首段为局部/fn/裸变体，或两段命中 enum 空载荷变体
    fn prefix_resolvable(&self, fc: &FnComp, prefix: &[String]) -> bool {
        match prefix.len() {
            1 => self.seg_resolvable(fc, &prefix[0]),
            2 => {
                if let Some(vs) = self.enums.get(&prefix[0]) {
                    if vs.iter().any(|(v, n, _)| v == &prefix[1] && *n == 0) {
                        return true;
                    }
                }
                self.seg_resolvable(fc, &prefix[0])
            }
            _ => self.seg_resolvable(fc, &prefix[0]),
        }
    }

    fn seg_resolvable(&self, fc: &FnComp, name: &str) -> bool {
        fc.slots.resolve(name).is_some()
            || self.fns.contains_key(name)
            || BARE_VARIANTS.contains(&name)
            || self.py_aliases.contains(name)
    }

    fn emit_indirect_args(&mut self, fc: &mut FnComp, args: &[Arg]) -> Result<(), String> {
        let mut pos = 0u16;
        for a in args {
            if a.name.is_none() {
                self.compile_expr(fc, &a.value)?;
                pos += 1;
            }
        }
        let mut names = Vec::new();
        for a in args {
            if let Some(n) = &a.name {
                names.push(self.name_idx(n));
                self.compile_expr(fc, &a.value)?;
            }
        }
        fc.emit(Instr::CallIndirect { argc: pos, names });
        Ok(())
    }

    /// 直接调用已知函数：按形参序排列实参（缺失 → Panic 常量作实参，运行时触发）
    fn compile_direct_args(
        &mut self,
        fc: &mut FnComp,
        code: u32,
        args: &[Arg],
    ) -> Result<(), String> {
        let param_names: Vec<String> = self.code_objects[code as usize]
            .as_ref()
            .map(|c| c.params.iter().map(|p| p.name.clone()).collect())
            .unwrap_or_default();
        // 未知名实参：求值丢弃（interp bind_params 静默忽略）
        for a in args {
            if let Some(n) = &a.name {
                if !param_names.contains(n) {
                    self.compile_expr(fc, &a.value)?;
                    fc.emit(Instr::Pop);
                }
            }
        }
        let mut pos_iter = args.iter().filter(|a| a.name.is_none());
        for p in &param_names {
            if let Some(a) = args.iter().find(|a| a.name.as_deref() == Some(p)) {
                self.compile_expr(fc, &a.value)?;
            } else if let Some(a) = pos_iter.next() {
                self.compile_expr(fc, &a.value)?;
            } else {
                let m = self.str_idx(&format!("参数 {p} 缺少实参"));
                fc.emit(Instr::PushConst(m));
                fc.emit(Instr::Panic(m));
                return Ok(());
            }
        }
        let leftover: Vec<&Arg> = pos_iter.collect();
        for a in leftover.clone() {
            self.compile_expr(fc, &a.value)?;
            fc.emit(Instr::Pop);
        }
        if !leftover.is_empty() {
            let m = self.str_idx("实参个数超出参数表");
            fc.emit(Instr::Panic(m));
        }
        Ok(())
    }

    fn eval_drop_args(&mut self, fc: &mut FnComp, args: &[Arg]) -> Result<(), String> {
        for a in args {
            self.compile_expr(fc, &a.value)?;
            fc.emit(Instr::Pop);
        }
        Ok(())
    }

    // ── 模式 ──

    /// 编译模式判定；可能失败的指令下标收集进 fails（由调用方 patch 到失败落点）
    fn compile_pattern(
        &mut self,
        fc: &mut FnComp,
        p: &Pattern,
        src: u16,
        fails: &mut Vec<usize>,
    ) -> Result<(), String> {
        match p {
            Pattern::Wildcard => {}
            Pattern::Binding(name) => {
                let dst = fc.slots.alloc(name);
                let n = self.name_idx(name);
                fc.emit(Instr::MatchBare {
                    slot: src,
                    name: n,
                    dst,
                });
            }
            Pattern::Literal(l) => {
                let c = match l {
                    Lit::Int(s) => Const::Int(s.parse().unwrap_or(0)),
                    Lit::Float(s) => Const::Float(s.parse().unwrap_or(0.0)),
                    Lit::Str(s) => Const::Str(s.clone()),
                    Lit::Bool(b) => Const::Bool(*b),
                };
                let idx = self.const_idx(c);
                fails.push(fc.emit(Instr::MatchLiteral {
                    slot: src,
                    lit: idx,
                    fail: 0,
                }));
            }
            Pattern::Tuple(ps) => {
                fails.push(fc.emit(Instr::MatchTuple {
                    slot: src,
                    arity: ps.len() as u16,
                    fail: 0,
                }));
                let hs: Vec<u16> = (0..ps.len()).map(|_| fc.slots.alloc_anon()).collect();
                // 元素压栈序 e0..en-1（栈顶 = en-1）：逆序存入隐藏槽
                for h in hs.iter().rev() {
                    fc.emit(Instr::StoreLocal(*h));
                }
                for (pp, h) in ps.iter().zip(&hs) {
                    self.compile_pattern(fc, pp, *h, fails)?;
                }
            }
            Pattern::Variant {
                path,
                payloads,
                named,
            } => {
                let name = path.last().unwrap();
                let n = self.name_idx(name);
                let count = match (payloads, named) {
                    (_, Some(ns)) => ns.len(),
                    (Some(ps), None) => ps.len(),
                    (None, None) => 0,
                };
                if let Some(ns) = named {
                    // RFC-0007：按字段声明序存放载荷局部量，再按字段名取槽位
                    let field_names: Vec<String> = if path.len() >= 2 {
                        self.enums
                            .get(&path[path.len() - 2])
                            .and_then(|vs| vs.iter().find(|(v, _, _)| v == name))
                            .map(|(_, _, f)| f.clone())
                            .unwrap_or_default()
                    } else {
                        self.enums
                            .values()
                            .find_map(|vs| {
                                vs.iter()
                                    .find(|(v, _, f)| v == name && !f.is_empty())
                                    .map(|(_, _, f)| f.clone())
                            })
                            .unwrap_or_default()
                    };
                    fails.push(fc.emit(Instr::MatchVariant {
                        slot: src,
                        name: n,
                        n: count as u16,
                        fail: 0,
                    }));
                    let hs: Vec<u16> = (0..count).map(|_| fc.slots.alloc_anon()).collect();
                    for h in hs.iter().rev() {
                        fc.emit(Instr::StoreLocal(*h));
                    }
                    for (fname, pp) in ns {
                        let idx = field_names.iter().position(|f| f == fname).unwrap_or(0);
                        if let Some(h) = hs.get(idx) {
                            self.compile_pattern(fc, pp, *h, fails)?;
                        }
                    }
                } else {
                    match payloads {
                        None => {
                            fails.push(fc.emit(Instr::MatchVariant {
                                slot: src,
                                name: n,
                                n: 0,
                                fail: 0,
                            }));
                        }
                        Some(ps) => {
                            fails.push(fc.emit(Instr::MatchVariant {
                                slot: src,
                                name: n,
                                n: ps.len() as u16,
                                fail: 0,
                            }));
                            let hs: Vec<u16> =
                                (0..ps.len()).map(|_| fc.slots.alloc_anon()).collect();
                            for h in hs.iter().rev() {
                                fc.emit(Instr::StoreLocal(*h));
                            }
                            for (pp, h) in ps.iter().zip(&hs) {
                                self.compile_pattern(fc, pp, *h, fails)?;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

// ── 槽位分配器（方案 C：编译期作用域栈，块退出回收复用）──

struct Slots {
    scopes: Vec<HashMap<String, u16>>,
    next: u16,
    free: Vec<u16>,
    /// 函数含 defer 时关闭复用（defer 引用的槽位不参与回收）
    reuse: bool,
    names: HashMap<String, u16>,
}

impl Slots {
    fn new(reuse: bool) -> Self {
        Slots {
            scopes: vec![HashMap::new()],
            next: 0,
            free: Vec::new(),
            reuse,
            names: HashMap::new(),
        }
    }

    /// 以外层活绑定初始化（defer 块：共享函数槽位布局）
    fn from_live(live: HashMap<String, u16>, next: u16, reuse: bool) -> Self {
        let mut s = Slots::new(reuse);
        s.scopes = vec![live];
        s.next = next;
        s
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        let scope = self.scopes.pop().expect("编译器内部错误：作用域栈为空");
        if self.reuse {
            self.free.extend(scope.into_values());
        }
    }

    fn alloc(&mut self, name: &str) -> u16 {
        let slot = self.alloc_anon();
        self.scopes
            .last_mut()
            .expect("编译器内部错误：作用域栈为空")
            .insert(name.to_string(), slot);
        self.names.insert(name.to_string(), slot);
        slot
    }

    fn alloc_anon(&mut self) -> u16 {
        if self.reuse {
            if let Some(s) = self.free.pop() {
                return s;
            }
        }
        let s = self.next;
        self.next += 1;
        s
    }

    fn resolve(&self, name: &str) -> Option<u16> {
        for scope in self.scopes.iter().rev() {
            if let Some(s) = scope.get(name) {
                return Some(*s);
            }
        }
        None
    }

    /// 活绑定（内层覆盖外层；闭包捕获与 defer 初始化用）
    fn live_map(&self) -> HashMap<String, u16> {
        let mut m = HashMap::new();
        for scope in &self.scopes {
            for (k, v) in scope {
                m.insert(k.clone(), *v);
            }
        }
        m
    }

    /// 活绑定的确定性序列（外→内，内层覆盖同名；闭包捕获表）
    fn live_captures(&self) -> Vec<(String, u16)> {
        let mut out: Vec<(String, u16)> = Vec::new();
        for scope in &self.scopes {
            for (n, s) in scope {
                if let Some(e) = out.iter_mut().find(|(m, _)| m == n) {
                    e.1 = *s;
                } else {
                    out.push((n.clone(), *s));
                }
            }
        }
        out
    }
}

/// 单函数编译上下文
struct FnComp {
    code: Vec<Instr>,
    slots: Slots,
    defers: Vec<u32>,
    err_slot: Option<u16>,
    /// Question 指令下标（epilogue 落点统一 patch）
    question_fix: Vec<usize>,
}

impl FnComp {
    fn new(reuse: bool) -> Self {
        FnComp {
            code: Vec::new(),
            slots: Slots::new(reuse),
            defers: Vec::new(),
            err_slot: None,
            question_fix: Vec::new(),
        }
    }

    fn from_live(parent: &FnComp, reuse: bool) -> Self {
        let mut s = FnComp::new(reuse);
        s.slots = Slots::from_live(parent.slots.live_map(), parent.slots.next, reuse);
        s
    }

    fn emit(&mut self, i: Instr) -> usize {
        self.code.push(i);
        self.code.len() - 1
    }

    fn here(&self) -> u32 {
        self.code.len() as u32
    }

    fn patch(&mut self, at: usize, target: u32) {
        match &mut self.code[at] {
            Instr::Jump(t) => *t = target,
            Instr::JumpIfFalse { target: t, .. } => *t = target,
            Instr::OrJump(t) | Instr::OrElseJump(t) | Instr::AndJump(t) => *t = target,
            Instr::Question { epilogue: t, .. } => *t = target,
            Instr::GuardPayload { fail: t, .. } => *t = target,
            Instr::MatchVariant { fail: t, .. } => *t = target,
            Instr::MatchLiteral { fail: t, .. } => *t = target,
            Instr::MatchTuple { fail: t, .. } => *t = target,
            Instr::IterNext { done: t, .. } => *t = target,
            _ => unreachable!("patch 目标不是跳转指令"),
        }
    }
}

fn bare_kind(name: &str) -> Option<u8> {
    match name {
        "None" => Some(0),
        "Elapsed" => Some(1),
        "Cancelled" => Some(2),
        _ => None,
    }
}

/// 时长字面量 → 微秒（对齐 interp）
fn duration_us(text: &str) -> i64 {
    let (n, unit): (i64, i64) = if let Some(x) = text.strip_suffix("ms") {
        (x.parse().unwrap_or(0), 1_000)
    } else if let Some(x) = text.strip_suffix("us") {
        (x.parse().unwrap_or(0), 1)
    } else if let Some(x) = text.strip_suffix('s') {
        (x.parse().unwrap_or(0), 1_000_000)
    } else if let Some(x) = text.strip_suffix('m') {
        (x.parse().unwrap_or(0), 60_000_000)
    } else if let Some(x) = text.strip_suffix('h') {
        (x.parse().unwrap_or(0), 3_600_000_000)
    } else {
        (0, 1)
    };
    n * unit
}

/// 函数体是否含 defer 语句（含嵌套块；闭包体独立编译不计入）
fn block_has_defer(b: &Block) -> bool {
    b.stmts.iter().any(stmt_has_defer)
        || b.tail.as_ref().map(|t| expr_has_defer(t)).unwrap_or(false)
}

fn stmt_has_defer(s: &Stmt) -> bool {
    match s {
        Stmt::Defer(..) => true,
        Stmt::Select { arms, .. } => arms.iter().any(|a| {
            a.op.as_ref().map(expr_has_defer).unwrap_or(false)
                || match &a.body {
                    MatchBody::Expr(e) => expr_has_defer(e),
                    MatchBody::Block(b) => block_has_defer(b),
                }
        }),
        Stmt::Let { value, .. } => expr_has_defer(value),
        Stmt::Guard {
            expr, else_body, ..
        } => expr_has_defer(expr) || block_has_defer(else_body),
        Stmt::If {
            cond, then, else_, ..
        } => {
            expr_has_defer(cond)
                || block_has_defer(then)
                || else_.as_ref().map(else_has_defer).unwrap_or(false)
        }
        Stmt::For { iter, body, .. } => expr_has_defer(iter) || block_has_defer(body),
        Stmt::While { cond, body, .. } => expr_has_defer(cond) || block_has_defer(body),
        Stmt::Break(_) => false,
        Stmt::Assign { target, value, .. } => expr_has_defer(target) || expr_has_defer(value),
        Stmt::Expr(e, _) => expr_has_defer(e),
        Stmt::Return(Some(e), _) => expr_has_defer(e),
        Stmt::Return(None, _) => false,
    }
}

fn else_has_defer(e: &ElseBranch) -> bool {
    match e {
        ElseBranch::If(s) => stmt_has_defer(s),
        ElseBranch::Block(b) => block_has_defer(b),
    }
}

fn expr_has_defer(e: &Expr) -> bool {
    match e {
        // 闭包体独立编译为 code object，其 defer 不属于本函数
        Expr::Closure { .. } => false,
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::Duration { .. }
        | Expr::Bool { .. }
        | Expr::NoneLit { .. }
        | Expr::Path { .. } => false,
        Expr::Str { parts, .. } => parts
            .iter()
            .any(|p| matches!(p, StrPart::Interp(x) if expr_has_defer(x))),
        Expr::List { items, .. } | Expr::Tuple { items, .. } => items.iter().any(expr_has_defer),
        Expr::Map { entries, .. } => entries
            .iter()
            .any(|(k, v)| expr_has_defer(k) || expr_has_defer(v)),
        Expr::Field { recv, .. }
        | Expr::Question { inner: recv, .. }
        | Expr::UnaryNeg { inner: recv, .. }
        | Expr::UnaryNot { inner: recv, .. }
        | Expr::Spawn { inner: recv, .. } => expr_has_defer(recv),
        Expr::Method { recv, args, .. } => {
            expr_has_defer(recv) || args.iter().any(|a| expr_has_defer(&a.value))
        }
        Expr::Call { callee, args, .. } => {
            expr_has_defer(callee) || args.iter().any(|a| expr_has_defer(&a.value))
        }
        Expr::Index { recv, idx, .. } => expr_has_defer(recv) || expr_has_defer(idx),
        Expr::Binary { lhs, rhs, .. } => expr_has_defer(lhs) || expr_has_defer(rhs),
        Expr::Range { from, to, .. } => {
            expr_has_defer(from) || to.as_ref().map(|t| expr_has_defer(t)).unwrap_or(false)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_has_defer(scrutinee)
                || arms.iter().any(|a| match &a.body {
                    MatchBody::Expr(x) => expr_has_defer(x),
                    MatchBody::Block(b) => block_has_defer(b),
                })
        }
        Expr::Return { value, .. } => value.as_ref().map(|v| expr_has_defer(v)).unwrap_or(false),
    }
}
