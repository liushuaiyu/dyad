//! 指令集与编译产物数据结构（docs/字节码指令集_v0.md §1/§3）
//!
//! v0 用 Rust `enum Instr` 的 `Vec<Instr>`（跳过手工字节编码/解码）；
//! 跳转目标为指令下标（u32）。操作数可为富载荷（Vec），压缩编码留待 profile 证明需要时再做。

use std::collections::HashMap;

use dyad_syntax::ast::{Constraint, Type};

/// 常量池条目（去重插入）
#[derive(Debug, Clone, PartialEq)]
pub enum Const {
    Int(i64),
    Float(f64),
    Str(String),
    /// 字段名 / 方法名 / 函数名 / struct 名 / 变体名 / 内建路径名
    Name(String),
    /// 微秒
    Duration(i64),
    /// 字面量模式比较用（MatchLiteral）
    Bool(bool),
}

/// 函数参数信息（must 前置条件运行时执行需要保留 AST 约束）
#[derive(Debug, Clone)]
pub struct ParamInfo {
    pub name: String,
    pub musts: Vec<Constraint>,
    /// 形参类型（http handler 装配用；闭包/defer 无类型信息为 None）
    pub ty: Option<Type>,
    /// 默认值表达式编译出的无参 code object 下标（http handler query 缺省用）
    pub default_code: Option<u32>,
}

/// 代码对象：每个函数 / 闭包 / defer 块一个
#[derive(Debug, Clone)]
pub struct CodeObj {
    /// 函数名 / "<closure>" / "<defer>"
    pub name: String,
    /// impl 方法（首参 self，调用时实参前插接收者）
    pub is_method: bool,
    /// 形参（is_method 时首项为 self）；参数先入槽位 0..n
    pub params: Vec<ParamInfo>,
    /// 槽位总数（参数 + 编译期分配的局部/临时槽）
    pub n_locals: u16,
    pub code: Vec<Instr>,
    /// 闭包捕获的槽位表（相对定义帧；仅闭包 code object）
    pub captures: Vec<u16>,
    /// 返回类型级 must 约束（RFC-0001 方案 A：后置条件，返回点执行）
    pub ret_musts: Vec<Constraint>,
    /// defer 代码块的 code object 下标
    pub defers: Vec<u32>,
    /// 名称 → 槽位（must 约束参数的运行时 mini-eval 名称解析；同名取最后一次绑定）
    pub names: HashMap<String, u16>,
    /// 函数错误类型名（`?` From 转换判据，决策 #19：Result[.., E] → E，JoinError[E] → JoinError；
    /// 闭包 / defer 块为 None）
    pub err_ty: Option<String>,
}

/// 编译产物
#[derive(Debug, Clone)]
pub struct CompiledProgram {
    /// 常量池（全程序共享）
    pub consts: Vec<Const>,
    /// code object 表（含闭包与 defer 块）
    pub code_objects: Vec<CodeObj>,
    /// main 入口 code object 下标（缺失 = 缺少 main）
    pub main: Option<u32>,
    /// 顶层具名函数：函数名 → code object 下标
    pub fns: HashMap<String, u32>,
    /// impl 方法表：类型名 → 方法名 → code object 下标
    pub methods: HashMap<String, HashMap<String, u32>>,
    /// From 收敛候选池（待办 #20）：E → 候选列表；多个 impl From[X] for E 共存，
    /// 运行时按载荷类型短名遍历匹配（None = 参数未注解/复杂类型，兜底候选）
    pub from_pool: HashMap<String, Vec<FromConv>>,
    /// struct 名 → 字段名集合（声明序）
    pub structs: HashMap<String, Vec<String>>,
    /// struct 名 → 字段名 → must 约束（构造点/赋值点运行时执行）
    pub struct_musts: HashMap<String, HashMap<String, Vec<Constraint>>>,
    /// enum 名 → 变体 → (变体名, 载荷个数, 命名字段)（字段为空 = 位置载荷，RFC-0007）
    pub enums: HashMap<String, Vec<(String, usize, Vec<String>)>>,
    /// FFI：use py.<模块> [as 别名] → (别名, 模块名)（决策 #16；VM 运行时导入）
    pub py_imports: Vec<(String, String)>,
}

/// From 收敛候选（待办 #20）：载荷类型短名（对齐 interp payload_type_name 的
/// Struct/Enum 名）+ from 方法 code object 下标
#[derive(Debug, Clone)]
pub struct FromConv {
    pub param: Option<String>,
    pub idx: u32,
}

