//! 字节码 → wasm emitter（RFC-0005 第 2 步：结构化控制流 + 核心子集）
//!
//! 复用方案的核心落地（对照 dyad-native/src/lower.rs 的分层）：
//! - 语义层 100% 复用：所有堆操作/调用/内建仍走 dyad-native helpers（44 个
//!   `extern "C"` helper 经 wasmtime host import 注册，wasm 侧签名 = 真实参数
//!   个数 - rt）；helper 调用参数序与 lower.rs 逐指令对齐
//! - 表示层：fb 帧缓冲进 wasm 线性内存，**原样承载 Value 位布局**（80B/tag@0/
//!   payload@8；堆值 payload 里的 host 指针照原值存取，wasm 侧永不解引用——
//!   只做位拷贝、tag 检查、Int 内联运算）。helper 经 `mem_base + fb` 换算出
//!   线性内存内的帧指针，Rt 结构零改动
//! - 常量池镜像：rt.consts 在 host 侧（helper 读取路径不变）；wasm 内联
//!   PushConst 需要 compile-time 已知字节 → 线性内存 0 号区放置 consts 的
//!   80B/条镜像位型（本文件仅产出镜像字节，写入由 driver 完成），Int 常量
//!   直接 `i64.const` 内联，Str/Name 堆常量仍走 h_push_const clone
//!
//! 第 2 步范围：直线子集 + **loop 重入块法**（Jump/JumpIfFalse/OrJump/
//! AndJump/Question/Guard/CheckInt/MatchV/L/T/IterNext 全部跳转目标经
//! `block $G_t` 阶梯 + `loop $dispatch` br_table 分发：前向跳转直接 `br`
//! 出到目标块，后向跳转 `pc=t; br $dispatch` 重入分发点）+ **核心子集**
//! （struct/enum/闭包/方法调用/列表/元组/range 迭代/字符串插值/字段访问/
//! 下标/Cmp）。
//!
//! 调用混合模式：Call 静态直调 wasm 化（`call $dyad_fn_{code}`，见 Call
//! lowering）；CallIndirect（h_call_value）/CallMethod（h_call_method）走
//! helper → call_buf 经 `rt.fptrs` 进入 driver 注册的 shim → **重入 wasm**
//! （locals 整块拷进线性内存帧栈 → `$dyad_fn_{cur_idx}`，被调函数体全程 wasm
//! 执行，附录 D ter）；内建仍交 VM 执行。被调帧 defer/参数 must 语义零分叉。
//!
//! 第 3 步桥接（defer/spawn/py FFI）：RegisterDefer → h_register_defer
//! （rt.defer_stack，fb 地址标识帧归属）；正常返回路径 defer 展开已内联在
//! h_ret/h_ret_err（RET_FN/RET_ERR_FN），异常路径（-1/-2/-3 → status）补
//! h_ret_err（err 侧边界）/h_abort_frame（Exit/Panic）收尾——逐点对齐 native
//! blk_err/blk_exit/blk_panic；SpawnSeq/SpawnCall → h_spawn_seq/h_spawn_call
//! （VM 调度器复用，join/join_timeout 经 CALL_METHOD → vm.call_method）；
//! PushPy/CallPy/AsPy → h_push_py/h_call_py/h_as_py（py 交互由宿主侧 VM
//! 统一承接）。defer 体执行经 rt.fptrs → wasm_fn_shim defer 分支（共享槽位
//! 快照 + 写回，见 lib.rs）。

use std::rc::Rc;

use wasm_encoder::{
    BlockType, CodeSection, ExportKind, ExportSection, Function, FunctionSection, ImportSection,
    Instruction as I, MemArg, MemArgTarget, MemorySection, MemoryType, Module, TypeSection,
    ValType,
};

use dyad_compiler::{CodeObj, CompiledProgram, Const, Instr};
use dyad_interp::{tags, Value};
use dyad_native::helpers::{h, pack32, VSZ};

/// Value 按字节拷贝的 u64 块数（与 native 同源：VSZ/80 = 10 块）
const CHUNKS: usize = VSZ as usize / 8;

/// pc 局部下标（重入分发用；Function locals 见 emit_fn）
const PC_LOCAL: u32 = 4;
/// status 暂存局部（直调返回分派用）
const ST_LOCAL: u32 = 5;
/// 被调帧基址局部（直调帧栈 bump 用，i32）
const FBC_LOCAL: u32 = 6;
/// 帧栈指针写入值暂存局部（store_frame_sp 的 i32.store 需 address 先压、
/// value 后压——值必须经 local 中转，见 store_frame_sp）
const TMP_LOCAL: u32 = 7;

/// 直调帧栈区大小（线性内存预分配，不得 growth——growth 会搬移数据区使
/// RtState.mem_base 悬空）。4MB ÷ 典型帧百字节级 ≈ 数千层递归深度；越界由
/// 溢出守卫转 Panic（文案常量池尾部追加），不静默 trap
const ARENA_BYTES: u32 = 4 * 1024 * 1024;

/// 直调帧栈指针槽位（线性内存镜像区末尾 8 字节，i32；wasm 与 host shim 直读写）
const META_BYTES: u32 = 8;

/// 读帧栈指针槽位（镜像区末尾 i32.load）
fn load_frame_sp(f: &mut Function, meta_off: u32) {
    f.instruction(&I::I32Const(meta_off as i32));
    f.instruction(&I::I32Load(MemArg {
        offset: 0,
        align: 2,
        target: MemArgTarget::Memory(0),
        ordering: None,
    }));
}

/// 写帧栈指针槽位（值在 val_local 中 → 镜像区末尾 i32.store。
/// i32.store 弹栈序 = 先 value 后 address，故 address 常量必须先压、
/// value 经 local 后压——直排栈会把 meta_off 当值、fsp 当地址）
fn store_frame_sp(f: &mut Function, meta_off: u32, val_local: u32) {
    f.instruction(&I::I32Const(meta_off as i32));
    f.instruction(&I::LocalGet(val_local));
    f.instruction(&I::I32Store(MemArg {
        offset: 0,
        align: 2,
        target: MemArgTarget::Memory(0),
        ordering: None,
    }));
}

// ── helper wasm 侧元数据 ──

/// 第 2/3 步用到的 helper（下标即 h::* 常量；顺序 = import 注册序 = 模块函数下标序）
const USED: [usize; 49] = [
    // 第 1 步 8 个
    h::BINOP,
    h::NEG,
    h::PUSH_CONST,
    h::PANIC_C,
    h::CALL_BUILTIN,
    h::RET_FN,
    h::RET_ERR_FN,
    h::MATCH_BARE,
    // 分支协议 helper（返回 (码<<48)|新sp：0=继续 1=跳 fail 2=跳 epi 3=Panic 4=Exit）
    h::JIF,
    h::OR_JUMP,
    h::ORELSE_JUMP,
    h::AND_JUMP,
    h::QUESTION,
    h::GUARD,
    h::CHECK_INT,
    h::MAKE_RANGE,
    h::ITER_MAKE,
    h::ITER_NEXT,
    // 调用（CallIndirect/CallMethod 经 call_buf → fptrs shim → 重入 wasm 执行
    // 被调函数体，附录 D ter；Call 已直调 wasm 化，h_call 不再 emit——见 Call
    // lowering）
    h::CALL_VALUE,
    h::CALL_METHOD,
    // 复合值
    h::MAKE_LIST,
    h::MAKE_TUPLE,
    h::MAKE_MAP,
    h::MAKE_STRUCT,
    h::MAKE_VARIANT,
    h::STR_BUILD,
    h::GET_FIELD,
    h::SET_FIELD,
    h::INDEX_GET,
    h::INDEX_SET,
    // 模式
    h::MATCH_VARIANT,
    h::MATCH_LITERAL,
    h::MATCH_TUPLE,
    h::PANIC_SHOW,
    h::PUSH_FN,
    h::PUSH_BARE,
    h::MAKE_CLOSURE,
    // 第 3 步：py FFI / spawn / defer / 异常收尾
    h::PUSH_PY,
    h::CALL_PY,
    h::AS_PY,
    h::SPAWN_SEQ,
    h::SPAWN_CALL,
    h::SPAWN_NAME,
    h::REGISTER_DEFER,
    h::SELECT_POLL,
    h::ABORT_FRAME,
    // Phase 3 生态：Call 直调（静态已知 code object → `call $dyad_fn`，
    // host 侧 rt.ret/cur_idx 状态经此对 helper 保存恢复）
    h::DIRECT_PRE,
    h::DIRECT_POST,
    // C5 批：逻辑非（Not lowering 快路径回退）
    h::NOT,
];

