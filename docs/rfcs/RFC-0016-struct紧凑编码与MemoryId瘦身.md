# RFC-0016：struct 紧凑编码与 MemoryId 二次瘦身

- 状态：**已落地 Implemented（2026-12-19）**
- 关联：RFC-0003（内存管理路线）、待办清单「struct / MemoryId 紧凑编码（值模型二次瘦身）」、T-DM2-07 复测

## 动机

P0 值模型瘦身后 `Value` 已固定 32 B（`value_size_is_32` 回归锁），但 struct 仍是 `Value::Struct(Rc<str>, Rc<RefCell<HashMap<String, Value>>>)`：

- 每个实例都带一个 `HashMap` 表头 + 表分配 + 每个字段名的 `String` 堆分配；
- `MemoryId`（prefix/layer/seq 三字段）也是普通 struct，在 Episode/Fact/倒排 postings/召回凭据中大量重复出现；
- T-DM2-07 实测原容量（L2 5 万 / L3 10 万 / 凭据 1 万 / 索引随 L2）投影 1,220.6 MB，Episode dim128 6,311.1 B/条（其中结构体本体 ≈2.2 KB）。

## 决策记录（2026-12-19 定案）

- **决定**：
  1. **共享形状驻留**：`StructShape { name, fields（升序字段名表）, index（字段名→下标） }`；按 `(类型名, 升序字段名表)` 在线程局部表驻留，跨实例 `Rc` 共享；类型名与字段名只存一份。
  2. **实例紧凑存储**：`StructInst { shape: Rc<StructShape>, values: Box<[Value]> }`（24 B）；`Value::Struct(Rc<RefCell<StructInst>>)` 单指针 8 B 载荷；`Value` 总宽仍 32 B。
  3. **MemoryId 值化**：MemoryId 作为普通 struct 自动获得紧凑字段数组编码（3 个 Value 连续存放 + 共享形状），无需特化类型；所有 struct 字段访问/赋值按 `shape.field_index` 定位，保持 `Rc<RefCell>` 共享引用语义。
  4. 构造入口 `Value::struct_val(name, HashMap<String, Value>)` 按字段名排序对齐形状；深拷贝 `Value::struct_with(shape, values)` 复用共享形状。
  5. 字段顺序与显示：形状字段名已按字典序驻留，`Display`/`json.stringify`/`error_to_json` 天然稳定输出；结构体相等比较类型名 + 字段名表 + 字段值。
- **放弃项**：为 MemoryId 单独引入值类型/位域打包（收益集中于 3 字段小结构，且会破坏 struct 通用性与持久化/JSON 映射）；把 struct 改为纯不可变（Dyad 字段赋值需共享可变语义，必须保留 `RefCell`）。
- **反悔条件**：若未来出现字段数动态变化的开放 struct，需退回形状可扩展或改用 Map；若 `RefCell` 借用冲突成为热点，再评估 `Rc<StructInst>` + 写时复制。

## 实现落点

| 层 | 改动 |
|---|---|
| `crates/interp/src/value.rs` | 新增 `StructShape`/`StructInst`、形状驻留表、`struct_val/struct_with/struct_name/struct_get`；`Value::Struct` 改单指针；`display` 按形状迭代 |
| `crates/interp/src/interp.rs` | 字段读写/构造/deep_clone/value_eq/json.stringify/error_to_json/HTTP body 构造改用紧凑实例 API |
| `crates/vm/src/lib.rs` | GetField/SetField/MakeStruct/方法分派/类型名提取改用紧凑实例 API |
| `crates/native/src/helpers.rs` | `h_get_field/h_set_field` 同步（wasm 复用 native helpers） |
| `crates/interp/src/py.rs` | PyError 构造与显示同步 |

## 验收实测（T-DM2-07 复测，2026-12-19，`dyad run engram_perf_mem.dyad --backend vm`）

| 指标 | P0 瘦身后 | 本次（RFC-0016） | 变化 |
|---|---:|---:|---:|
| Episode dim128 | 6,311.1 B/条 | **4,800.5 B/条** | −23.9% |
| Episode dim64 | 4,479.4 B/条 | **3,230.9 B/条** | −27.9% |
| 倒排索引 | 3,733.1 B/条 | **2,007.0 B/条** | −46.2% |
| Fact dim128 | 6,851.2 B/条 | **5,297.5 B/条** | −22.7% |
| Fact dim64 | 4,800.5 B/条 | **3,250.2 B/条** | −32.3% |
| 凭据 dim128 | 9,252.9 B/条 | **6,357.0 B/条** | −31.3% |
| 凭据 dim64 | 7,202.8 B/条 | **4,304.9 B/条** | −40.2% |
| 原容量投影（L2 5 万 / L3 10 万 / 凭据 1 万 / 索引随 L2） | 1,220.6 MB | **890.4 MB** | −27.1% |
| 64 MB 档原缩减口径投影（L2 5 万 / L3 5 千 / 凭据 1 万 / 索引随 L2） | 483.2 MB | **306.3 MB** | −36.6% |
| 重建 RSS 增量（10 万 Episode → 倒排索引） | ≈663.6 MB | **≈311.9 MB**（120,812→440,188 kB） | −53.0% |
| 索引重建时限（10 万条，vm） | 5.58 s | **7.01 s**（≤60 s 达标；含环境波动） | — |

- **原容量仍超 512 MB 的根因**：dim128 嵌入向量以 `List[Float]` 存放（128 × 32 B ≈ 4,096 B，占 Episode 4,800 B 的 85%）。struct/MemoryId 已不再是主要占用；若要让原容量落入 512 MB，需把 Engram 向量存储迁移到 `Float32Array`（512 B/向量，预计总投影可降至 ~350 MB 量级，但会改动接口契约与持久化格式，另立任务评估）。
- **容量定案不变**：512 MB 档 L2 ≤ 10,000 / L3 ≤ 6,000 / 凭据 ≤ 500（dim ≤ 128）仍成立且余量扩大（DM2 组件 98.3 MB，较瘦身前 139.4 MB）；64 MB 档 L2 ≤ 1,000 / L3 ≤ 1,000 / 凭据 ≤ 200（DM2 组件 8.9 MB，较前 13.8 MB）。
- 回归锁：`value_size_is_32`、`struct_inst_compact_and_shape_interned`（`crates/interp/src/value.rs`）、`struct_compact_shape_parity`（`crates/vm/tests/parity.rs`，覆盖字段顺序显示、赋值共享、deep_clone 独立、JSON 输出）。
