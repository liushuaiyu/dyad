//! 字节码 → Cranelift IR 直线 lowering（RFC-0004 第 3 步：全指令覆盖）。
//!
//! 每个 code object 一个 native 函数 `fn(rt: *mut Rt, fb: *mut Value) -> i32`
//! （fb = 局部槽 + 操作数栈连续缓冲；sp = 下一空闲槽字节偏移，IR 内为 SSA 变量，
//! 栈槽地址 = fb + sp + delta 动态计算；局部槽偏移为静态常量）。
//!
//! 全量指令 lowering（参数级 must 编译期拦截除外，见 check_supported）：
//! Int 算术/比较内联快路径 + 堆常量 PushConst 分路径（Str/Name 走 h_push_const
//! clone），其余统一经 helper 复用 VM 运行时服务（语义与文案单一来源）。
//!
//! 已知限制（MVP，记录在案）：
//! - Int 算术按 wrap 生成（对齐 interp release 语义；debug 下 interp 溢出 panic
//!   与 native wrap 的差异 v0.x 无真实语料，不构成 parity 风险）
//! - Int 除零在 interp/VM 是 Rust panic，native 内联 sdiv 为硬件 SIGFPE——均为
//!   进程级灾难，parity 测试不覆盖
//! - 槽位间值搬运为按位拷贝，槽位永不 drop（见 helpers.rs 头注释）——堆值泄漏
//!   一次，语义不可观察

use std::rc::Rc;

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, AbiParam, Block, InstBuilder, MemFlags, UserFuncName, Value as ClValue,
};
use cranelift_codegen::Context;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, FuncId, Linkage, Module};

use dyad_compiler::{CodeObj, CompiledProgram, Const, Instr};
use dyad_interp::{tags, Value};

use crate::helpers::{h, helper_addrs, pack32, CHUNKS, VSZ};

/// Rt 前三个指针字段的 repr(C) 布局契约（IR 按偏移直接访问）
const RT_RET_OFF: i32 = 0;
const RT_CONSTS_PTR_OFF: i32 = 8;

/// 全量编译产物：函数指针表 + 常量池 Value 表 + JIT 内存宿主
pub struct Compiled {
    pub fptrs: Vec<usize>,
    pub consts: Vec<Value>,
    /// 共享池：CallIndirect names / CallMethod [name, names…] / MakeClosure 捕获槽
    /// （helper 经 tid 下标访问，避免变长参数穿透 ABI）
    pub tables: Vec<Vec<u32>>,
    /// JIT 代码内存宿主：drop 即 fptrs 失效，必须与 fptrs 同生命周期
    pub jit: JITModule,
}

/// 编译期帧缓冲尺寸：nlocals + 操作数栈峰值（Value 个数）
pub fn buf_sizes(prog: &CompiledProgram) -> Vec<usize> {
    prog.code_objects
        .iter()
        .map(|code| {
            let base = code.n_locals as usize;
            let mut max = base;
            let mut d = base;
            for instr in &code.code {
                let delta: i64 = match instr {
                    Instr::PushConst(_)
                    | Instr::PushLocal(_)
                    | Instr::PushFn(_)
                    | Instr::PushBare(_)
                    | Instr::PushPy(_)
                    | Instr::PushUnit
                    | Instr::Dup
                    | Instr::MakeClosure { .. } => 1,
                    Instr::StoreLocal(_)
                    | Instr::Pop
                    | Instr::Add
                    | Instr::Sub
                    | Instr::Mul
                    | Instr::Div
                    | Instr::Rem
                    | Instr::Cmp(_)
                    | Instr::SetField(_)
                    | Instr::IndexGet
                    | Instr::JumpIfFalse { .. }
                    | Instr::Ret
                    | Instr::RetErr => -1,
                    Instr::IndexSet => -3,
                    Instr::Call { argc, .. } => 1 - *argc as i64,
                    Instr::MakeList(argc) | Instr::MakeTuple(argc) => 1 - *argc as i64,
                    Instr::MakeMap { keys } => 1 - keys.len() as i64,
                    // 栈序 [f|recv, pos…, named…] → 结果
                    Instr::CallIndirect { argc, names } | Instr::CallMethod { argc, names, .. } => {
                        1 - (1 + *argc as i64 + names.len() as i64)
                    }
                    Instr::CallPy { argc, names, .. } => 1 - (*argc as i64 + names.len() as i64),
                    Instr::CallBuiltin { argc, .. } | Instr::SpawnCall { argc } => 1 - *argc as i64,
                    // spawn 任务命名：弹 String 入命名槽位（净弹 1）
                    Instr::SpawnName => -1,
                    // select 轮询：不消费栈，压就绪臂序 Int
                    Instr::SelectPoll { .. } => 1,
                    Instr::MakeStruct { fields, .. } => 1 - fields.len() as i64,
                    Instr::MakeVariant { argc, .. } => 1 - *argc as i64,
                    Instr::StrBuild { n_interp, .. } => 1 - *n_interp as i64,
                    // 分支型：命中压载荷（峰值已由前序 push 覆盖），fail/继续只弹不压
                    Instr::OrJump(_)
                    | Instr::AndJump(_)
                    | Instr::Question { .. }
                    | Instr::GuardPayload { .. }
                    | Instr::Panic(_)
                    | Instr::CheckInt(_)
                    | Instr::SpawnSeq
                    | Instr::MatchLiteral { .. }
                    | Instr::MatchBare { .. } => 0,
                    Instr::MatchVariant { n, .. } => *n as i64,
                    Instr::MatchTuple { arity, .. } => *arity as i64,
                    _ => 0,
                };
                // d 以 i64 累加并钳到 ≥0：Panic 之后的不可达代码 delta 不平衡
                // （如 [.., Panic, Pop, PushUnit, Ret] 末尾多弹一格），历史实现
                // `as usize` 会把负数回绕成巨大值污染 max（首个触发例：
                // fn main(): panic("boom") → sizes=[usize::MAX]）；可达代码
                // 字节码平衡、d 恒 ≥0，钳位对既有程序零影响
                d = ((d as i64 + delta).max(0)) as usize;
                if d > max {
                    max = d;
                }
            }
            max
        })
        .collect()
}

