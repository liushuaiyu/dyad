# Engram 需求对 Dyad 差距分析（v0）

> 对象：[Engram经验沉淀记忆层需求规格说明书](../Engram经验沉淀记忆层需求规格说明书.md) V1.2（2026-12-07，评审稿）
> 基线：Dyad v0（2026-12-07，commit a625db8；666 测试绿）
> 定位：**需求驱动开发用例**——不追求"Dyad 全栈实现 Engram"，而是拿一份高质量真实需求当探针，逐条测出语言与标准库的缺口，产出 Dyad v0.x/v1 的特性需求输入。
> 方法约束：Dyad 侧每条判定均以本仓库实测或规格原文为据（引用见"证据"列），不做臆测。

## 判定档位

| 档位 | 含义 |
|---|---|
| ✅ | 现有 Dyad 能力可直接实现 |
| 🟡 | 降级可用——功能等价但需改需求形态（类型替换/手写算法/性能降），对应"衍生需求版"的改写点 |
| 🔶 | 补**内建函数/方法级**小特性即可（编译器小改，不动语言语义） |
| 🔴 | 需**语言语义级**新增（进规格的 RFC：位运算/Bytes/trait/f32）或需求设计冲突 |
| ⚫ | 指标级不达标（性能/体积预算，非功能问题） |

## 0　总览

| 需求章节 | 判定分布 | 一句话结论 |
|---|---|---|
| C1~C4 硬约束 | 3×🔴 | C1 语言条款本身需改写；C3 自研二进制格式在 Dyad 上无原语 |
| L1~L4 功能语义 | 大部分 ✅/🟡 | 四层记忆/RTR/沉淀的**业务逻辑**是 Dyad 强项（enum/must/Result/match） |
| 数据模型 §5.1 | 3×🔴 1×🟡 | u128/f32/u64 时间戳与 Dyad i64/f64 类型系统逐项冲突 |
| 持久化 §5.2 | 🔴 + 🟡 | CRC32/变长整数/字节段全部缺原语；JSONL 段可降级替代 |
| 接口形态 §6.6 | 2×✅ 1×🔴 | HTTP 形态可做；MCP 形态缺 stdin |
| 并发模型 §6.7 | ✅ | 事件循环 + 有界队列 + 批次让出恰好是 Dyad 并发原语的标准用例 |
| 关键算法 §7 | 大量 🔶 | exp/sqrt/取模/排序逐项缺失，但均可手写降级 |
| 非功能 §8 | 全 ⚫ | 数值性能慢 1~2 个数量级；内存分账与产物体积按 Dyad 形态需重写 |
| 测试验收 §9 | ✅ | TC 用例恰好可映射为 `dyad test` 用例（测试脚手架已落地） |

**结论**：Engram 的"记忆治理逻辑"（约 70% 需求条目）落在 Dyad 的能力甜区；"存储与索引工程"（持久化/位运算/数值热路径）是系统性缺口。缺口清单本身即是 Dyad v1 的特性需求——见 §4 汇总。

## 1　硬约束逐条（§2.3）

| 条目 | 需求原文要点 | Dyad 现状 | 判定 | 证据 |
|---|---|---|---|---|
| C1 | 实现语言 Rust，仅标准库；第三方须纯 Rust 离线 | 语言条款本身——换 Dyad 即改写为"Dyad + 标准库" | 🔴 | 需求 C1 原文 |
| C2 | Embedder trait 注入 + 默认 HashEmbedder 离线实现 | trait 不存在（规格暂缓清单）；HashEmbedder 需字符码点访问与 FNV-1a 哈希，两者皆缺 | 🔴 | 规格语法规格_EBNF_v0.1 §10"自定义 trait 定义/位运算暂缓"；std.dyi String 类无码点方法 |
| C3 | 自研二进制段格式（长度前缀+类型标签+变长整数+CRC32） | 无 Bytes 字节缓冲类型；fs.read/write 仅 String；位运算暂缓 | 🔴 | std.dyi fs 模块签名；规格 §10 |
| C4 | 单进程单实例 | 进程模型由宿主决定，无冲突 | ✅ | — |