/// helper 真实参数个数（含 rt）——与 helpers.rs 各 `extern "C" fn` 定义逐一核对；
/// wasm import 签名 = 真实参数 - rt。注意 INDEX_GET/INDEX_SET/ITER_MAKE/
/// OR_JUMP/AND_JUMP 是 3 参（native 侧传 4 参属 ABI 冗余寄存器，无害）
fn real_args(idx: usize) -> usize {
    match idx {
        h::BINOP
        | h::PUSH_CONST
        | h::PANIC_C
        | h::JIF
        | h::QUESTION
        | h::GUARD
        | h::CHECK_INT
        | h::MAKE_RANGE
        | h::PANIC_SHOW
        | h::PUSH_FN
        | h::PUSH_BARE
        | h::GET_FIELD
        | h::SET_FIELD
        | h::MAKE_LIST
        | h::MAKE_TUPLE
        | h::MAKE_MAP
        | h::PUSH_PY
        | h::AS_PY
        | h::SPAWN_CALL
        | h::SELECT_POLL
        | h::REGISTER_DEFER
        | h::ABORT_FRAME
        | h::DIRECT_PRE => 4, // (fb, sp/dst_off, op/c)
        h::NEG
        | h::NOT
        | h::RET_FN
        | h::RET_ERR_FN
        | h::ITER_MAKE
        | h::OR_JUMP
        | h::ORELSE_JUMP
        | h::AND_JUMP
        | h::INDEX_GET
        | h::INDEX_SET
        | h::SPAWN_SEQ
        | h::SPAWN_NAME
        | h::DIRECT_POST => 3,
        h::CALL_BUILTIN
        | h::MATCH_BARE
        | h::CALL
        | h::CALL_VALUE
        | h::CALL_METHOD
        | h::MAKE_STRUCT
        | h::MAKE_VARIANT
        | h::STR_BUILD
        | h::MATCH_VARIANT
        | h::MATCH_LITERAL
        | h::MATCH_TUPLE
        | h::ITER_NEXT
        | h::MAKE_CLOSURE
        | h::CALL_PY => 5,
        _ => unreachable!("未用到的 helper：{}", idx),
    }
}

// ── 产物 ──

/// emit 期模块级上下文（emit_fn/emit_instr 直调 lowering 所需的跨函数信息）
struct ModCtx<'a> {
    /// prog.consts（PushConst lowering 用；溢出文案只追加在 Value 池尾部，
    /// 不改变 Const 索引）
    consts: &'a [Const],
    /// 全部 code object（直调目标元数据：params/n_locals）
    objs: &'a [CodeObj],
    /// buf_sizes（直调被调帧字节大小，与 native arena 同源）
    sizes: &'a [usize],
    /// 直调帧栈区末界（溢出守卫比较值）
    arena_end: u32,
    /// 溢出文案常量下标（Value 池尾部追加项）
    ovf_c: u32,
    /// helper import 数（内部函数下标 = n_imports + code_idx）
    n_imports: u32,
    /// 帧栈指针槽位偏移（镜像区末尾）
    meta_off: u32,
}

pub struct Emitted {
    pub wasm: Vec<u8>,
    /// 常量池镜像字节（线性内存 0 号区，80B/条——helper 侧 rt.consts 不变）
    pub consts_mirror: Vec<u8>,
    /// 主帧 fb 在线性内存中的偏移（镜像区末尾；80 为 8 的倍数，对齐天然满足）
    pub fb_off: u32,
    pub main_idx: u32,
    /// 使用到的 helper 下标（import 注册序）
    pub used_helpers: Vec<usize>,
    /// 常量池 Value 表（Rt 装配用，映射对齐 lower.rs compile_all）
    pub consts: Vec<Value>,
    /// 共享池（Rt 装配用；CallIndirect/CallMethod/CallPy/MakeStruct/StrBuild/
    /// MakeClosure 的 fields/闭包 captures/named 表）
    pub tables: Vec<Vec<u32>>,
    /// 直调帧栈区末界（shim 重入 wasm 的溢出守卫比较值；wasm 侧 Call lowering
    /// 用 ctx.arena_end，host 侧 shim 用本字段）
    pub arena_end: u32,
    /// 帧栈指针槽位偏移（镜像区末尾；run 前复位与 shim 读写共用）
    pub meta_off: u32,
}

/// Value 位镜像字节（80B 原样拷贝——wasm 侧只按 tag 解释，永不解引用指针）
fn value_bytes(v: &Value) -> Vec<u8> {
    unsafe { std::slice::from_raw_parts(v as *const Value as *const u8, VSZ as usize) }.to_vec()
}

/// Value 载荷前 8 字节位（非堆常量内联 `i64.const` 用）
fn payload_bits(v: &Value) -> i64 {
    unsafe {
        (v as *const Value as *const u8)
            .byte_add(8)
            .cast::<i64>()
            .read_unaligned()
    }
}

/// MemArg 构造（8 字节对齐，memory 0）
fn memarg(off: u64) -> MemArg {
    MemArg {
        offset: off,
        align: 3,
        target: MemArgTarget::Memory(0),
        ordering: None,
    }
}

/// 非堆常量 → (tag, payload) 位（对齐 lower.rs 的 Const→Value 映射）
fn const_bits(c: &Const) -> (i64, i64) {
    let v = match c {
        Const::Int(n) => Value::Int(*n),
        Const::Float(f) => Value::Float(*f),
        Const::Duration(us) => Value::Duration(*us),
        Const::Bool(b) => Value::Bool(*b),
        _ => unreachable!("heap 常量不走内联"),
    };
    let tag = unsafe { (&v as *const Value as *const i64).read_unaligned() };
    (tag, payload_bits(&v))
}

