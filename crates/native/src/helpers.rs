//! native 生成代码的运行时服务层：`extern "C"` helper 集合 + Rt 上下文。
//!
//! 语义单一来源：凡 vm/interp 已有的运行时服务（apply_binop/display 等）一律
//! 复用，错误文案零重复；本文件仅做「字节码操作数栈 ↔ Rust Value」的搬运。
//!
//! helper 返回协议（定稿，RFC-0004）：
//! - `>= 0` = 新 sp，生成代码继续
//! - `-1` = err 侧（helper 内已写 `*rt.ret`，生成代码跳 status=1 块）
//! - `-2` = Exit（码在 `rt.aux`，生成代码 return 2）
//! - `-3` = Panic（文案在 `*rt.msg_ptr`，生成代码 return 3）
//!
//! 引用计数安全方案（MVP）：生成代码按 `size_of::<Value>()` 分块做 u64 位拷贝，
//! 槽位是名义所有者、永不 drop（主帧缓冲 mem::forget，见 lib.rs）——堆值在槽位
//! 覆写/遗弃时泄漏一次，但绝不 UAF；helper 读槽位一律 `(*slot).clone()`
//! （计数配对），写槽位用 move 赋值。语义上泄漏不可观察（进程级一次性）。

use std::cell::RefCell;
use std::rc::Rc;

use dyad_compiler::CompiledProgram;
use dyad_interp::{apply_binop, display, tags, Flow, MapKey, Value, VmClosureVal};
use dyad_syntax::ast::BinOp;
use dyad_vm::{BoundCall, MethodOut, Vm};

use crate::NativeFn;

/// Value 字节数（`#[repr(u64)]` 契约：tag@0（u64）+ 载荷@8；Str/EnumVariant
/// 等变体载荷大于 8 字节，实际尺寸以 size_of 为准——生成代码按 CHUNKS 分块拷贝）
pub const VSZ: i64 = std::mem::size_of::<Value>() as i64;

/// Value 按字节拷贝所需的 u64 块数（lower.rs 生成分块 load/store 用）
pub const CHUNKS: usize = VSZ as usize / 8 + (VSZ as usize % 8 != 0) as usize;

/// helper 表：lower.rs 按此声明符号名并注册地址
pub mod h {
    pub const BINOP: usize = 0;
    pub const NEG: usize = 1;
    pub const JIF: usize = 2;
    pub const MAKE_RANGE: usize = 3;
    pub const ITER_MAKE: usize = 4;
    pub const ITER_NEXT: usize = 5;
    pub const MATCH_BARE: usize = 6;
    pub const PANIC_SHOW: usize = 7;
    pub const CALL: usize = 8;
    pub const CALL_VALUE: usize = 9;
    pub const CALL_METHOD: usize = 10;
    pub const MAKE_LIST: usize = 11;
    pub const MAKE_CLOSURE: usize = 12;
    pub const PUSH_CONST: usize = 13;
    pub const PUSH_FN: usize = 14;
    pub const PUSH_BARE: usize = 15;
    pub const PUSH_PY: usize = 16;
    pub const OR_JUMP: usize = 17;
    pub const AND_JUMP: usize = 18;
    pub const QUESTION: usize = 19;
    pub const GUARD: usize = 20;
    pub const PANIC_C: usize = 21;
    pub const CHECK_INT: usize = 22;
    pub const MAKE_TUPLE: usize = 23;
    pub const MAKE_STRUCT: usize = 24;
    pub const MAKE_VARIANT: usize = 25;
    pub const STR_BUILD: usize = 26;
    pub const GET_FIELD: usize = 27;
    pub const SET_FIELD: usize = 28;
    pub const INDEX_GET: usize = 29;
    pub const INDEX_SET: usize = 30;
    pub const CALL_PY: usize = 31;
    pub const CALL_BUILTIN: usize = 32;
    pub const SPAWN_SEQ: usize = 33;
    pub const SPAWN_CALL: usize = 34;
    pub const MATCH_VARIANT: usize = 35;
    pub const MATCH_LITERAL: usize = 36;
    pub const MATCH_TUPLE: usize = 37;
    pub const AS_PY: usize = 38;
    pub const RUN_DEFERS: usize = 39;
    pub const RET_FN: usize = 40;
    pub const RET_ERR_FN: usize = 41;
    pub const ABORT_FRAME: usize = 42;
    pub const REGISTER_DEFER: usize = 43;
    pub const SELECT_POLL: usize = 44;
    pub const SPAWN_NAME: usize = 45;
    /// wasm 直调前置（仅 wasm emitter 使用；native 生成码不调用）：
    /// 保存 (rt.ret, rt.cur_idx) 入 ret_stack → rt.ret 指向调用方栈上返回值落点
    pub const DIRECT_PRE: usize = 46;
    /// wasm 直调后置：从 ret_stack 恢复 (rt.ret, rt.cur_idx)
    pub const DIRECT_POST: usize = 47;
    /// orelse 短路回退（决策 #4；追加表尾避免重编号）
    pub const ORELSE_JUMP: usize = 48;
    /// 逻辑非慢路径（C5 批；追加表尾避免重编号）
    pub const NOT: usize = 49;
    /// Map 字面量（RFC-0009）：弹 keys.len() 个值按源序配对 → Map
    /// （键来自共享池 Str 表；重复键后写覆盖）
    pub const MAKE_MAP: usize = 50;

    pub const NAMES: [&str; 51] = [
        "h_binop",
        "h_neg",
        "h_jif",
        "h_make_range",
        "h_iter_make",
        "h_iter_next",
        "h_match_bare",
        "h_panic_show",
        "h_call",
        "h_call_value",
        "h_call_method",
        "h_make_list",
        "h_make_closure",
        "h_push_const",
        "h_push_fn",
        "h_push_bare",
        "h_push_py",
        "h_or_jump",
        "h_and_jump",
        "h_question",
        "h_guard",
        "h_panic_c",
        "h_check_int",
        "h_make_tuple",
        "h_make_struct",
        "h_make_variant",
        "h_str_build",
        "h_get_field",
        "h_set_field",
        "h_index_get",
        "h_index_set",
        "h_call_py",
        "h_call_builtin",
        "h_spawn_seq",
        "h_spawn_call",
        "h_match_variant",
        "h_match_literal",
        "h_match_tuple",
        "h_as_py",
        "h_run_defers",
        "h_ret",
        "h_ret_err",
        "h_abort_frame",
        "h_register_defer",
        "h_select_poll",
        "h_spawn_name",
        "h_direct_pre",
        "h_direct_post",
        "h_orelse_jump",
        "h_not",
        "h_make_map",
    ];

    /// 5 参 helper（与实际签名逐一核对；其余 4 参或 3 参）
    pub const SIG5: [usize; 14] = [
        CALL,
        CALL_VALUE,
        CALL_METHOD,
        MAKE_CLOSURE,
        ITER_NEXT,
        MATCH_BARE,
        MAKE_STRUCT,
        MAKE_VARIANT,
        STR_BUILD,
        CALL_PY,
        CALL_BUILTIN,
        MATCH_VARIANT,
        MATCH_LITERAL,
        MATCH_TUPLE,
    ];

    /// 3 参 helper（无额外操作数：rt, fb, sp）
    pub const SIG3: [usize; 6] = [NEG, ITER_MAKE, OR_JUMP, AND_JUMP, ORELSE_JUMP, NOT];
}

/// 两个 u32 打包进单个 i64（helper ABI 统一 i64，避免 6+ 参数签名扩散）
#[inline]
pub fn pack32(a: u32, b: u32) -> i64 {
    ((a as i64) << 32) | (b as i64 & 0xFFFF_FFFF)
}

/// 分支型 helper 返回打包：高 16 位 = 分支码，低 48 位 = 新 sp。
/// 0 = 继续（sp 已调整）；1 = 跳 fail/target（sp 见低 48 位）；2 = 跳 epilogue；
/// 3 = Panic（msg 已写）；4 = Exit（aux 已写）
#[inline]
fn br_pack(code: i64, sp: i64) -> i64 {
    (code << 48) | (sp & 0x0000_FFFF_FFFF_FFFF)
}

/// helper 地址表（下标即 h::* 常量）
pub fn helper_addrs() -> Vec<usize> {
    vec![
        h_binop as *const () as usize,
        h_neg as *const () as usize,
        h_jif as *const () as usize,
        h_make_range as *const () as usize,
        h_iter_make as *const () as usize,
        h_iter_next as *const () as usize,
        h_match_bare as *const () as usize,
        h_panic_show as *const () as usize,
        h_call as *const () as usize,
        h_call_value as *const () as usize,
        h_call_method as *const () as usize,
        h_make_list as *const () as usize,
        h_make_closure as *const () as usize,
        h_push_const as *const () as usize,
        h_push_fn as *const () as usize,
        h_push_bare as *const () as usize,
        h_push_py as *const () as usize,
        h_or_jump as *const () as usize,
        h_and_jump as *const () as usize,
        h_question as *const () as usize,
        h_guard as *const () as usize,
        h_panic_c as *const () as usize,
        h_check_int as *const () as usize,
        h_make_tuple as *const () as usize,
        h_make_struct as *const () as usize,
        h_make_variant as *const () as usize,
        h_str_build as *const () as usize,
        h_get_field as *const () as usize,
        h_set_field as *const () as usize,
        h_index_get as *const () as usize,
        h_index_set as *const () as usize,
        h_call_py as *const () as usize,
        h_call_builtin as *const () as usize,
        h_spawn_seq as *const () as usize,
        h_spawn_call as *const () as usize,
        h_match_variant as *const () as usize,
        h_match_literal as *const () as usize,
        h_match_tuple as *const () as usize,
        h_as_py as *const () as usize,
        h_run_defers as *const () as usize,
        h_ret as *const () as usize,
        h_ret_err as *const () as usize,
        h_abort_frame as *const () as usize,
        h_register_defer as *const () as usize,
        h_select_poll as *const () as usize,
        h_spawn_name as *const () as usize,
        h_direct_pre as *const () as usize,
        h_direct_post as *const () as usize,
        h_orelse_jump as *const () as usize,
        h_not as *const () as usize,
        h_make_map as *const () as usize,
    ]
}

