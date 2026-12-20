//! 值模型：Dyad 运行时数据的 Rust 表示
//!
//! v0 顺序语义说明：
//! - `spawn` 立即求值任务体，`Task` 直接持有已完成的结果（绿色线程调度待 Phase 2）
//! - List / Map / Struct 内部用 `Rc<RefCell>` 共享，`push` 等操作作用于共享底层数据
//! - Result / Option / JoinError 统一表示为 `EnumVariant`（与用户声明的 enum 同构）

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

/// Map 键（RFC-0015）：支持 String/Int/Bool/Float 标量键，BTreeMap 确定性升序
#[derive(Debug, Clone)]
pub enum MapKey {
    Str(String),
    Int(i64),
    Bool(bool),
    Float(f64),
}

impl MapKey {
    pub fn from_value(v: &Value) -> Result<MapKey, String> {
        match v {
            Value::Str(s) => Ok(MapKey::Str(s.clone())),
            Value::Int(n) => Ok(MapKey::Int(*n)),
            Value::Bool(b) => Ok(MapKey::Bool(*b)),
            Value::Float(f) => Ok(MapKey::Float(if *f == 0.0 { 0.0 } else { *f })),
            other => Err(format!(
                "Map 键仅支持 String/Int/Bool/Float，得到 {}",
                display(other)
            )),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            MapKey::Str(s) => Value::Str(s.clone()),
            MapKey::Int(n) => Value::Int(*n),
            MapKey::Bool(b) => Value::Bool(*b),
            MapKey::Float(f) => Value::Float(*f),
        }
    }

    pub fn display_key(&self) -> String {
        match self {
            MapKey::Str(s) => s.clone(),
            MapKey::Int(n) => n.to_string(),
            MapKey::Bool(b) => b.to_string(),
            MapKey::Float(f) => f.to_string(),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            MapKey::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn rank(&self) -> u8 {
        match self {
            MapKey::Str(_) => 0,
            MapKey::Int(_) => 1,
            MapKey::Bool(_) => 2,
            MapKey::Float(_) => 3,
        }
    }
}

impl PartialEq for MapKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (MapKey::Str(a), MapKey::Str(b)) => a == b,
            (MapKey::Int(a), MapKey::Int(b)) => a == b,
            (MapKey::Bool(a), MapKey::Bool(b)) => a == b,
            (MapKey::Float(a), MapKey::Float(b)) => a.total_cmp(b) == Ordering::Equal,
            _ => false,
        }
    }
}
impl Eq for MapKey {}

impl PartialOrd for MapKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for MapKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let r = self.rank().cmp(&other.rank());
        if r != Ordering::Equal {
            return r;
        }
        match (self, other) {
            (MapKey::Str(a), MapKey::Str(b)) => a.cmp(b),
            (MapKey::Int(a), MapKey::Int(b)) => a.cmp(b),
            (MapKey::Bool(a), MapKey::Bool(b)) => a.cmp(b),
            (MapKey::Float(a), MapKey::Float(b)) => a.total_cmp(b),
            _ => Ordering::Equal,
        }
    }
}

use dyad_syntax::ast::Block;

thread_local! {
    /// RFC-0007：enum 变体命名字段表（enum 名, 变体名）→ 字段名（空 = 位置载荷）
    static ENUM_FIELD_NAMES: RefCell<HashMap<(String, String), Vec<String>>> =
        RefCell::new(HashMap::new());
    /// RFC-0016：struct 形状驻留表（类型名, 升序字段名）→ 共享形状
    static STRUCT_SHAPES: RefCell<HashMap<(String, Vec<String>), Rc<StructShape>>> =
        RefCell::new(HashMap::new());
}

/// RFC-0016：struct 类型形状（字段名表 + 名→下标），跨实例共享驻留
#[derive(Debug)]
pub struct StructShape {
    pub name: String,
    /// 按字段名字典序排列，与实例 `values` 下标一一对应
    pub fields: Vec<String>,
    index: HashMap<String, usize>,
}

impl StructShape {
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }
}