#[inline]
fn memf() -> MemFlags {
    MemFlags::new()
}

/// 全量编译：所有 code object → native 函数
pub fn compile_all(prog: &Rc<CompiledProgram>) -> Result<Compiled, String> {
    // 常量池 Value 表（映射对齐 vm const_value：Name → Str）
    let consts: Vec<Value> = prog
        .consts
        .iter()
        .map(|c| match c {
            Const::Int(n) => Value::Int(*n),
            Const::Float(f) => Value::Float(*f),
            Const::Str(s) => Value::Str(s.clone()),
            Const::Duration(us) => Value::Duration(*us),
            Const::Bool(b) => Value::Bool(*b),
            Const::Name(s) => Value::Str(s.clone()),
        })
        .collect();

    // 中端优化：默认 None 无 GVN/LICM，循环每次迭代重载局部槽——热循环差距明显
    let mut jb =
        JITBuilder::with_flags(&[("opt_level", "speed")], Box::new(default_libcall_names()))
            .map_err(|e| e.to_string())?;
    let addrs = helper_addrs();
    for (i, name) in h::NAMES.iter().enumerate() {
        jb.symbol(*name, addrs[i] as *const u8);
    }
    let mut module = JITModule::new(jb);

    // helper 签名：统一 i64 参数（指针按位宽传递；3/4/5 参按 helpers::h::SIG3/SIG5 分派）
    let mut sig3 = module.make_signature();
    sig3.params = vec![AbiParam::new(types::I64); 3];
    sig3.returns = vec![AbiParam::new(types::I64)];
    let mut sig4 = module.make_signature();
    sig4.params = vec![AbiParam::new(types::I64); 4];
    sig4.returns = vec![AbiParam::new(types::I64)];
    let mut sig5 = module.make_signature();
    sig5.params = vec![AbiParam::new(types::I64); 5];
    sig5.returns = vec![AbiParam::new(types::I64)];

    let mut hids = Vec::with_capacity(h::NAMES.len());
    for (i, name) in h::NAMES.iter().enumerate() {
        let sig = if h::SIG5.contains(&i) {
            &sig5
        } else if h::SIG3.contains(&i) {
            &sig3
        } else {
            &sig4
        };
        let id = module
            .declare_function(name, Linkage::Import, sig)
            .map_err(|e| e.to_string())?;
        hids.push(id);
    }

    // 目标函数签名：fn(rt, fb) -> i32
    let mut fn_sig = module.make_signature();
    fn_sig.params = vec![AbiParam::new(types::I64), AbiParam::new(types::I64)];
    fn_sig.returns = vec![AbiParam::new(types::I32)];

    // 先声明全部函数（允许后续互相引用），再逐个编译定义
    let mut fids = Vec::with_capacity(prog.code_objects.len());
    for (idx, code) in prog.code_objects.iter().enumerate() {
        check_supported(idx, code)?;
        let id = module
            .declare_function(&format!("dyad_fn_{idx}"), Linkage::Export, &fn_sig)
            .map_err(|e| e.to_string())?;
        fids.push(id);
    }

    // 共享池构建：CallIndirect names / CallMethod [name, names…] /
    // MakeClosure 捕获槽；tids[fn][ip] = 池下标（去重复用相同表）
    let mut tables: Vec<Vec<u32>> = Vec::new();
    let mut tids: Vec<Vec<Option<u32>>> = prog
        .code_objects
        .iter()
        .map(|c| vec![None; c.code.len()])
        .collect();
    for (ci, code) in prog.code_objects.iter().enumerate() {
        for (ip, instr) in code.code.iter().enumerate() {
            let t: Vec<u32> = match instr {
                Instr::CallIndirect { names, .. } => names.clone(),
                Instr::CallMethod { name, names, .. } => std::iter::once(*name)
                    .chain(names.iter().copied())
                    .collect(),
                Instr::CallPy { names, .. } => names.clone(),
                Instr::MakeStruct { fields, .. } => fields.clone(),
                Instr::MakeMap { keys } => keys.clone(),
                Instr::StrBuild { lits, .. } => lits.clone(),
                Instr::MakeClosure { captures, .. } => captures.iter().map(|&s| s as u32).collect(),
                // select 轮询（示例 4 / 决策 #12）：行 = [各臂接收者槽位…, has_default 标记]
                Instr::SelectPoll { slots, has_default } => slots
                    .iter()
                    .map(|&s| s as u32)
                    .chain(std::iter::once(u32::from(*has_default)))
                    .collect(),
                _ => continue,
            };
            let tid = match tables.iter().position(|x| *x == t) {
                Some(tid) => tid,
                None => {
                    tables.push(t);
                    tables.len() - 1
                }
            };
            tids[ci][ip] = Some(tid as u32);
        }
    }

    for (idx, code) in prog.code_objects.iter().enumerate() {
        let mut ctx = Context::new();
        ctx.func.name = UserFuncName::user(0, idx as u32);
        ctx.func.signature = fn_sig.clone();
        let mut fbc = FunctionBuilderContext::new();
        lower_fn(
            &mut module,
            &mut ctx,
            &mut fbc,
            code,
            &prog.consts,
            &hids,
            &tids[idx],
        )?;
        module
            .define_function(fids[idx], &mut ctx)
            .map_err(|e| e.to_string())?;
    }

    module.finalize_definitions().map_err(|e| e.to_string())?;
    let fptrs = fids
        .iter()
        .map(|&fid| module.get_finalized_function(fid) as usize)
        .collect();

    Ok(Compiled {
        fptrs,
        consts,
        tables,
        jit: module,
    })
}