/// 运行时上下文：生成代码经 `*mut Rt` 访问
///
/// `#[repr(C)]` 布局契约（IR 直接按偏移访问前三个指针字段，lower.rs 常量断言）：
/// ret@0 / consts_ptr@8 / msg_ptr@16。改动前三个字段顺序前必须同步 lower.rs。
#[repr(C)]
pub struct Rt {
    /// 本函数返回值槽（调用者设置；写入即返回值）——IR 偏移 0
    pub ret: *mut Value,
    /// 常量池 Value 表数据指针（Const→Value，vm const_value 同映射）——IR 偏移 8
    pub consts_ptr: *const Value,
    /// panic 文案落点（driver 拥有 String）——IR 偏移 16
    pub msg_ptr: *mut String,
    /// Exit 码（status=2 时 driver 读取）
    pub aux: i32,
    pub vm: *mut Vm,
    /// 常量池（拥有方；consts_ptr 指向其数据）
    pub consts: Vec<Value>,
    /// code_idx → native 函数地址（第 2 步调用指令用）
    pub fptrs: Vec<usize>,
    /// code_idx → 帧缓冲 Value 数（nlocals + 操作数栈峰值）
    pub buf_sizes: Vec<usize>,
    /// 共享池：CallIndirect names / CallMethod [name, names…] / MakeClosure 捕获槽
    /// （lower.rs 编译期构建；helper 经下标访问，避免变长参数穿透 ABI）
    pub tables: Vec<Vec<u32>>,
    pub prog: Rc<CompiledProgram>,
    /// .dyi 接口池（AsPy isinstance 判定用）
    pub dyi: Rc<dyad_syntax::dyi::DyiRegistry>,
    /// 当前执行的 code object 下标（Question From 收敛 / Ret musts 查表用；
    /// call_buf 进入时设置、返回时恢复，主帧由 driver 设置）
    pub cur_idx: u32,
    /// defer 注册栈：(defer code 下标, 宿主帧 fb 地址)。同一 fb 的条目 LIFO
    /// 归属同帧；Ret/RetErr/err/exit/panic 展开时弹出执行（defer 与宿主共享槽位）
    pub defer_stack: Vec<(u32, usize)>,
    /// 被调帧缓冲分段 bump 分配区（调用嵌套天然 LIFO；槽位永不 drop，Drop 整体遗忘）。
    /// 块创建后永不扩容——内层调用开新块，外层帧已持有的 fb 指针绝不失效
    /// （单块 Vec resize 会在递归时重分配 → 外层 fb 悬空，fib 基准暴露的设计点）
    pub arena_blocks: Vec<Vec<Value>>,
    /// 当前分配块下标 + 块内偏移（Value 个数）；call 返回时恢复实现复用
    pub arena_blk: usize,
    pub arena_off: usize,
    /// 返回值暂存（call_buf 复用；调用 LIFO 保证不被内层覆写后误读）
    pub ret_val: Box<Value>,
    /// wasm 直调状态栈（(rt.ret, rt.cur_idx)；h_direct_pre 压入、h_direct_post
    /// 恢复——与 call_buf 的 Rust 栈保存/恢复同一 LIFO 纪律，递归安全）
    pub ret_stack: Vec<(*mut Value, u32)>,
}

/// Rt 前三个指针字段的 repr(C) 布局契约（lower.rs IR 按偏移直接访问），
/// 编译期断言守住——改动字段顺序会在此报错
const _: () = {
    assert!(std::mem::offset_of!(Rt, ret) == 0);
    assert!(std::mem::offset_of!(Rt, consts_ptr) == 8);
    assert!(std::mem::offset_of!(Rt, msg_ptr) == 16);
};

impl Rt {
    pub fn new(
        vm: *mut Vm,
        consts: Vec<Value>,
        fptrs: Vec<usize>,
        buf_sizes: Vec<usize>,
        tables: Vec<Vec<u32>>,
        dyi: Rc<dyad_syntax::dyi::DyiRegistry>,
        prog: Rc<CompiledProgram>,
    ) -> Self {
        let consts_ptr = consts.as_ptr();
        Rt {
            ret: std::ptr::null_mut(),
            consts_ptr,
            msg_ptr: std::ptr::null_mut(),
            aux: 0,
            vm,
            consts,
            fptrs,
            buf_sizes,
            tables,
            dyi,
            cur_idx: 0,
            defer_stack: Vec::new(),
            prog,
            arena_blocks: Vec::new(),
            arena_blk: 0,
            arena_off: 0,
            ret_val: Box::new(Value::Unit),
            ret_stack: Vec::new(),
        }
    }
}

impl Drop for Rt {
    fn drop(&mut self) {
        // 槽位永不 drop 策略：arena 内混合「按位拷贝的栈值」与「move 进来的实参」，
        // 逐一 drop 会破坏计数不变量——整体遗忘（泄漏不可观察，进程级一次性）
        let blocks = std::mem::take(&mut self.arena_blocks);
        std::mem::forget(blocks);
    }
}

/// 启动探针：校验 Value 的 repr(u64) 布局契约（tag@0、载荷@8），不符拒绝启用
pub fn probe_layout() -> Result<(), String> {
    let v = Value::Int(0x1122_3344_5566_7788);
    let p = &v as *const Value as *const u64;
    if unsafe { p.read() } != tags::INT {
        return Err("Value 布局探针失败：tag 不在偏移 0（repr(u64) 契约破坏）".into());
    }
    if unsafe { p.byte_add(8).cast::<i64>().read() } != 0x1122_3344_5566_7788 {
        return Err("Value 布局探针失败：载荷不在偏移 8（repr(u64) 契约破坏）".into());
    }
    let b = Value::Bool(true);
    let p = &b as *const Value as *const u64;
    if unsafe { p.read() } != tags::BOOL || unsafe { p.byte_add(8).cast::<u8>().read() } != 1 {
        return Err("Value 布局探针失败：Bool 布局不符".into());
    }
    Ok(())
}

// ── 内部工具 ──

/// 操作数槽地址：sp = 下一空闲槽的字节偏移（相对 fb）
#[inline]
unsafe fn slot(fb: *mut Value, byte_off: i64) -> *mut Value {
    fb.byte_offset(byte_off as isize)
}

/// 读槽位（clone：Rc 计数配对，禁用 ptr::read）
#[inline]
unsafe fn read_v(fb: *mut Value, byte_off: i64) -> Value {
    (*slot(fb, byte_off)).clone()
}

/// 槽位写入：ptr::write 语义，不 drop 旧值——槽位是名义所有者、永不 drop；
/// 旧值可能是别处位拷贝共享的堆值（String/Rc），`*p = v` 的赋值语义会先
/// drop 旧值 → 提前释放 → 双 free/UAF（interp-only 循环用例暴露的真 bug）
#[inline]
unsafe fn write_slot(fb: *mut Value, byte_off: i64, v: Value) {
    std::ptr::write(slot(fb, byte_off), v);
}

fn flow_panic(rt: &mut Rt, m: String) -> i64 {
    unsafe { *rt.msg_ptr = m };
    -3
}

fn flow_exit(rt: &mut Rt, code: i32) -> i64 {
    rt.aux = code;
    -2
}

/// opcode（lower.rs 生成）→ BinOp
fn binop_from(op: i64) -> BinOp {
    match op {
        0 => BinOp::Add,
        1 => BinOp::Sub,
        2 => BinOp::Mul,
        3 => BinOp::Div,
        4 => BinOp::Eq,
        5 => BinOp::Ne,
        6 => BinOp::Lt,
        7 => BinOp::Le,
        8 => BinOp::Gt,
        9 => BinOp::Ge,
        // C5 批：% 取模（wasm emitter / lower.rs 慢路径同一编码）
        _ => BinOp::Rem,
    }
}

// ── helper 实现（全部 extern "C"，参数统一 i64 避免 ABI 歧义）──

/// 通用二元运算慢路径（非 Int 快路径值 / Eq-Ne 任意值）：弹 2 压 1
pub unsafe extern "C" fn h_binop(rt: *mut Rt, fb: *mut Value, sp: i64, op: i64) -> i64 {
    let rt = &mut *rt;
    let r = read_v(fb, sp - VSZ);
    let l = read_v(fb, sp - 2 * VSZ);
    match apply_binop(binop_from(op), &l, &r) {
        Ok(v) => {
            write_slot(fb, sp - 2 * VSZ, v);
            sp - VSZ
        }
        Err(e) => match e {
            dyad_interp::Flow::Panic(m) => flow_panic(rt, m),
            dyad_interp::Flow::Exit(c) => flow_exit(rt, c),
            // apply_binop 不产生 Return/Err（`?`/return 不经过算术运算）
            _ => flow_panic(rt, "binop 产生意外控制流".into()),
        },
    }
}