**C3 降级方案（衍生需求版）**：持久化改 **JSONL 段文件**（`fs.append` 追加 + `json.stringify` 编码 + 段尾校验和字段），轮转/compaction 用 `fs.read` + 全量重写 + `fs.rename`？——注意 std.dyi 无 rename 内建，需补 `fs.rename`（🔶 级小缺口，本分析新增发现）。墓碑与 compaction 语义可完整保留。

## 2　功能需求逐条（§4）

| 条目 | 要点 | Dyad 现状 | 判定 |
|---|---|---|---|
| FR-L1-01 环形缓冲 + 近似 tokenizer | 逐字符分类计数（中文/词/数字） | 需码点遍历内建（String 无 chars/codepoints）→ 可 `split("")`? 不可靠 | 🔶 补 String 码点迭代 |
| FR-L1-02/03 命中哈希、end_session 清空 | 哈希判定 + 缓冲清空 | Map.get 存在；命中哈希需 FNV（位运算）→ 降级用 `json.stringify`+字符串拼接作键 | 🔴(哈希)/🟡(降级) |
| FR-L1-04 pin | 钉住不淘汰 | 纯数据结构操作 | ✅ |
| FR-L2-01~04 情景记忆 | append-only + 异步刷盘（1000 条或 5 秒 checkpoint） | append ✅；"5 秒间隔"需时钟或外部心跳驱动（spawn + join_timeout 可构造延时，见 §6 备注） | 🟡 |
| FR-L3-01~04 语义记忆 | 三元组、巩固触发、冲突消解、衰减清理 | 全部为数据结构 + 判定逻辑；`min()` 内建缺失（confidence 取 min）→ 手写 if 降级 | 🟡（🔶 补 math 后 ✅） |
| FR-L4-01~04 图谱 + 扩散激活 | 有向带权图、BFS 传播 | 邻接表用 Map[String, List[T]]；但 **Map 仅 get 一个方法**——无法迭代节点/无法取 size，图遍历需要"从边列表重建邻接表再遍历"的绕行设计 | 🔴(Map 迭代缺失) |
| FR-R-01~04 召回 | Top-K、阈值、综合排序、命名空间隔离 | **List 无 sort**——手写归并排序（List 有 len/push/map/chunks，够用）；隔离判定逻辑 ✅（must 契约校验 user_id ≤256 字节是 Dyad 亮点） | 🟡（🔶 补 sort 后 ✅） |
| FR-G-01 确定性衰减 | 指数衰减 exp(-Δt/half_life) | **无 exp 内建、无时钟**。now 已由 ctx.now 外置（数据路径 ✅）；exp 需手写泰勒级数或补 math | 🔶 |
| FR-G-02 后台治理任务 | 每 10 分钟周期 | 需时钟；降级=上层 Agent 周期显式调用 decay(now)（需求本就提供 decay(now) 接口，嵌入式档即此形态） | 🟡 |
| FR-G-03 clear_user 物理清除 | 墓碑 + 强制 compaction + 清除凭证 | JSONL 降级方案下全量重写可行；需 fs.rename（原子替换） | 🟡 |
| FR-G-04/05 嵌入器指纹与迁移 | 指纹校验 + 分批影子索引 + 双写 + 原子切换 | 分批让出事件循环 = spawn/Channel 标准用法 ✅；trait 注入需 enum 派发模拟 | 🟡 |
| FR-RW-01~06 读时改写 | 三通道纯函数 + 漂移护栏 + 不可变凭证链 + 回滚 + critical 豁免 | 纯函数逻辑、enum 通道（RewriteChannel）、Option/Result 传播、match 穷尽——**Dyad 强项全部命中**；余弦相似度需 sqrt（手写牛顿迭代降级） | 🟡 |
| FR-EX-01~06 经验沉淀 | 价值分 V、step_id 保真校验、冲突判定、superseded 链 | 结构化校验 + 计数 + enum 溯源链，Dyad 强项；`min` 缺失同上 | 🟡 |

