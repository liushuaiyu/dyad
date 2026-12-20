# Engram 经验沉淀记忆层 — Dyad 衍生需求版

> 对象：用 **Dyad v0.x** 实现 [Engram经验沉淀记忆层需求规格说明书](../Engram经验沉淀记忆层需求规格说明书.md)（V1.6，2026-12-08；本仓库副本已同步 V1.6）
> 基线：Dyad v0 @ 2026-12-08（682 测试绿，含 P0 七项内建）；[Engram对Dyad差距分析_v1](Engram对Dyad差距分析_v1.md) §4 降级改写清单
> v1.1 变更：源 SRS V1.2→V1.6 同步——删除保真度 F、rollback/快照窗口语义、巩固提交时写入、清除凭证审计日志、三形态明示例外、reindex 远程路径、L2 半衰期 7 天、命名空间表持久化、TC 映射表按 42 条补齐（详见文末修订记录）
> 定位：**可实现的验收基准**——把原需求逐条改写为 Dyad v0.x 现有能力可承接的形态，作为"用 Dyad 开发 Engram 最小切片"的需求与验收依据。
> 纪律：每处改写标注原文条款与改写理由；所有"✅ 可直接做"均有本仓库实测依据；所有依赖 P1 RFC 的点显式挂账；不虚标指标——实测不了的指标留白，不编数。

---

## 0　版本声明与改写总则

| 项 | 说明 |
|---|---|
| 源文档 | [Engram经验沉淀记忆层需求规格说明书.md](../Engram经验沉淀记忆层需求规格说明书.md) V1.6（评审稿，2026-12-08） |
| 改写范围 | C1~C4 硬约束、§4 功能需求（FR-L/R/G/RW/EX）、§5 数据模型与存储、§6 接口与并发、§7 算法参数、§8 非功能指标、§9 测试验收、§10 里程碑 |
| 不改写的内容 | 仿生四层模型、RTR 三通道与护栏语义、经验沉淀评分公式、隐私验收 P1~P3、全部算法参数默认值（表7-1/7-2）、容量上限（L1 16K tokens / L2 1万 / L3 10万 / L4 20万节点 / 经验 5000 条）——这些是需求本体，与实现语言无关 |
| 改写原则 | **语义等价优先于形态一致**：凡是 Dyad 类型系统/运行时表达不了的形态（位域、f32、二进制段、trait），改为语义等价的 Dyad 形态并在条款内声明差异；凡是 Dyad 性能大概率达不到的指标（§8.1），降档为可验收值并注明依据 |
| 里程碑映射 | 原 M1~M7 → Dyad 版 DM1~DM4（§9），原 M7（集成验收）拆入各阶段出口 |

## 1　硬约束改写（对应原文 §2.3 约束）

| 条目 | 原文 | Dyad 版改写 | 依据 |
|---|---|---|---|
| C1 | 实现语言 Rust，仅标准库；第三方须纯 Rust 离线 | 实现语言 **Dyad v0.x**，仅用内建与 std 模块（fs/log/env/json/csv/http/time/math/io），std 免 use 直接可用。不引入 dyad-pkg 三方包（v0 阶段标准库即全量依赖面） | C1 语言条款整体替换；Dyad std 签名见 [标准库_v1 §8](标准库_v1.md) |
| C2 | Embedder 注入 + 默认 HashEmbedder 离线实现；**内核不调用远程 Embedder**，嵌入一律上层预计算随请求提交（V1.5） | 注入语义保留，形态改为 **enum 派发模拟 trait**（Dyad 无 trait，P1 RFC #13 挂账）；"远程嵌入循环外预计算、随请求提交"与 Dyad 形态天然一致，内核零网络等待；默认离线嵌入器因位运算缺失分两阶段（见 §3.9） | 差距分析 v1 §1 C2 |
| C3 | 自研二进制段格式（长度前缀+类型标签+变长整数+CRC32） | 改写为 **JSONL 段文件**：`fs.append` 逐行追加 + `json.stringify` 编码 + 每行附校验和字段；compaction 用 `fs.read` 全量重写临时段 + `fs.rename` 原子替换（fs.rename 已落地并实测）。墓碑与强制 compaction 语义完整保留 | Dyad 无 Bytes 类型/位运算（P1 RFC #8）；fs.rename 实测通过 |
| C4 | 单进程单实例 | **不变**（Dyad 进程模型同为由宿主决定，无冲突） | ✅ 直接保留 |

**C3 改写的代价声明**：JSONL 为明文文本格式，存储体积大于二进制段、解析慢于紧凑编解码。收益：P2 明文扫描验收项（§8.4）从"正则扫描二进制"简化为逐行扫描，天然更易审计。此为有意取舍，非遗漏。

## 2　数据模型改写（对应原文 §5.1）

### 2.1 MemoryId：u128 位域 → 三元组 struct

原文编码：高 16 位用户命名空间前缀 + 次高 8 位层类型 + 低 104 位进程内单调序号。Dyad 无位运算、Int 为 i64，无法拼装位域。改写为：

```
struct MemoryId {
    prefix: Int,   // 命名空间标签：注册序号（见 2.2），仅快速过滤，非身份依据
    layer: Int,    // 1=Working 2=Episodic 3=Semantic 4=Graph 5=Experience（与原文层位编码一致）
    seq: Int,      // 进程内单调递增序号；段尾持久化 max_seq，重启续号——语义与原文低 104 位一致
}
```

- 身份判定与清除校验**一律以记录内完整 user_id 字符串为准**——原文条款原样保留（P3/TC-26 的核心语义不依赖位域形态）。
- 序号续号：JSONL 段尾每追加一条即更新段尾元数据行的 `max_seq`，重启时读取——语义等价于原文"写入段头持久化"。
- 命名空间表本身须**持久化并在启动时恢复**（V1.6 FR-R-04：不得仅靠记录扫描重新分配前缀）——Dyad 版为 JSONL 元数据段，prefix 注册序号随段尾元数据行持久化。

### 2.2 命名空间前缀：FNV-1a 哈希 → 注册序号

原文：16 位前缀 = user_id 的 FNV-1a 64 位哈希加盐重算分配。Dyad 无位运算与环绕溢出（Int 溢出 Panic，P1 RFC #8/#9 挂账），FNV 不可用。改写：

- 命名空间表为 `Map[String, Int]`（user_id → prefix），**prefix 按 user_id 首次注册顺序分配递增序号**（0, 1, 2, …）。
- 语义弱化声明：序号分配**天然无碰撞**，原 TC-26 的"前缀碰撞加盐重算"场景不复存在；TC-26 改写为"前缀分配唯一性与身份判定"用例（见 §10 映射表）。快速过滤语义保留：prefix 仍用于内存态快速预筛，误筛不可能（序号唯一），身份判定仍按完整 user_id。