/// 一元取负慢路径（非 Int）：VM step Neg 同文案
pub unsafe extern "C" fn h_neg(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    match read_v(fb, sp - VSZ) {
        Value::Int(n) => {
            write_slot(fb, sp - VSZ, Value::Int(-n));
            sp
        }
        Value::Float(f) => {
            write_slot(fb, sp - VSZ, Value::Float(-f));
            sp
        }
        other => flow_panic(rt, format!("无法取负：{}", display(&other))),
    }
}

/// 逻辑非慢路径（非 Bool）（C5 批）：VM step Not 同文案
pub unsafe extern "C" fn h_not(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    match read_v(fb, sp - VSZ) {
        Value::Bool(b) => {
            write_slot(fb, sp - VSZ, Value::Bool(!b));
            sp
        }
        other => flow_panic(rt, format!("无法取非：{}", display(&other))),
    }
}

/// JumpIfFalse 非 Bool 条件：VM step JumpIfFalse 同文案（kind：0=if 1=guard 2=while）
pub unsafe extern "C" fn h_jif(rt: *mut Rt, fb: *mut Value, sp: i64, kind: i64) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, sp - VSZ);
    let kind_txt = match kind {
        1 => "guard 条件应为 Bool，得到 ",
        2 => "while 条件应为 Bool，得到 ",
        _ => "if 条件应为 Bool，得到 ",
    };
    flow_panic(rt, format!("{kind_txt}{}", display(&v)))
}

/// MakeRange：弹 to、from → Range（VM step L924 同校验序与文案）
pub unsafe extern "C" fn h_make_range(rt: *mut Rt, fb: *mut Value, sp: i64, inclusive: i64) -> i64 {
    let rt = &mut *rt;
    let t = read_v(fb, sp - VSZ);
    let f = read_v(fb, sp - 2 * VSZ);
    let Value::Int(f) = f else {
        return flow_panic(rt, "range 起点应为 Int".into());
    };
    let Value::Int(t) = t else {
        return flow_panic(rt, "range 终点应为 Int".into());
    };
    write_slot(fb, sp - 2 * VSZ, Value::Range(f, t, inclusive != 0));
    sp - VSZ
}

/// IterMake：弹可迭代值 → 快照 List（VM step IterMake 同语义与文案）
pub unsafe extern "C" fn h_iter_make(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, sp - VSZ);
    let snap = match v {
        Value::List(l) => Value::List(Rc::new(std::cell::RefCell::new(l.borrow().clone()))),
        Value::Range(f, t, inc) => {
            // 物化为快照 List（对齐 interp：迭代中 push 不影响遍历）
            let end = if inc { t + 1 } else { t };
            Value::List(Rc::new(std::cell::RefCell::new(
                (f..end).map(Value::Int).collect::<Vec<_>>(),
            )))
        }
        other => {
            return flow_panic(
                rt,
                format!("for 迭代目标应为 List 或 Range，得到 {}", display(&other)),
            )
        }
    };
    write_slot(fb, sp - VSZ, snap);
    sp
}

/// IterNext：读槽位迭代器；返回 1=有下一项（item 已写 item_slot、idx+1）、
/// 0=耗尽（生成代码跳 done）、-3=Panic（不会发生，保留协议位）
pub unsafe extern "C" fn h_iter_next(
    rt: *mut Rt,
    fb: *mut Value,
    iter_slot: i64,
    idx_slot: i64,
    item_slot: i64,
) -> i64 {
    let rt = &mut *rt;
    let _ = rt;
    let iter_off = iter_slot * VSZ;
    let idx_off = idx_slot * VSZ;
    let item_off = item_slot * VSZ;
    // 快路径（循环热路径省 helper 内 clone/整槽写）：idx 裸读 tag；List 裸借用
    let idx = {
        let p = (fb as *const u64).byte_add(idx_off as usize);
        if p.read() == tags::INT {
            *(p.byte_add(8)) as i64
        } else {
            match read_v(fb, idx_off) {
                Value::Int(n) => n,
                _ => 0,
            }
        }
    };
    if (fb as *const u64).byte_add(iter_off as usize).read() == tags::LIST {
        let l = &*((fb as *const u8).byte_add((iter_off + 8) as usize)
            as *const Rc<std::cell::RefCell<Vec<Value>>>);
        let items = l.borrow();
        let ret = if (idx as usize) < items.len() {
            // 位拷贝槽位（对齐生成代码 copy_val 语义：槽位名义所有者、永不 drop）
            std::ptr::copy_nonoverlapping(&items[idx as usize], slot(fb, item_off), 1);
            // idx+1 裸写 tag+payload（16 字节，免 80B 整槽拷贝）
            let ip = slot(fb, idx_off) as *mut u64;
            std::ptr::write(ip, tags::INT);
            std::ptr::write(ip.byte_add(8), (idx + 1) as u64);
            1
        } else {
            0
        };
        return ret;
    }
    // 回退（防御：IterMake 已物化为 List，此分支理论不可达）
    let idx = match read_v(fb, idx_off) {
        Value::Int(n) => n,
        _ => 0,
    };
    let hit = match read_v(fb, iter_off) {
        Value::List(l) => {
            let items = l.borrow();
            if (idx as usize) < items.len() {
                Some(items[idx as usize].clone())
            } else {
                None
            }
        }
        _ => None,
    };
    match hit {
        Some(item) => {
            write_slot(fb, item_off, item);
            write_slot(fb, idx_off, Value::Int(idx + 1));
            1
        }
        None => 0,
    }
}

/// MatchBare：读局部槽 → 非空载荷具名变体不绑定（对齐 VM/interp match_pattern），
/// 否则绑定值到 dst 局部槽。返回 0（无栈效应，永不失败）。
pub unsafe extern "C" fn h_match_bare(
    rt: *mut Rt,
    fb: *mut Value,
    src: i64,
    name_c: i64,
    dst: i64,
) -> i64 {
    let rt = &mut *rt;
    let _ = rt;
    let v = read_v(fb, src * VSZ);
    let nme = match &rt.consts[name_c as usize] {
        Value::Str(s) => s.clone(),
        _ => String::new(),
    };
    let is_bare = matches!(
        &v,
        Value::EnumVariant(ev)
            if ev.variant == nme && ev.payload.is_empty()
    );
    if !is_bare {
        write_slot(fb, dst * VSZ, v);
    }
    0
}

/// PanicShow：读局部槽 → `{prefix}{display(v)}` panic（VM L873 同文案）
pub unsafe extern "C" fn h_panic_show(
    rt: *mut Rt,
    fb: *mut Value,
    slot: i64,
    prefix_c: i64,
) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, slot * VSZ);
    let p = match &rt.consts[prefix_c as usize] {
        Value::Str(s) => s.clone(),
        _ => String::new(),
    };
    flow_panic(rt, format!("{p}{}", display(&v)))
}

// ── 调用类（第 2 步）──

/// 弹出操作数栈顶 n 个（clone：计数配对；源槽位保持名义所有权）
unsafe fn pop_n(fb: *mut Value, sp: i64, n: usize) -> Vec<Value> {
    let base = sp - n as i64 * VSZ;
    (0..n).map(|i| read_v(fb, base + i as i64 * VSZ)).collect()
}

/// const 下标 → 名称字符串（Name/Str 常量）
fn const_str(rt: &Rt, c: u32) -> String {
    match &rt.consts[c as usize] {
        Value::Str(s) => s.clone(),
        _ => String::new(),
    }
}

fn const_str_i(rt: &Rt, c: i64) -> String {
    const_str(rt, c as u32)
}

/// arena bump 分配 `need` 个 Value 槽：当前块放不下则新开块（新块 ≥ need 且 ≥
/// 上一块，指数增长；旧块指针永不失效）。返回 (块下标, 块内偏移, fb 指针)。
/// 块是创建后不再扩容的 Vec，其堆数据地址稳定——外层帧持有的 fb 在内层调用
/// 触发新块分配后仍然有效（单 Vec resize 会重分配 → UAF，fib 递归暴露）。
unsafe fn arena_alloc(rt: &mut Rt, need: usize) -> (usize, usize, *mut Value) {
    let blk = rt.arena_blk;
    let off = rt.arena_off;
    if let Some(b) = rt.arena_blocks.get(blk) {
        if b.len() - off >= need {
            rt.arena_off = off + need;
            let p = b.as_ptr().add(off) as *mut Value;
            return (blk, off, p);
        }
    }
    let cap = need.max(rt.arena_blocks.last().map_or(0, |b| b.len()));
    let mut b = vec![Value::Unit; cap];
    let p = b.as_mut_ptr();
    rt.arena_blocks.push(b);
    let bi = rt.arena_blocks.len() - 1;
    rt.arena_blk = bi;
    rt.arena_off = need;
    (bi, 0, p)
}

/// 调用一个 native code object：arena bump 分配帧缓冲 + 实参入槽 + fptr 调用 +
/// status 映射。status 0/1 都把返回值当普通值交给调用方（VM exec_frames 对齐：
/// 函数边界的未捕获 Err 是值语义，由调用方的 `?`/match 决定后续）。
unsafe fn call_buf(rt: &mut Rt, idx: u32, mut locals: Vec<Value>) -> Result<Value, Flow> {
    let nlocals = rt.prog.code_objects[idx as usize].n_locals as usize;
    let need = rt.buf_sizes[idx as usize];
    if locals.len() < nlocals {
        locals.resize(nlocals, Value::Unit);
    }
    let (blk, off, fb_callee) = arena_alloc(rt, need.max(locals.len()));
    for (i, v) in locals.into_iter().enumerate() {
        // ptr::write：arena 复用区残留上一轮槽值（位拷贝共享堆值），赋值语义
        // 会 drop 旧值 → 提前释放；槽位名义所有者、永不 drop
        std::ptr::write(fb_callee.add(i), v);
    }
    let saved_ret = rt.ret;
    rt.ret = &mut *rt.ret_val;
    *rt.ret_val = Value::Unit;
    let saved_idx = rt.cur_idx;
    rt.cur_idx = idx;
    let f = std::mem::transmute::<usize, NativeFn>(rt.fptrs[idx as usize]);
    let status = f(rt, fb_callee);
    rt.cur_idx = saved_idx;
    rt.arena_blk = blk;
    rt.arena_off = off;
    rt.ret = saved_ret;
    let v = (*rt.ret_val).clone();
    // ret_val 中的位拷贝遗弃（泄漏）；clone 后赋值 Unit，计数先增后减保持配对
    *rt.ret_val = Value::Unit;
    match status {
        0 | 1 => Ok(v),
        2 => Err(Flow::Exit(rt.aux)),
        3 => Err(Flow::Panic((*rt.msg_ptr).clone())),
        _ => unreachable!("非法 status"),
    }
}