/// RFC-0016：struct 实例紧凑存储（共享形状 + 按形状顺序的字段值数组）
#[derive(Debug)]
pub struct StructInst {
    pub shape: Rc<StructShape>,
    pub values: Box<[Value]>,
}

impl StructInst {
    pub fn name(&self) -> &str {
        &self.shape.name
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.shape
            .field_index(name)
            .and_then(|i| self.values.get(i))
    }

    pub fn get_cloned(&self, name: &str) -> Option<Value> {
        self.get(name).cloned()
    }

    pub fn set(&mut self, name: &str, value: Value) -> bool {
        if let Some(i) = self.shape.field_index(name) {
            if let Some(slot) = self.values.get_mut(i) {
                *slot = value;
                return true;
            }
        }
        false
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.shape
            .fields
            .iter()
            .map(|s| s.as_str())
            .zip(self.values.iter())
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }
}

fn intern_struct_shape(name: &str, mut fields: Vec<String>) -> Rc<StructShape> {
    fields.sort();
    fields.dedup();
    let key = (name.to_string(), fields);
    STRUCT_SHAPES.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(s) = cache.get(&key) {
            return s.clone();
        }
        let mut index = HashMap::with_capacity(key.1.len());
        for (i, n) in key.1.iter().enumerate() {
            index.insert(n.clone(), i);
        }
        let shape = Rc::new(StructShape {
            name: key.0.clone(),
            fields: key.1.clone(),
            index,
        });
        cache.insert(key, shape.clone());
        shape
    })
}

/// 登记 enum 变体字段名，供 [`display`] 输出 `V(field: value)`（RFC-0007）
pub fn register_enum_fields(enum_name: &str, variant: &str, fields: &[String]) {
    ENUM_FIELD_NAMES.with(|m| {
        m.borrow_mut().insert(
            (enum_name.to_string(), variant.to_string()),
            fields.to_vec(),
        );
    });
}

/// 运行时值
///
/// 布局契约（RFC-0004 native 后端，2026-11-12）：`#[repr(u64)]` + 显式判别值
/// 保证 tag（u64）位于偏移 0、载荷位于偏移 8（全部载荷类型对齐 ≤8）。
/// dyad-native 的内联 Int/Bool 快路径按此读取 tag/payload；`NativeBackend::new`
/// 启动时用探针校验布局，不符则拒绝启用 native 后端。语义与之前完全一致。
#[derive(Debug, Clone)]
#[repr(u64)]
pub enum Value {
    Unit = 0,
    Int(i64) = 1,
    Float(f64) = 2,
    Bool(bool) = 3,
    Str(String) = 4,
    /// 微秒
    Duration(i64) = 5,
    List(Rc<RefCell<Vec<Value>>>) = 6,
    /// RFC-0015：标量键 Map（String/Int/Bool/Float），BTreeMap 确定性升序
    Map(Rc<RefCell<BTreeMap<MapKey, Value>>>) = 7,
    Tuple(Vec<Value>) = 8,
    /// from, to, inclusive（开区间 to=None 运行时不支持，求值时报错）
    Range(i64, i64, bool) = 9,
    /// 结构体（RFC-0016）：共享形状驻留 + 紧凑字段数组，单指针 8B 载荷
    Struct(Rc<RefCell<StructInst>>) = 10,
    /// 枚举变体（含内建 Result/Option/JoinError）：整块装箱，避免 80B Value 撑大
    EnumVariant(Rc<EnumVariantVal>) = 11,
    Closure(Rc<ClosureVal>) = 12,
    /// 字节码 VM 闭包（dyad-vm 专用：code object 下标 + 捕获快照；解释器不构造）
    VmClosure(Rc<VmClosureVal>) = 13,
    /// 顶层具名函数的引用（可传递、可调用）
    FnRef(String) = 14,
    /// 顺序语义：任务已求值完成，直接持有结果
    Task(Box<Value>) = 15,
    Semaphore(i32) = 16,
    Permit = 17,
    /// Python FFI 不透明句柄（决策 #18）：use py.<模块> 导入的模块 / 类 / 对象
    /// （Rc 包装：pyo3 0.27 的 Py<T> 无条件 Clone 已移除，克隆走引用计数）
    PyHandle(std::rc::Rc<pyo3::Py<pyo3::PyAny>>) = 18,
    /// http server（v1 仅 interp 后端，docs/标准库_v1.md §4；vm/wasm/native 遇到 → 明确错误）
    HttpServer(Rc<RefCell<HttpServerState>>) = 19,
    /// http client 响应（§4.4，interp/vm 双后端共享 helper；构造后不可变）
    HttpResponse(Rc<HttpResponseState>) = 20,
    /// Channel[T]（示例 4 / 决策 #12）：共享底层状态，send/recv/close 作用于同一通道
    Channel(Rc<RefCell<ChannelState>>) = 21,
    /// Mutex[T]（决策 #13）：共享底层状态，lock/unlock 作用于同一把锁
    Mutex(Rc<RefCell<MutexState>>) = 22,
    /// MutexGuard[T]（Mutex.lock 返回；unlock 释放；`.v` 直取内值）
    MutexGuard(Rc<RefCell<MutexState>>) = 23,
    /// http 请求头（RFC-0010）：保序、保留重复，名字保留原始大小写；
    /// 仅由 interp 的 http server 装配产生
    Headers(Rc<Vec<(String, String)>>) = 24,
    /// RFC-0014：f32 紧凑向量（typed array；数值热路径存储减半）
    Float32Array(Rc<RefCell<Vec<f32>>>) = 25,
    /// RFC-0017：字节序列（CRC32/varint/位域载体；0..=255 u8）
    Bytes(Rc<RefCell<Vec<u8>>>) = 26,
}