### 2.3 数值类型逐项

| 原文类型 | Dyad 版 | 说明 |
|---|---|---|
| `Vec<f32>` 嵌入向量 | `List[Float]`（f64） | 内存分账按 f64 重算（§8 表）；服务器档 dim 上限 256 → **128**（见 §8）；f32 为 P1 RFC #11，落地前不做 |
| `u64` 时间戳/session_id/args_digest | `Int` | time.unix_ms 已落地（P0），i64 容纳 Unix 毫秒无溢出风险 |
| `args_digest: u64`（参数摘要哈希） | `String`（由上层 Agent 提供的单向摘要串） | FNV 不可用（P1 RFC #8/#9）；记忆层不解析不保存原文的隐私语义不变；RFC 落地后可换内建哈希 |
| `context_hash: u64`（改写凭证上下文哈希） | `Int`（事件循环内单调递增的 turn 序号） | 语义等价：凭证需要的是"标识本次消费上下文"，轮次序号满足唯一性与可追溯；跨会话唯一性由 (session_id, turn_seq) 组合保证，非密码学哈希 |
| `u32` 计数字段（access_count 等） | `Int` | 超集 |
| `Option<MemoryId>` / `Result[T, E]` | 语言原生 | ✅ `?` 传播 |
| `#[derive(Clone)]` 值语义 | Dyad struct 为**引用语义** | ⚠️ 新增条款：RTR 的 anchor 不可变快照、rollback 版本快照**必须显式深拷贝构造**，禁止直接引用赋值。这是两语言语义级差异，实现时以 `dyad test` 用例锁定（快照后修改原对象，断言快照不变） |

### 2.4 持久化格式改写（对应原文 §5.2）

| 原文 | Dyad 版 |
|---|---|
| 64 MB 固定二进制段，顺序追加 | JSONL 段文件，`fs.append` 逐行追加；单段条数上限（默认 100,000 行）触发轮转，替代原"64 MB"尺寸口径 |
| 长度前缀+类型标签+变长整数 | `json.stringify` 行编码（JSON 自带长度语义） |
| CRC32 校验，失败跳过并告警 | 每行末附 `checksum` 字段：内容码点加法和（用 `String.codepoints()` 求和，`sum - (sum / M) * M` 商差法取模，M=2^31；仅非负数适用）。读取时校验失败 → 跳过该行 + log.warn，**不崩溃**（§8.3 语义保留）。校验强度弱于 CRC32，对位翻转类损坏的检出率降低——JSONL 明文形态下单行截断/乱码可检出，声明为已知取舍 |
| 段头版本号 + 嵌入器指纹 | 段首元数据行：`{"_meta": true, "format": 1, "embedder_id", "embedder_dim", "calibration"}`——指纹校验（FR-G-04）语义完整保留 |
| 墓碑 + compaction + clear_user 强制擦除 | 墓碑行 + compaction 全量重写临时段 + `fs.rename` 原子替换（实测通过）——语义完整保留 |

### 2.5 索引结构改写（对应原文 §5.3）

- **倒排索引**：`Map[String, List[MemoryId]]`，Map 迭代内建（keys/values/items/size）已落地 ✅。中文 bi-gram 切分用 `String.codepoints()`（已落地）实现——原文分词规则原样保留。
- **LSH 索引**：✅ 2026-12-19 已落地（RFC-0013/0014）：16 带×65,536 桶稀疏 Map（`Map[String, List[MemoryId]]`），分带量化 + FNV-1a 混合；提供 add/remove/update/lookup/lookup_cap/copy/rebuild；engine L2/L3 在 ≥1024 条时启用候选裁剪，退化桶/空桶回退精确扫描（见 §3 召回条款与 §7.1）。
- **图邻接索引**：`Map[String, List[Relation]]` 节点 → 出边列表 ✅；BFS 队列用 List（头部消费 O(n) 可接受，节点规模见 §8）。

## 3　功能需求映射（对应原文 §4）

判定标记：✅ 现有 Dyad 能力直接实现（有实测依据）；🟡 降级实现（条款内声明差异）；⏸ 挂账（依赖 P1 RFC，标注编号）。

### 3.1 L1 工作记忆（原文 §4.1）

| 条款 | Dyad 版 | 判定 |
|---|---|---|
| FR-L1-01 环形缓冲 + 近似 tokenizer | List 环形淘汰 + `codepoints()` 逐字符分类计数（中文每字符 1 / 连续英文字母块 1 / 连续数字块 1 / 标点不计），近似规则原文保留；上层 tokenizer 覆盖入口保留 | ✅ |
| FR-L1-02 命中哈希 < 1ms | 命中判定键由"规范化哈希"降级为"规范化字符串"（trim 后原文作 Map 键）；延迟指标保留 < 1ms（内存 Map 查找，DM1 实测定案） | 🟡 |
| FR-L1-03 end_session 清空 | 原样 | ✅ |
| FR-L1-04 pin | 原样（纯数据结构操作；must 契约校验 user_id ≤ 256 字符为 Dyad 强项） | ✅ |

### 3.2 L2 情景记忆（原文 §4.2）

| 条款 | Dyad 版 | 判定 |
|---|---|---|
| FR-L2-01 append-only + 嵌入必填 | JSONL 追加；入库时由当前嵌入器（§4）计算向量写入，无嵌入拒绝入库——原文语义保留 | ✅ |
| FR-L2-02 轮转 + 冷归档 | 上限 1 万条触发轮转、最旧 10% 转冷归档、query_cold_archive 显式查询——原文语义保留 | ✅ |
| FR-L2-03 过滤查询 | 原样（时间/会话/用户/角色过滤为纯判定逻辑） | ✅ |
| FR-L2-04 异步刷盘 checkpoint（1000 条或 5 秒） | 1000 条计数触发 ✅；5 秒间隔用 `time.mono_ms()` 差值判定（已落地），每次写入时检查是否到 checkpoint 时刻 | ✅ |

### 3.3 L3 语义记忆（原文 §4.3）

| 条款 | Dyad 版 | 判定 |
|---|---|---|
| FR-L3-01 三元组 Fact | 原样（struct + List） | ✅ |
| FR-L3-02 巩固触发（≥3 事件且跨度 >1h），满足时**在本次 submit_fact_drafts 提交内写入**，治理周期不重复写（V1.6） | 原样；`min` 内建已落地（math 九内建 P0） | ✅ |
| FR-L3-03 冲突消解 + conflict_history | 原样（置信度比较/时间戳比较/冲突历史链，纯逻辑） | ✅ |
| FR-L3-04 容量 + 衰减清理 | 原样；衰减公式用 math.exp（已落地） | ✅ |