/// 全量 emit：所有 code object → wasm 函数（第 2 步范围）
pub fn emit_module(prog: &Rc<CompiledProgram>) -> Result<Emitted, String> {
    let mut consts: Vec<Value> = prog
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

    // 共享池 + tids（对齐 lower.rs：CallIndirect/CallMethod/MakeStruct/
    // StrBuild/MakeClosure 的表，跨 code object 去重）
    // 直调帧栈溢出文案：Value 池尾部追加（Const 索引不受影响；镜像与
    // rt.consts 均含此项——PANIC_C 经 rt.consts_ptr 读取）
    let ovf_c = consts.len() as u32;
    consts.push(Value::Str(
        "调用栈溢出：wasm 直调帧区耗尽（递归过深）".into(),
    ));
    let mut tables: Vec<Vec<u32>> = Vec::new();
    let mut tids: Vec<Vec<Option<u32>>> = prog
        .code_objects
        .iter()
        .map(|c| vec![None; c.code.len()])
        .collect();
    for (ci, code) in prog.code_objects.iter().enumerate() {
        for (ip, instr) in code.code.iter().enumerate() {
            let t: Option<Vec<u32>> = match instr {
                Instr::CallIndirect { names, .. } => Some(names.clone()),
                Instr::CallMethod { name, names, .. } => {
                    let mut t = vec![*name];
                    t.extend_from_slice(names);
                    Some(t)
                }
                Instr::CallPy { names, .. } => Some(names.clone()),
                Instr::MakeStruct { fields, .. } => Some(fields.clone()),
                Instr::MakeMap { keys } => Some(keys.clone()),
                Instr::StrBuild { lits, .. } => Some(lits.clone()),
                Instr::MakeClosure { captures, .. } => {
                    Some(captures.iter().map(|&s| s as u32).collect())
                }
                // select 轮询（示例 4 / 决策 #12）：行 = [各臂接收者槽位…, has_default 标记]
                Instr::SelectPoll { slots, has_default } => Some(
                    slots
                        .iter()
                        .map(|&s| s as u32)
                        .chain(std::iter::once(u32::from(*has_default)))
                        .collect(),
                ),
                _ => None,
            };
            if let Some(t) = t {
                let tid = match tables.iter().position(|x| x == &t) {
                    Some(i) => i as u32,
                    None => {
                        tables.push(t);
                        (tables.len() - 1) as u32
                    }
                };
                tids[ci][ip] = Some(tid);
            }
        }
    }

    // 类型段：T0 = dyad 函数 (i32 fb) -> i32；随后每个 helper import 一个
    // 独立类型（下标 1+i，参数个数 = real_args - 1 个 i64）→ i64
    let mut types = TypeSection::new();
    types.ty().function([ValType::I32], [ValType::I32]);
    for &hidx in &USED {
        let params = vec![ValType::I64; real_args(hidx) - 1];
        types.ty().function(params, [ValType::I64]);
    }

    // 导入段：helper host import（模块名 "dyad"，类型下标 1+i）
    let mut imports = ImportSection::new();
    for (i, &hidx) in USED.iter().enumerate() {
        imports.import(
            "dyad",
            h::NAMES[hidx],
            wasm_encoder::EntityType::Function((1 + i) as u32),
        );
    }
    let n_imports = USED.len() as u32;

    // 函数段：每 code object 一个（类型 T0），内部函数下标从 n_imports 起
    let mut funcs = FunctionSection::new();
    for _ in &prog.code_objects {
        funcs.function(0);
    }

    // 内存段：镜像区 + 主帧缓冲 + 直调帧栈区（页 = 64KB）。直调（渐进 Call
    // wasm 化）的被调帧在线性内存帧栈 bump 分配（$frame_sp = 线性内存 0 号区
    // 8B 槽位，wasm 与 host shim 两侧直读写——wasmtime Global API 每次 ~50ns
    // 的 store 屏障开销会吞掉 shim 重入的收益，故内存映射），递归天然 LIFO
    // 安全；内存一次性预分配不得 growth（growth 搬移数据区 → Rt.fb 换算悬
    // 空）。帧栈越界由溢出守卫转 Panic（见 Call lowering）
    let mirror_bytes = consts.len() as u32 * VSZ as u32;
    let main_idx = prog.main.ok_or("缺少 main() 入口函数")?;
    let sizes = dyad_native::lower::buf_sizes(prog);
    let main_buf = sizes[main_idx as usize] as u32 * VSZ as u32;
    let fb_off = mirror_bytes + META_BYTES;
    let arena_base = fb_off + main_buf;
    let arena_end = arena_base + ARENA_BYTES;
    let pages = ((arena_end + 65535) / 65536).max(1);
    let mut mems = MemorySection::new();
    mems.memory(MemoryType {
        minimum: pages as u64,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    });

    // 导出段：memory + 每个 dyad 函数
    let mut exports = ExportSection::new();
    exports.export("memory", ExportKind::Memory, 0);
    for idx in 0..prog.code_objects.len() {
        exports.export(
            &format!("dyad_fn_{idx}"),
            ExportKind::Func,
            n_imports + idx as u32,
        );
    }

    // 代码段
    let ctx = ModCtx {
        consts: &prog.consts,
        objs: &prog.code_objects,
        sizes: &sizes,
        arena_end,
        ovf_c,
        n_imports: USED.len() as u32,
        meta_off: mirror_bytes,
    };
    let mut code = CodeSection::new();
    for (ci, obj) in prog.code_objects.iter().enumerate() {
        code.function(&emit_fn(obj, &ctx, &tids[ci])?);
    }

    let mut module = Module::new();
    module.section(&types);
    module.section(&imports);
    module.section(&funcs);
    module.section(&mems);
    module.section(&exports);
    module.section(&code);

    let wasm_bytes = module.finish();
    let consts_mirror = consts.iter().flat_map(value_bytes).collect();
    Ok(Emitted {
        wasm: wasm_bytes,
        consts_mirror,
        fb_off,
        main_idx,
        used_helpers: USED.to_vec(),
        consts,
        tables,
        arena_end,
        meta_off: mirror_bytes,
    })
}

// ── 槽地址与位拷贝 ──

/// 槽地址抽象：动态（fb + wrap(sp) + delta 字节）或静态（fb + slot*VSZ）或
/// 镜像区绝对地址（线性内存 0 号区常量，Bool 非堆常量整值拷贝用）
enum SlotAddr {
    Dyn(i64),
    Static(u16),
    Abs(u32),
}

fn emit_addr(f: &mut Function, sp: u32, a: &SlotAddr) {
    match a {
        SlotAddr::Dyn(delta) => {
            f.instruction(&I::LocalGet(0)); // fb: i32（参数，local 0）
            f.instruction(&I::LocalGet(sp));
            f.instruction(&I::I32WrapI64);
            f.instruction(&I::I32Add);
            f.instruction(&I::I32Const(*delta as i32));
            f.instruction(&I::I32Add);
        }
        SlotAddr::Static(s) => {
            f.instruction(&I::LocalGet(0));
            f.instruction(&I::I32Const(*s as i32 * VSZ as i32));
            f.instruction(&I::I32Add);
        }
        SlotAddr::Abs(off) => {
            f.instruction(&I::I32Const(*off as i32));
        }
    }
}

fn load64(f: &mut Function, sp: u32, a: &SlotAddr, off: u64) {
    emit_addr(f, sp, a);
    f.instruction(&I::I64Load(memarg(off)));
}

/// 内存 store（wasm 栈序 [addr, value]：addr 先入栈，value 由调用方在
/// emit_addr 之后压入，最后 I64Store 收口）
fn store_addr(f: &mut Function, sp: u32, a: &SlotAddr, off: u64, val: &I) {
    emit_addr(f, sp, a);
    f.instruction(val);
    f.instruction(&I::I64Store(memarg(off)));
}

/// 整值位拷贝：CHUNKS × (dst addr 先入栈 + src load → value 压顶 + store)，
/// 对齐 lower.rs copy_val
fn copy_val(f: &mut Function, sp: u32, src: &SlotAddr, dst: &SlotAddr) {
    for k in 0..CHUNKS {
        emit_addr(f, sp, dst);
        emit_addr(f, sp, src);
        f.instruction(&I::I64Load(memarg((k * 8) as u64)));
        f.instruction(&I::I64Store(memarg((k * 8) as u64)));
    }
}

fn bump_sp(f: &mut Function, sp: u32, delta: i64) {
    f.instruction(&I::LocalGet(sp));
    f.instruction(&I::I64Const(delta));
    f.instruction(&I::I64Add);
    f.instruction(&I::LocalSet(sp));
}

/// tag 检查：读槽 tag == 期望 → i32（1=命中）
fn tag_is(f: &mut Function, sp: u32, a: &SlotAddr, expect: u64) {
    load64(f, sp, a, 0);
    f.instruction(&I::I64Const(expect as i64));
    f.instruction(&I::I64Eq);
}

// ── helper 调用与返回协议 ──

/// helper 调用：fb 扩展 i64（零扩展，偏移 < 4GB）+ [sp] + 操作数 → Call → i64 落栈。
/// sp 为 None 时不压（h_match_bare/h_iter_next/h_panic_show 只收静态槽下标，
/// 无栈指针参数）
fn call_helper(f: &mut Function, sp: Option<u32>, fidx: u32, ops: &[i64]) {
    f.instruction(&I::LocalGet(0));
    f.instruction(&I::I64ExtendI32U);
    if let Some(s) = sp {
        f.instruction(&I::LocalGet(s));
    }
    for &op in ops {
        f.instruction(&I::I64Const(op));
    }
    f.instruction(&I::Call(fidx));
}

/// helper 模块函数下标（import 注册序 = USED 位置）
fn hidx(h_c: usize) -> u32 {
    USED.iter()
        .position(|&x| x == h_c)
        .expect("helper 必须在 USED 表内") as u32
}

/// 异常收尾后返回（对齐 native blk_exit/blk_panic）：h_abort_frame 跑本帧
/// defers + join_leftover（错误吞没）→ status 返回（2=Exit / 3=Panic）
fn abort_return(f: &mut Function, sp: u32, status: i32) {
    call_helper(f, Some(sp), hidx(h::ABORT_FRAME), &[0]); // mark 占位（helper 不读）
    f.instruction(&I::Drop); // 恒返 0
    f.instruction(&I::I32Const(status));
    f.instruction(&I::Return);
}

/// 动态 status 版 abort_return（直调返回分派用：status 在局部 st 中，2=Exit /
/// 3=Panic 由被调 wasm 体返回值决定）
fn abort_return_dyn(f: &mut Function, sp: u32, st: u32) {
    call_helper(f, Some(sp), hidx(h::ABORT_FRAME), &[0]); // mark 占位（helper 不读）
    f.instruction(&I::Drop); // 恒返 0
    f.instruction(&I::LocalGet(st));
    f.instruction(&I::Return);
}