/// http server 运行时状态：监听地址 + 注入 state + 已注册路由
/// （路由 = (method, 路径模式, handler 值)；装配语义见标准库_v1.md §4.1）
#[derive(Debug)]
pub struct HttpServerState {
    /// 构造时传入的 addr（形如 ":8000"；":0" → OS 分配端口，实际端口由 interp 记录）
    pub addr: String,
    /// Server(addr, state) 注入的 state 值（handler 的 state 形参）
    pub state: Value,
    /// 已注册路由：method（GET/POST/PUT/DELETE）、路径模式（":name" 为路径参数）、handler
    pub routes: Vec<(String, String, Value)>,
}

/// http client 响应状态（§4.4）：状态码 + 原始响应体；
/// status()/body()/json() 为只读访问器
#[derive(Debug)]
pub struct HttpResponseState {
    pub status: u16,
    pub body: String,
}

/// Channel 运行时状态（示例 4 / 决策 #12 双模式）：
/// cap≥1 缓冲队列；cap=0 rendezvous（无缓冲握手，`recv_waiting` 记录在途接收数）。
/// interp 顺序语义下会阻塞的操作（满发送/空接收/cap=0 握手）报 Panic；
/// vm 绿色线程调度通过自旋等待实现真实阻塞/唤醒。
#[derive(Debug)]
pub struct ChannelState {
    pub cap: usize,
    pub buf: std::collections::VecDeque<Value>,
    pub closed: bool,
    /// rendezvous：等待接收的 recv 数（发送点据此直接握手交付）
    pub recv_waiting: usize,
    /// vm 停车等待本通道的任务 id（send 满 / recv 空停车；通道变更时唤醒）
    pub waiting: Vec<usize>,
}

impl ChannelState {
    pub fn new(cap: i64) -> Self {
        ChannelState {
            cap: cap.max(0) as usize,
            buf: std::collections::VecDeque::new(),
            closed: false,
            recv_waiting: 0,
            waiting: Vec::new(),
        }
    }

    /// recv 就绪：有缓冲值，或已关闭（关闭后 recv 立即返回 ChannelClosed）
    pub fn recv_ready(&self) -> bool {
        !self.buf.is_empty() || self.closed
    }
}

/// Mutex 持有者（决策 #13 自死锁检测判据）：main 上下文 / 绿色线程任务 id
#[derive(Debug, Clone, PartialEq)]
pub enum MutexHolder {
    Main,
    Task(usize),
}