/// MVP 限制校验（第 3 步已全量放开指令）：仅参数级 must 仍在编译期拦截
/// （参数级 musts 在 VM push_fn_frame 内 apply，call_buf 未桥接）。defer /
/// ret musts / 堆常量 PushConst 等已全部桥接。
fn check_supported(idx: usize, code: &CodeObj) -> Result<(), String> {
    if let Some(p) = code.params.iter().find(|p| !p.musts.is_empty()) {
        return Err(format!(
            "native MVP 暂不支持参数级 must（code {} {} 参数 {}）",
            idx, code.name, p.name
        ));
    }
    Ok(())
}

// ── IR 生成工具 ──

/// 动态栈槽地址：fb + sp + delta（delta 为字节偏移，可为负）
fn slot_addr(b: &mut FunctionBuilder, fbp: ClValue, spv: ClValue, delta: i64) -> ClValue {
    let off = b.ins().iadd_imm(spv, delta);
    b.ins().iadd(fbp, off)
}

/// 静态局部槽地址：fb + 偏移
fn local_addr(b: &mut FunctionBuilder, fbp: ClValue, off: i64) -> ClValue {
    b.ins().iadd_imm(fbp, off)
}

/// 整值搬运：按 CHUNKS 分块 u64 load/store（repr(u64) 契约；按位拷贝）
fn copy_val(b: &mut FunctionBuilder, src: ClValue, dst: ClValue) {
    for i in 0..CHUNKS {
        let v = b.ins().load(types::I64, memf(), src, (i * 8) as i32);
        b.ins().store(memf(), v, dst, (i * 8) as i32);
    }
}

/// tag 校验：两栈槽 tag 均 INT
fn both_int(b: &mut FunctionBuilder, a: ClValue, bb: ClValue) -> ClValue {
    let ta = b.ins().load(types::I64, memf(), a, 0);
    let tb = b.ins().load(types::I64, memf(), bb, 0);
    let ca = b.ins().icmp_imm(IntCC::Equal, ta, tags::INT as i64);
    let cb = b.ins().icmp_imm(IntCC::Equal, tb, tags::INT as i64);
    b.ins().band(ca, cb)
}

/// helper 协议分支：>=0 → 新 sp 继续；-1 → err / -2 → exit / -3 → panic
fn protocol(
    b: &mut FunctionBuilder,
    sp: Variable,
    res: ClValue,
    next: Block,
    blk_err: Block,
    blk_exit: Block,
    blk_panic: Block,
) {
    let b1 = b.create_block();
    let b2 = b.create_block();
    let b3 = b.create_block();
    let e1 = b.ins().icmp_imm(IntCC::Equal, res, -1);
    b.ins().brif(e1, blk_err, &[], b1, &[]);
    b.switch_to_block(b1);
    let e2 = b.ins().icmp_imm(IntCC::Equal, res, -2);
    b.ins().brif(e2, blk_exit, &[], b2, &[]);
    b.switch_to_block(b2);
    let e3 = b.ins().icmp_imm(IntCC::Equal, res, -3);
    b.ins().brif(e3, blk_panic, &[], b3, &[]);
    b.switch_to_block(b3);
    b.def_var(sp, res);
    b.ins().jump(next, &[]);
}

/// 分支型 helper 协议：res = (码 << 48) | 新 sp。
/// 0=继续（新 sp）/ 1=跳 fail / 2=跳 epilogue / 3=Panic / 4=Exit
fn gen_branch(
    b: &mut FunctionBuilder,
    sp: Variable,
    res: ClValue,
    next: Block,
    fail_blk: Block,
    epi_blk: Block,
    blk_exit: Block,
    blk_panic: Block,
) {
    let mask = b.ins().iconst(types::I64, 0x0000_FFFF_FFFF_FFFF);
    let spn = b.ins().band(res, mask);
    let code = b.ins().sshr_imm(res, 48);
    let c0 = b.create_block();
    let c1 = b.create_block();
    let c2 = b.create_block();
    let c3 = b.create_block();
    let e0 = b.ins().icmp_imm(IntCC::Equal, code, 0);
    b.ins().brif(e0, c0, &[], c1, &[]);
    b.switch_to_block(c0);
    b.def_var(sp, spn);
    b.ins().jump(next, &[]);
    b.switch_to_block(c1);
    b.def_var(sp, spn);
    let e1 = b.ins().icmp_imm(IntCC::Equal, code, 1);
    b.ins().brif(e1, fail_blk, &[], c2, &[]);
    b.switch_to_block(c2);
    let e2 = b.ins().icmp_imm(IntCC::Equal, code, 2);
    b.ins().brif(e2, epi_blk, &[], c3, &[]);
    b.switch_to_block(c3);
    let e3 = b.ins().icmp_imm(IntCC::Equal, code, 3);
    b.ins().brif(e3, blk_panic, &[], blk_exit, &[]);
}