/// helper 返回协议（>=0 = 新 sp；-1 = err 侧返回（*rt.ret 已写）/ -2 = Exit /
/// -3 = Panic，见 helpers.rs）：结果 i64 落栈 → res 暂存 → 逐码 br_if 出块
/// return，否则 sp = res
/// - -1 → h_ret_err 边界收尾（defers/join/musts，对齐 native blk_err）→ status 1；
///   ret_tail 失败（-2/-3）→ abort 收尾 status 3
/// - -2/-3 → h_abort_frame 收尾 → status 2/3
fn protocol(f: &mut Function, sp: u32, res: u32) {
    f.instruction(&I::LocalSet(res));
    for (neg, status) in [(-1i64, 1i32), (-2, 2), (-3, 3)] {
        f.instruction(&I::Block(BlockType::Empty));
        f.instruction(&I::LocalGet(res));
        f.instruction(&I::I64Const(neg));
        f.instruction(&I::I64Ne);
        f.instruction(&I::BrIf(0)); // res != neg → 出块跳过 return
        if neg == -1 {
            call_helper(f, Some(sp), hidx(h::RET_ERR_FN), &[]);
            f.instruction(&I::LocalSet(res));
            f.instruction(&I::LocalGet(res));
            f.instruction(&I::I64Eqz);
            f.instruction(&I::If(BlockType::Empty));
            f.instruction(&I::I32Const(1));
            f.instruction(&I::Return);
            f.instruction(&I::Else);
            abort_return(f, sp, 3); // ret_tail 失败（-2/-3）→ 异常收尾
            f.instruction(&I::End);
        } else {
            abort_return(f, sp, status);
        }
        f.instruction(&I::End);
    }
    f.instruction(&I::LocalGet(res));
    f.instruction(&I::LocalSet(sp));
}

/// tag + payload 写回槽位：结果载荷在栈顶 → 借 res 局部中转（protocol 尚未使用）
fn store_tag_payload(f: &mut Function, sp: u32, res: u32, a: &SlotAddr) {
    f.instruction(&I::LocalSet(res));
    store_addr(f, sp, a, 0, &I::I64Const(tags::INT as i64));
    store_addr(f, sp, a, 8, &I::LocalGet(res));
}

/// Int 二元运算：双 INT 快路径内联 + h_binop 回退（栈序/语义对齐 lower.rs）
fn int_binop(f: &mut Function, sp: u32, res: u32, a: &SlotAddr, b: &SlotAddr, op: i64, fidx: u32) {
    // block $done { block $slow { 条件不满足 BrIf(0)→slow；fast…; Br(1)→done } slow… }
    f.instruction(&I::Block(BlockType::Empty));
    f.instruction(&I::Block(BlockType::Empty));
    tag_is(f, sp, a, tags::INT);
    tag_is(f, sp, b, tags::INT);
    f.instruction(&I::I32And);
    f.instruction(&I::I32Eqz);
    f.instruction(&I::BrIf(0)); // 非 Int → 跳出内层块落到 slow
                                // fast：payload 运算写回槽 a，sp -= VSZ（wrap 语义对齐 interp release）
    load64(f, sp, a, 8);
    load64(f, sp, b, 8);
    match op {
        0 => f.instruction(&I::I64Add),
        1 => f.instruction(&I::I64Sub),
        2 => f.instruction(&I::I64Mul),
        3 => f.instruction(&I::I64DivS),
        // C5 批：% 取模，srem = Rust 截断取余语义（op=10 慢路径同编码）
        _ => f.instruction(&I::I64RemS),
    };
    store_tag_payload(f, sp, res, a);
    bump_sp(f, sp, -VSZ);
    f.instruction(&I::Br(1)); // fast 完成 → 跳出外层块
    f.instruction(&I::End); // 内层块结束 → slow 落点
                            // slow：h_binop（op 编码与 lower.rs 一致：0/1/2/3 = Add/Sub/Mul/Div）
    call_helper(f, Some(sp), fidx, &[op]);
    protocol(f, sp, res);
    f.instruction(&I::End); // 外层块结束
}

/// let/for 裸 Ident 绑定（MatchBare）：读 slot 局部槽 → 绑 dst 槽（无栈效应）。
/// Int 快路径内联（tag==INT → 16B 直拷）；否则 h_match_bare(src, name_c, dst)
/// ——helper 恒返 0 且永不失败（无栈效应），结果 Drop 忽略（对齐 native
/// `let _ = results`）
fn emit_match_bare(f: &mut Function, sp: u32, slot: u16, name: u32, dst: u16, fidx: u32) {
    let src = SlotAddr::Static(slot);
    let dst_a = SlotAddr::Static(dst);
    f.instruction(&I::Block(BlockType::Empty));
    f.instruction(&I::Block(BlockType::Empty));
    tag_is(f, sp, &src, tags::INT);
    f.instruction(&I::I32Eqz);
    f.instruction(&I::BrIf(0)); // 非 Int → 跳出内层块落到 slow
                                // fast：tag@0 + payload@8 直拷（栈序 [dst, src, load, store] ×2）
    for off in [0u64, 8] {
        emit_addr(f, sp, &dst_a);
        emit_addr(f, sp, &src);
        f.instruction(&I::I64Load(memarg(off)));
        f.instruction(&I::I64Store(memarg(off)));
    }
    f.instruction(&I::Br(1)); // fast 完成 → 跳出外层块
    f.instruction(&I::End); // 内层块结束 → slow 落点
    call_helper(f, None, fidx, &[slot as i64, name as i64, dst as i64]);
    f.instruction(&I::Drop); // 返回值 0：无栈效应，忽略
    f.instruction(&I::End); // 外层块结束
}

// ── 结构化控制流：loop 重入块法 ──
//
// 字节码 Jump/JumpIfFalse 等目标任意，wasm 要求结构化。骨架：
//
//   loop $dispatch              ;; 重入分发点（后向跳转经此回来）
//     block $G_{t_{k-1}}        ;; 目标块阶梯：每个跳转目标 t 一个 $G_t，
//       …                       ;; $G_t 的 End 恰在 code_t 之前——br $G_t
//         block $G_{t_0}        ;; 落点 = code_t
//           br_table            ;; 分发：pc ∈ targets → 出对应块落到 code_t
//         end
//         code_{t_0} … code_{t_1-1}
//       end
//       code_{t_1} …
//     end
//     code_{t_{k-1}} … 末尾（恒以 Ret/RetErr 收口）
//   end
//
// - 前向跳转（t > pc）：`br $G_t`（深度 = nest-1-#{u∈targets: u≥t}，nest 为
//   该位点开放块总数）；直线落进 $G_t 的代码段也是天然 fall-through
// - 后向跳转（t ≤ pc）：`pc = t; br $dispatch` 重入分发点，br_table 路由
// - 函数入口：pc 局部零值 = 0，targets 强制含 0 → br_table 路由进 code_0
// - 分支协议 helper（br_pack (码<<48)|新sp）与 gen_branch 逐码 dispatch 对齐
//   lower.rs gen_branch

/// 跳转目标 fail 动作：Go(t) = 跳目标块；Ret0 = 不可达路径兜底（返回 status 0）
#[derive(Clone, Copy)]
enum Fail {
    Go(u32),
    Ret0,
}

/// 生成跳转到目标 pc 的指令序列（nest = Br 位点的开放块总数）
fn emit_branch(f: &mut Function, nest: u32, pc: usize, t: u32, targets: &[u32]) {
    let t = t as usize;
    if t > pc {
        // 前向：深度 = nest - 1 - #{u ∈ targets: u ≥ t}（$G_t 之上的开放块）
        let ge = targets.iter().filter(|&&u| (u as usize) >= t).count() as u32;
        f.instruction(&I::Br(nest - 1 - ge));
    } else {
        // 后向：重入分发点（pc 是 i32 局部，见 emit_fn）
        f.instruction(&I::I32Const(t as i32));
        f.instruction(&I::LocalSet(PC_LOCAL));
        f.instruction(&I::Br(nest - 1));
    }
}

fn emit_fail(f: &mut Function, nest: u32, pc: usize, targets: &[u32], fail: Fail) {
    match fail {
        Fail::Go(t) => emit_branch(f, nest, pc, t, targets),
        Fail::Ret0 => {
            f.instruction(&I::I32Const(0));
            f.instruction(&I::Return);
        }
    }
}