### 3.4 L4 知识图谱（原文 §4.4）

| 条款 | Dyad 版 | 判定 |
|---|---|---|
| FR-L4-01 有向带权图 | 邻接表 Map[String, List[Relation]]；Map 迭代/size 已落地 | ✅ |
| FR-L4-02 扩散激活（2 跳，衰减 0.5） | §7.3 伪代码按 (node, depth) 队列逐条翻译，List.sort_by 排序输出（已落地，稳定排序语义） | ✅ |
| FR-L4-03 显式增删 | 原样 | ✅ |
| FR-L4-04 容量上限与淘汰 | 原文 20 万节点/100 万边上限保留为容量条款；性能指标降档见 §8（P99 按 2 万节点验收） | 🟡 |

### 3.5 召回与排序（原文 §4.5）

| 条款 | Dyad 版 | 判定 |
|---|---|---|
| FR-R-01 Top-K + calibrate 阈值 | 原样；阈值与嵌入器配对的声明保留 | ✅ |
| FR-R-02 综合评分排序 | §7.1 公式逐项翻译：math.exp/min ✅、List.sort_by ✅ | ✅ |
| FR-R-03 层级与来源引用 | 原样 | ✅ |
| FR-R-04 命名空间隔离 | 身份判定/拒绝错误码/256 字节约束原样保留；前缀哈希改注册序号（§2.2） | 🟡 |
| FR-RW-01 召回凭据校验链（V1.5 强化） | 每次 recall 生成 RecallReceipt 并留存；commit_turn 校验 recall_tokens、query_embedding 哈希与凭据一致、consumed ⊆ 凭据候选并集且归属——纯判定逻辑，伪造/跨用户零副作用拒绝 | ✅ |
| **新增 FR-R-05**：精确 Top-K 候选生成 | 精确路径保留（原生 `math.cosine` + 冲突冠军缓存 + 有界 Top-K）；2026-12-19（RFC-0014）起 LSH 作为候选加速层接入（≥1024 条启用；候选超 2048/空桶自动回退精确扫描），满足原 §10.2「允许升级为精确检索」的对称操作 | ✅ |

### 3.6 记忆治理（原文 §4.6）

| 条款 | Dyad 版 | 判定 |
|---|---|---|
| FR-G-01 确定性衰减 exp(-Δt/半衰期) | math.exp 已落地；HALF_LIFE_MS_SEMANTIC=30 天、EXPERIENCE=60 天、**L2=7 天（V1.6 统一）**、L4 取 L3 值、W_MAX=1.0、步长 +0.10 原样保留；基准 last_access | ✅ |
| FR-G-02 周期治理任务（每 10 分钟） | Dyad 无 sleep。降级两形态：**嵌入式档 = 上层显式调用 decay(now)/consolidate()**（原文本就提供此接口，语义等价）；服务器档 = spawn 空任务 + join_timeout 构造延时的轮询循环（可行但非正规构造，DM3 实测后决定是否补 time.sleep 内建，另行挂账） | 🟡 |
| FR-G-03 clear_user 物理清除 | 墓碑 → 强制 compaction（fs.read 全量重写 + fs.rename）→ 复扫验证 → **清除凭证写入审计日志**（V1.6：JSONL 审计段追加，含 user_id/删除计数/P3 结果，不通过返回值暴露）——原文流程完整保留 | ✅ |
| FR-G-04 嵌入器指纹校验 | 段首元数据行比对 embedder_id/dim/calibration；不匹配 → EmbedderMismatch 错误并禁止召回——原文语义保留 | ✅ |
| FR-G-05 增量迁移（256 条/批，双写，原子切换；V1.6 reindex_embeddings/pending/submit **库形态专属**，远程嵌入器 reindex_embeddings 返回 InvalidQuery、改走 pending 领取 (id, 原文) → 上层循环外预算 → submit 提交） | spawn + Channel 分批让出（Dyad 并发原语标准用法）；影子索引双写、失败回滚、reindex_status 进度——原文语义保留；Embedder 参数以 enum 派发传入；远程路径嵌入由上层预计算，内核零 embed 调用 | ✅ |

### 3.7 读时改写 RTR（原文 §4.7 / §6.5 / §7.4）

三通道、漂移护栏、不可变凭证链、回滚、critical 豁免——**全部语义原样保留**（纯函数管线，Dyad 强项：enum 通道 RewriteChannel、Option/Result 传播、match 穷尽）。形态改写：

| 要素 | Dyad 版 | 判定 |
|---|---|---|
| RewritePolicy 参数（表7-1 四默认值） | 原样（reinforce_step=0.10 / α=0.03 / β=0.02 / max_drift=0.15）——**min_fidelity 已随 V1.5 删除，漂移为唯一护栏** | ✅ |
| RewriteReceipt | context_hash → turn 序号（§2.3）；其余字段原样；凭证链 FIFO 归档（上限 100 万条）保留，归档不改可回滚性 | 🟡 |
| 语境同化 e' = normalize((1-α)e + αq) | 手写点积 + math.sqrt 归一化 | ✅ |
| 护栏范围（V1.5 收紧） | 漂移为唯一护栏，不设保真度校验；RewriteReceipt 无保真度字段；记忆内容准确性归冲突消解与矛盾判定 | ✅ |
| anchored 持久化状态 | 漂移超限时置 anchored=true 落盘，此后入口短路仅走通道一——Dyad 版为 JSONL 条目字段更新，语义原样 | ✅ |
| rollback 版本语义（V1.6） | 既有凭证不删除，下一 version 取当前最大 version + 1（不从目标版本重号）；SNAPSHOT_KEEP=16 窗口外版本回滚返回 InvalidQuery（凭证元数据仍可查）；窗口内已归档版本从冷存储读取回滚（TC-38） | ✅（纯逻辑） |
| anchor 不可变快照 | **显式深拷贝**（§2.3 引用语义条款），配测试锁定 | ✅（附强制条款） |

### 3.8 经验沉淀（原文 §4.8 / §6.3 / §7.5）

评分公式 V = 0.4·freq + 0.3·success + 0.3·reuse、表7-2 全部参数默认值、结构化保真校验（R ≥ 0.9 / D ≤ 0.25 / 来源 Fact 存在同 user / guidance 1~2048 字符——**V1.5 已删除保真度 F，校验为四项**）、superseded 溯源链、rollback_experience——**全部语义原样保留**。判定：