## 3　数据模型、接口、算法、非功能

### 3.1 数据模型（§5.1）——类型系统逐项对照

| 需求类型 | Dyad 现状 | 判定 | 证据/降级方案 |
|---|---|---|---|
| `MemoryId = u128`（16 位前缀 + 8 位层 + 104 位序号） | Int(i64)，无位运算无法拼装位域 | 🔴 | 改形：`(user_prefix: Int, layer: Int, seq: Int)` 三元组 struct，或双 Int。位域拼装是 Engram 核心标识设计，Dyad 上建议直接改需求 |
| `Vec<f32>`（嵌入向量） | Float(f64)——内存翻倍 | 🔴 | 服务器档分账 102MB→204MB（重排预算可容纳）；f32 为 v1 RFC 候选 |
| `u64` 时间戳/session_id/args_digest | Int(i64) 可容纳（Unix 毫秒至 2924 亿年） | ✅ | value.rs:24 |
| `u32` 计数字段 | Int(i64) 超集 | ✅ | — |
| `Option<MemoryId>` / `Result[T,E]` | 语言原生，`?` 传播 | ✅ | — |
| `#[derive(Clone)]` 值语义 | Dyad 赋值引用语义（struct 是引用类型）——**回调/快照需防御性复制** | 🟡 | RTR 的 anchor 不可变快照必须显式深拷贝设计；这是语义级差异，衍生需求版须加"快照即复制"注记 |
| struct 字段约束（user_id ≤256 字节） | `must len(1..=256)` 契约原生 | ✅ | RFC-0001 |

### 3.2 接口形态（§6.6）

| 形态 | Dyad 现状 | 判定 |
|---|---|---|
| 进程内库（crate/FFI） | Dyad 无"库产物"概念——形态改为 `.dyad` 源码包 + 宿主 VM（dyad build/publish 已有包管理） | 🟡 形态改写 |
| 本机 HTTP（127.0.0.1） | `http.Server(addr, state)` 存在（仅 interp 后端、单线程顺序处理）；json.parse/stringify 齐 | ✅（绑定 127.0.0.1 直接传 addr） |
| MCP server（stdio JSON-RPC） | **无 stdin 读取内建**（std.dyi env/fs/log 均不覆盖 stdin）；JSON-RPC 行协议编码 ✅ | 🔴 补 `io.stdin_line()` 级内建 |

### 3.3 并发模型（§6.7）——Dyad 最强命中区

需求的事件循环骨架（单线程循环 + 有界队列 1024 + 长任务每批让出 + FIFO）与 Dyad 并发原语几乎一一对应：

| 需求要素 | Dyad 对应 | 判定 |
|---|---|---|
| 有界队列 | `Channel(cap: 1024)` | ✅ |
| 队列满拒绝 | 缓冲满阻塞——语义不同！需求要"非阻塞拒绝"，Dyad Channel.send 是阻塞语义 | 🟡（select + join_timeout 轮询模拟，或补 try_send） |
| 事件循环 | 主任务 `for req in ...` + `select` | ✅ |
| ReplySender 回投 | 结果 Channel（每请求建 Channel 或共享响应路由） | ✅ |
| 长任务批次让出 | 同任务内批循环天然让出（单线程协作式）；或 spawn + 状态 Channel | ✅ |
| Send+Sync/所有权 | Dyad 无所有权系统——单任务持有全部状态 + Channel 传消息即需求串行语义 | ✅（更简单） |

**备注**：Dyad 无 sleep 内建，但 `spawn` 一个空任务 + `join_timeout(Duration)` 可实现延时构造（hacky，v1 应补 `time.sleep` 或暴露 mono 时钟）。