/// 分支协议 helper 结果 dispatch（res = (码<<48)|新sp；对齐 lower.rs gen_branch）：
/// 0=继续（sp=新sp）1=跳 fail1 2=跳 fail2 3=Panic(status 3) 4=Exit(status 2)
fn gen_branch(
    f: &mut Function,
    sp: u32,
    res: u32,
    res2: u32,
    nest: u32,
    pc: usize,
    targets: &[u32],
    fail1: Fail,
    fail2: Fail,
) {
    f.instruction(&I::LocalSet(res));
    f.instruction(&I::LocalGet(res));
    f.instruction(&I::I64Const(0x0000_FFFF_FFFF_FFFF));
    f.instruction(&I::I64And);
    f.instruction(&I::LocalSet(res2)); // 新 sp
    f.instruction(&I::LocalGet(res));
    f.instruction(&I::I64Const(48));
    f.instruction(&I::I64ShrS);
    f.instruction(&I::LocalSet(res)); // 码
                                      // 码 == 0 → sp = 新 sp，继续（Br(0) 退出本 If → 直线落到下条）
    f.instruction(&I::LocalGet(res));
    f.instruction(&I::I64Eqz);
    f.instruction(&I::If(BlockType::Empty));
    f.instruction(&I::LocalGet(res2));
    f.instruction(&I::LocalSet(sp));
    f.instruction(&I::Br(0));
    f.instruction(&I::Else);
    // 码 == 1 → fail1
    f.instruction(&I::LocalGet(res));
    f.instruction(&I::I64Const(1));
    f.instruction(&I::I64Eq);
    f.instruction(&I::If(BlockType::Empty));
    emit_fail(f, nest + 2, pc, targets, fail1);
    f.instruction(&I::Else);
    // 码 == 2 → fail2
    f.instruction(&I::LocalGet(res));
    f.instruction(&I::I64Const(2));
    f.instruction(&I::I64Eq);
    f.instruction(&I::If(BlockType::Empty));
    emit_fail(f, nest + 3, pc, targets, fail2);
    f.instruction(&I::Else);
    // 码 == 3 → abort 收尾 status 3（Panic）；码 == 4 → abort 收尾 status 2（Exit）
    f.instruction(&I::LocalGet(res));
    f.instruction(&I::I64Const(3));
    f.instruction(&I::I64Eq);
    f.instruction(&I::If(BlockType::Empty));
    abort_return(f, sp, 3);
    f.instruction(&I::Else);
    abort_return(f, sp, 2);
    f.instruction(&I::End);
    f.instruction(&I::End);
    f.instruction(&I::End);
    f.instruction(&I::End);
}

// ── 单函数 emit ──

/// 单个 code object → wasm 函数体（loop 重入块法骨架 + 逐指令 lowering；
/// locals: [sp: i64, res: i64, res2: i64, pc: i32, st: i32, fbc: i32]）
fn emit_fn(obj: &CodeObj, ctx: &ModCtx, tids: &[Option<u32>]) -> Result<Function, String> {
    if !matches!(obj.code.last(), Some(Instr::Ret | Instr::RetErr)) {
        return Err("wasm：code object 末尾缺少 Ret".into());
    }
    let mut f = Function::new(vec![
        (1, ValType::I64),
        (2, ValType::I64),
        (1, ValType::I32),
        (3, ValType::I32),
    ]);
    let sp: u32 = 1; // local 0 = fb（参数）；1 = sp；2 = res；3 = res2；4 = pc
    let res: u32 = 2;
    let res2: u32 = 3;
    let binop_idx = hidx(h::BINOP);

    // 跳转目标表（升序去重；强制含 0 作入口分发落点）
    let mut targets: Vec<u32> = vec![0];
    for instr in &obj.code {
        let t = match instr {
            Instr::Jump(t) | Instr::OrJump(t) | Instr::OrElseJump(t) | Instr::AndJump(t) => {
                Some(*t)
            }
            Instr::JumpIfFalse { target, .. } => Some(*target),
            Instr::Question { epilogue, .. } => Some(*epilogue),
            Instr::GuardPayload { fail, .. } => Some(*fail),
            Instr::MatchVariant { fail, .. }
            | Instr::MatchLiteral { fail, .. }
            | Instr::MatchTuple { fail, .. } => Some(*fail),
            Instr::IterNext { done, .. } => Some(*done),
            _ => None,
        };
        if let Some(t) = t {
            targets.push(t);
        }
    }
    targets.sort_unstable();
    targets.dedup();

    // sp = n_locals * VSZ（局部槽 = 参数 + 编译期分配槽，driver 清零即 Unit）
    f.instruction(&I::I64Const(obj.n_locals as i64 * VSZ));
    f.instruction(&I::LocalSet(sp));

    // ── 骨架 ──
    let mut nest: u32 = 0; // 当前开放块计数（含 $dispatch）
    f.instruction(&I::Loop(BlockType::Empty)); // $dispatch
    nest += 1;
    for &t in targets.iter().rev() {
        let _ = t; // 目标块阶梯：外层 = 最大目标，内层 = 最小目标（= 0）
        f.instruction(&I::Block(BlockType::Empty));
        nest += 1;
    }
    // 分发点：pc ∈ targets → 比较阶梯路由（不能用 br_table：其操作数是
    // 标签索引而非匹配值，pc=12 会索引越界走 default 错落 code_0 —— 唯一
    // 能碰巧工作的是 pc<targets.len() 的值）。br_if j 从 $G 内层退出 j+1
    // 个块 → 落点 code_{targets[j]}；兜底 br 0 → code_{t_0}
    for (j, &t) in targets.iter().enumerate() {
        f.instruction(&I::LocalGet(PC_LOCAL));
        f.instruction(&I::I32Const(t as i32));
        f.instruction(&I::I32Eq);
        f.instruction(&I::BrIf(j as u32));
    }
    f.instruction(&I::Br(0));
    f.instruction(&I::End); // $G_{t_0} 收口 → 落点 code_{t_0}
    nest -= 1;

    let len = obj.code.len();
    for w in 0..targets.len() {
        let t_start = targets[w] as usize;
        let t_end = targets.get(w + 1).map_or(len, |&x| x as usize);
        for p in t_start..t_end {
            emit_instr(
                &mut f, obj, ctx, tids, p, sp, res, res2, nest, &targets, binop_idx,
            )?;
        }
        if w + 1 < targets.len() {
            f.instruction(&I::End); // $G_{t_{w+1}} 收口 → 落点 code_{t_{w+1}}
            nest -= 1;
        }
    }
    f.instruction(&I::End); // $dispatch
    nest -= 1;
    // spec 验证算法中 end 后的外层上下文一律按可达验证（可能有 br 指向该
    // label），而 $dispatch 永不从尾部掉出——所有路径经分支协议 return；
    // 补一条 unreachable 让函数 End 的 i32 结果通过验证（运行时不可达）
    f.instruction(&I::Unreachable);
    debug_assert_eq!(nest, 0);
    f.instruction(&I::End); // 函数体
    Ok(f)
}