/// 指令（栈式 + 局部槽位化；语义对齐 interp）
#[derive(Debug, Clone)]
pub enum Instr {
    // ── 常量与槽位 ──
    PushConst(u32),
    PushLocal(u16),
    /// 弹出写入槽位
    StoreLocal(u16),
    /// 顶层具名函数引用 → FnRef
    PushFn(u32),
    /// 内建空载荷变体裸引用：0=None 1=Elapsed 2=Cancelled
    PushBare(u8),
    PushUnit,
    Pop,
    Dup,

    // ── 运算 ──
    Add,
    Sub,
    Mul,
    Div,
    /// %（C5 批：取模；Int 截断取余 / Float f64 rem，h_binop 慢路径 op=10）
    Rem,
    Neg,
    /// 逻辑非（C5 批）：Bool 取反；非 Bool → Panic（文案对齐 interp/vm）
    Not,
    /// 0=Eq 1=Ne 2=Lt 3=Le 4=Gt 5=Ge
    Cmp(u8),

    // ── 控制流 ──
    Jump(u32),
    /// 弹出条件；false 跳转；非 Bool → Panic（kind 选文案：0=if 1=guard 2=while，C4 批）
    JumpIfFalse {
        target: u32,
        kind: u8,
    },
    /// 窥栈：Bool(true) 保留跳转；Bool(false) 弹出继续；否则 Panic（决策 #4 后 or 仅 Bool）
    OrJump(u32),
    /// 窥栈：Option(Some) 替换为载荷跳转；None 弹出继续；否则 Panic（决策 #4：orelse）
    OrElseJump(u32),
    /// 窥栈：Bool(false) 保留跳转；Bool(true) 弹出继续；否则 Panic
    AndJump(u32),
    /// `?`：Ok/Some 弹壳压载荷；err 侧写入 err_slot 跳 epilogue；否则 Panic
    Question {
        err_slot: u16,
        epilogue: u32,
    },
    /// guard let：err 侧跳 fail；Ok/Some 弹壳压载荷；否则 Panic
    GuardPayload {
        slot: u16,
        fail: u32,
    },
    /// 返回（err_side=false）：defers → ret musts → 值入调用者栈
    Ret,
    /// `?` 提前返回：同 Ret 但标记 err 侧（main 顶层 → 未捕获）
    RetErr,
    /// 运行时致命错误（消息取常量池）
    Panic(u32),
    /// Panic(常量前缀 + display(槽位值))：let/for 模式不匹配、match 未穷尽
    PanicShow {
        slot: u16,
        prefix: u32,
    },

    // ── FFI（决策 #16~#26）──
    /// 压入 use py.<模块> 导入的模块句柄（别名取常量池 Name）
    PushPy(u32),
    /// `x.as[T]()`：弹接收者 → isinstance 判定 → Option[T]（类短名取常量池 Name）；
    /// 非 Py 句柄接收者运行时回落普通方法分派（对齐 interp）
    AsPy {
        class: u32,
    },

    // ── 复合值 ──
    MakeList(u16),
    MakeTuple(u16),
    /// 弹 keys.len() 个值按源序配对 → Map（键来自常量池 Str 表；重复键后写覆盖）
    MakeMap {
        keys: Vec<u32>,
    },
    /// 弹 to、from → Range（终点非 Int → Panic 对齐 interp）
    MakeRange {
        inclusive: bool,
    },
    /// 区间起点 Int 校验（开区间编译：先校验起点再 Panic 开区间文案）
    CheckInt(u32),
    /// 弹 n 个命名实参值（源码序）→ struct；字段名取 fields 操作数
    /// 运行时：未知字段 → 有位置实参(has_pos) → 缺字段 三级校验 → 构造点执行字段 must
    MakeStruct {
        name: u32,
        fields: Vec<u32>,
        has_pos: bool,
    },
    /// 弹 argc 个载荷 → 枚举变体（arity 校验对齐 require_args 文案）
    MakeVariant {
        enum_: u32,
        variant: u32,
        argc: u16,
    },
    /// 弹 n_interp 个插值值 → 按 lits 字面量段拼接（display）
    StrBuild {
        lits: Vec<u32>,
        n_interp: u16,
    },
    /// 弹接收者 → 压字段值
    GetField(u32),
    /// 弹接收者（栈顶）、值（其下）→ must 校验后写入字段
    SetField(u32),
    /// 弹下标、接收者 → 压元素（List[Int] / Map[Str]）
    IndexGet,
    /// 弹下标、接收者、值（值先编译）→ List 越界校验 / Map 写入
    IndexSet,