/// 具名函数直接调用（VM push_fn_frame 语义：arity 校验文案对齐 L368-374；
/// 参数级 musts 第 2 步在编译期拦截）
pub unsafe extern "C" fn h_call(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    code_idx: i64,
    argc: i64,
) -> i64 {
    let rt = &mut *rt;
    let args = pop_n(fb, sp, argc as usize);
    let (name, nparams) = {
        let code = &rt.prog.code_objects[code_idx as usize];
        (code.name.clone(), code.params.len())
    };
    if args.len() != nparams {
        return flow_panic(
            rt,
            format!("{name} 参数个数不符：期望 {nparams}，实际 {}", args.len()),
        );
    }
    match call_buf(rt, code_idx as u32, args) {
        Ok(v) => {
            let base = sp - argc * VSZ;
            write_slot(fb, base, v);
            base + VSZ
        }
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(c)) => flow_exit(rt, c),
        // 被调函数不会向调用方传播 Flow::Err（边界已转值语义）
        Err(_) => flow_panic(rt, "函数调用产生意外控制流".into()),
    }
}

/// 间接调用（CallIndirect，非 Py 句柄路径）：栈序 [f, pos…, named…]，
/// 复用 vm.bind_call（FnRef 按名对位 / 闭包 captures+pos 槽位，文案单一来源）
pub unsafe extern "C" fn h_call_value(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    argc: i64,
    table_idx: i64,
) -> i64 {
    let rt = &mut *rt;
    let names_c = rt.tables[table_idx as usize].clone();
    let nnames = names_c.len() as i64;
    let named_vals = pop_n(fb, sp, names_c.len());
    let pos = pop_n(fb, sp - nnames * VSZ, argc as usize);
    let f = read_v(fb, sp - (nnames + argc) * VSZ - VSZ);
    let named: Vec<(String, Value)> = named_vals
        .into_iter()
        .zip(names_c.iter())
        .map(|(v, c)| (const_str(rt, *c), v))
        .collect();
    if matches!(f, Value::PyHandle(_)) {
        // FFI 间接调用：py::call_value；异常 → Err(PyError) 函数边界值语义（决策 #18）
        return match dyad_interp::py::call_value(&f, &pos, &named) {
            Ok(r) => {
                let base = sp - (nnames + argc + 1) * VSZ;
                write_slot(fb, base, Value::result_ok(r));
                base + VSZ
            }
            Err(e) => {
                *rt.ret = Value::result_err(e);
                -1
            }
        };
    }
    let bound = {
        let vm = &mut *rt.vm;
        vm.bind_call(&f, pos, named)
    };
    match bound {
        Ok(b) => {
            let (idx, args) = match b {
                BoundCall::Fn(idx, args) => (idx, args),
                BoundCall::Closure(idx, locals) => (idx, locals),
            };
            match call_buf(rt, idx, args) {
                Ok(v) => {
                    let base = sp - (nnames + argc + 1) * VSZ;
                    write_slot(fb, base, v);
                    base + VSZ
                }
                Err(Flow::Panic(m)) => flow_panic(rt, m),
                Err(Flow::Exit(c)) => flow_exit(rt, c),
                Err(_) => flow_panic(rt, "函数调用产生意外控制流".into()),
            }
        }
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(c)) => flow_exit(rt, c),
        Err(_) => flow_panic(rt, "函数调用产生意外控制流".into()),
    }
}

/// 方法调用（CallMethod）：栈序 [recv, pos…, named…]；Py 句柄 → py_call_method，
/// 其余 → vm.call_method（List/Map/内建/impl 分派单一来源；impl 的 Dyad 方法体
/// 经 call_buf → fptrs 执行——native 生成码直执行，wasm shim 重入 wasm）
pub unsafe extern "C" fn h_call_method(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    argc: i64,
    table_idx: i64,
) -> i64 {
    let rt = &mut *rt;
    // 内建快路径前置（第 4 步热路径优化）：共享池借用（免每调用 Vec clone）+
    // 常量池原文匹配方法名（免 String clone）+ 裸 tag 直查（免 recv/arg clone）。
    // kind 编码在取值后立即结束 consts 借用，后续可变使用不受影响
    let table = &rt.tables[table_idx as usize];
    let name_c = table[0];
    let nnames = (table.len() - 1) as i64;
    let base = sp - (nnames + argc + 1) * VSZ;
    let kind = match rt.consts.get(name_c as usize) {
        Some(Value::Str(s)) => match s.as_str() {
            "len" => 1,
            "map" => 2,
            _ => 0,
        },
        _ => 0,
    };
    if nnames == 0 && kind == 1 && argc == 0 {
        // Str.len / List.len：裸 tag 直查（插值热路径）
        let tag = unsafe { (fb as *const u64).byte_add(base as usize).read() };
        if tag == tags::STR {
            let s = unsafe { &*((fb as *const u8).byte_add((base + 8) as usize) as *const String) };
            write_slot(fb, base, Value::Int(s.chars().count() as i64));
            return base + VSZ;
        }
        if tag == tags::LIST {
            let l = unsafe {
                &*((fb as *const u8).byte_add((base + 8) as usize)
                    as *const Rc<std::cell::RefCell<Vec<Value>>>)
            };
            write_slot(fb, base, Value::Int(l.borrow().len() as i64));
            return base + VSZ;
        }
    }
    if nnames == 0 && kind == 2 && argc == 1 {
        // List.map(VmClosure)：闭包体经 call_buf 原生/wasm 执行（调用密集型；
        // 对齐 vm.call_method map：快照、invoke_now 值语义、Flow 传播）。
        // VmClosure 内联绑定（对齐 bind_call Closure 布局：locals =
        // [captures..., params..., Unit...]，arity 检查同文案）——免逐 item 的
        // bind_call 分派/Vec 开销；局部槽表一次性布局，逐 item 克隆交帧
        let recv_tag = unsafe { (fb as *const u64).byte_add(base as usize).read() };
        let arg_off = base + VSZ; // 栈序 [recv][pos][named]
        let arg_tag = unsafe { (fb as *const u64).byte_add(arg_off as usize).read() };
        if recv_tag == tags::LIST && arg_tag == tags::VM_CLOSURE {
            let l = unsafe {
                &*((fb as *const u8).byte_add((base + 8) as usize)
                    as *const Rc<std::cell::RefCell<Vec<Value>>>)
            };
            let items = l.borrow().clone();
            let (code_idx, cap_n, np, nl, locals0) = match read_v(fb, arg_off) {
                Value::VmClosure(c) => {
                    let code = &rt.prog.code_objects[c.code_idx as usize];
                    (
                        c.code_idx,
                        c.captures.len(),
                        code.params.len(),
                        code.n_locals as usize,
                        c.captures.clone(),
                    )
                }
                _ => unreachable!("tag 已核 VM_CLOSURE"),
            };
            if np != 1 {
                return flow_panic(rt, format!("闭包参数个数不符：期望 {np}，实际 1"));
            }
            let mut locals = locals0;
            locals.resize(nl, Value::Unit);
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                locals[cap_n] = item;
                match call_buf(rt, code_idx, locals.clone()) {
                    Ok(v) => out.push(v),
                    Err(Flow::Panic(m)) => return flow_panic(rt, m),
                    Err(Flow::Exit(c)) => return flow_exit(rt, c),
                    Err(_) => return flow_panic(rt, "方法调用产生意外控制流".into()),
                }
            }
            write_slot(fb, base, Value::List(Rc::new(RefCell::new(out))));
            return base + VSZ;
        }
    }

    // 慢路径（原 VM 分派逻辑，未覆盖形态回退）
    let t = rt.tables[table_idx as usize].clone();
    let name_c = t[0];
    let names_c = &t[1..];
    let named_vals = pop_n(fb, sp, names_c.len());
    let pos = pop_n(fb, sp - nnames * VSZ, argc as usize);
    let name = const_str(rt, name_c);
    let recv = read_v(fb, base);
    let named: Vec<(String, Value)> = named_vals
        .into_iter()
        .zip(names_c.iter())
        .map(|(v, c)| (const_str(rt, *c), v))
        .collect();
    let base = sp - (nnames + argc + 1) * VSZ;
    let out = {
        let vm = &mut *rt.vm;
        if matches!(recv, Value::PyHandle(_)) {
            vm.py_call_method(recv, &name, pos, named)
                .map(MethodOut::Value)
        } else {
            vm.call_method(recv, &name, pos, named)
        }
    };
    match out {
        Ok(MethodOut::Value(v)) => {
            write_slot(fb, base, v);
            base + VSZ
        }
        // Frame 与 Closure（C10：fn 字段闭包，完整槽位 locals）共用 call_buf：
        // 两者 locals 布局均为 slot 0 起整块，call_buf 内部按 n_locals 补齐
        Ok(MethodOut::Frame(idx, locals)) | Ok(MethodOut::Closure(idx, locals)) => {
            match call_buf(rt, idx, locals) {
                Ok(v) => {
                    write_slot(fb, base, v);
                    base + VSZ
                }
                Err(Flow::Panic(m)) => flow_panic(rt, m),
                Err(Flow::Exit(c)) => flow_exit(rt, c),
                Err(_) => flow_panic(rt, "方法调用产生意外控制流".into()),
            }
        }
        // `?` 未捕获到当前函数边界：err 侧返回（值已写 *rt.ret）
        Err(Flow::Err(v)) => {
            *rt.ret = v;
            -1
        }
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(c)) => flow_exit(rt, c),
        Err(_) => flow_panic(rt, "方法调用产生意外控制流".into()),
    }
}