| 条款 | Dyad 版 | 判定 |
|---|---|---|
| FR-EX-01 价值分 | math.min ✅；相似簇计数用精确余弦（手写点积） | ✅ |
| FR-EX-02 草稿校验 | 原样（step_id 存在性 + 顺序一致性 + 覆盖率 R≥0.9 + 来源 Fact 存在同 user + guidance 非空 ≤2048；不解析自然语言） | ✅ |
| FR-EX-03 复用 | 原样 | ✅ |
| FR-EX-04 冲突判定 (a)/(b) | 原样（结构化同键异值 + 显式 conflicts_with） | ✅ |
| FR-EX-05 回滚 | 原样（深拷贝快照条款适用） | ✅ |
| FR-EX-06 上限 5000 条 | 原样 | ✅ |
| args_digest | String 摘要（§2.3） | 🟡 |

### 3.9 嵌入器（对应原文 §6.2 C2）

trait → enum 派发：

```
enum Embedder {
    Placeholder(PhState),   // DM1 占位实现（保留兼容）
    Remote(RemoteState),    // T-DM3-07 迁移远程路径
    HashFNV(HashState),     // ✅ 2026-12-19（T-DM4-04 / RFC-0013）：FNV-1a 正式版 hash-v1
}
fn embed(e: Embedder, text: String) -> List[Float] {
    match e {
        case Placeholder(s) => placeholder_embed(s, text)
        case HashFNV(s) => hash_embed(s, text)
        case Remote(_) => assert(false)
    }
}
```

**DM1/DM2 占位嵌入器（placeholder-v1）**：中文 bi-gram / 英文词切分（codepoints 实现规则与原文一致）→ token 数值化 = 码点求和 → 维度映射 = 商差法取模 dim → 计数 + L2 归一化。
**诚实边界声明**：码点求和不是好哈希（碰撞显著高于 FNV），占位版召回语义质量**必然低于**原文 HashEmbedder（hash-v1）；其 calibrate() 阈值**不沿用 0.55**——占位版阈值在 DM1 用受控语料实测校准后回填本文档，不预设。
**hash-v1 落地（2026-12-19，T-DM4-04）**：`Embedder.HashFNV` 用 FNV-1a 64 位对与 tokenize 同切分的 token 码点序列做序敏感哈希（修复 `'ab'`/`'ba'` 码点求和碰撞），桶索引 `(h & 0x7fffffffffffffff) % dim`，计数 + L2 归一化；`new_hash_fnv(dim)` 支持 1..=128。受控语料校准（`run_calibration_hash`，dim=64）：positive_min=0.12598815766974242 / negative_max=0.0，建议阈值 **0.06299407883487121**（`default_hash_calibration`）；与占位版（不分离，0.2335）相比正负例完全分离。
**阈值实测回填（2026-12-09，T-DM1-04 / TC-30，dim=64）**：受控语料 5 正例对 + 5 负例对（中英混合，固定字面量，同语料两次运行逐字段一致）。实测 positive_min=0.1336 < negative_max=0.3333——**正负例不分离**（码点求和碰撞噪声使异主题对相似度越过正例下界），坐实上述诚实边界；相似度分布 10 桶 `[1,3,2,1,1,0,1,1,0,0]`。建议阈值 = (positive_min + negative_max)/2 恒取中点 → **0.2335**（`embedder.default_calibration`；分离时即经典中点形态，重叠时为正例下界与噪声上界的折中）。含义：0.2335 档位下弱正例（相似度 < 0.2335）也会被 min_similarity 过滤拒收——placeholder-v1 召回语义质量低的定量证据，FNV 落地后须重新校准。

## 4　接口形态（对应原文 §6.6）

MemorySystem 门面接口（recall/commit_turn/consolidate/decay/clear_user/end_session/pin/conflict_history/distill_experience/trace/rollback/rollback_experience/reindex_embeddings/reindex_status/query_cold_archive）**方法集原样保留**，形态由 Rust trait 改为 Dyad 包内单一入口 struct 方法集。

| 原形态 | Dyad 版形态 | 判定 |
|---|---|---|
| 形态一 进程内库（crate/FFI） | **dyad pkg 源码包**：宿主 Dyad 程序 import 源码包直接调用（Dyad 无独立二进制库产物概念；dyad build/publish 包管理已有） | 🟡 形态改写 |
| 形态二 本机 HTTP（仅绑 127.0.0.1） | std.http.Server(addr, state) + json.parse/stringify，bind 传 127.0.0.1:{port}；REST 端点映射同一门面方法集。注：当前 http.Server 为单线程顺序处理（interp 后端），事件循环语义天然匹配；能力集除明示例外与形态一一致，访问令牌绑定 user 命名空间 | ✅（DM1 交付） |
| 形态三 本地 MCP（stdio JSON-RPC） | io.stdin_line() 已落地（P0 实测管道回环）✅；MCP 消息编码/工具映射为纯工程量。**排期挂账 DM4**（能力已备，优先级让位于内核切片） | ⏸（基础已备） |

三形态共享内核、**除明示例外能力集一致（V1.6）**、纯本地不出网、0.0.0.0 不可达——TC-18（单一门面一致性）随之保留。明示例外：`set_token_counter` 与 `reindex_embeddings/pending/submit` 为**库形态专属**（后三者因 Embedder 入参或全库原文暴露面）；HTTP 的 consolidate/decay/reindex_status 需独立 admin 令牌（MCP stdio 以本机进程信任边界运行，全局治理直接可用）；HTTP 鉴权为访问令牌绑定 user 命名空间，请求体中全部 user_id（含 draft 内）须与令牌一致，不一致返回 403。

## 5　并发模型映射（对应原文 §6.7）

单线程事件循环骨架**原样保留**（所有状态变更串行执行、内核无锁、FIFO、长任务分批让出）。Dyad 原语逐项对应：

| 原文要素 | Dyad 版 | 判定 |
|---|---|---|
| 有界队列（默认 1024） | `Channel[MemoryRequest](1024)` | ✅ |
| 队列满非阻塞拒绝（错误响应，不阻塞接收） | ⚠️ Channel.send 为阻塞语义，无 try_send（P1 RFC #10 挂账）。**降级**：上层请求自带 join_timeout 超时；超时计入丢弃计数并返回 Busy。语义差异声明：降级版占用调用方协程直至超时，非真非阻塞投递 | 🟡 |
| 事件循环 | 主任务 `for req in ...` + select | ✅ |
| ReplySender 回投 | 每请求随行一条响应 Channel | ✅ |
| 长任务分批让出（REINDEX_BATCH=256） | 单线程协作式，批末回队首——原语义保留 | ✅ |
| Send+Sync 所有权边界 | Dyad 无所有权系统，单任务持有全部状态 + Channel 传消息——比原文更简单，串行语义等价 | ✅ |