/// Mutex 运行时状态（决策 #13 guard 模式）：
/// `holder = Some(_)` 即已锁定；vm 停车等待本锁的任务 id 记录在 `waiting`
/// （unlock 时唤醒，对齐 ChannelState.waiting 惯例）。
#[derive(Debug)]
pub struct MutexState {
    pub value: Value,
    pub holder: Option<MutexHolder>,
    /// vm：停车等待本锁的任务 id（unlock 后重跑 lock 指令重探）
    pub waiting: Vec<usize>,
}

/// native 后端内联快路径使用的 tag 常量（与 Value 显式判别值一一对应）
pub mod tags {
    pub const UNIT: u64 = 0;
    pub const INT: u64 = 1;
    pub const FLOAT: u64 = 2;
    pub const BOOL: u64 = 3;
    pub const STR: u64 = 4;
    pub const DURATION: u64 = 5;
    pub const LIST: u64 = 6;
    pub const MAP: u64 = 7;
    pub const TUPLE: u64 = 8;
    pub const RANGE: u64 = 9;
    pub const STRUCT: u64 = 10;
    pub const ENUM_VARIANT: u64 = 11;
    pub const CLOSURE: u64 = 12;
    pub const VM_CLOSURE: u64 = 13;
    pub const FN_REF: u64 = 14;
    pub const TASK: u64 = 15;
    pub const SEMAPHORE: u64 = 16;
    pub const PERMIT: u64 = 17;
    pub const PY_HANDLE: u64 = 18;
    pub const HTTP_SERVER: u64 = 19;
    pub const HTTP_RESPONSE: u64 = 20;
    pub const CHANNEL: u64 = 21;
    pub const MUTEX: u64 = 22;
    pub const MUTEX_GUARD: u64 = 23;
    pub const HEADERS: u64 = 24;
}

/// 闭包：参数 + 单表达式体 + 定义时的作用域快照（仅可捕获不可变绑定，快照共享 Rc）
#[derive(Debug)]
pub struct ClosureVal {
    pub params: Vec<String>,
    pub body: Block,
    pub env: Vec<HashMap<String, Value>>,
}

/// VM 闭包：定义处 code object 下标 + 捕获值快照（槽位序）
#[derive(Debug)]
pub struct VmClosureVal {
    pub code_idx: u32,
    pub captures: Vec<Value>,
}

/// 枚举变体装箱载荷（P0 内存瘦身：Value 枚举最大载荷压到 24B → Value 32B）
#[derive(Debug)]
pub struct EnumVariantVal {
    pub enum_name: String,
    pub variant: String,
    pub payload: Vec<Value>,
}

impl Value {
    /// 枚举变体统一构造（装箱）
    pub fn enum_variant(
        enum_name: impl Into<String>,
        variant: impl Into<String>,
        payload: Vec<Value>,
    ) -> Value {
        Value::EnumVariant(Rc::new(EnumVariantVal {
            enum_name: enum_name.into(),
            variant: variant.into(),
            payload,
        }))
    }

    /// 结构体统一构造（RFC-0016：按字段名排序对齐驻留形状）
    pub fn struct_val(name: impl Into<String>, fields: HashMap<String, Value>) -> Value {
        let name = name.into();
        let mut names: Vec<String> = fields.keys().cloned().collect();
        names.sort();
        let shape = intern_struct_shape(&name, names.clone());
        let mut fields = fields;
        let mut values = Vec::with_capacity(names.len());
        for n in &names {
            values.push(fields.remove(n).expect("字段名来自 HashMap keys"));
        }
        Value::struct_with(shape, values)
    }

    /// 以既有共享形状构造实例（深拷贝等复用形状）
    pub fn struct_with(shape: Rc<StructShape>, values: Vec<Value>) -> Value {
        debug_assert_eq!(shape.fields.len(), values.len());
        Value::Struct(Rc::new(RefCell::new(StructInst {
            shape,
            values: values.into_boxed_slice(),
        })))
    }