/// MakeList：弹 argc 个 → 快照 List（VM step 同语义）
pub unsafe extern "C" fn h_make_list(rt: *mut Rt, fb: *mut Value, sp: i64, argc: i64) -> i64 {
    let rt = &mut *rt;
    let _ = rt;
    let items = pop_n(fb, sp, argc as usize);
    let base = sp - argc * VSZ;
    write_slot(fb, base, Value::List(Rc::new(RefCell::new(items))));
    base + VSZ
}

/// MakeMap（RFC-0009）：键走共享池（Str 常量下标），弹 keys.len() 个值按源序
/// 配对 → Map；重复键后写覆盖（BTreeMap insert 语义，VM step 同源）
pub unsafe extern "C" fn h_make_map(rt: *mut Rt, fb: *mut Value, sp: i64, tid: i64) -> i64 {
    let rt = &mut *rt;
    let keys: Vec<String> = rt.tables[tid as usize]
        .iter()
        .map(|&k| const_str_i(rt, k as i64))
        .collect();
    let values = pop_n(fb, sp, keys.len());
    let base = sp - keys.len() as i64 * VSZ;
    let mut m = std::collections::BTreeMap::new();
    for (k, v) in keys.into_iter().zip(values) {
        m.insert(MapKey::Str(k), v);
    }
    write_slot(fb, base, Value::Map(Rc::new(RefCell::new(m))));
    base + VSZ
}

/// MakeClosure：捕获槽位读当前帧局部（clone）→ VmClosure（VM step 同语义）
pub unsafe extern "C" fn h_make_closure(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    code_idx: i64,
    table_idx: i64,
) -> i64 {
    let rt = &mut *rt;
    let _ = rt;
    let caps: Vec<Value> = rt.tables[table_idx as usize]
        .iter()
        .map(|&s| read_v(fb, s as i64 * VSZ))
        .collect();
    let closure = Value::VmClosure(Rc::new(VmClosureVal {
        code_idx: code_idx as u32,
        captures: caps,
    }));
    write_slot(fb, sp, closure);
    sp + VSZ
}

// ══ 第 3 步：全指令覆盖 ══

/// PushConst 堆常量（Str/Name）：clone 池值入槽（String 非 Rc，位拷贝会双 free，
/// 必须走 clone 计数配对）
pub unsafe extern "C" fn h_push_const(rt: *mut Rt, fb: *mut Value, sp: i64, c: i64) -> i64 {
    let rt = &mut *rt;
    let v = (*rt.consts_ptr.add(c as usize)).clone();
    write_slot(fb, sp, v);
    sp + VSZ
}

/// PushFn：顶层具名函数引用 → FnRef（name 取常量池 Name→Str 映射）
pub unsafe extern "C" fn h_push_fn(rt: *mut Rt, fb: *mut Value, sp: i64, c: i64) -> i64 {
    let rt = &mut *rt;
    let v = (*rt.consts_ptr.add(c as usize)).clone();
    let Value::Str(name) = v else {
        return flow_panic(rt, format!("PushFn 常量池损坏：下标 {c} 非 Name"));
    };
    write_slot(fb, sp, Value::FnRef(name));
    sp + VSZ
}

/// PushBare：内建空载荷变体裸引用（0=None 1=Elapsed 2=Cancelled，VM step 同映射）
pub unsafe extern "C" fn h_push_bare(rt: *mut Rt, fb: *mut Value, sp: i64, k: i64) -> i64 {
    let rt = &mut *rt;
    let _ = rt;
    let v = match k {
        0 => Value::option_none(),
        1 => Value::join_elapsed(),
        _ => Value::join_cancelled(),
    };
    write_slot(fb, sp, v);
    sp + VSZ
}

/// PushPy：use py.<模块> 导入的模块句柄（VM step 同文案）
pub unsafe extern "C" fn h_push_py(rt: *mut Rt, fb: *mut Value, sp: i64, c: i64) -> i64 {
    let rt = &mut *rt;
    let v = (*rt.consts_ptr.add(c as usize)).clone();
    let Value::Str(alias) = v else {
        return flow_panic(rt, format!("PushPy 常量池损坏：下标 {c} 非 Name"));
    };
    match (*rt.vm).py_module(&alias) {
        Ok(m) => {
            write_slot(fb, sp, m);
            sp + VSZ
        }
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(code)) => flow_exit(rt, code),
        Err(_) => flow_panic(rt, "PushPy 产生意外控制流".into()),
    }
}

/// OrJump（分支协议，决策 #4 后 or 仅 Bool）：Bool(true)→1 跳（不弹）/
/// Bool(false)→0 弹出继续 / 其他→3 Panic（VM step 同文案）
pub unsafe extern "C" fn h_or_jump(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, sp - VSZ);
    match v {
        Value::Bool(true) => br_pack(1, sp),
        Value::Bool(false) => br_pack(0, sp - VSZ),
        other => flow_panic_br(rt, format!("or 左侧应为 Bool，得到 {}", display(&other))),
    }
}

/// OrElseJump（分支协议，决策 #4：orelse Option 回退）：Some→载荷替换入位→1 跳 /
/// None→0 弹出继续 / 其他→3 Panic（VM step 同文案）
pub unsafe extern "C" fn h_orelse_jump(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, sp - VSZ);
    match v {
        Value::EnumVariant(ev) if ev.enum_name == "Option" => {
            if ev.variant == "Some" && ev.payload.len() == 1 {
                write_slot(fb, sp - VSZ, ev.payload[0].clone());
                br_pack(1, sp)
            } else {
                br_pack(0, sp - VSZ)
            }
        }
        other => flow_panic_br(
            rt,
            format!("orelse 左侧应为 Option，得到 {}", display(&other)),
        ),
    }
}

/// AndJump（分支协议）：Bool(false)→1 跳（不弹）/ Bool(true)→0 弹出继续 /
/// 其他→3 Panic（VM step 同文案）
pub unsafe extern "C" fn h_and_jump(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, sp - VSZ);
    match v {
        Value::Bool(false) => br_pack(1, sp),
        Value::Bool(true) => br_pack(0, sp - VSZ),
        other => flow_panic_br(rt, format!("and 左侧应为 Bool，得到 {}", display(&other))),
    }
}

/// Question `?`（分支协议）：Ok/Some 弹壳压载荷 →0 继续；err 侧经 From 收敛
/// （决策 #19）写 err_slot →2 跳 epilogue；其他 →3 Panic（VM step 同文案）
pub unsafe extern "C" fn h_question(rt: *mut Rt, fb: *mut Value, sp: i64, err_slot: i64) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, sp - VSZ);
    if let Some(p) = v.ok_payload() {
        write_slot(fb, sp - VSZ, p.clone());
        return br_pack(0, sp);
    }
    if v.is_err_side() {
        let code = Rc::new(rt.prog.code_objects[rt.cur_idx as usize].clone());
        match (*rt.vm).convert_err_via_from(v, &code) {
            Ok(v) => {
                write_slot(fb, err_slot * VSZ, v);
                br_pack(2, sp - VSZ)
            }
            Err(Flow::Panic(m)) => flow_panic_br(rt, m),
            Err(Flow::Exit(c)) => flow_exit_br(rt, c),
            Err(_) => flow_panic_br(rt, format!("? 产生意外控制流")),
        }
    } else {
        flow_panic_br(
            rt,
            format!("? 仅作用于 Result/Option，得到 {}", display(&v)),
        )
    }
}

/// GuardPayload guard let（分支协议）：err 侧 →1 跳 fail；Ok/Some 弹壳压载荷
/// →0 继续（sp+VSZ）；其他 →3 Panic（VM step 同文案）
pub unsafe extern "C" fn h_guard(rt: *mut Rt, fb: *mut Value, sp: i64, slot_idx: i64) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, slot_idx * VSZ);
    if v.is_err_side() {
        return br_pack(1, sp);
    }
    if let Some(p) = v.ok_payload() {
        write_slot(fb, sp, p.clone());
        return br_pack(0, sp + VSZ);
    }
    flow_panic_br(
        rt,
        format!("guard let 目标应为 Result/Option，得到 {}", display(&v)),
    )
}

/// Panic(常量)：消息取常量池（VM step 同语义）
pub unsafe extern "C" fn h_panic_c(rt: *mut Rt, fb: *mut Value, sp: i64, c: i64) -> i64 {
    let rt = &mut *rt;
    let _ = sp;
    let v = (*rt.consts_ptr.add(c as usize)).clone();
    let Value::Str(m) = v else {
        return flow_panic(rt, format!("Panic 常量池损坏：下标 {c} 非 Str"));
    };
    flow_panic(rt, m)
}