## 6　关键算法（对应原文 §7）

算法逻辑与参数默认值**逐条原样翻译**（§3.5~§3.8 已覆盖）；仅以下三处实现形态改写：

| 算法 | 改写点 |
|---|---|
| §7.1 综合评分 | recency 用 math.exp ✅；frequency 的 min ✅；层权重表原样；ABSTRACTION_DISCOUNT=0.2 折扣原样 |
| §7.3 扩散激活 | 伪代码逐条翻译；"已扩展"集合用 Map[String, Bool]；Top-K 用 List.sort_by |
| §7.2/§7.4/§7.5 | 无改写——巩固/改写/沉淀均为纯逻辑，原文伪代码即 Dyad 实现蓝本 |

## 7　非功能需求降档（对应原文 §8）

### 7.1 性能指标对照（原文 §8.1）

降档依据：Dyad VM 数值循环吞吐比原生 Rust 低 1~2 个数量级（bench_gate 实测 fib vm 1.16s / loop_sum vm 0.23s，见差距分析 §3.5）。

| 指标 | 原文目标 | Dyad 版目标 | 说明 |
|---|---|---|---|
| L1 命中延迟 | < 1 ms @ 32 轮 | **< 1 ms**（保留） | 内存 Map 查找；**DM1 实测（release vm，dim=64，32 轮满载，`mono_us` 计时，10×50 样本）：P50 0.0505 ms / P99 0.0724 ms 达标**（interp P99 0.1158 ms）。修正：凭据留存原每次全表计数（O(n)），已改全局 ≤10,000 快路径 |
| L2 召回 P99 | < 20 ms @ 1 万条 | **< 200 ms** @ 1 万条 | 数量级降档；精确 Top-K 候选路径 + LSH 加速层（RFC-0014）。**DM4 复测（2026-12-19，release vm，dim=128，10k 条×20 样本）：P50 114.2 / P99 120.1 / max 120.1 ms —— 达标**（`embedder.cosine` 转接原生 `math.cosine` + 冲突冠军缓存 + 有界 Top-K；LSH ≥1024 条启用，退化桶回退精确扫描） |
| L3 召回 P99 | < 50 ms @ 10 万条 | **< 500 ms** @ 10 万条 | 精确 Top-K + LSH 候选（RFC-0014）。**DM4 复测（release vm，dim=128，100k 条×10 样本）：P50 407.0 / P99 436.6 / max 436.6 ms —— 达标**（冲突冠军派生缓存消除每次 10 万条键构建；评分内联常量 + 有界 Top-K 去除全量排序；LSH 退化桶自动回退精确扫描） |
| 图谱扩散 P99 | < 100 ms @ 20 万节点 | **< 1,000 ms @ 2 万节点** | 规模与延迟双降档；容量条款仍按 20 万节点保留，性能验收按 2 万节点。**DM4 实测（vm，20,000 节点 + 19,999 边×10 样本）：P50 467.7 / P99 558.5 ms —— 达标** |
| 单条写入吞吐 | ≥ 10,000 条/秒 | **实测回填：≈ 108.9 Episode/秒（54.43 turn/秒）** @release vm dim=64 512 MB 档 | DM1 实测：recall+commit_turn 全链（tokenize+embed+JSONL 双写）200 turn=3,674 ms；每 turn 2 Episode。瓶颈为同步 fs.append 落盘；turn 延迟 P50 16.663 ms / P99 45.701 ms（interp 41.10 turn/s，P99 60.942 ms） |
| 索引重建 | ≤ 60 s @ 10 万条 | **实测回填：5.58 s @ 10 万条（vm，P0 值模型瘦身后复测；前测 5.91 s；interp 前测 7.28 s；RFC-0016 复测 7.01 s）——达标** | T-DM2-07 实测（`index_rebuild` 内存态 10 万 Episode → 倒排索引，`mono_us` 计时；P0 瘦身后 RSS 增量 ≈ 663.6 MB（151,384→830,868 kB，前测 ≈ 946.7 MB）；RFC-0016 复测 RSS 增量 ≈ 311.9 MB（120,812→440,188 kB），见 §7.2） |

### 7.2 资源占用（原文 §8.2）

- **T-DM2-07 内存分账实测回填 + P0 值模型瘦身复测（2026-12-18，`dyad run engram_perf_mem.dyad --backend vm|interp`，Linux `/proc/self/status` VmRSS 增量口径；以下为 vm 数值）**：Dyad 值模型 `Value` 原 80 B（`EnumVariant` 含两个 String + Vec 撑大）；**P0 瘦身后 `Value` = 32 B**（`EnumVariant` 整块 `Rc<EnumVariantVal>` 装箱 + `Struct` 类型名 `Rc<str>`，回归锁 `value_size_is_32`）——受控规模实测每条常驻内存（括号内为瘦身前）：
  - Episode + 嵌入：dim=128 **6,311.1 B/条**（13,490.6）、dim=64 **4,479.4 B/条**（8,529.5）；嵌入向量每 Float ≈ 40 B（原 80 B）；Episode 结构体本体 ≈ 2.1 KB（仍为 13 字段 HashMap + 嵌套 MemoryId struct）
  - 倒排索引：**3,733.1 B/Episode**（5,742.6；postings 每项为装箱 MemoryId struct，docs 存 token 键列表）
  - Fact + 嵌入：dim=128 **6,851.2 B/条**（14,241.8）、dim=64 **4,800.5 B/条**（9,121.8）
  - 召回凭据（候选 8 条 + 查询向量副本）：dim=128 **9,252.9 B/条**（17,715.2）、dim=64 **7,202.8 B/条**（12,595.2）
  - 进程空载基线 RSS：vm 18.4 MB（18,868 kB）/ interp 19.3 MB