### 3.4 关键算法（§7）——内建缺失清单

| 算法要素 | Dyad 缺什么 | 判定 | 降级方案 |
|---|---|---|---|
| recency_weight = exp(-Δt/τ)（§7.1） | math.exp | 🔶 | 泰勒级数/查表 |
| frequency_weight = min(1, n/10) | math.min | 🔶 | if 表达式 |
| cosine（反复出现） | math.sqrt（L2 范数） | 🔶 | 牛顿迭代（纯 +-*/ 收敛） |
| LSH 分带哈希（§5.3） | 位运算 + `%` 取模 | 🔴 | floor 商差法模拟取模；带哈希质量降级 |
| Top-K 排序（§7.1/7.3） | List.sort | 🔶 | 手写归并排序（~40 行 Dyad） |
| FNV-1a 64 位哈希（FR-R-04/§5.2） | 位运算 XOR/乘法环绕 + 码点访问 | 🔴 | 字符串拼接作键（哈希质量降，命名空间位语义需重设计） |
| CRC32（§5.2） | 位运算 | 🔴 | 校验和降级为加法模和/双写校验（JSONL 方案） |
| 扩散激活 BFS（§7.3） | Map 迭代（邻接表遍历）+ 队列 | 🔴(Map)/✅(Channel 当队列) | 边列表扫描代替邻接表，O(E) 每查询 |
| 近似 tokenizer（FR-L1-01） | 码点分类（中文判定） | 🔶 | String.split + len 启发式，精度损失 |

### 3.5 非功能（§8）——指标级判定

| 指标 | Dyad 判定 | 依据 |
|---|---|---|
| L1 命中 < 1ms | 🟡 大概率可达 | 内存 Map 查找，VM 常数开销 ~µs 级 |
| L2 P99 < 20ms @ 1万条 | 🟡 边缘 | 候选数受 LSH/倒排限制后可行 |
| L3 P99 < 50ms @ 10万条 | ⚫ 高风险 | 最坏全量点积 10万×dim256=2560 万次乘加；Dyad VM 数值循环吞吐比原生 Rust 低 1~2 个数量级（bench_gate 实测：fib vm 1.16s / loop_sum vm 0.23s，量级推断）。LSH 桶限长可救召回路径；需实测 bench 定案 |
| 写入 ≥ 1万条/秒 | ⚫ 大概率不达标 | 每条 tokenize+embed+索引，VM 单线程 |
| 索引重建 ≤ 60s @ 10万条 | ⚫ 同上 | — |
| 内存 512MB 分账（f32 口径） | 🟡 重算 | f64 翻倍 + Dyad 对象装箱开销（enum Value 装箱），分账表需按 Dyad 形态重写 |
| 嵌入式档产物 < 2MB | 🔴 形态改写 | Dyad 无独立二进制产物概念；等价口径 = 源码包体积 + 宿主 VM 由 Agent 侧提供 |
| 断电丢失 ≤ 5 秒 | 🟡 | fs.append 每写即落盘（OS 页缓存语义），checkpoint 间隔可放宽 |
| 二进制产物 < 2MB 之外的安全/隐私 §8.4 | ✅ | 不外联/隔离/清除逻辑为 Dyad 强项；P2 明文扫描是测试工具问题 |

## 4　缺口清单 → Dyad 特性需求（核心产出）

### P0：没有它们，衍生需求版也无法起步（内建级，🔶 大多数可小步落地）