    // ── 调用 ──
    /// 直接调用已知函数（实参已按形参序编译；参数级 must 在 callee 边界执行）
    Call {
        code: u32,
        argc: u16,
    },
    /// 间接调用 FnRef / VmClosure（names = 命名实参名常量，闭包带命名实参 → Panic）
    CallIndirect {
        argc: u16,
        names: Vec<u32>,
    },
    /// 方法分派：内建表 → impl 表（argc=位置实参个数，names=命名实参名常量；
    /// impl 方法按签名绑定；内建方法按 std.dyi 契约形参名对位（rebind_builtin_named），
    /// 无契约内建 → Panic「{name} 不支持命名实参」）
    CallMethod {
        name: u32,
        argc: u16,
        names: Vec<u32>,
    },
    /// FFI：py 模块前缀调用（path = 全点路径常量 "torch.load" 等，决策 #16）。
    /// 运行时：首段查模块句柄 → 中段 getattr 链 → 末段调用；
    /// throws 按 .dyi 声明包装 Ok（决策 #18/#19）
    CallPy {
        path: u32,
        argc: u16,
        names: Vec<u32>,
    },
    /// 内建：单段（Ok/Err/…/zip/exit）与两段（log/env/fs），按常量名分派
    CallBuiltin {
        path: u32,
        argc: u16,
    },
    /// 捕获 = 按当前帧 captures 表拷贝槽位值（快照语义不变）
    MakeClosure {
        code: u32,
        captures: Vec<u16>,
    },
    /// 顺序语义：栈顶闭包 → 立即调用（无参）→ Task(结果)；其他值 → Task(值)
    SpawnSeq,
    /// spawn 调用糖：栈 callee + argc 个实参 → 绿色线程任务（延迟执行）；Task(TaskHandle)
    SpawnCall {
        argc: u16,
    },
    /// 任务命名（决策 #15）：栈顶 String → 任务命名槽位，被下一个 SpawnSeq/
    /// SpawnCall 消费（记录进任务元数据 name，供 task.status()/concurrent.dump 观测；
    /// 不传入任务体）
    SpawnName,
    /// defer 块注册（压入本帧 defer 列表，LIFO 执行）
    RegisterDefer(u32),

    // ── select（示例 4 / 决策 #12）──
    /// select 轮询：按序探测 slots 各臂接收者就绪性
    /// （recv = 有缓冲值或已关闭；join = 任务已完成）→ 压 Int(臂序 k)；
    /// 无就绪且 has_default → 压 -1（default 臂）；无就绪且无 default →
    /// 自旋运行其他任务切片后重探（协作式阻塞等待）；无可运行任务 → Panic 死锁。
    /// interp 顺序语义对应Stmt::Select 的就绪探测 + 阻塞路径 Panic
    SelectPoll {
        slots: Vec<u16>,
        has_default: bool,
    },

    // ── match / 模式 ──
    /// 读槽位；变体名匹配且载荷数=n → 压 n 个载荷；否则跳 fail
    MatchVariant {
        slot: u16,
        name: u32,
        n: u16,
        fail: u32,
    },
    /// 裸 Ident：空载荷变体同名 → 变体匹配（不绑定）；否则绑定值到 dst
    MatchBare {
        slot: u16,
        name: u32,
        dst: u16,
    },
    /// 字面量模式（类型匹配相等，对齐 interp match_pattern Literal）
    MatchLiteral {
        slot: u16,
        lit: u32,
        fail: u32,
    },
    /// 元组模式：类型与元数匹配 → 压 arity 个元素；否则跳 fail
    MatchTuple {
        slot: u16,
        arity: u16,
        fail: u32,
    },

    // ── 迭代（for 消除）──
    /// 弹可迭代值（List 快照 / Range 物化）→ 压快照 List
    IterMake,
    /// 读槽位迭代器：有下一项 → 写 item_slot、idx+1 继续；耗尽 → 跳 done
    IterNext {
        iter_slot: u16,
        idx_slot: u16,
        item_slot: u16,
        done: u32,
    },
}