/// CheckInt：开区间 range 起点校验；Int →0 继续，非 Int →3 Panic 常量文案
/// （VM step 同语义）
pub unsafe extern "C" fn h_check_int(rt: *mut Rt, fb: *mut Value, sp: i64, c: i64) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, sp - VSZ);
    if matches!(v, Value::Int(_)) {
        br_pack(0, sp)
    } else {
        let lit = (*rt.consts_ptr.add(c as usize)).clone();
        let Value::Str(m) = lit else {
            return flow_panic_br(rt, format!("CheckInt 常量池损坏：下标 {c} 非 Str"));
        };
        flow_panic_br(rt, m)
    }
}

/// MakeTuple：弹 argc 个 → Tuple（VM step 同语义）；argc==0 → Unit
/// （C14：`()` 即 Unit 字面量，native/wasm 共用此 helper）
pub unsafe extern "C" fn h_make_tuple(rt: *mut Rt, fb: *mut Value, sp: i64, argc: i64) -> i64 {
    let rt = &mut *rt;
    let _ = rt;
    let items = pop_n(fb, sp, argc as usize);
    let base = sp - argc * VSZ;
    if items.is_empty() {
        write_slot(fb, base, Value::Unit);
    } else {
        write_slot(fb, base, Value::Tuple(items));
    }
    base + VSZ
}

/// MakeStruct：fields 走共享池；name/has_pos 经操作数（VM make_struct 同语义：
/// 三级字段校验 + 构造点 must）
pub unsafe extern "C" fn h_make_struct(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    name_c: i64,
    packed: i64,
) -> i64 {
    let rt = &mut *rt;
    let tid = (packed >> 32) as u32;
    let has_pos = (packed & 0xFFFF_FFFF) != 0;
    let sname = const_str_i(rt, name_c);
    let field_names: Vec<String> = rt.tables[tid as usize]
        .iter()
        .map(|&f| const_str_i(rt, f as i64))
        .collect();
    let values = pop_n(fb, sp, field_names.len());
    let base = sp - field_names.len() as i64 * VSZ;
    match (*rt.vm).make_struct(&sname, &field_names, values, has_pos) {
        Ok(v) => {
            write_slot(fb, base, v);
            base + VSZ
        }
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(c)) => flow_exit(rt, c),
        Err(_) => flow_panic(rt, "struct 构造产生意外控制流".into()),
    }
}

/// MakeVariant：packed=(enum_c, variant_c)；arity 校验对齐 VM require_args 文案
pub unsafe extern "C" fn h_make_variant(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    packed: i64,
    argc: i64,
) -> i64 {
    let rt = &mut *rt;
    let enum_c = (packed >> 32) as u32;
    let variant_c = (packed & 0xFFFF_FFFF) as u32;
    let ename = const_str_i(rt, enum_c as i64);
    let vname = const_str_i(rt, variant_c as i64);
    let payload = pop_n(fb, sp, argc as usize);
    let arity = rt
        .prog
        .enums
        .get(&ename)
        .and_then(|vs| vs.iter().find(|(v, _, _)| v == &vname))
        .map(|(_, a, _)| *a)
        .unwrap_or(argc as usize);
    if payload.len() != arity {
        let m = format!("{vname} 参数个数不符：期望 {arity}，实际 {}", payload.len());
        return flow_panic(rt, m);
    }
    let base = sp - argc * VSZ;
    let variant = Value::enum_variant(ename, vname, payload);
    write_slot(fb, base, variant);
    base + VSZ
}

/// StrBuild：lits 常量段走共享池；插值 display 拼接（VM step 同语义）
pub unsafe extern "C" fn h_str_build(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    table_idx: i64,
    n_interp: i64,
) -> i64 {
    let rt = &mut *rt;
    let base = sp - n_interp * VSZ;
    // 热路径零分配优化（第 4 步）：静态段借用常量池原文（免每段 String clone）、
    // Int 段裸读 tag/payload 十进制直写（免 pop_n Vec + 免 display 的 to_string
    // 中间分配）、容量预估一次 reserve（免增长重分配）
    let table = &rt.tables[table_idx as usize];
    let consts = &rt.consts;
    let mut reserve = 0usize;
    for seg in table.iter() {
        if let Value::Str(s) = &consts[*seg as usize] {
            reserve += s.len();
        }
    }
    let mut out = String::with_capacity(reserve + n_interp as usize * 21);
    for (i, seg) in table.iter().enumerate() {
        if let Value::Str(s) = &consts[*seg as usize] {
            out.push_str(s);
        }
        if i < n_interp as usize {
            let off = base + i as i64 * VSZ;
            // 裸读 tag：Int 段直写十进制；其余走 display
            if (fb as *const u64).byte_add(off as usize).read() == tags::INT {
                push_i64(&mut out, unsafe {
                    ((fb as *const u8).byte_add((off + 8) as usize) as *const i64).read()
                });
            } else {
                out.push_str(&display(&read_v(fb, off)));
            }
        }
    }
    write_slot(fb, base, Value::Str(out));
    base + VSZ
}

/// i64 十进制直写（itoa 风格）：幅值逆序填栈上缓冲再整体拼入——
/// 全程零堆分配（对齐 display(Int) = n.to_string() 的输出语义）
fn push_i64(out: &mut String, n: i64) {
    let neg = n < 0;
    // 用 u64 承载幅值，i64::MIN 取负不溢出
    let mut m = n.unsigned_abs();
    let mut buf = [0u8; 20]; // i64::MIN 最长：19 位数字 + 1 符号
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (m % 10) as u8;
        m /= 10;
        if m == 0 {
            break;
        }
    }
    if neg {
        i -= 1;
        buf[i] = b'-';
    }
    // from_utf8 借用切片直接拼入，无中间 String
    out.push_str(std::str::from_utf8(&buf[i..]).unwrap());
}

/// GetField：Struct 取字段 / Py 句柄 getattr（决策 #18）/ 其他 Panic（VM step 同文案）
pub unsafe extern "C" fn h_get_field(rt: *mut Rt, fb: *mut Value, sp: i64, name_c: i64) -> i64 {
    let rt = &mut *rt;
    let recv = read_v(fb, sp - VSZ);
    let n = const_str_i(rt, name_c);
    let out = match &recv {
        Value::Struct(inst) => match inst.borrow().get_cloned(&n) {
            Some(v) => Ok(v),
            None => Err(Flow::Panic(format!("无字段 {n}"))),
        },
        // C8 批：元组下标字段 .0/.1/…（文案与 interp/vm 逐字一致）
        Value::Tuple(vs) => match n.parse::<usize>() {
            Ok(i) => vs
                .get(i)
                .cloned()
                .ok_or_else(|| Flow::Panic(format!("下标越界：{i}（元组长度 {}）", vs.len()))),
            Err(_) => Err(Flow::Panic(format!("元组字段须为非负整数下标：{n}"))),
        },
        Value::PyHandle(_) => dyad_interp::py::get_attr(&recv, &n).map_err(Flow::Panic),
        other => Err(Flow::Panic(format!(
            "不能访问非 struct 值的字段：{}.{}",
            display(other),
            n
        ))),
    };
    match out {
        Ok(v) => {
            write_slot(fb, sp - VSZ, v);
            sp
        }
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(c)) => flow_exit(rt, c),
        Err(_) => flow_panic(rt, "字段访问产生意外控制流".into()),
    }
}

/// SetField：字段 must 校验后写入 → 压 Unit（VM step 同语义）
pub unsafe extern "C" fn h_set_field(rt: *mut Rt, fb: *mut Value, sp: i64, name_c: i64) -> i64 {
    let rt = &mut *rt;
    // VM 栈序：[value, recv]（recv 后压、栈顶）——VM step SetField 先 pop recv
    let recv = read_v(fb, sp - VSZ);
    let value = read_v(fb, sp - 2 * VSZ);
    let n = const_str_i(rt, name_c);
    let out = match recv {
        Value::Struct(inst) => {
            let sname = inst.borrow().name().to_string();
            match (*rt.vm).check_field_musts(&sname, &n, &value) {
                Ok(()) => {
                    if inst.borrow_mut().set(&n, value) {
                        Ok(())
                    } else {
                        Err(Flow::Panic(format!("{sname} 无字段 {n}")))
                    }
                }
                Err(e) => Err(e),
            }
        }
        other => Err(Flow::Panic(format!(
            "不能对非 struct 值赋字段：{}",
            display(&other)
        ))),
    };
    match out {
        Ok(()) => {
            write_slot(fb, sp - 2 * VSZ, Value::Unit);
            sp - VSZ
        }
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(c)) => flow_exit(rt, c),
        Err(_) => flow_panic(rt, "字段赋值产生意外控制流".into()),
    }
}

/// IndexGet：List[Int] / Map[Str] / Py 句柄（决策 #18）；越界/无键/不支持同文案
pub unsafe extern "C" fn h_index_get(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let i = read_v(fb, sp - VSZ);
    let r = read_v(fb, sp - 2 * VSZ);
    let out = match (&r, &i) {
        (Value::List(l), Value::Int(n)) => {
            let items = l.borrow();
            let n = *n;
            if n < 0 || n as usize >= items.len() {
                Err(Flow::Panic(format!(
                    "下标越界：{n}（长度 {}）",
                    items.len()
                )))
            } else {
                Ok(items[n as usize].clone())
            }
        }
        (Value::Map(m), _) => match MapKey::from_value(&i) {
            Ok(k) => match m.borrow().get(&k).cloned() {
                Some(v) => Ok(v),
                None => Err(Flow::Panic(format!("Map 无键 {}", k.display_key()))),
            },
            Err(e) => Err(Flow::Panic(e)),
        },
        (Value::PyHandle(_), _) => dyad_interp::py::get_item(&r, &i).map_err(Flow::Panic),
        _ => Err(Flow::Panic(format!(
            "不支持下标访问：{}[{}]",
            display(&r),
            display(&i)
        ))),
    };
    match out {
        Ok(v) => {
            write_slot(fb, sp - 2 * VSZ, v);
            sp - VSZ
        }
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(c)) => flow_exit(rt, c),
        Err(_) => flow_panic(rt, "下标访问产生意外控制流".into()),
    }
}