| # | 特性 | 验收判据建议 | 影响的需求条目 |
|---|---|---|---|
| 1 | **time 模块**：`time.mono_ms()` / `time.unix_ms()` | dyi 契约 + interp/vm 双后端实现 + parity 测试 | FR-G-01/02、checkpoint、凭证时间戳 |
| 2 | **math 内建集**：exp/ln/sqrt/pow/abs/min/max/floor/ceil | 双后端 parity（Float 乘除 bug 前车之鉴：每个内建必须 parity 锁定） | §7.1 评分、衰减、余弦 |
| 3 | **String 码点迭代**：`codepoints() -> List[Int]`（或 chars） | 中文 bi-gram 切分实测用例 | FR-L1-01 tokenizer、hash embedder |
| 4 | **Map 基本能力补齐**：`keys()/values()/items()/size()` | 遍历 + 计数实测；与待办 #22（String 方法广度）同模式 | FR-L4 图遍历、治理全量扫描、倒排索引 |
| 5 | **List 排序**：`sort()` / `sort_by(fn)` | 稳定性语义定案 + parity | Top-K 召回、扩散激活排序 |
| 6 | **fs.rename**（原子替换） | compaction 原子切换实测 | FR-G-03 清除/compaction |
| 7 | **io.stdin 行读取** | MCP JSON-RPC 回环实测 | §6.6 形态三 |

### P1：语言语义级 RFC（🔴，进规格的决策项）

| # | 特性 | 说明 | 影响 |
|---|---|---|---|
| 8 | **位运算 + Bytes 类型** | 规格暂缓清单升级为 v1 RFC：`& | ^ << >>` + `Bytes` 缓冲（构造/切片/编解码）。CRC32/变长整数/位域/FNV 四类需求共同背书 | C3 原样实现、MemoryId 位域、LSH |
| 9 | **整数溢出语义定案** | i64 溢出 panic 还是环绕？FNV-1a 需环绕。决策后可补 `wrapping_mul` 级内建 | FNV-1a |
| 10 | **Channel.try_send**（非阻塞投递） | 有界队列"满即拒绝"语义的直接对应 | §6.7 |
| 11 | **f32**（或 Float 可选精度） | 内存分账减半；数值热路径带宽减半。成本高，可与 #12 合并权衡 | §5.1/§8.2 |
| 12 | **数值性能专项** | 新增 bench：点积（10万×256）/FNV 吞吐/排序，对照 Engram 指标给出实测差距；达标路径=VM 向量指令化或 FFI 外置（后者违背零依赖，须 RFC 讨论取舍） | §8.1 全部 |
| 13 | **trait / 泛型界** | 规格已挂 trait 系统 RFC；Engram 的 Embedder/Store 注入是最强用例背书 | C2 |

### 降级改写清单（衍生需求版的 C1 改写配套）

需求侧需同步改写：C1 语言条款、C3 二进制段→JSONL 段、MemoryId 位域→三元组、f32→f64 口径分账、"二进制产物"→"源码包+宿主 VM"、性能指标待 #12 实测后定值。

## 5　结论

1. **Engram 需求质量足以直接当 Dyad 的验收标靶**：量化指标、内存分账、隐私验收项、28 个 TC 用例——拿来即用，无需改编即可测 Dyad。
2. **业务逻辑层（~70% 条目）落在 Dyad 能力甜区**：四层记忆、RTR 三通道、经验沉淀的结构化校验，正是 enum/must 契约/Result 传播/match 穷尽的教科书场景；事件循环骨架与 Dyad 并发原语几乎一一对应。
3. **存储与索引层是系统性缺口**：位运算/Bytes/时钟/math/Map 迭代/排序——P0 七项内建是"衍生需求版"起步前提，P1 六项是"原样需求版"的前提。
4. **下一步建议**：P0 内建逐项落地（time/math 优先，各配 parity 测试）→ 用 Dyad 实现一个 L1+L2 最小切片（M1/M2 里程碑）→ 实测 §8.1 指标，用真实数字决定"降级实现"还是"继续补 P1 特性"。

---
*分析基线：Dyad v0 @ a625db8（2026-12-07）。Dyad 侧证据：`crates/syntax/std.dyi`（标准库全签名）、`docs/语法规格_EBNF_v0.1.md` §7.1/§10（运算符/暂缓清单）、`crates/interp/src/value.rs:24-25`（Int(i64)/Float(f64)）、`scripts/bench_gate.py` 实测记录。*