- **RFC-0016 二次瘦身复测（2026-12-19，`dyad run engram_perf_mem.dyad --backend vm`；struct 共享形状驻留 + `StructInst{shape, values: Box<[Value]>}`，MemoryId 自动紧凑）**：每条常驻内存进一步下降——Episode dim128 **4,800.5 B**（前 6,311.1，−23.9%）、dim64 **3,230.9 B**（前 4,479.4，−27.9%）；倒排索引 **2,007.0 B/条**（前 3,733.1，−46.2%）；Fact dim128 **5,297.5 B**（前 6,851.2，−22.7%）、dim64 **3,250.2 B**（前 4,800.5，−32.3%）；凭据 dim128 **6,357.0 B**（前 9,252.9，−31.3%）、dim64 **4,304.9 B**（前 7,202.8，−40.2%）；重建 RSS 增量 **≈311.9 MB**（120,812→440,188 kB，前 663.6 MB），重建时限 7.01 s（仍 ≤60 s）；本次进程空载基线 29.1 MB（环境口径较前次 18.4 MB 偏高）。**原容量投影 1,220.6 → 890.4 MB（−27.1%，仍超 512 MB；剩余占用 85% 为 `List[Float]` 嵌入向量）**；64 MB 档原缩减口径投影 483.2 → 306.3 MB（−36.6%）。
- **512 MB 上限定案（2026-12-18，T-DM2-07；P0 瘦身后复测更新；2026-12-19 RFC-0016 复测修订）**：按原文容量上限（L2 5 万 / L3 10 万 / 凭据 1 万 / 索引随 L2）投影 DM2 组件 = **890.4 MB**（P0 后 1,220.6 MB；瘦身前 2,444.3 MB；仍为 512 MB 的 1.74 倍，主因为嵌入向量 `List[Float]` 每维 32 B，且未计 DM3 图谱/经验/改写凭证）。**定案不变：512 MB 档位保留为硬预算，Dyad 版 512 MB 档容量上限 L2 ≤ 10,000 Episode / L3 ≤ 6,000 Fact / 召回凭据 ≤ 500（dim ≤ 128）**（RFC-0016 后 DM2 组件 98.3 MB，较前 139.4 MB）：

  | 组件 | 配置与上限（Dyad 512 MB 档） | 实测内存（瘦身后） | 预算 |
  |---|---|---|---|
  | L2 情景记忆 + 嵌入 | 10,000 条 × dim≤128 × f64 | 45.8 MB | ≤ 45.8 MB |
  | 倒排索引 | 随 L2 10,000 条 | 19.1 MB | ≤ 19.1 MB |
  | L3 语义事实 + 嵌入 | 6,000 条 × dim≤128 × f64 | 30.3 MB | ≤ 30.3 MB |
  | 召回凭据 | 500 条（候选 8 + 查询向量副本） | 3.0 MB | ≤ 3.0 MB |
  | 运行基线 | vm 空载 RSS | 18.4 MB（本次实测 29.1 MB） | ≤ 29.1 MB |
  | DM3 图谱/经验/改写凭证 + 运行预留 | 待 DM3 实测 | — | ≤ 384.6 MB |
  | 合计 |  |  | ≤ 512 MB |

  若需保留原文全量容量（L2 5 万 / L3 10 万 / 凭据 1 万），仍需 ≥ 890.4 MB（DM2 单项）+ DM3，服务器档预算须上调，或将 Engram 嵌入向量从 `List[Float]` 迁移到 `Float32Array`（512 B/128 维，预计总投影可降至 ~350 MB 量级，需改接口契约与持久化格式，另立任务评估）。
- **嵌入式 64 MB 档定案（2026-12-18，T-DM2-07；P0 瘦身后复测更新，2026-12-19 RFC-0016 修订，dim ≤ 64）**：原缩减口径（L2 5 万 + L3 5 千 + 凭据 1 万 + 索引随 L2）瘦身后投影 **306.3 MB**（P0 后 483.2 MB；瘦身前 844.2 MB），仍远超 64 MB。**定案：64 MB 档 L2 ≤ 1,000 / L3 ≤ 1,000 / 凭据 ≤ 200**：DM2 分账 8.9 MB（L2 3.1 + 索引 1.9 + L3 3.1 + 凭据 0.8）+ 基线 18.4~29.1 MB = 27.3~38.0 MB，余 ≥26.0 MB；DM3 图谱/经验在该档关闭或另行裁剪（沿用原文"超预算裁剪配置档，关闭 LSH 与图谱"备选条款）；若嵌入维度超过 64，初始化直接失败而不静默降级。
- dim 硬上限服务器档 256 → **128**（f64 翻倍补偿：10 万条 × 128 维 × 8B ≈ 102 MB，与原文 f32/256 维等额）保留；嵌入式档 dim ≤ 64 保留。
- 段总量上限 4 GB 保留（JSONL 明文体积更大）。**DM1 实测回填（`fs.size` 字节口径）：dim=64、ASCII 受控语料 672.135 B/Episode → 4 GiB ≈ 6,391,320 条 Episode**（中文字段按 3 B/字符实际会更大，属偏乐观上界）。
- ~~嵌入式档二进制产物 < 2 MB~~ **条款作废**：Dyad 无独立二进制产物概念（release 二进制 31 MB 系 pyo3 宿主，非用户产物）。替代条款：**记忆层交付物 = .dyad 源码包**，宿主 VM 由 Agent 侧提供；源码包体积目标 < 200 KB（文本形态，可静态审计）。**T-DM4-02 实测（2026-12-19）：明文源码 660 KB（含内联验收测试；生产部分约 406 KB）—— 未达 200 KB 目标；gzip 口径 150 KB < 200 KB。** 超因：DM1~DM4 全量功能面 + 内联测试自然膨胀；如须明文 <200 KB 需发布剥离测试与 perf/calibrate 入口（未实施，按实测回填）

### 7.3 可靠性（原文 §8.3）

| 条款 | Dyad 版 | 说明 |
|---|---|---|
| checkpoint 后可完整恢复；断电丢失 ≤ 5 秒 | **保留** | fs.append 每写即落盘（OS 页缓存语义），5 秒口径不放宽；断电测试按原文 9.2 杀进程法 |
| 校验失败不崩溃、跳过并告警 | 保留（JSONL 行级校验和，§2.4） | 校验强度弱于 CRC32，已知取舍 |
| 索引可从日志重建，≤ 60 s @ 10 万 | 语义保留，**时限留白**待 DM2 实测回填 | — |

### 7.4 安全与隐私（原文 §8.4）

P1 单向性 / P2 明文扫描 / P3 删除可验证性 / 不存密钥——**全部原样保留**。Dyad 版形态说明：

- P2/P3 的扫描对象从二进制段改为 JSONL 行（更易扫描，判定依据不变：记录内完整 user_id 字符串）。
- P3 唯一例外（clear_user 凭证链随删）原样保留。
- 不主动出网：std.http 仅作本机服务形态监听 127.0.0.1，无任何 client 出网调用；代码审计项。
- **T-DM4-03 隐私验收结果（2026-12-19，`engram.dyad::test_tc25_p123` + `docs/Engram_Dyad版_隐私与出网审计报告.md`）**：P1 反演接口扫描 0（轨迹字段仅 `args_digest`）；P2 全 data_dir 递归 `.jsonl` 扫描身份证/银行卡/API Key 模式命中 0；P3 `clear_user` 后 `p3_scan_user` 10 路径残留 0、非审计段物理无完整 user_id、他用户完整；出网 client 调用扫描 0（内核模块无 `http.` 引用，仅 `httpd.dyad` 本机监听经 `http_bind_ok` 守卫）。