/// 单条指令 lowering（pc = p；nest = 该位点开放块数；跳转目标查 targets）
#[allow(clippy::too_many_arguments)]
fn emit_instr(
    f: &mut Function,
    obj: &CodeObj,
    ctx: &ModCtx,
    tids: &[Option<u32>],
    p: usize,
    sp: u32,
    res: u32,
    res2: u32,
    nest: u32,
    targets: &[u32],
    binop_idx: u32,
) -> Result<(), String> {
    let consts = ctx.consts;
    let instr = &obj.code[p];
    let tid_of = |i: usize| -> Result<u32, String> {
        tids[i].ok_or_else(|| format!("指令下标 {i} 缺共享池表（内部错误）"))
    };
    match instr {
        Instr::PushConst(c) => {
            let idx = *c;
            match &consts[idx as usize] {
                Const::Str(_) | Const::Name(_) => {
                    call_helper(f, Some(sp), hidx(h::PUSH_CONST), &[idx as i64]);
                    protocol(f, sp, res);
                }
                // Bool 载荷仅 1 字节有定义（repr(u64) 枚举的填充字节未定），
                // 位拷贝走线性内存 0 号区镜像（对齐 native copy_val 语义）
                Const::Bool(_) => {
                    copy_val(f, sp, &SlotAddr::Abs(idx * VSZ as u32), &SlotAddr::Dyn(0));
                    bump_sp(f, sp, VSZ);
                }
                // Int/Float/Duration 载荷全 8 字节有定义 → tag/payload 双内联
                _ => {
                    let (tag, payload) = const_bits(&consts[idx as usize]);
                    store_addr(f, sp, &SlotAddr::Dyn(0), 0, &I::I64Const(tag));
                    store_addr(f, sp, &SlotAddr::Dyn(0), 8, &I::I64Const(payload));
                    bump_sp(f, sp, VSZ);
                }
            }
        }
        Instr::PushUnit => {
            store_addr(f, sp, &SlotAddr::Dyn(0), 0, &I::I64Const(0));
            store_addr(f, sp, &SlotAddr::Dyn(0), 8, &I::I64Const(0));
            bump_sp(f, sp, VSZ);
        }
        Instr::MatchBare { slot, name, dst } => {
            emit_match_bare(f, sp, *slot, *name, *dst, hidx(h::MATCH_BARE));
        }
        Instr::PushLocal(s) => {
            copy_val(f, sp, &SlotAddr::Static(*s), &SlotAddr::Dyn(0));
            bump_sp(f, sp, VSZ);
        }
        Instr::StoreLocal(s) => {
            copy_val(f, sp, &SlotAddr::Dyn(-VSZ), &SlotAddr::Static(*s));
            bump_sp(f, sp, -VSZ);
        }
        Instr::Pop => bump_sp(f, sp, -VSZ),
        Instr::Dup => {
            copy_val(f, sp, &SlotAddr::Dyn(-VSZ), &SlotAddr::Dyn(0));
            bump_sp(f, sp, VSZ);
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
            int_binop(
                f,
                sp,
                res,
                &SlotAddr::Dyn(-2 * VSZ),
                &SlotAddr::Dyn(-VSZ),
                op,
                binop_idx,
            );
        }
        Instr::Neg => {
            // 单操作数 Int 快路径 + h_neg 回退（结构同 int_binop）
            f.instruction(&I::Block(BlockType::Empty));
            f.instruction(&I::Block(BlockType::Empty));
            tag_is(f, sp, &SlotAddr::Dyn(-VSZ), tags::INT);
            f.instruction(&I::I32Eqz);
            f.instruction(&I::BrIf(0)); // 非 Int → slow
                                        // fast：0 - payload = 取负，写回槽位
            f.instruction(&I::I64Const(0));
            load64(f, sp, &SlotAddr::Dyn(-VSZ), 8);
            f.instruction(&I::I64Sub);
            store_tag_payload(f, sp, res, &SlotAddr::Dyn(-VSZ));
            f.instruction(&I::Br(1));
            f.instruction(&I::End);
            call_helper(f, Some(sp), hidx(h::NEG), &[]);
            protocol(f, sp, res);
            f.instruction(&I::End);
        }
        Instr::Not => {
            // C5 批：逻辑非。Bool 快路径 payload xor 1 写回（净栈效应 0，同 Neg）；
            // 非 Bool → h_not（文案对齐 interp/vm）
            f.instruction(&I::Block(BlockType::Empty));
            f.instruction(&I::Block(BlockType::Empty));
            tag_is(f, sp, &SlotAddr::Dyn(-VSZ), tags::BOOL);
            f.instruction(&I::I32Eqz);
            f.instruction(&I::BrIf(0)); // 非 Bool → slow
                                        // fast：payload xor 1 写回槽位（tag 保持 BOOL）
            load64(f, sp, &SlotAddr::Dyn(-VSZ), 8);
            f.instruction(&I::I64Const(1));
            f.instruction(&I::I64Xor);
            f.instruction(&I::LocalSet(res));
            store_addr(
                f,
                sp,
                &SlotAddr::Dyn(-VSZ),
                0,
                &I::I64Const(tags::BOOL as i64),
            );
            store_addr(f, sp, &SlotAddr::Dyn(-VSZ), 8, &I::LocalGet(res));
            f.instruction(&I::Br(1));
            f.instruction(&I::End);
            call_helper(f, Some(sp), hidx(h::NOT), &[]);
            protocol(f, sp, res);
            f.instruction(&I::End);
        }
        Instr::Cmp(k) => {
            // 双 INT 快路径 + h_binop(4+k) 慢路径（h_binop 复用同一 helper）
            cmp_inner(f, sp, res, *k, binop_idx);
        }
        Instr::Jump(t) => emit_branch(f, nest, p, *t, targets),
        Instr::JumpIfFalse { target, kind } => {
            // Bool 快路径内联：false → 跳 target；true → 直线继续；非 Bool → h_jif
            f.instruction(&I::Block(BlockType::Empty)); // $done
            f.instruction(&I::Block(BlockType::Empty)); // $slow
            tag_is(f, sp, &SlotAddr::Dyn(-VSZ), tags::BOOL);
            f.instruction(&I::I32Eqz);
            f.instruction(&I::BrIf(0)); // 非 Bool → slow
                                        // fast：先取载荷（addr 依赖未动的 sp）→ 弹 → 按 false/true 分流
            load64(f, sp, &SlotAddr::Dyn(-VSZ), 8);
            bump_sp(f, sp, -VSZ);
            f.instruction(&I::I64Eqz); // 1 = false
            f.instruction(&I::If(BlockType::Empty));
            emit_branch(f, nest + 3, p, *target, targets); // false → 目标
            f.instruction(&I::Else);
            f.instruction(&I::Br(2)); // true → 退出 $done（If=0, $slow=1, $done=2）
            f.instruction(&I::End);
            f.instruction(&I::End); // $slow 收口 → slow 落点
            call_helper(f, Some(sp), hidx(h::JIF), &[*kind as i64]);
            protocol(f, sp, res);
            f.instruction(&I::End); // $done
        }
        Instr::OrJump(t) | Instr::AndJump(t) => {
            let hc = if matches!(instr, Instr::OrJump(_)) {
                h::OR_JUMP
            } else {
                h::AND_JUMP
            };
            call_helper(f, Some(sp), hidx(hc), &[]);
            gen_branch(
                f,
                sp,
                res,
                res2,
                nest,
                p,
                targets,
                Fail::Go(*t),
                Fail::Go(*t),
            );
        }
        Instr::OrElseJump(t) => {
            // 决策 #4：orelse Option 回退（Some→载荷跳 / None→弹出继续）
            call_helper(f, Some(sp), hidx(h::ORELSE_JUMP), &[]);
            gen_branch(
                f,
                sp,
                res,
                res2,
                nest,
                p,
                targets,
                Fail::Go(*t),
                Fail::Go(*t),
            );
        }
        Instr::Question { err_slot, epilogue } => {
            call_helper(f, Some(sp), hidx(h::QUESTION), &[*err_slot as i64]);
            gen_branch(
                f,
                sp,
                res,
                res2,
                nest,
                p,
                targets,
                Fail::Go(*epilogue),
                Fail::Go(*epilogue),
            );
        }
        Instr::GuardPayload { slot, fail } => {
            call_helper(f, Some(sp), hidx(h::GUARD), &[*slot as i64]);
            gen_branch(
                f,
                sp,
                res,
                res2,
                nest,
                p,
                targets,
                Fail::Go(*fail),
                Fail::Go(*fail),
            );
        }
        Instr::CheckInt(c) => {
            // 码 1/2 按构造不可达（helper 只返 0 或 3）→ Ret0 兜底
            call_helper(f, Some(sp), hidx(h::CHECK_INT), &[*c as i64]);
            gen_branch(f, sp, res, res2, nest, p, targets, Fail::Ret0, Fail::Ret0);
        }
        Instr::MakeRange { inclusive } => {
            call_helper(f, Some(sp), hidx(h::MAKE_RANGE), &[*inclusive as i64]);
            protocol(f, sp, res);
        }
        Instr::IterMake => {
            call_helper(f, Some(sp), hidx(h::ITER_MAKE), &[]);
            protocol(f, sp, res);
        }
        Instr::IterNext {
            iter_slot,
            idx_slot,
            item_slot,
            done,
        } => {
            // h_iter_next(rt, fb, iter_slot, idx_slot, item_slot) 无 sp 参数
            // （槽位直读）；-3 = Panic；0 = 耗尽跳 done；1 = 继续（sp 不变）
            call_helper(
                f,
                None,
                hidx(h::ITER_NEXT),
                &[*iter_slot as i64, *idx_slot as i64, *item_slot as i64],
            );
            f.instruction(&I::LocalSet(res));
            f.instruction(&I::Block(BlockType::Empty));
            f.instruction(&I::LocalGet(res));
            f.instruction(&I::I64Const(-3));
            f.instruction(&I::I64Ne);
            f.instruction(&I::BrIf(0));
            abort_return(f, sp, 3); // -3 = Panic → abort 收尾后 status 3
            f.instruction(&I::End);
            f.instruction(&I::LocalGet(res));
            f.instruction(&I::I64Eqz); // res == 0（耗尽）→ 1
            f.instruction(&I::If(BlockType::Empty));
            emit_branch(f, nest + 1, p, *done, targets);
            f.instruction(&I::End);
        }
        Instr::Call { code, argc } => {
            // 直调（渐进 Call wasm 化，Phase 3 生态）：静态已知 code object →
            // 线性内存帧栈 bump 被调帧 + memory.copy 实参 + `call $dyad_fn_{code}`，
            // 跳过 h_call → fptrs → shim → VM 解释的 host 往返。host 侧状态
            // (rt.ret/rt.cur_idx) 由 h_direct_pre/post 保存恢复（wasm 无法算
            // host 指针）。arity 由 checker 保证（D0101，编译期拦截与 h_call
            // 运行时校验同源），不再运行时校验
            let ci = *code as usize;
            let callee = &ctx.objs[ci];
            let size = ctx.sizes[ci] as u32 * VSZ as u32; // 被调帧字节（nlocals+栈峰值）
            let np = callee.params.len() as u32;
            let nl = callee.n_locals as u32;
            // block $cont { block $ovf { 溢出守卫（帧栈越界 → Panic 文案）
            //   …正常直调序列…; br 1 } 溢出落点: PANIC_C+protocol }
            f.instruction(&I::Block(BlockType::Empty)); // $cont
            f.instruction(&I::Block(BlockType::Empty)); // $ovf
            load_frame_sp(f, ctx.meta_off);
            f.instruction(&I::I32Const(size as i32));
            f.instruction(&I::I32Add);
            f.instruction(&I::I32Const(ctx.arena_end as i32));
            f.instruction(&I::I32GtU);
            f.instruction(&I::BrIf(0)); // $frame_sp+size > 末界 → 溢出落点
                                        // 帧 bump：fbc = $frame_sp；$frame_sp += size（bump 先行，fbc 由
                                        // 重读定位，递归各层帧天然 LIFO 不重叠）
            load_frame_sp(f, ctx.meta_off);
            f.instruction(&I::LocalSet(FBC_LOCAL));
            load_frame_sp(f, ctx.meta_off);
            f.instruction(&I::I32Const(size as i32));
            f.instruction(&I::I32Add);
            f.instruction(&I::LocalSet(TMP_LOCAL));
            store_frame_sp(f, ctx.meta_off, TMP_LOCAL);
            // 局部槽清零 [np..nl)（零字节 = Unit，对齐 driver 主帧清零/VM 压帧
            // Unit 初始化；参数段 [0..argc) 由 memory.copy 覆盖）
            if nl > np {
                f.instruction(&I::LocalGet(FBC_LOCAL));
                f.instruction(&I::I32Const(np as i32 * VSZ as i32));
                f.instruction(&I::I32Add);
                f.instruction(&I::I32Const(0));
                f.instruction(&I::I32Const((nl - np) as i32 * VSZ as i32));
                f.instruction(&I::MemoryFill(0));
            }
            // 实参整块拷贝：caller 栈 [sp-argc*VSZ, sp) → 被调帧 [0, argc*VSZ)
            // （bulk memory，栈序 [dst, src, len]）
            f.instruction(&I::LocalGet(FBC_LOCAL)); // dst
            f.instruction(&I::LocalGet(0)); // src = fb + (sp - argc*VSZ)
            f.instruction(&I::LocalGet(sp));
            f.instruction(&I::I32WrapI64);
            f.instruction(&I::I32Const(-((*argc as i32) * VSZ as i32)));
            f.instruction(&I::I32Add); // sp - argc*VSZ
            f.instruction(&I::I32Add); // fb + (sp - argc*VSZ)
            f.instruction(&I::I32Const(*argc as i32 * VSZ as i32)); // len
            f.instruction(&I::MemoryCopy {
                src_mem: 0,
                dst_mem: 0,
            });
            bump_sp(f, sp, -(*argc as i64 * VSZ));
            // host 状态前置：rt.ret = fb + sp（弹参后栈顶 = 返回值落点，经 sp
            // 参数传递）、rt.cur_idx = 被调 code（h_ret 查 ret musts / join /
            // Question From 收敛用，对齐 call_buf）
            call_helper(f, Some(sp), hidx(h::DIRECT_PRE), &[*code as i64]);
            // 被调 wasm 体（协议同 main：i32 fb → i32 status；0/1 = 返回值已
            // 写 *rt.ret 落点 / 2 = Exit / 3 = Panic）
            f.instruction(&I::LocalGet(FBC_LOCAL));
            f.instruction(&I::Call(ctx.n_imports + *code));
            f.instruction(&I::LocalSet(ST_LOCAL));
            // 帧回收 + host 状态恢复（status 分派前统一做——Panic/Exit 传播
            // 路径同样需要外层帧的 rt.ret/cur_idx 完好）
            load_frame_sp(f, ctx.meta_off);
            f.instruction(&I::I32Const(size as i32));
            f.instruction(&I::I32Sub);
            f.instruction(&I::LocalSet(TMP_LOCAL));
            store_frame_sp(f, ctx.meta_off, TMP_LOCAL);
            call_helper(f, Some(sp), hidx(h::DIRECT_POST), &[]);
            // status 分派：0/1 = 返回值已在 dst=Dyn(0) → sp+VSZ；2/3 = abort
            // 收尾传播（动态 status 版 abort_return）
            f.instruction(&I::Block(BlockType::Empty)); // $done
            f.instruction(&I::Block(BlockType::Empty)); // $ab
            f.instruction(&I::LocalGet(ST_LOCAL));
            f.instruction(&I::I32Const(2));
            f.instruction(&I::I32Eq);
            f.instruction(&I::BrIf(0));
            f.instruction(&I::LocalGet(ST_LOCAL));
            f.instruction(&I::I32Const(3));
            f.instruction(&I::I32Eq);
            f.instruction(&I::BrIf(0));
            bump_sp(f, sp, VSZ); // 0/1：返回值压栈（已在弹参后的栈顶位置）
            f.instruction(&I::Br(1)); // 完成 → 跳出 $done
            f.instruction(&I::End); // $ab 收口 → abort 落点
            abort_return_dyn(f, sp, ST_LOCAL);
            f.instruction(&I::End); // $done 收口 → 正常继续
            f.instruction(&I::Br(1)); // 正常完成 → 跳出 $cont（跳过溢出落点）
            f.instruction(&I::End); // $ovf 收口 → 溢出落点
            call_helper(f, Some(sp), hidx(h::PANIC_C), &[ctx.ovf_c as i64]);
            protocol(f, sp, res);
            f.instruction(&I::End); // $cont
        }
        Instr::CallIndirect { argc, .. } => {
            let tid = tid_of(p)?;
            call_helper(
                f,
                Some(sp),
                hidx(h::CALL_VALUE),
                &[*argc as i64, tid as i64],
            );
            protocol(f, sp, res);
        }
        Instr::CallMethod { argc, .. } => {
            let tid = tid_of(p)?;
            call_helper(
                f,
                Some(sp),
                hidx(h::CALL_METHOD),
                &[*argc as i64, tid as i64],
            );
            protocol(f, sp, res);
        }
        Instr::MakeList(argc) => {
            call_helper(f, Some(sp), hidx(h::MAKE_LIST), &[*argc as i64]);
            protocol(f, sp, res);
        }
        Instr::MakeTuple(argc) => {
            call_helper(f, Some(sp), hidx(h::MAKE_TUPLE), &[*argc as i64]);
            protocol(f, sp, res);
        }
        Instr::MakeMap { .. } => {
            let tid = tid_of(p)?;
            call_helper(f, Some(sp), hidx(h::MAKE_MAP), &[tid as i64]);
            protocol(f, sp, res);
        }
        Instr::MakeStruct { name, has_pos, .. } => {
            let tid = tid_of(p)?;
            let packed = pack32(tid, *has_pos as u32);
            call_helper(f, Some(sp), hidx(h::MAKE_STRUCT), &[*name as i64, packed]);
            protocol(f, sp, res);
        }
        Instr::MakeVariant {
            enum_,
            variant,
            argc,
        } => {
            let packed = pack32(*enum_, *variant);
            call_helper(f, Some(sp), hidx(h::MAKE_VARIANT), &[packed, *argc as i64]);
            protocol(f, sp, res);
        }
        Instr::StrBuild { n_interp, .. } => {
            let tid = tid_of(p)?;
            call_helper(
                f,
                Some(sp),
                hidx(h::STR_BUILD),
                &[tid as i64, *n_interp as i64],
            );
            protocol(f, sp, res);
        }
        Instr::GetField(n) => {
            call_helper(f, Some(sp), hidx(h::GET_FIELD), &[*n as i64]);
            protocol(f, sp, res);
        }
        Instr::SetField(n) => {
            call_helper(f, Some(sp), hidx(h::SET_FIELD), &[*n as i64]);
            protocol(f, sp, res);
        }
        Instr::IndexGet => {
            call_helper(f, Some(sp), hidx(h::INDEX_GET), &[]);
            protocol(f, sp, res);
        }
        Instr::IndexSet => {
            call_helper(f, Some(sp), hidx(h::INDEX_SET), &[]);
            protocol(f, sp, res);
        }
        Instr::MatchVariant {
            slot,
            name,
            n,
            fail,
        } => {
            let packed = pack32(*n as u32, *name); // 高位 n，低位 name（对齐 native）
            call_helper(f, Some(sp), hidx(h::MATCH_VARIANT), &[*slot as i64, packed]);
            gen_branch(
                f,
                sp,
                res,
                res2,
                nest,
                p,
                targets,
                Fail::Go(*fail),
                Fail::Go(*fail),
            );
        }
        Instr::MatchLiteral { slot, lit, fail } => {
            call_helper(
                f,
                Some(sp),
                hidx(h::MATCH_LITERAL),
                &[*slot as i64, *lit as i64],
            );
            gen_branch(
                f,
                sp,
                res,
                res2,
                nest,
                p,
                targets,
                Fail::Go(*fail),
                Fail::Go(*fail),
            );
        }
        Instr::MatchTuple { slot, arity, fail } => {
            call_helper(
                f,
                Some(sp),
                hidx(h::MATCH_TUPLE),
                &[*slot as i64, *arity as i64],
            );
            gen_branch(
                f,
                sp,
                res,
                res2,
                nest,
                p,
                targets,
                Fail::Go(*fail),
                Fail::Go(*fail),
            );
        }
        Instr::PanicShow { slot, prefix } => {
            // h_panic_show(rt, fb, slot, prefix_c) 无 sp 参数（直读槽位）
            call_helper(
                f,
                None,
                hidx(h::PANIC_SHOW),
                &[*slot as i64, *prefix as i64],
            );
            protocol(f, sp, res);
        }
        Instr::PushFn(c) => {
            call_helper(f, Some(sp), hidx(h::PUSH_FN), &[*c as i64]);
            protocol(f, sp, res);
        }
        Instr::PushBare(k) => {
            call_helper(f, Some(sp), hidx(h::PUSH_BARE), &[*k as i64]);
            protocol(f, sp, res);
        }
        Instr::MakeClosure { code, .. } => {
            let tid = tid_of(p)?;
            call_helper(
                f,
                Some(sp),
                hidx(h::MAKE_CLOSURE),
                &[*code as i64, tid as i64],
            );
            protocol(f, sp, res);
        }
        Instr::Ret | Instr::RetErr => {
            // 对齐 native lower.rs（Ret/RetErr 统一走 h_ret 读栈顶 fb[sp-VSZ]）：
            // RetErr 返回 status 1（err 侧边界，call_buf/直调分派对 0/1 同为
            // 值语义「返回值已写 *rt.ret」）。注意不能用 h_ret_err——它读
            // *rt.ret（仅服务 protocol -1「helper 已写 *rt.ret」的 blk_err
            // 收尾，见 protocol()），栈式帧里 *rt.ret 是调用方落点槽，读到
            // 的是残留垃圾
            let ret_status = if matches!(instr, Instr::Ret) { 0 } else { 1 };
            call_helper(f, Some(sp), hidx(h::RET_FN), &[]);
            // res == 0 → status 0/1；否则（-2/-3，对齐 native blk_panic）→ abort 收尾 status 3
            f.instruction(&I::LocalSet(res));
            f.instruction(&I::LocalGet(res));
            f.instruction(&I::I64Eqz);
            f.instruction(&I::If(BlockType::Empty));
            f.instruction(&I::I32Const(ret_status));
            f.instruction(&I::Return);
            f.instruction(&I::Else);
            abort_return(f, sp, 3);
            f.instruction(&I::End);
            // 关键：spec 验证算法中 unreachable 不跨块边界传播——
            // `if{return}else{return} end` 之后的代码按"可达空栈"验证，
            // 函数 End 会因缺 i32 结果报错；补一条 unreachable 指令
            //（运行时永不执行：两个分支均已 return）把后续标记为不可达
            f.instruction(&I::Unreachable);
        }
        Instr::CallBuiltin { path, argc } => {
            call_helper(
                f,
                Some(sp),
                hidx(h::CALL_BUILTIN),
                &[*path as i64, *argc as i64],
            );
            protocol(f, sp, res);
        }
        Instr::Panic(c) => {
            call_helper(f, Some(sp), hidx(h::PANIC_C), &[*c as i64]);
            protocol(f, sp, res);
        }
        Instr::PushPy(c) => {
            // use py.<模块>：模块句柄入栈（宿主侧 VM py_module 承接导入）
            call_helper(f, Some(sp), hidx(h::PUSH_PY), &[*c as i64]);
            protocol(f, sp, res);
        }
        Instr::CallPy { path, argc, .. } => {
            // py 前缀调用：栈序 [pos(argc)…, named(names)…]；异常 → Err(PyError)
            // err 侧返回（protocol -1 → h_ret_err 边界收尾）
            let tid = tid_of(p)?;
            let packed = pack32(*argc as u32, *path);
            call_helper(f, Some(sp), hidx(h::CALL_PY), &[packed, tid as i64]);
            protocol(f, sp, res);
        }
        Instr::AsPy { class } => {
            // x.as[T]()：Py 句柄 isinstance 下转 / 非句柄回落方法分派
            call_helper(f, Some(sp), hidx(h::AS_PY), &[*class as i64]);
            protocol(f, sp, res);
        }
        Instr::SpawnSeq => {
            // 栈顶闭包 → 绿色线程任务（VM 调度器复用）；其他值 → Task(值)
            call_helper(f, Some(sp), hidx(h::SPAWN_SEQ), &[]);
            protocol(f, sp, res);
        }
        Instr::SpawnName => {
            // 决策 #15：栈顶 String → VM 命名槽位（下一个 spawn 消费，sp 不变）
            call_helper(f, Some(sp), hidx(h::SPAWN_NAME), &[]);
            protocol(f, sp, res);
        }
        Instr::SpawnCall { argc } => {
            // 栈 callee + argc 实参 → 绿色线程任务（参数 spawn 点求值 + 校验）
            call_helper(f, Some(sp), hidx(h::SPAWN_CALL), &[*argc as i64]);
            protocol(f, sp, res);
        }
        Instr::SelectPoll { .. } => {
            // 示例 4 / 决策 #12：tid = tables 共享池下标（行见 tables 构建）→
            // 探测就绪臂序压栈（无就绪自旋运行其他任务，对齐 vm step 语义）
            let tid = tid_of(p)?;
            call_helper(f, Some(sp), hidx(h::SELECT_POLL), &[tid as i64]);
            protocol(f, sp, res);
        }
        Instr::RegisterDefer(d) => {
            // 无栈效应（helper 恒返 0）：defer code object 归属本帧（fb 地址），
            // LIFO 于函数边界/异常收尾执行（h_ret/h_ret_err/h_abort_frame）
            call_helper(f, Some(sp), hidx(h::REGISTER_DEFER), &[*d as i64]);
            f.instruction(&I::Drop);
        }
    }
    Ok(())
}