/// 单个 code object 的 lowering（consts：程序常量池，PushConst 堆/非堆分路径用）
fn lower_fn(
    module: &mut JITModule,
    ctx: &mut Context,
    fbc: &mut FunctionBuilderContext,
    code: &CodeObj,
    consts: &[Const],
    hids: &[FuncId],
    tids: &[Option<u32>],
) -> Result<(), String> {
    let mut b = FunctionBuilder::new(&mut ctx.func, fbc);
    let entry = b.create_block();
    b.append_block_param(entry, types::I64); // rt
    b.append_block_param(entry, types::I64); // fb
    b.switch_to_block(entry);
    let rt_v = b.block_params(entry)[0];
    let fbp = b.block_params(entry)[1];
    let sp = b.declare_var(types::I64);
    let sp0 = b.ins().iconst(types::I64, code.n_locals as i64 * VSZ);
    b.def_var(sp, sp0);

    // 每条指令一个块 + 协议专用块
    let n = code.code.len();
    let blocks: Vec<Block> = (0..n).map(|_| b.create_block()).collect();
    let blk_err = b.create_block(); // return 1（helper 已写 *rt.ret）
    let blk_exit = b.create_block(); // return 2
    let blk_panic = b.create_block(); // return 3

    let helpers: Vec<cranelift_codegen::ir::FuncRef> = hids
        .iter()
        .map(|&hid| module.declare_func_in_func(hid, &mut *b.func))
        .collect();

    if blocks.is_empty() {
        let v = b.ins().iconst(types::I32, 0);
        b.ins().return_(&[v]);
    } else {
        b.ins().jump(blocks[0], &[]);
    }
    // 三个收尾块：err 侧先跑 defers/join/ret-musts（h_ret_err），exit/panic 帧
    // 展开 defers/join（h_abort_frame，对齐 VM unwind_to）
    b.switch_to_block(blk_err);
    let call = b.ins().call(helpers[h::RET_ERR_FN], &[rt_v, fbp, sp0, sp0]);
    let res = b.inst_results(call)[0];
    let ok = b.ins().icmp_imm(IntCC::Equal, res, 0);
    let err_fail = b.create_block();
    b.ins().brif(ok, err_fail, &[], blk_panic, &[]);
    b.switch_to_block(err_fail);
    let v = b.ins().iconst(types::I32, 1);
    b.ins().return_(&[v]);
    b.switch_to_block(blk_exit);
    b.ins()
        .call(helpers[h::ABORT_FRAME], &[rt_v, fbp, sp0, sp0]);
    let v = b.ins().iconst(types::I32, 2);
    b.ins().return_(&[v]);
    b.switch_to_block(blk_panic);
    b.ins()
        .call(helpers[h::ABORT_FRAME], &[rt_v, fbp, sp0, sp0]);
    let v = b.ins().iconst(types::I32, 3);
    b.ins().return_(&[v]);

    // 直线 fall-through 目标；末尾无 Ret → 报错
    macro_rules! next {
        ($i:expr) => {
            if $i + 1 < blocks.len() {
                blocks[$i + 1]
            } else {
                return Err("native：code object 末尾缺少 Ret".into());
            }
        };
    }

    for (i, instr) in code.code.iter().enumerate() {
        b.switch_to_block(blocks[i]);
        let spv = b.use_var(sp);
        match instr {
            Instr::PushConst(c) => {
                // 堆常量（Str/Name）走 helper clone（String 非 Rc，位拷贝会双 free）；
                // 非堆（Int/Float/Bool/Duration）内联位拷贝快路径
                if matches!(consts[*c as usize], Const::Str(_) | Const::Name(_)) {
                    let cv = b.ins().iconst(types::I64, *c as i64);
                    let call = b.ins().call(helpers[h::PUSH_CONST], &[rt_v, fbp, spv, cv]);
                    let res = b.inst_results(call)[0];
                    protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
                } else {
                    let cp = b.ins().load(types::I64, memf(), rt_v, RT_CONSTS_PTR_OFF);
                    let src = b.ins().iadd_imm(cp, *c as i64 * VSZ);
                    let dst = slot_addr(&mut b, fbp, spv, 0);
                    copy_val(&mut b, src, dst);
                    let nsp = b.ins().iadd_imm(spv, VSZ);
                    b.def_var(sp, nsp);
                    b.ins().jump(next!(i), &[]);
                }
            }
            Instr::PushUnit => {
                let a = slot_addr(&mut b, fbp, spv, 0);
                let tag = b.ins().iconst(types::I64, tags::UNIT as i64);
                let zero = b.ins().iconst(types::I64, 0);
                b.ins().store(memf(), tag, a, 0);
                b.ins().store(memf(), zero, a, 8);
                let nsp = b.ins().iadd_imm(spv, VSZ);
                b.def_var(sp, nsp);
                b.ins().jump(next!(i), &[]);
            }
            Instr::PushLocal(s) => {
                let src = local_addr(&mut b, fbp, *s as i64 * VSZ);
                let dst = slot_addr(&mut b, fbp, spv, 0);
                copy_val(&mut b, src, dst);
                let nsp = b.ins().iadd_imm(spv, VSZ);
                b.def_var(sp, nsp);
                b.ins().jump(next!(i), &[]);
            }
            Instr::StoreLocal(s) => {
                let src = slot_addr(&mut b, fbp, spv, -VSZ);
                let dst = local_addr(&mut b, fbp, *s as i64 * VSZ);
                copy_val(&mut b, src, dst);
                let nsp = b.ins().iadd_imm(spv, -VSZ);
                b.def_var(sp, nsp);
                b.ins().jump(next!(i), &[]);
            }
            Instr::Pop => {
                let nsp = b.ins().iadd_imm(spv, -VSZ);
                b.def_var(sp, nsp);
                b.ins().jump(next!(i), &[]);
            }
            Instr::Dup => {
                let src = slot_addr(&mut b, fbp, spv, -VSZ);
                let dst = slot_addr(&mut b, fbp, spv, 0);
                copy_val(&mut b, src, dst);
                let nsp = b.ins().iadd_imm(spv, VSZ);
                b.def_var(sp, nsp);
                b.ins().jump(next!(i), &[]);
            }
            Instr::Add | Instr::Sub | Instr::Mul | Instr::Div | Instr::Rem => {
                let op: i64 = match instr {
                    Instr::Add => 0,
                    Instr::Sub => 1,
                    Instr::Mul => 2,
                    Instr::Div => 3,
                    // C5 批：% 慢路径编码 10（binop_from 同表）
                    _ => 10,
                };
                let a = slot_addr(&mut b, fbp, spv, -2 * VSZ);
                let bb = slot_addr(&mut b, fbp, spv, -VSZ);
                let ok = both_int(&mut b, a, bb);
                let fast = b.create_block();
                let slow = b.create_block();
                b.ins().brif(ok, fast, &[], slow, &[]);
                b.switch_to_block(fast);
                let pa = b.ins().load(types::I64, memf(), a, 8);
                let pb = b.ins().load(types::I64, memf(), bb, 8);
                // wrap 语义对齐 interp release（见模块头注释）；
                // 除零/溢出为进程级灾难（interp 侧同为 Rust panic），不设护栏；
                // Rem：srem 即 Rust 截断取余，语义一致
                let res = match instr {
                    Instr::Add => b.ins().iadd(pa, pb),
                    Instr::Sub => b.ins().isub(pa, pb),
                    Instr::Mul => b.ins().imul(pa, pb),
                    Instr::Div => b.ins().sdiv(pa, pb),
                    _ => b.ins().srem(pa, pb),
                };
                let tag = b.ins().iconst(types::I64, tags::INT as i64);
                b.ins().store(memf(), tag, a, 0);
                b.ins().store(memf(), res, a, 8);
                let nsp = b.ins().iadd_imm(spv, -VSZ);
                b.def_var(sp, nsp);
                b.ins().jump(next!(i), &[]);
                b.switch_to_block(slow);
                let opv = b.ins().iconst(types::I64, op);
                let call = b.ins().call(helpers[h::BINOP], &[rt_v, fbp, spv, opv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::Neg => {
                let a = slot_addr(&mut b, fbp, spv, -VSZ);
                let ta = b.ins().load(types::I64, memf(), a, 0);
                let ok = b.ins().icmp_imm(IntCC::Equal, ta, tags::INT as i64);
                let fast = b.create_block();
                let slow = b.create_block();
                b.ins().brif(ok, fast, &[], slow, &[]);
                b.switch_to_block(fast);
                let pa = b.ins().load(types::I64, memf(), a, 8);
                let res = b.ins().ineg(pa);
                let tag = b.ins().iconst(types::I64, tags::INT as i64);
                b.ins().store(memf(), tag, a, 0);
                b.ins().store(memf(), res, a, 8);
                b.ins().jump(next!(i), &[]);
                b.switch_to_block(slow);
                let call = b.ins().call(helpers[h::NEG], &[rt_v, fbp, spv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::Not => {
                // C5 批：逻辑非。Bool 快路径 payload xor 1 取反；非 Bool → h_not
                let a = slot_addr(&mut b, fbp, spv, -VSZ);
                let ta = b.ins().load(types::I64, memf(), a, 0);
                let ok = b.ins().icmp_imm(IntCC::Equal, ta, tags::BOOL as i64);
                let fast = b.create_block();
                let slow = b.create_block();
                b.ins().brif(ok, fast, &[], slow, &[]);
                b.switch_to_block(fast);
                let pa = b.ins().load(types::I64, memf(), a, 8);
                let one = b.ins().iconst(types::I64, 1);
                let res = b.ins().bxor(pa, one);
                let tag = b.ins().iconst(types::I64, tags::BOOL as i64);
                b.ins().store(memf(), tag, a, 0);
                b.ins().store(memf(), res, a, 8);
                b.ins().jump(next!(i), &[]);
                b.switch_to_block(slow);
                let call = b.ins().call(helpers[h::NOT], &[rt_v, fbp, spv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::Cmp(k) => {
                let a = slot_addr(&mut b, fbp, spv, -2 * VSZ);
                let bb = slot_addr(&mut b, fbp, spv, -VSZ);
                let ok = both_int(&mut b, a, bb);
                let fast = b.create_block();
                let slow = b.create_block();
                b.ins().brif(ok, fast, &[], slow, &[]);
                b.switch_to_block(fast);
                let pa = b.ins().load(types::I64, memf(), a, 8);
                let pb = b.ins().load(types::I64, memf(), bb, 8);
                // Eq/Ne：载荷直接比较（value_eq Int-Int 语义）；
                // Lt..Ge：对齐 interp 的 f64 数值比较（numeric 转换）
                let cond = if *k <= 1 {
                    b.ins().icmp(
                        if *k == 0 {
                            IntCC::Equal
                        } else {
                            IntCC::NotEqual
                        },
                        pa,
                        pb,
                    )
                } else {
                    let fa = b.ins().fcvt_from_sint(types::F64, pa);
                    let fbb = b.ins().fcvt_from_sint(types::F64, pb);
                    let cc = match *k {
                        2 => FloatCC::LessThan,
                        3 => FloatCC::LessThanOrEqual,
                        4 => FloatCC::GreaterThan,
                        _ => FloatCC::GreaterThanOrEqual,
                    };
                    b.ins().fcmp(cc, fa, fbb)
                };
                let one = b.ins().iconst(types::I64, 1);
                let zero = b.ins().iconst(types::I64, 0);
                let pv = b.ins().select(cond, one, zero);
                let tag = b.ins().iconst(types::I64, tags::BOOL as i64);
                b.ins().store(memf(), tag, a, 0);
                b.ins().store(memf(), pv, a, 8);
                let nsp = b.ins().iadd_imm(spv, -VSZ);
                b.def_var(sp, nsp);
                b.ins().jump(next!(i), &[]);
                b.switch_to_block(slow);
                let opv = b.ins().iconst(types::I64, 4 + *k as i64);
                let call = b.ins().call(helpers[h::BINOP], &[rt_v, fbp, spv, opv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::Jump(t) => {
                b.ins().jump(blocks[*t as usize], &[]);
            }
            Instr::JumpIfFalse { target, kind } => {
                let a = slot_addr(&mut b, fbp, spv, -VSZ);
                let ta = b.ins().load(types::I64, memf(), a, 0);
                let isb = b.ins().icmp_imm(IntCC::Equal, ta, tags::BOOL as i64);
                let blk_bool = b.create_block();
                let blk_slow = b.create_block();
                b.ins().brif(isb, blk_bool, &[], blk_slow, &[]);
                // Bool 路径：false → 跳 target；true → 继续（双路径均弹出条件）
                b.switch_to_block(blk_bool);
                let pay = b.ins().load(types::I64, memf(), a, 8);
                let zero = b.ins().icmp_imm(IntCC::Equal, pay, 0);
                let nsp = b.ins().iadd_imm(spv, -VSZ);
                b.def_var(sp, nsp);
                b.ins()
                    .brif(zero, blocks[*target as usize], &[], next!(i), &[]);
                // 非 Bool → helper panic（VM 同文案）；按统一协议生成
                b.switch_to_block(blk_slow);
                let g = b.ins().iconst(types::I64, *kind as i64);
                let call = b.ins().call(helpers[h::JIF], &[rt_v, fbp, spv, g]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::MakeRange { inclusive } => {
                let inc = b.ins().iconst(types::I64, *inclusive as i64);
                let call = b.ins().call(helpers[h::MAKE_RANGE], &[rt_v, fbp, spv, inc]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::IterMake => {
                let call = b.ins().call(helpers[h::ITER_MAKE], &[rt_v, fbp, spv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::IterNext {
                iter_slot,
                idx_slot,
                item_slot,
                done,
            } => {
                let is = b.ins().iconst(types::I64, *iter_slot as i64);
                let xs = b.ins().iconst(types::I64, *idx_slot as i64);
                let ms = b.ins().iconst(types::I64, *item_slot as i64);
                let call = b
                    .ins()
                    .call(helpers[h::ITER_NEXT], &[rt_v, fbp, is, xs, ms]);
                let res = b.inst_results(call)[0];
                let nx = next!(i);
                // 协议：-3 → panic；0 → 耗尽跳 done；1 → 继续（sp 不变）
                let b1 = b.create_block();
                let e3 = b.ins().icmp_imm(IntCC::Equal, res, -3);
                b.ins().brif(e3, blk_panic, &[], b1, &[]);
                b.switch_to_block(b1);
                let exhausted = b.ins().icmp_imm(IntCC::Equal, res, 0);
                b.ins()
                    .brif(exhausted, blocks[*done as usize], &[], nx, &[]);
            }
            Instr::MatchBare { slot, name, dst } => {
                // let 绑定：读 src 局部槽 → 绑定 dst（无栈效应）
                // Int 快路径内联（第 4 步：for 循环变量每轮一次 helper 调用 +
                // helper 内 String clone 堆分配，循环热路径纯开销）：tag==INT →
                // 16B 直拷 dst（对齐 write_slot 不 drop 语义），否则回退 helper
                let src = local_addr(&mut b, fbp, *slot as i64 * VSZ);
                let ta = b.ins().load(types::I64, memf(), src, 0);
                let is_int = b.ins().icmp_imm(IntCC::Equal, ta, tags::INT as i64);
                let fast = b.create_block();
                let slow = b.create_block();
                b.ins().brif(is_int, fast, &[], slow, &[]);
                b.switch_to_block(fast);
                let dst_addr = local_addr(&mut b, fbp, *dst as i64 * VSZ);
                let pay = b.ins().load(types::I64, memf(), src, 8);
                b.ins().store(memf(), ta, dst_addr, 0);
                b.ins().store(memf(), pay, dst_addr, 8);
                b.ins().jump(next!(i), &[]);
                b.switch_to_block(slow);
                let s = b.ins().iconst(types::I64, *slot as i64);
                let nc = b.ins().iconst(types::I64, *name as i64);
                let d = b.ins().iconst(types::I64, *dst as i64);
                let call = b.ins().call(helpers[h::MATCH_BARE], &[rt_v, fbp, s, nc, d]);
                let _ = b.inst_results(call);
                b.ins().jump(next!(i), &[]);
            }
            Instr::PanicShow { slot, prefix } => {
                // 模式失败落点（let/for 绑定对裸 Ident 不可达，仍按语义生成）
                let s = b.ins().iconst(types::I64, *slot as i64);
                let pc = b.ins().iconst(types::I64, *prefix as i64);
                let call = b.ins().call(helpers[h::PANIC_SHOW], &[rt_v, fbp, s, pc]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::Call { code, argc } => {
                // 直接调用：实参在栈顶，h_call 做 arity 校验 + call_buf + 结果回填
                let cc = b.ins().iconst(types::I64, *code as i64);
                let ac = b.ins().iconst(types::I64, *argc as i64);
                let call = b.ins().call(helpers[h::CALL], &[rt_v, fbp, spv, cc, ac]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::CallIndirect { argc, names: _ } => {
                // 间接调用：栈序 [f, pos…, named…]；names 常量经共享池传递
                let ac = b.ins().iconst(types::I64, *argc as i64);
                let tid = tids[i].expect("tables 构建遗漏 CallIndirect");
                let tv = b.ins().iconst(types::I64, tid as i64);
                let call = b
                    .ins()
                    .call(helpers[h::CALL_VALUE], &[rt_v, fbp, spv, ac, tv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::CallMethod {
                name,
                argc,
                names: _,
            } => {
                // 方法调用：栈序 [recv, pos…, named…]；表 = [name, names…]
                let ac = b.ins().iconst(types::I64, *argc as i64);
                let tid = tids[i].expect("tables 构建遗漏 CallMethod");
                let tv = b.ins().iconst(types::I64, tid as i64);
                let call = b
                    .ins()
                    .call(helpers[h::CALL_METHOD], &[rt_v, fbp, spv, ac, tv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::MakeList(argc) => {
                let ac = b.ins().iconst(types::I64, *argc as i64);
                let call = b.ins().call(helpers[h::MAKE_LIST], &[rt_v, fbp, spv, ac]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::MakeMap { .. } => {
                let tid = tids[i].expect("tables 构建遗漏 MakeMap");
                let tv = b.ins().iconst(types::I64, tid as i64);
                let call = b.ins().call(helpers[h::MAKE_MAP], &[rt_v, fbp, spv, tv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::MakeClosure { code, captures: _ } => {
                // 捕获槽位读当前帧局部 → VmClosure；code_idx 经池表外的独立操作数传递
                let cc = b.ins().iconst(types::I64, *code as i64);
                let tid = tids[i].expect("tables 构建遗漏 MakeClosure");
                let tv = b.ins().iconst(types::I64, tid as i64);
                let call = b
                    .ins()
                    .call(helpers[h::MAKE_CLOSURE], &[rt_v, fbp, spv, cc, tv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::PushFn(c) => {
                let cv = b.ins().iconst(types::I64, *c as i64);
                let call = b.ins().call(helpers[h::PUSH_FN], &[rt_v, fbp, spv, cv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::PushBare(k) => {
                let kv = b.ins().iconst(types::I64, *k as i64);
                let call = b.ins().call(helpers[h::PUSH_BARE], &[rt_v, fbp, spv, kv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::PushPy(c) => {
                let cv = b.ins().iconst(types::I64, *c as i64);
                let call = b.ins().call(helpers[h::PUSH_PY], &[rt_v, fbp, spv, cv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::OrJump(target) => {
                // 分支协议：0=弹出继续 / 1=跳 target（不弹）/ 3=Panic
                let call = b.ins().call(helpers[h::OR_JUMP], &[rt_v, fbp, spv]);
                let res = b.inst_results(call)[0];
                gen_branch(
                    &mut b,
                    sp,
                    res,
                    next!(i),
                    blocks[*target as usize],
                    blocks[*target as usize],
                    blk_exit,
                    blk_panic,
                );
            }
            Instr::OrElseJump(target) => {
                // 分支协议：Some→载荷替换→1 跳 / None=弹出继续→0 / 3=Panic（决策 #4）
                let call = b.ins().call(helpers[h::ORELSE_JUMP], &[rt_v, fbp, spv]);
                let res = b.inst_results(call)[0];
                gen_branch(
                    &mut b,
                    sp,
                    res,
                    next!(i),
                    blocks[*target as usize],
                    blocks[*target as usize],
                    blk_exit,
                    blk_panic,
                );
            }
            Instr::AndJump(target) => {
                let call = b.ins().call(helpers[h::AND_JUMP], &[rt_v, fbp, spv]);
                let res = b.inst_results(call)[0];
                gen_branch(
                    &mut b,
                    sp,
                    res,
                    next!(i),
                    blocks[*target as usize],
                    blocks[*target as usize],
                    blk_exit,
                    blk_panic,
                );
            }
            Instr::Question { err_slot, epilogue } => {
                // 0=弹壳压载荷继续 / 2=err 已写槽跳 epilogue / 3=Panic
                let es = b.ins().iconst(types::I64, *err_slot as i64);
                let call = b.ins().call(helpers[h::QUESTION], &[rt_v, fbp, spv, es]);
                let res = b.inst_results(call)[0];
                gen_branch(
                    &mut b,
                    sp,
                    res,
                    next!(i),
                    blocks[*epilogue as usize],
                    blocks[*epilogue as usize],
                    blk_exit,
                    blk_panic,
                );
            }
            Instr::GuardPayload { slot, fail } => {
                let sv = b.ins().iconst(types::I64, *slot as i64);
                let call = b.ins().call(helpers[h::GUARD], &[rt_v, fbp, spv, sv]);
                let res = b.inst_results(call)[0];
                gen_branch(
                    &mut b,
                    sp,
                    res,
                    next!(i),
                    blocks[*fail as usize],
                    blocks[*fail as usize],
                    blk_exit,
                    blk_panic,
                );
            }
            Instr::Panic(c) => {
                let cv = b.ins().iconst(types::I64, *c as i64);
                let call = b.ins().call(helpers[h::PANIC_C], &[rt_v, fbp, spv, cv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::CheckInt(c) => {
                let cv = b.ins().iconst(types::I64, *c as i64);
                let call = b.ins().call(helpers[h::CHECK_INT], &[rt_v, fbp, spv, cv]);
                let res = b.inst_results(call)[0];
                // 仅码 0（继续，sp 不变）与 3（Panic）可达
                gen_branch(
                    &mut b,
                    sp,
                    res,
                    next!(i),
                    next!(i),
                    next!(i),
                    blk_exit,
                    blk_panic,
                );
            }
            Instr::MakeTuple(argc) => {
                let ac = b.ins().iconst(types::I64, *argc as i64);
                let call = b.ins().call(helpers[h::MAKE_TUPLE], &[rt_v, fbp, spv, ac]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::MakeStruct { name, has_pos, .. } => {
                let nv = b.ins().iconst(types::I64, *name as i64);
                let tid = tids[i].expect("tables 构建遗漏 MakeStruct");
                let packed = b.ins().iconst(types::I64, pack32(tid, (*has_pos as u32)));
                let call = b
                    .ins()
                    .call(helpers[h::MAKE_STRUCT], &[rt_v, fbp, spv, nv, packed]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::MakeVariant {
                enum_,
                variant,
                argc,
            } => {
                let packed = b.ins().iconst(types::I64, pack32(*enum_, *variant));
                let ac = b.ins().iconst(types::I64, *argc as i64);
                let call = b
                    .ins()
                    .call(helpers[h::MAKE_VARIANT], &[rt_v, fbp, spv, packed, ac]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::StrBuild { n_interp, .. } => {
                let tid = tids[i].expect("tables 构建遗漏 StrBuild");
                let tv = b.ins().iconst(types::I64, tid as i64);
                let ni = b.ins().iconst(types::I64, *n_interp as i64);
                let call = b
                    .ins()
                    .call(helpers[h::STR_BUILD], &[rt_v, fbp, spv, tv, ni]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::GetField(n) => {
                let nv = b.ins().iconst(types::I64, *n as i64);
                let call = b.ins().call(helpers[h::GET_FIELD], &[rt_v, fbp, spv, nv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::SetField(n) => {
                let nv = b.ins().iconst(types::I64, *n as i64);
                let call = b.ins().call(helpers[h::SET_FIELD], &[rt_v, fbp, spv, nv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::IndexGet => {
                let call = b.ins().call(helpers[h::INDEX_GET], &[rt_v, fbp, spv, spv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::IndexSet => {
                let call = b.ins().call(helpers[h::INDEX_SET], &[rt_v, fbp, spv, spv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::CallPy { path, argc, .. } => {
                let tid = tids[i].expect("tables 构建遗漏 CallPy");
                let packed = b.ins().iconst(types::I64, pack32(*argc as u32, *path));
                let tv = b.ins().iconst(types::I64, tid as i64);
                let call = b
                    .ins()
                    .call(helpers[h::CALL_PY], &[rt_v, fbp, spv, packed, tv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::CallBuiltin { path, argc } => {
                let pv = b.ins().iconst(types::I64, *path as i64);
                let ac = b.ins().iconst(types::I64, *argc as i64);
                let call = b
                    .ins()
                    .call(helpers[h::CALL_BUILTIN], &[rt_v, fbp, spv, pv, ac]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::SpawnSeq => {
                let call = b.ins().call(helpers[h::SPAWN_SEQ], &[rt_v, fbp, spv, spv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::SpawnName => {
                // 决策 #15：栈顶 String → VM 命名槽位（sp 不变，槽位弃置）
                let call = b.ins().call(helpers[h::SPAWN_NAME], &[rt_v, fbp, spv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::SpawnCall { argc } => {
                let ac = b.ins().iconst(types::I64, *argc as i64);
                let call = b.ins().call(helpers[h::SPAWN_CALL], &[rt_v, fbp, spv, ac]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::SelectPoll { .. } => {
                // 示例 4 / 决策 #12：tid = tables 共享池下标（行见 tables 构建）
                let tid = tids[i].expect("tables 构建遗漏 SelectPoll");
                let tv = b.ins().iconst(types::I64, tid as i64);
                let call = b.ins().call(helpers[h::SELECT_POLL], &[rt_v, fbp, spv, tv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::MatchVariant {
                slot,
                name,
                n,
                fail,
            } => {
                let sv = b.ins().iconst(types::I64, *slot as i64);
                let packed = b.ins().iconst(types::I64, pack32(*n as u32, *name));
                let call = b
                    .ins()
                    .call(helpers[h::MATCH_VARIANT], &[rt_v, fbp, spv, sv, packed]);
                let res = b.inst_results(call)[0];
                gen_branch(
                    &mut b,
                    sp,
                    res,
                    next!(i),
                    blocks[*fail as usize],
                    blocks[*fail as usize],
                    blk_exit,
                    blk_panic,
                );
            }
            Instr::MatchLiteral { slot, lit, fail } => {
                let sv = b.ins().iconst(types::I64, *slot as i64);
                let lv = b.ins().iconst(types::I64, *lit as i64);
                let call = b
                    .ins()
                    .call(helpers[h::MATCH_LITERAL], &[rt_v, fbp, spv, sv, lv]);
                let res = b.inst_results(call)[0];
                gen_branch(
                    &mut b,
                    sp,
                    res,
                    next!(i),
                    blocks[*fail as usize],
                    blocks[*fail as usize],
                    blk_exit,
                    blk_panic,
                );
            }
            Instr::MatchTuple { slot, arity, fail } => {
                let sv = b.ins().iconst(types::I64, *slot as i64);
                let av = b.ins().iconst(types::I64, *arity as i64);
                let call = b
                    .ins()
                    .call(helpers[h::MATCH_TUPLE], &[rt_v, fbp, spv, sv, av]);
                let res = b.inst_results(call)[0];
                gen_branch(
                    &mut b,
                    sp,
                    res,
                    next!(i),
                    blocks[*fail as usize],
                    blocks[*fail as usize],
                    blk_exit,
                    blk_panic,
                );
            }
            Instr::AsPy { class } => {
                let cv = b.ins().iconst(types::I64, *class as i64);
                let call = b.ins().call(helpers[h::AS_PY], &[rt_v, fbp, spv, cv]);
                let res = b.inst_results(call)[0];
                protocol(&mut b, sp, res, next!(i), blk_err, blk_exit, blk_panic);
            }
            Instr::RegisterDefer(d) => {
                // 无栈效应；defer 归属本帧（fb 地址）
                let dv = b.ins().iconst(types::I64, *d as i64);
                b.ins()
                    .call(helpers[h::REGISTER_DEFER], &[rt_v, fbp, spv, dv]);
                b.ins().jump(next!(i), &[]);
            }
            Instr::Ret | Instr::RetErr => {
                // 函数边界：defers → join → ret musts → 写返回值（h_ret 统一收尾）
                let call = b.ins().call(helpers[h::RET_FN], &[rt_v, fbp, spv, spv]);
                let res = b.inst_results(call)[0];
                let ok = b.ins().icmp_imm(IntCC::Equal, res, 0);
                let ok_blk = b.create_block();
                b.ins().brif(ok, ok_blk, &[], blk_panic, &[]);
                b.switch_to_block(ok_blk);
                let status = b
                    .ins()
                    .iconst(types::I32, if matches!(instr, Instr::Ret) { 0 } else { 1 });
                b.ins().return_(&[status]);
            }
            other => {
                unreachable!("check_supported 已拦截不支持指令：{other:?}");
            }
        }
    }

    b.seal_all_blocks();
    b.finalize();
    Ok(())
}