## 8　测试与验收映射（对应原文 §9）

### 8.1 42 个 TC → Dyad 版映射

`dyad test` 脚手架（test_ 前缀 + assert/assert_eq）承载功能断言；延迟/吞吐类用 time.mono_ms() 计时（已落地）+ 外部压测脚本承载。源 SRS V1.2 的 28 条 TC 已扩至 V1.6 的 42 条，本表按 V1.6 全量映射。

| TC | Dyad 版处置 | 阶段 |
|---|---|---|
| TC-01 会话缓存命中 | dyad test + mono_us 计时（< 1 ms 定案，批量采样统计分位） | DM1 |
| TC-16 本机 HTTP 接入（仅绑 127.0.0.1） | dyad test + 脚本验证 0.0.0.0 不可达 | DM1 |
| TC-18 单一门面一致性 | 形态审查 + 三形态同用例回归 | DM1 起 |
| TC-23 嵌入器不兼容检测 | dyad test（段头指纹 vs 当前 dim） | DM1 |
| TC-05 用户隔离 | dyad test（按 ID/按用户接口权限错误码非空结果 + 拒绝日志计数；HTTP 令牌与请求体 user_id 不一致 403） | DM1 |
| TC-02 巩固触发 | dyad test（注入 2 小时跨度事件） | DM2 |
| TC-03 冲突消解 | dyad test（conflict_history 可查） | DM2 |
| TC-06 彻底清除 | dyad test + 复扫断言 | DM2 |
| TC-26 前缀分配与身份判定 | **改写**：原碰撞场景不复存在（序号分配无碰撞），验证 prefix 唯一分配 + 完整 user_id 身份判定 + 清除不误删 | DM2 |
| TC-27 冷归档显式查询 | dyad test（归档不进常规召回） | DM2 |
| TC-04 扩散激活（无第 3 跳） | dyad test（按 (node, depth) 断言） | DM3 |
| TC-07 语境同化可观测（D 单调增） | dyad test | DM3 |
| TC-08 漂移护栏 Anchored | dyad test | DM3 |
| TC-09 critical 豁免 | dyad test（50 次改写表示不变） | DM3 |
| TC-10 改写可回滚 | dyad test（5 次 → rollback 至 v2） | DM3 |
| TC-19 RTR 触发链（仅 consumed 改写） | dyad test | DM3 |
| TC-20 护栏范围（删/换来源 Fact 后仍只按漂移护栏改写，RewriteReceipt 无保真度字段） | dyad test | DM3 |
| TC-22 L4 规模上限 | dyad test（容量逻辑）；性能部分按 §7.1 的 2 万节点口径 | DM3 |
| TC-24 嵌入维度迁移 | dyad test（分批让出、双写、原子切换、失败回滚） | DM3 |
| TC-11~14 经验沉淀四用例 | dyad test（V 计算/保真护栏/复用计数/superseded 链） | DM3 |
| TC-21 抽象职责边界 | dyad test（零依赖保持断言） | DM3 |
| TC-28 抽象度排序消费 | dyad test（(1-0.2×a) 折扣） | DM3 |
| TC-29 L1 计量入口覆盖 | dyad test（注入计数器后全量重算 + 超限淘汰；恢复内置近似计量） | DM1 |
| TC-30 阈值校准 | 占位嵌入器受控语料校准报告（§3.9 / 开放问题 #1） | DM1 |
| TC-31 结构化草稿归属 | dyad test（仅提交 FactDraft/RelationDraft，无任何 NLP 路径） | DM2 |
| TC-32 草稿命名空间 | dyad test（引用他人 Episode/Fact 的草稿被拒 + 拒绝日志） | DM2 |
| TC-33 经验指导文本 | dyad test（guidance 原样注入；空/超 2048 拒绝） | DM3 |
| TC-34 回复文本入库 | dyad test（User/Assistant 双 Episode，嵌入引用各自指向 query/reply 向量） | DM1 |
| TC-35 定时触发 | mono_ms 差值轮询实测（空闲时 checkpoint/治理/迁移推进，FR-G-02 降级形态） | DM2 |
| TC-36 索引事务一致性 | dyad test（注入索引更新失败后整笔回滚、无悬挂状态；RTR 失败不写 Episode） | DM3 |
| TC-37 CRC 重同步 | **改写**：JSONL 行级校验和失败 → 跳过该行 + log.warn，不崩溃（§2.4） | DM1 |
| TC-38 凭证归档后回滚 | dyad test（FIFO 归档后 archived_count 正确；窗口内归档版本从冷存储回滚成功） | DM3 |
| TC-39 远程嵌入器不阻塞 | dyad test（内核 embed 调用计数 == 0；未预计算嵌入的写入被拒；分批提交期间召回可用） | DM3 |
| TC-40 图谱阈值独立 | dyad test（激活 0.2 的 2 跳节点 + min_similarity=0.55 仍返回） | DM3 |
| TC-41 事件复用与事实去重 | dyad test（同事件双事实键均入库；重复提交合并取 max confidence；同键异值同事件拒绝） | DM2 |
| TC-42 快照保留窗口 | dyad test（改写 20 次 → rollback v21 成功；rollback v1 返回 InvalidQuery 且元数据可查） | DM3 |
| TC-25 隐私验收 P1~P3 | 脚本审计 + 复扫 | DM4 |
| TC-15 库形态接入 | **改写**：源码包接入（宿主 import，结果与服务形态一致） | DM4 |
| TC-17 本地 MCP 接入 | 挂账（io.stdin_line 已备） | DM4 |

### 8.2 验收标准

沿用原文 §9.3：全部映射后功能用例通过、§7.1 降档后性能指标达标、可靠性无数据丢失越界、隐私逐项确认；数据丢失/跨用户泄露/进程崩溃三类 P0 缺陷阻断。新增：**每处 🟡 降级条款的实现须与其"语义差异声明"逐条对照验收**，防止降级实现悄悄偏离声明。

## 9　里程碑（对应原文 §10.1 M1~M7）