    pub fn struct_name(&self) -> Option<String> {
        match self {
            Value::Struct(s) => Some(s.borrow().name().to_string()),
            _ => None,
        }
    }

    pub fn struct_get(&self, name: &str) -> Option<Value> {
        match self {
            Value::Struct(s) => s.borrow().get_cloned(name),
            _ => None,
        }
    }

    /// 内建枚举变体便捷构造
    pub fn result_ok(v: Value) -> Value {
        Value::enum_variant("Result", "Ok", vec![v])
    }

    pub fn result_err(v: Value) -> Value {
        Value::enum_variant("Result", "Err", vec![v])
    }

    pub fn option_some(v: Value) -> Value {
        Value::enum_variant("Option", "Some", vec![v])
    }

    pub fn option_none() -> Value {
        Value::enum_variant("Option", "None", vec![])
    }

    pub fn join_ok(v: Value) -> Value {
        Self::result_ok(v)
    }

    pub fn join_failed(v: Value) -> Value {
        Value::enum_variant("JoinError", "Failed", vec![v])
    }

    pub fn join_elapsed() -> Value {
        Value::enum_variant("JoinError", "Elapsed", vec![])
    }

    pub fn join_cancelled() -> Value {
        Value::enum_variant("JoinError", "Cancelled", vec![])
    }

    /// Channel[T](cap) 构造（示例 4 / 决策 #12）
    pub fn channel(cap: i64) -> Value {
        Value::Channel(Rc::new(RefCell::new(ChannelState::new(cap))))
    }

    /// ChannelClosed 单载荷错误值（recv 关闭侧；Err(ChannelClosed) 包装）
    pub fn channel_closed() -> Value {
        Value::enum_variant("ChannelClosed", "ChannelClosed", vec![])
    }

    /// Mutex(v) 构造（决策 #13）：空闲锁，holder=None
    pub fn mutex(v: Value) -> Value {
        Value::Mutex(Rc::new(RefCell::new(MutexState {
            value: v,
            holder: None,
            waiting: Vec::new(),
        })))
    }

    /// 是否为 Result/Option 的"失败"侧（`?` 传播的判据）
    pub fn is_err_side(&self) -> bool {
        match self {
            Value::EnumVariant(ev) => match ev.enum_name.as_str() {
                "Result" => ev.variant == "Err",
                "Option" => ev.variant == "None",
                "JoinError" => true,
                _ => false,
            },
            _ => false,
        }
    }

    /// Result/Option 的载荷（Ok(v)/Some(v)）
    pub fn ok_payload(&self) -> Option<&Value> {
        match self {
            Value::EnumVariant(ev) => match ev.enum_name.as_str() {
                "Result" if ev.variant == "Ok" && ev.payload.len() == 1 => ev.payload.first(),
                "Option" if ev.variant == "Some" && ev.payload.len() == 1 => ev.payload.first(),
                _ => None,
            },
            _ => None,
        }
    }
}