/// IndexSet：List 越界校验 / Map 写入；不产生返回值（VM step 栈净 -3）
pub unsafe extern "C" fn h_index_set(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let i = read_v(fb, sp - VSZ);
    let r = read_v(fb, sp - 2 * VSZ);
    let value = read_v(fb, sp - 3 * VSZ);
    let out = match (&r, &i) {
        (Value::List(l), Value::Int(n)) => {
            let mut items = l.borrow_mut();
            let n = *n;
            if n < 0 || n as usize >= items.len() {
                Err(Flow::Panic(format!(
                    "下标越界：{n}（长度 {}）",
                    items.len()
                )))
            } else {
                items[n as usize] = value;
                Ok(())
            }
        }
        (Value::Map(m), _) => match MapKey::from_value(&i) {
            Ok(k) => {
                m.borrow_mut().insert(k, value);
                Ok(())
            }
            Err(e) => Err(Flow::Panic(e)),
        },
        _ => Err(Flow::Panic(format!(
            "不支持下标赋值：{}[{}]",
            display(&r),
            display(&i)
        ))),
    };
    match out {
        Ok(()) => sp - 3 * VSZ,
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(c)) => flow_exit(rt, c),
        Err(_) => flow_panic(rt, "下标赋值产生意外控制流".into()),
    }
}

/// CallPy：py 模块前缀调用（names 走共享池）；异常 → Err(PyError) 函数边界返回
/// （决策 #16/#18/#19，VM step 同语义）。栈序 [pos(argc)…, named(names)…]，
/// packed=(argc, path_c)
pub unsafe extern "C" fn h_call_py(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    packed: i64,
    table_idx: i64,
) -> i64 {
    let rt = &mut *rt;
    let argc = (packed >> 32) as usize;
    let path_c = (packed & 0xFFFF_FFFF) as i64;
    let names = rt.tables[table_idx as usize].clone();
    let nn = names.len() as i64;
    let named_vals = pop_n(fb, sp, names.len());
    let pos = pop_n(fb, sp - nn * VSZ, argc);
    let named: Vec<(String, Value)> = named_vals
        .into_iter()
        .zip(names.iter())
        .map(|(v, n)| (const_str_i(rt, *n as i64), v))
        .collect();
    let p = const_str_i(rt, path_c);
    let base = sp - (argc as i64 + nn) * VSZ;
    match (*rt.vm).exec_call_py(&p, pos, named) {
        Ok(v) => {
            write_slot(fb, base, v);
            base + VSZ
        }
        // throws 契约外的 py 异常 → 当前函数返回 Err(PyError)（函数边界值语义）
        Err(Flow::Err(v)) => {
            *rt.ret = v;
            -1
        }
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(c)) => flow_exit(rt, c),
        Err(_) => flow_panic(rt, "py 调用产生意外控制流".into()),
    }
}

/// CallBuiltin：单段（Ok/Err/…/zip/exit）与两段（log/env/fs）内建（VM step 同语义：
/// Some → 压返回值；None → 仅弹参数）
pub unsafe extern "C" fn h_call_builtin(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    path_c: i64,
    argc: i64,
) -> i64 {
    let rt = &mut *rt;
    let args = pop_n(fb, sp, argc as usize);
    let p = const_str_i(rt, path_c);
    let base = sp - argc * VSZ;
    match (*rt.vm).builtin_call(&p, args) {
        Ok(Some(v)) => {
            write_slot(fb, base, v);
            base + VSZ
        }
        Ok(None) => base,
        Err(Flow::Panic(m)) => flow_panic(rt, m),
        Err(Flow::Exit(c)) => flow_exit(rt, c),
        Err(_) => flow_panic(rt, "内建调用产生意外控制流".into()),
    }
}

/// SpawnSeq：栈顶闭包 → 绿色线程任务；其他值 → Task(值)（VM step 同语义）
pub unsafe extern "C" fn h_spawn_seq(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, sp - VSZ);
    let h = match v {
        Value::VmClosure(c) => match (*rt.vm).spawn_task(Value::VmClosure(c), Vec::new()) {
            Ok(h) => h,
            Err(e) => return flow_propagate(rt, e),
        },
        other => Value::Task(Box::new(other)),
    };
    write_slot(fb, sp - VSZ, h);
    sp
}

/// SpawnCall：栈 callee + argc 实参 → 绿色线程任务（延迟执行；spawn 时校验）
pub unsafe extern "C" fn h_spawn_call(rt: *mut Rt, fb: *mut Value, sp: i64, argc: i64) -> i64 {
    let rt = &mut *rt;
    let args = pop_n(fb, sp, argc as usize);
    let callee = read_v(fb, sp - (argc + 1) * VSZ);
    let base = sp - (argc + 1) * VSZ;
    match (*rt.vm).spawn_task(callee, args) {
        Ok(h) => {
            write_slot(fb, base, h);
            base + VSZ
        }
        Err(e) => flow_propagate(rt, e),
    }
}

/// SpawnName（决策 #15）：栈顶 String → VM 任务命名槽位（下一个 spawn_task 消费）
pub unsafe extern "C" fn h_spawn_name(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, sp - VSZ);
    match (*rt.vm).set_spawn_name_value(v) {
        Ok(()) => sp,
        Err(e) => flow_propagate(rt, e),
    }
}

/// SelectPoll（示例 4 / 决策 #12）：tid = tables 共享池下标，
/// 行 = [各臂接收者槽位…, has_default 标记] → 探测就绪臂序（无就绪自旋运行
/// 其他任务切片，对齐 vm step SelectPoll 语义）→ 压 Int(臂序)；-1 = default
pub unsafe extern "C" fn h_select_poll(rt: *mut Rt, fb: *mut Value, sp: i64, tid: i64) -> i64 {
    let rt = &mut *rt;
    let row = rt.tables[tid as usize].clone();
    let hd = *row.last().unwrap() != 0;
    let sv: Vec<u16> = row[..row.len() - 1].iter().map(|&s| s as u16).collect();
    match (*rt.vm).select_poll(&sv, hd) {
        Ok(k) => {
            write_slot(fb, sp, Value::Int(k));
            sp + VSZ
        }
        Err(e) => flow_propagate(rt, e),
    }
}

/// MatchVariant（分支协议）：读槽位；变体同名且载荷数 = n → 压载荷 →0 继续；
/// 否则 →1 跳 fail（VM step 同语义）。packed=(n, name_c)
pub unsafe extern "C" fn h_match_variant(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    slot_idx: i64,
    packed: i64,
) -> i64 {
    let rt = &mut *rt;
    let n = (packed >> 32) as usize;
    let name_c = (packed & 0xFFFF_FFFF) as i64;
    let v = read_v(fb, slot_idx * VSZ);
    let nme = const_str_i(rt, name_c);
    if let Value::EnumVariant(ev) = v {
        if ev.variant == nme && ev.payload.len() == n {
            for (i, p) in ev.payload.iter().enumerate() {
                write_slot(fb, sp + i as i64 * VSZ, p.clone());
            }
            return br_pack(0, sp + n as i64 * VSZ);
        }
    }
    br_pack(1, sp)
}

/// MatchLiteral（分支协议）：读槽位；与常量同类型相等 →0 继续，否则 →1 跳 fail
/// （VM step 同语义：Int/Float/Str/Bool 严格同类型比较）
pub unsafe extern "C" fn h_match_literal(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    slot_idx: i64,
    lit_c: i64,
) -> i64 {
    let rt = &mut *rt;
    let v = read_v(fb, slot_idx * VSZ);
    let lit = (*rt.consts_ptr.add(lit_c as usize)).clone();
    let hit = match (&lit, &v) {
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b,
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        _ => false,
    };
    if hit {
        br_pack(0, sp)
    } else {
        br_pack(1, sp)
    }
}

/// MatchTuple（分支协议）：读槽位；元组且元数匹配 → 压元素 →0 继续，否则 →1 跳 fail
pub unsafe extern "C" fn h_match_tuple(
    rt: *mut Rt,
    fb: *mut Value,
    sp: i64,
    slot_idx: i64,
    arity: i64,
) -> i64 {
    let rt = &mut *rt;
    let _ = rt;
    let v = read_v(fb, slot_idx * VSZ);
    if let Value::Tuple(items) = v {
        if items.len() == arity as usize {
            for (i, it) in items.into_iter().enumerate() {
                write_slot(fb, sp + i as i64 * VSZ, it);
            }
            return br_pack(0, sp + arity * VSZ);
        }
    }
    br_pack(1, sp)
}