| 阶段 | 交付物 | 出口条件 |
|---|---|---|
| DM1 | 存储层（JSONL 段+校验和+续号）+ L1/L2 + 占位嵌入器 + 精确 Top-K 召回 + HTTP 形态 | TC-01/05/16/23/29/30/34/37（JSONL 改写版）通过；写入吞吐与 L1 延迟实测回填 §7.1 |
| DM2 | L3 语义记忆（巩固/冲突/衰减）+ 倒排索引 + clear_user compaction + 冷归档 + 命名空间 | TC-02/03/06/26/27/31/32/35/41 通过；重建时限实测回填；512 MB 分账回填 |
| DM3 | L4 图谱 + 扩散激活 + RTR 全管线 + 经验沉淀 + 维度迁移 | TC-04/07~14/19/20/22/24/28/33/36/38/39/40/42 通过 |
| DM4 | MCP stdio 形态 + 源码包形态 + 隐私验收 + 集成 | TC-15/17/25 通过，全量回归 |
| （T-DM4-04 增补） | LSH 索引、FNV 正式嵌入器 | ✅ 2026-12-19 已落地（RFC-0013/0014）：HashFNV 校准阈值 0.06299407883487121；L2 P99 120.1 ms / L3 P99 436.6 ms 达标 |

原文里程碑的存储编解码（M1）并入 DM1，M3/M4 并入 DM2/DM3，M5/M6 并入 DM3，M7 并入 DM4。

## 10　开放问题清单（实现前须定案）

| # | 问题 | 依赖 | 阻塞阶段 |
|---|---|---|---|
| 1 | 占位嵌入器 calibrate() 阈值：受控语料实测后回填 §3.9 | ✅ 已销项（T-DM1-04）：positive_min=0.1336 < negative_max=0.3333（不分离），建议阈值中点 0.2335 | DM1 done |
| 2 | 写入吞吐 / L1 延迟实测值回填 §7.1 | ✅ 已销项（T-DM1-12）：L1 P99 0.0724 ms、写入 54.43 turn/s | DM1 done |
| 3 | ✅ 已销项（2026-12-18，T-DM2-07 + P0 值模型瘦身；2026-12-19 RFC-0016 二次瘦身复测）：Value 80B→32B，struct 共享形状驻留 + 紧凑字段数组，实测回填 §7.2；原容量投影 1.19 GB→890.4 MB（仍超 512 MB，主因为嵌入向量 List[Float]）；512 MB/64 MB 档容量定案不变 | 无 | DM2 已定案 |
| 4 | 队列满拒绝的降级形态（join_timeout+Busy）在压测下的行为确认；是否提前补 Channel.try_send | P1 RFC #10 | DM1 压测 |
| 5 | FR-G-02 服务器档周期任务：join_timeout 轮询是否可靠；考虑 time.sleep 内建（新 P1 候选） | **已定案（T-DM3-08，2026-12-18）**：实测空任务 join_timeout 立即 Ok（0ms）、通道阻塞任务 interp 报错/vm 死锁、自旋任务 200 次 join_timeout 全 Elapsed 但 wall 仅 18ms（VM 虚拟步进无真实延时）→ join_timeout 轮询不可作为服务器档周期延时；**time.sleep 内建挂账 P1**，服务器档由宿主定时器/外部循环显式调用 decay(now)/consolidate() | DM3 done |
| 6 | LSH / FNV-1a / 位域 MemoryId（如需回归原文形态） | ✅ 已销项（2026-12-19，RFC-0013/0014）：LSH + HashFNV 落地；位域 MemoryId 未做（保持 3 字段 struct） | DM3+ done |
| 7 | args_digest 是否需要记忆层内建哈希 | P1 RFC #8/#9 | 不阻塞（上层提供摘要串） |

---

*基线：Dyad v0 @ 2026-12-08（682 测试绿，P0 七项内建：time.mono_ms/unix_ms、math 九内建、Map keys/values/items/size、List.sort/sort_by、String.codepoints、fs.rename、io.stdin_line，签名见 [标准库_v1 §8](标准库_v1.md)）。源文档 SRS V1.6。改写判定依据：[Engram对Dyad差距分析_v1](Engram对Dyad差距分析_v1.md)。*

## 修订记录

| 版本 | 日期 | 变更 |
|---|---|---|
| v1 | 2026-12-08 | 初版：基于 SRS V1.2 的逐条改写，随 P0 七项内建落地定稿 |
| v1.1 | 2026-12-08 | 源 SRS 同步至 V1.6：删除保真度 F（护栏仅漂移，RewritePolicy 改四参数）；补 rollback 版本语义（version=max+1）与 SNAPSHOT_KEEP=16 快照窗口；巩固改提交时写入；清除凭证改审计日志；reindex 组库形态专属 + 远程 pending/submit 路径；L2 半衰期统一 7 天；三形态能力集明示例外（admin 令牌/库形态专属/令牌绑定命名空间）；命名空间表持久化条款；召回凭据校验链（FR-RW-01）补入 §3.5；TC 映射表按 42 条补齐并修正 TC-20 条目名；差距分析引用升 v1 |
| v1.2 | 2026-12-18 | T-DM2-07 回填：§7.1 索引重建实测 5.91 s @10 万（vm）/7.28 s（interp）；§7.2 每条常驻内存实测（Dyad 装箱开销）与 512 MB / 64 MB 档容量定案；§10 开放问题 #3 销项 |
| v1.3 | 2026-12-19 | DM4 回填：§7.1 L2/L3/图谱降档指标实测（图谱 558.5 ms 达标；L2 596.3 ms / L3 5,227.1 ms 未达，与 LSH 挂账绑定）；§7.2 源码包体积实测 660 KB 明文（gzip 150 KB）未达 200 KB 目标；§7.4 隐私 P1~P3 与出网审计结论；§10 开放问题 #1/#2 销项、#6 维持挂账 |
| v1.4 | 2026-12-19 | T-DM4-04 回填（RFC-0013/0014）：§2.5 LSH 落地；§3.5 FR-R-05 升格 ✅；§3.9 HashFNV 正式版落地并回填校准阈值 0.06299407883487121；§7.1 复测 L2 P99 120.1 ms / L3 P99 436.6 ms 达标；§10 #6 销项（LSH/FNV 已落地，位域 MemoryId 保持未做） |
| v1.5 | 2026-12-19 | RFC-0016 二次瘦身回填：§7.2 新增 struct/MemoryId 紧凑编码复测（Episode dim128 4,800.5 B、索引 2,007.0 B/条、原容量投影 890.4 MB、重建 RSS 增量 ≈311.9 MB）；§7.1 索引重建补复测 7.01 s；512 MB/64 MB 档 DM2 分账与预算同步更新（定案容量不变）；§10 #3 补充复测结论 |