/// Cmp 快路径包装（cmp_inline 的 fidx 已由 emit_fn 解析为 h_binop）
fn cmp_inner(f: &mut Function, sp: u32, res: u32, k: u8, binop_idx: u32) {
    let a = SlotAddr::Dyn(-2 * VSZ);
    let b = SlotAddr::Dyn(-VSZ);
    f.instruction(&I::Block(BlockType::Empty));
    f.instruction(&I::Block(BlockType::Empty));
    tag_is(f, sp, &a, tags::INT);
    tag_is(f, sp, &b, tags::INT);
    f.instruction(&I::I32And);
    f.instruction(&I::I32Eqz);
    f.instruction(&I::BrIf(0)); // 非 Int → slow
                                // fast：payload 比较 → i32 → 载荷 i64 写回槽 a（先取再弹：addr 依赖 sp）
    load64(f, sp, &a, 8);
    load64(f, sp, &b, 8);
    match k {
        0 => {
            f.instruction(&I::I64Eq);
        }
        1 => {
            f.instruction(&I::I64Ne);
        }
        _ => {
            // 序比较 = i64 有符号比较（对齐 native apply_binop 的 Int 语义）
            match k {
                2 => f.instruction(&I::I64LtS),
                3 => f.instruction(&I::I64LeS),
                4 => f.instruction(&I::I64GtS),
                _ => f.instruction(&I::I64GeS),
            };
        }
    };
    // 比较结果 i32（栈顶）→ i64 借 res 中转，再按 [addr, value] 栈序写回
    // （store_tag_payload 同款模式；store_addr 的 val 参数语义 = addr 之后压入新值）
    f.instruction(&I::I64ExtendI32U);
    f.instruction(&I::LocalSet(res));
    store_addr(f, sp, &a, 8, &I::LocalGet(res));
    store_addr(f, sp, &a, 0, &I::I64Const(tags::BOOL as i64));
    bump_sp(f, sp, -VSZ);
    f.instruction(&I::Br(1));
    f.instruction(&I::End); // slow 落点
    call_helper(f, Some(sp), binop_idx, &[4 + k as i64]);
    protocol(f, sp, res);
    f.instruction(&I::End);
}