/// AsPy：`x.as[T]()`——Py 句柄 isinstance 下转 → Option[T]；非 Py 句柄回落普通
/// 方法分派（决策 #18，VM step 同语义）
pub unsafe extern "C" fn h_as_py(rt: *mut Rt, fb: *mut Value, sp: i64, class_c: i64) -> i64 {
    let rt = &mut *rt;
    let cls = const_str_i(rt, class_c);
    let recv = read_v(fb, sp - VSZ);
    if matches!(recv, Value::PyHandle(_)) {
        let full = match rt.dyi.resolve_class(&cls) {
            Some(f) => f,
            None => {
                return flow_panic(rt, format!("as[{cls}]() 类未在 .dyi 接口声明"));
            }
        };
        return match dyad_interp::py::downcast(&recv, &full) {
            Ok(v) => {
                write_slot(fb, sp - VSZ, v);
                sp
            }
            Err(e) => flow_panic(rt, e),
        };
    }
    // 非 Py 句柄接收者回落普通方法分派（对齐 interp Expr::Method 行为）
    let base = sp - VSZ;
    match (*rt.vm).call_method(recv, "as", Vec::new(), Vec::new()) {
        Ok(MethodOut::Value(v)) => {
            write_slot(fb, base, v);
            base + VSZ
        }
        // Frame 与 Closure（C10）共用 call_buf；as 路径实际不可达闭包，穷尽匹配兜底
        Ok(MethodOut::Frame(idx, locals)) | Ok(MethodOut::Closure(idx, locals)) => {
            match call_buf(rt, idx, locals) {
                Ok(v) => {
                    write_slot(fb, base, v);
                    base + VSZ
                }
                Err(e) => flow_propagate(rt, e),
            }
        }
        Err(e) => flow_propagate(rt, e),
    }
}

/// Flow → 旧协议映射（Err 侧值写 *rt.ret → -1）
fn flow_propagate(rt: &mut Rt, e: Flow) -> i64 {
    match e {
        Flow::Err(v) => {
            unsafe { *rt.ret = v };
            -1
        }
        // Return 到达 helper 属不可达兜底；按 err 侧返回
        Flow::Return(v) => {
            unsafe { *rt.ret = v };
            -1
        }
        Flow::Panic(m) => flow_panic(rt, m),
        Flow::Exit(c) => flow_exit(rt, c),
        // Blocked 仅 vm 调度器内部产生（main 上下文的 select/阻塞走自旋而非停车），
        // native 侧不可达；兜底按 Panic 处理
        Flow::Blocked => flow_panic(rt, "VM 内部错误：native 侧收到 Blocked 控制流".into()),
        // Break 在循环体执行处拦截（C4 批），到达 helper 属不可达兜底
        Flow::Break => flow_panic(rt, "VM 内部错误：native 侧收到 Break 控制流".into()),
    }
}

/// 分支协议版 Panic/Exit（码 3/4 打包，msg/aux 已写）
fn flow_panic_br(rt: &mut Rt, m: String) -> i64 {
    unsafe { *rt.msg_ptr = m };
    br_pack(3, 0)
}

fn flow_exit_br(rt: &mut Rt, code: i32) -> i64 {
    rt.aux = code;
    br_pack(4, 0)
}

/// 执行本帧已注册 defers（LIFO，直到栈顶属于其他帧）；defer 内 Panic/Exit/自身
/// 返回值一律吞掉（对齐 VM exec_defer 的 `let _ =` 语义）
unsafe fn run_defers(rt: &mut Rt, fb: *mut Value) {
    let fb_addr = fb as usize;
    loop {
        let Some((d, addr)) = rt.defer_stack.last().copied() else {
            break;
        };
        if addr != fb_addr {
            break;
        }
        rt.defer_stack.pop();
        // defer 与宿主函数共享槽位布局：直接在本帧 fb 上执行
        let saved_ret = rt.ret;
        rt.ret = &mut *rt.ret_val;
        *rt.ret_val = Value::Unit;
        let saved_idx = rt.cur_idx;
        rt.cur_idx = d;
        let f = std::mem::transmute::<usize, NativeFn>(rt.fptrs[d as usize]);
        let _status = f(rt, fb); // 0/1/2/3 全部吞掉（返回值/控制流丢弃）
        rt.cur_idx = saved_idx;
        rt.ret = saved_ret;
        *rt.ret_val = Value::Unit;
    }
}

/// 表内符号（生成代码不直接调用；Ret/blk_* 收尾已内联进 h_ret/h_abort_frame）
pub unsafe extern "C" fn h_run_defers(rt: *mut Rt, fb: *mut Value, sp: i64, mark: i64) -> i64 {
    let rt = &mut *rt;
    let _ = (sp, mark);
    run_defers(rt, fb);
    0
}

/// 函数边界收尾（对齐 VM finish_ret）：defers LIFO → 未 join 任务跑完（错误不丢）
/// → ret musts → 值写 *rt.ret。返回 0 = 完成；-3/-2 = Panic/Exit
pub unsafe extern "C" fn h_ret(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let idx = rt.cur_idx as usize;
    let nlocals = rt.prog.code_objects[idx].n_locals as usize;
    let v = read_v(fb, sp - VSZ);
    run_defers(rt, fb);
    if let Err(e) = ret_tail(rt, fb, idx, nlocals, &v) {
        return e;
    }
    unsafe { *rt.ret = v };
    0
}

/// Ret/RetErr 共用的收尾段：join_leftover（先裸 tag 扫描，无任务零分配——fib
/// 等调用密集基准每次调用省 Vec+克隆）→ ret musts（空表跳过，不深拷贝 CodeObj）
unsafe fn ret_tail(
    rt: &mut Rt,
    fb: *mut Value,
    idx: usize,
    nlocals: usize,
    v: &Value,
) -> Result<(), i64> {
    let mut has_task = false;
    for i in 0..nlocals {
        let tag = (fb as *const u64).byte_add(i * VSZ as usize).read();
        if tag == tags::TASK {
            has_task = true;
            break;
        }
    }
    if has_task {
        let locals: Vec<Value> = (0..nlocals).map(|i| read_v(fb, i as i64 * VSZ)).collect();
        if let Err(e) = (*rt.vm).join_leftover_tasks(&locals) {
            return Err(flow_propagate(rt, e));
        }
    }
    let code_obj = &rt.prog.code_objects[idx];
    if !code_obj.ret_musts.is_empty() {
        let code = Rc::new(code_obj.clone());
        if let Err(e) = (*rt.vm).check_ret_musts(&code, v) {
            return Err(flow_propagate(rt, e));
        }
    }
    Ok(())
}

/// err 侧函数边界收尾（blk_err 跳来：err 值已在 *rt.ret）：defers → join → ret musts
/// （对齐 VM finish_ret 对 err 侧同样执行）
pub unsafe extern "C" fn h_ret_err(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let _ = sp;
    let idx = rt.cur_idx as usize;
    let nlocals = rt.prog.code_objects[idx].n_locals as usize;
    let v = (*rt.ret).clone();
    run_defers(rt, fb);
    if let Err(e) = ret_tail(rt, fb, idx, nlocals, &v) {
        return e;
    }
    *rt.ret = v;
    0
}

/// 异常帧收尾（blk_exit/blk_panic 跳来）：本帧 defers + 未 join 任务跑完，错误丢弃
/// （对齐 VM unwind_to 逐层执行）
pub unsafe extern "C" fn h_abort_frame(rt: *mut Rt, fb: *mut Value, sp: i64, mark: i64) -> i64 {
    let rt = &mut *rt;
    let _ = (sp, mark);
    let nlocals = rt.prog.code_objects[rt.cur_idx as usize].n_locals as usize;
    run_defers(rt, fb);
    let locals: Vec<Value> = (0..nlocals).map(|i| read_v(fb, i as i64 * VSZ)).collect();
    let _ = (*rt.vm).join_leftover_tasks(&locals);
    0
}

/// RegisterDefer：注册 defer code object 到本帧（fb 地址标识帧归属；执行时
/// LIFO 弹出，与本帧共享槽位布局——对齐 VM VFrame.defers）
pub unsafe extern "C" fn h_register_defer(rt: *mut Rt, fb: *mut Value, sp: i64, d: i64) -> i64 {
    let rt = &mut *rt;
    let _ = sp;
    rt.defer_stack.push((d as u32, fb as usize));
    0
}

// ── wasm 直调协议（仅 wasm emitter emit；native 生成码不调用）──
//
// Call{code} 静态目标不再经 h_call → fptrs → shim → VM 解释，而由 wasm 侧直接
// `call $dyad_fn_{code}`：调用方负责在线性内存帧栈 bump 被调帧 + 拷贝实参，
// 本对 helper 只承接 host 侧状态（rt.ret / rt.cur_idx）的保存-恢复——wasm 无法
// 计算 host 指针，rt.ret 必须由 helper 落点。

/// 直调前置：保存 (rt.ret, rt.cur_idx) → rt.ret 指向调用方栈上返回值落点
/// （fb + dst_off，线性内存内）→ rt.cur_idx = 被调 code object（h_ret 查
/// ret musts / join_leftover / Question From 收敛用，对齐 call_buf）
pub unsafe extern "C" fn h_direct_pre(
    rt: *mut Rt,
    fb: *mut Value,
    dst_off: i64,
    code_idx: i64,
) -> i64 {
    let rt = &mut *rt;
    rt.ret_stack.push((rt.ret, rt.cur_idx));
    rt.ret = (fb as *mut u8).byte_add(dst_off as usize) as *mut Value;
    rt.cur_idx = code_idx as u32;
    0
}

/// 直调后置：恢复 (rt.ret, rt.cur_idx)。调用方在 `call $dyad_fn` 返回后、
/// 任何状态分派前调用（Panic/Exit 传播路径同样要恢复，否则外层帧状态悬空）
pub unsafe extern "C" fn h_direct_post(rt: *mut Rt, fb: *mut Value, sp: i64) -> i64 {
    let rt = &mut *rt;
    let _ = (fb, sp);
    if let Some((ret, idx)) = rt.ret_stack.pop() {
        rt.ret = ret;
        rt.cur_idx = idx;
    }
    0
}