/// 人读渲染（字符串插值、log 输出、调试）
pub fn display(v: &Value) -> String {
    match v {
        Value::Unit => "()".into(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Str(s) => s.clone(),
        Value::Duration(us) => {
            if us % 1_000_000 == 0 {
                format!("{}s", us / 1_000_000)
            } else if us % 1_000 == 0 {
                format!("{}ms", us / 1_000)
            } else {
                format!("{us}us")
            }
        }
        Value::List(items) => {
            let inner: Vec<String> = items.borrow().iter().map(display).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Map(m) => {
            let inner: Vec<String> = m
                .borrow()
                .iter()
                .map(|(k, v)| format!("{}: {}", k.display_key(), display(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
        Value::Tuple(items) => {
            let inner: Vec<String> = items.iter().map(display).collect();
            format!("({})", inner.join(", "))
        }
        Value::Range(from, to, inc) => {
            format!("{}{}{}{}", from, if *inc { "..=" } else { ".." }, to, "")
        }
        Value::Struct(inst) => {
            // PyError（FFI 异常收敛值，决策 #19）→ "类型: 消息"
            if inst.borrow().name() == "PyError" {
                if let Some(s) = crate::py::py_error_display(v) {
                    return s;
                }
            }
            // RFC-0016：形状字段名已按字典序驻留，输出天然稳定
            let s = inst.borrow();
            let inner: Vec<String> = s
                .iter()
                .map(|(k, v)| format!("{k}: {}", display(v)))
                .collect();
            format!("{}({})", s.name(), inner.join(", "))
        }
        Value::EnumVariant(ev) => {
            if ev.payload.is_empty() {
                ev.variant.clone()
            } else {
                let names = ENUM_FIELD_NAMES.with(|m| {
                    m.borrow()
                        .get(&(ev.enum_name.clone(), ev.variant.clone()))
                        .cloned()
                });
                match names {
                    Some(ns) if !ns.is_empty() && ns.len() == ev.payload.len() => {
                        let inner: Vec<String> = ns
                            .iter()
                            .zip(ev.payload.iter())
                            .map(|(n, v)| format!("{n}: {}", display(v)))
                            .collect();
                        format!("{}({})", ev.variant, inner.join(", "))
                    }
                    _ => {
                        let inner: Vec<String> = ev.payload.iter().map(display).collect();
                        format!("{}({})", ev.variant, inner.join(", "))
                    }
                }
            }
        }
        Value::Closure(_) | Value::FnRef(_) | Value::VmClosure(_) => "<fn>".into(),
        Value::Task(_) => "<task>".into(),
        Value::Semaphore(n) => format!("Semaphore({n})"),
        Value::Permit => "<permit>".into(),
        Value::Channel(_) => "<channel>".into(),
        Value::Mutex(_) => "<mutex>".into(),
        Value::MutexGuard(_) => "<mutex guard>".into(),
        Value::PyHandle(_) => crate::py::repr_display(v),
        Value::HttpServer(_) => "<http server>".into(),
        Value::HttpResponse(_) => "<http response>".into(),
        // RFC-0010：稳定文本，不展开头值（避免 Authorization 等敏感头进日志）
        Value::Headers(_) => "<headers>".into(),
        Value::Float32Array(a) => {
            let inner: Vec<String> = a.borrow().iter().map(|x| x.to_string()).collect();
            format!("Float32Array([{}])", inner.join(", "))
        }
        Value::Bytes(b) => {
            let inner: Vec<String> = b.borrow().iter().map(|x| x.to_string()).collect();
            format!("Bytes([{}])", inner.join(", "))
        }
    }
}

#[cfg(test)]
mod value_layout_tests {
    use super::Value;

    /// P0 内存瘦身回归锁：Value 必须保持 32B（tag u64 + 24B 载荷），
    /// 防止新增大载荷变体把列表/映射/嵌入向量每元素成本重新撑大。
    #[test]
    fn value_size_is_32() {
        assert_eq!(std::mem::size_of::<Value>(), 32);
    }

    /// RFC-0016：struct 实例保持紧凑（共享形状 Rc + 字段数组 Box<[Value]> = 24B）
    #[test]
    fn struct_inst_compact_and_shape_interned() {
        use super::{StructInst, Value};
        use std::collections::HashMap;
        assert_eq!(std::mem::size_of::<StructInst>(), 24);
        let a = Value::struct_val(
            "S",
            HashMap::from([
                ("b".to_string(), Value::Int(1)),
                ("a".to_string(), Value::Int(2)),
            ]),
        );
        let b = Value::struct_val(
            "S",
            HashMap::from([
                ("a".to_string(), Value::Int(3)),
                ("b".to_string(), Value::Int(4)),
            ]),
        );
        let (Value::Struct(x), Value::Struct(y)) = (&a, &b) else {
            panic!("应为 struct");
        };
        let xb = x.borrow();
        let yb = y.borrow();
        assert!(std::rc::Rc::ptr_eq(&xb.shape, &yb.shape));
        assert_eq!(xb.shape.fields, vec!["a", "b"]);
        assert_eq!(xb.values.len(), 2);
    }
}
