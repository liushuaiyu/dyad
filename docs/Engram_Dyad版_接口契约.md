# 接口契约 — Dyad 版

> 模块边界上的精确数据结构与函数签名（Dyad v0.x 形态）。**语义权威：[Engram 仓库 03-接口契约](../../Engram/docs/03-接口契约.md)**——语言无关的行为/错误/调用时机语义引用其章节号，不复制正文防漂移；本文只补 Dyad 形态差异与 Dyad 特有约束。
> 权威优先级：**本文 > [衍生需求 v1.1](Engram衍生需求_Dyad版_v1.1.md) > [架构设计 Dyad 版](Engram_Dyad版_架构设计.md) > [测试计划 Dyad 版](Engram_Dyad版_测试计划.md)**。与上述文档冲突时以本文为准并回改。
> 需求层权威：[Engram经验沉淀记忆层需求规格说明书](../Engram经验沉淀记忆层需求规格说明书.md) V1.6（字段定义以 SRS §5.1 / §6.1~6.4 代码块为唯一权威，本文不复制字段表）。
> 状态：**定稿**（2026-12-08，经用户确认；后续变更走文末变更记录）

## 1. 契约总则

- **语言与依赖面**：实现语言 Dyad v0.x，仅用内建与 std 模块（fs/log/env/json/csv/http/time/math/io），不引入 dyad-pkg 三方包（C1 改写，见衍生需求 §1）。
- **门面形态**：Dyad 无 trait（P1 RFC #13 挂账），原文 `MemorySystem` 门面（Engram 03 §3）改为**包内单一入口 struct `MemorySystem` + 模块级自由函数集**：所有方法以自由函数呈现，首参恒为 `ms: MemorySystem`（引用语义，engine 为全部内核状态的唯一持有者）。三形态共享同一函数集，除明示例外能力集一致（Engram 03 §5）。
- **命名空间规则**：原文规则原样保留（Engram 03 §1）——按 ID/按用户操作首参或结构字段携带 `user_id: String`；内核以记录内完整 user_id 字符串复核归属；`MemoryId.prefix` 仅快速过滤，非身份依据（衍生需求 §2.1/§2.2）。
- **错误语义**：统一返回 `Result[_, MemoryError]`（Dyad 原生，`?` 传播）。权限拒绝、参数非法、同源校验失败一律 `InvalidQuery`（明确拒绝，不返回空结果）；容量超限 `CapacityExceeded`；指纹不符 `EmbedderMismatch`；磁盘层 `Storage`/`CorruptedRecord`。错误信息必须含 user_id 或 MemoryId 之一以便定位（Engram 03 §1）。公共接口禁止 panic 逃逸——Dyad Panic 仅程序员 bug（类型不符、must 约束失效、Int 溢出），不得作为业务错误通道。
- **契约校验**：struct 字段合法性用 `must` 声明（Dyad 强项）：user_id 长度、top_k 上限、guidance 1~2048 字符、confidence∈[0,1] 等在类型上锁定，不散落在函数体内。
- **并发约束**：全部状态变更函数仅在单线程事件循环内调用（架构设计 Dyad 版 §2.2）；只读函数 `trace`/`conflict_history`/`reindex_status` 同样只在循环内调用。嵌入的本地实现为纯函数，允许循环内同步调用；远程实现**不得出现在任何内核路径**（INV-8，Engram 03 §6）。
- **确定性**：相同输入序列（相同请求、相同状态、相同时钟值）产生相同输出与凭证；内核无随机性（INV-10）。
- **版本策略**：JSONL 段首元数据行 `"format": 1`（衍生需求 §2.4）；嵌入器指纹变更走 reindex 迁移（FR-G-05）；对外函数集增删须同步修订本文与 SRS，但只有记录布局变化才升 format 版本。
- **数值口径**：嵌入向量 `List[Float]`（f64）；服务器档 dim 硬上限 **128**、64 MB 档 **≤64**（衍生需求 §7.2）；时间戳/序号 `Int`（i64）；`args_digest` 为上层提供的 `String` 摘要串；`context_hash` 为 turn 序号 `Int`（衍生需求 §2.3）。

## 2. 公共类型

### 2.1 基础标识

```dyad
struct MemoryId {
    prefix: Int,   // 命名空间注册序号（0,1,2,…），仅快速过滤，非身份依据
    layer: Int,    // 1=Working 2=Episodic 3=Semantic 4=Graph 5=Experience
    seq: Int,      // 进程内单调递增序号，段文件持久化续号
}

// 上层注入的精确 token 计数：Dyad 函数类型（原 TokenCounter 闭包形态）
// 恢复内置近似计量 = 重新注入 builtin_token_counter（无独立移除接口，Engram 03 §3.7）
fn builtin_token_counter(text: String) -> Int
```

### 2.2 SRS 类型 → Dyad 类型映射

字段定义仍以 SRS §5.1 / §6.1~6.4 为唯一权威；本表只列**类型形态替换**，字段名与语义约束不变：

| SRS 类型（权威） | Dyad 版 | 说明 |
|---|---|---|
| `MemoryId = u128` 位域 | `struct MemoryId`（§2.1） | 衍生需求 §2.1；身份判定一律按完整 user_id 字符串 |
| `Vec<f32>` | `List[Float]` | f64；dim 上限 128（衍生需求 §7.2） |
| `u64` 时间戳/session_id/turn 序号 | `Int` | time.unix_ms 已落地 |
| `args_digest: u64` | `String` | 上层单向摘要串，记忆层不解析不保存原文 |
| `context_hash: u64` | `Int`（turn 序号） | 事件循环内单调递增；(session_id, turn_seq) 组合保证跨会话唯一 |
| `u32` 计数字段 | `Int` | 超集 |
| `Arc<dyn Fn>` TokenCounter | `fn(String) -> Int` 函数值 | §2.1 |
| `Arc<dyn Embedder>` | `enum Embedder`（§4） | enum 派发模拟 trait |
| `Result<T, MemoryError>` / `Option<T>` | 语言原生 | `?` 传播 |
| `&str` 借用 | `String` | Dyad 引用语义，无借用 |
| `Vec<T>` | `List[T]` | — |
| `HashMap/HashSet` | `Map[K, V]` | 迭代序=按键升序确定性序（P0 已落地） |

⚠️ **引用语义条款**（衍生需求 §2.3）：Dyad struct 为引用语义——RTR 的 anchor 不可变快照、rollback 版本快照**必须显式深拷贝构造**，禁止直接引用赋值；实现时以 `dyad test` 用例锁定（快照后修改原对象，断言快照不变）。

### 2.3 `MemoryError`（Dyad 定义，本文权威）

```dyad
enum MemoryError {
    CapacityExceeded,                      // 容量超限（无载荷，由调用上下文补充定位）
    InvalidQuery(String),                  // 参数非法/权限拒绝/同源校验失败，载荷含 user_id 或 MemoryId 之一
    Storage(String),                       // 磁盘层失败，载荷含路径与动作
    CorruptedRecord(Int),                  // Int = 段内行号（原 u64 段内偏移的 Dyad 形态）
    EmbedderMismatch(expected: Int, actual: Int),  // 段头指纹维度 vs 当前 Embedder dim
}                                          // RFC-0007 命名字段载荷（2026-12-10 回改，构造 `EmbedderMismatch(expected: .., actual: ..)`）
```

### 2.4 类型级约束（引用 Engram 03 §2.1，仅列 Dyad 差异与补充）

| 类型 | 权威定义 | Dyad 版补充约束 |
|---|---|---|
| `MemoryLayer` | SRS §5.1 | 5 个变体与 `MemoryId.layer` 1~5 一一对应；`layers` 列表为空视为全部层 |
| `Role` | SRS §5.1（User/Assistant） | 仅由 commit_turn 写入，外部不可指定 |
| `MemoryError` | 本文 §2.3 | `CorruptedRecord` 载荷为 JSONL 段内行号；`EmbedderMismatch` 为命名字段 `expected`（段头维度）/`actual`（当前 dim） |
| `Context` / `ContextOwned` | SRS §5.1 | `now` 由调用方提供（Unix 毫秒），内核不自取时钟；Dyad 无借用，形态层跨线程投递统一用 Owned 版本 |
| `RetrievalQuery` | SRS §6.3 | `top_k` 上限 100（must）；`min_similarity` 须与当前嵌入器配对（来源 calibrate 或上层覆盖） |
| `RetrievalHit` | SRS §6.3 | `embedding` 恒可取（INV-3）；`is_critical` 仅 L3 Fact 命中可能为 true；`recall_token` 由内核填充，调用方只读 |
| `RecallReceipt` | SRS §6.3 | 内核私有留存 + 随命中返回 token；单会话上限 10,000 条 FIFO；`query_embedding_hash(u64)` → `query_embedding: List[Float]` 留存向量副本（Dyad 无 FNV，比对为逐点比较，语义等价） |
| `TraceResult` | SRS §6.3 | `oldest_available_version` 为 SNAPSHOT_KEEP=16 窗口内最早可回滚版本；归档不改可回滚性（Engram 03 §2.1） |
| `ReindexReport` / `MigrationStatus` / `ReindexItem` | SRS §6.3 | `failed` 计数 = 无原文、归属不符或维度不符者；`status` 四态见 FR-G-05 |
| `EpisodeFilter` / `EpisodeFilterOwned` | SRS §6.3 | `limit` 上限 1,000（must）；Owned 版本仅供跨线程投递 |
| `FactDraft` / `RelationDraft` / `TaskTrace` / `TraceStep` / `ExperienceDraft` | SRS §5.1 | 嵌入字段必填且 dim 匹配（INV-4）；confidence∈[0,1]、strength∈(0,1]（must）；guidance 1~2048 字符由 `distill_experience` 运行期校验拒绝（T-DM3-06：移除 must 以便 TC-33 可注入空/超长草稿）；`FactDraft.critical` 由上层显式提交（缺省 false），内核不推断 |
| `Episode` / `Fact` / `Entity` / `Relation` / `Experience` | SRS §5.1 | `Entity` 不出 API；`Relation` 仅作 upsert_relation 输入不作查询结果；其余仅经查询/蒸馏接口返回 |
| `RewritePolicy` / `RewriteReceipt` / `RewriteChannel` | SRS §6.5 | 内核内部类型；`RewriteReceipt.context_hash` 为 turn 序号 Int；**无保真度字段**（V1.5） |
| `MemorySystemConfig` | SRS §6.6 | `data_dir` 必须已存在或可创建；`max_memory_mb` 仅接受 512/64；dim 上限校验在 engine/嵌入器初始化时执行（128/64），不在本结构构造时校验 |

### 2.5 埋点约定

拒绝日志 `log_reject` 统一格式：`(caller, user_id, reason, 摘要)`；reason ∈ {`invalid_source`, `conflicting_evidence`, `low_fidelity`, `guidance_invalid`, `cross_user`, `duplicate_trace`}（Engram 03 §2.2 原样）。RTR 漂移触顶不是拒绝：置 `anchored` 并写 `Anchored` 凭证，不记 `log_reject`。Dyad 落点：`log.warn`/`log.error`（stderr），日志文本含上述四元组。

## 3. `MemorySystem` 接口（Dyad 签名）

方法集与语义三件套以 Engram 03 §3.1~§3.14 为语义权威（行为/错误/调用时机逐方法引用其章节号，不复制正文）；本节只给出 **Dyad 签名**与**形态差异**。命名空间规则（首参 user_id）与 Engram 03 §1 一致。

```dyad
// —— 召回与消费（Engram 03 §3.1/§3.2）——
fn recall(ms: MemorySystem, q: RetrievalQuery) -> Result[List[RetrievalHit], MemoryError]
fn commit_turn(ms: MemorySystem, ctx: ContextOwned) -> Result[MemoryId, MemoryError]

// —— 抽象提交（Engram 03 §3.3）——
fn submit_fact_drafts(ms: MemorySystem, drafts: List[FactDraft]) -> Result[Int, MemoryError]
fn submit_relation_drafts(ms: MemorySystem, drafts: List[RelationDraft]) -> Result[Int, MemoryError]

// —— 治理（Engram 03 §3.4/§3.5）——
fn consolidate(ms: MemorySystem) -> Result[Int, MemoryError]
fn decay(ms: MemorySystem, now: Int) -> Result[Int, MemoryError]
fn clear_user(ms: MemorySystem, user_id: String) -> Result[Unit, MemoryError]

// —— 会话与 L1（Engram 03 §3.6/§3.7/§3.8）——
fn end_session(ms: MemorySystem, user_id: String, session_id: Int) -> Result[Unit, MemoryError]
fn set_token_counter(ms: MemorySystem, counter: fn(String) -> Int) -> Unit   // 库形态专属（Engram 03 §5）
fn pin(ms: MemorySystem, user_id: String, id: MemoryId, pinned: Bool) -> Result[Unit, MemoryError]

// —— 查询与追溯（Engram 03 §3.9/§3.11/§3.13）——
fn conflict_history(ms: MemorySystem, user_id: String, subject: String, predicate: String)
    -> Result[List[Fact], MemoryError]
fn trace(ms: MemorySystem, user_id: String, id: MemoryId) -> Result[TraceResult, MemoryError]
fn rollback(ms: MemorySystem, user_id: String, id: MemoryId, version: Int) -> Result[Unit, MemoryError]
fn rollback_experience(ms: MemorySystem, user_id: String, id: MemoryId, version: Int) -> Result[Unit, MemoryError]
fn query_cold_archive(ms: MemorySystem, user_id: String, since_ms: Int, limit: Int)
    -> Result[List[Episode], MemoryError]
fn query_episodes(ms: MemorySystem, filter: EpisodeFilterOwned) -> Result[List[Episode], MemoryError]

// —— 经验沉淀（Engram 03 §3.10）——
fn distill_experience(ms: MemorySystem, trace: TaskTrace, draft: ExperienceDraft)
    -> Result[Option[Experience], MemoryError]

// —— 嵌入维度迁移（Engram 03 §3.12；reindex_embeddings/pending/submit 库形态专属）——
fn reindex_embeddings(ms: MemorySystem, new_embedder: Embedder) -> Result[ReindexReport, MemoryError]
fn reindex_status(ms: MemorySystem) -> ReindexReport
fn reindex_pending(ms: MemorySystem, limit: Int) -> Result[List[ReindexItem], MemoryError]
fn reindex_submit(ms: MemorySystem, new_embedder: Embedder, batch: List[(MemoryId, List[Float])])
    -> Result[ReindexReport, MemoryError]

// —— 图谱显式纠错（Engram 03 §3.14）——
fn upsert_entity(ms: MemorySystem, user_id: String, name: String, entity_type: String,
                 embedding: List[Float]) -> Result[MemoryId, MemoryError]
fn upsert_relation(ms: MemorySystem, user_id: String, rel: Relation) -> Result[Unit, MemoryError]
fn delete_relation(ms: MemorySystem, user_id: String, from: MemoryId, to: MemoryId, predicate: String)
    -> Result[Unit, MemoryError]
```

Dyad 形态差异（相对 Engram 03 逐方法语义）：

| 差异点 | 说明 |
|---|---|
| `&mut self` → `ms` 首参 | 引用语义下 engine 为唯一持有者；无 `&self`/`&mut self` 区分，只读函数同样仅在循环内调用 |
| `recall_tokens: List[RecallToken]` 等 | SRS 结构字段不变；`List` 形态 |
| 队列满拒绝（§6.7） | `MemoryError` **不新增变体**：入队超时（join_timeout）由**形态层**回投 `Busy` 错误响应并计入丢弃计数，不进内核错误通道（衍生需求 §5 降级形态） |
| `consolidate`/`decay` 的返回 `usize` | `Int` |

## 4. `Embedder` 接口（enum 派发）

```dyad
enum Embedder {
    Placeholder(PhState),   // DM1 占位实现 placeholder-v1
    Remote(RemoteState),    // T-DM3-07 迁移远程路径测试形态（is_local=false；内核 embed 不调用，INV-8）
    HashFNV(HashState),     // ✅ T-DM4-04（RFC-0013/0014）：FNV-1a 正式版 hash-v1（calibrate=0.06299407883487121）
}

// 派发函数（match 穷尽；语义对应 Engram 03 §4 五方法）
fn is_local(e: Embedder) -> Bool        // Placeholder → true；Remote → false（仅迁移 pending/submit 携带指纹，不参与内核 embed，INV-8）
fn embed(e: Embedder, text: String) -> List[Float]   // 单向映射：同文同向量、L2 归一化（‖v‖=1）
fn dim(e: Embedder) -> Int              // 服务器档 ≤128、64 MB 档 ≤64，engine/嵌入器初始化时校验
fn id(e: Embedder) -> String            // 写入段首元数据行指纹
fn calibrate(e: Embedder) -> Float      // 建议召回阈值；placeholder-v1 阈值 DM1 受控语料实测校准（不沿用 0.55）
```

- **行为/错误/调用时机**：以 Engram 03 §4 为权威。`embed` 不返回 Result——实现方不得 panic、不得阻塞（INV-8）；本地实现在循环内同步调用（仅维度迁移与 L1 命中路径）；远程实现只被上层在循环外调用，产出随 RetrievalQuery/Context/各 Draft/TaskTrace 提交。
- **占位实现诚实边界**（衍生需求 §3.9）：码点求和不是好哈希，placeholder-v1 召回语义质量必然低于原文 hash-v1；`calibrate()` 阈值 DM1 实测校准后回填，不预设。
- **enum 变体演进**：`HashFNV` 变体已按 breaking 流程落地（T-DM4-04）：`id()="hash-v1"`、`is_local()=true`、受控语料重新校准阈值 0.06299407883487121（positive_min=0.125988 / negative_max=0.0）；后续再新增变体须同步修订本文并重新校准阈值（升级段头指纹触发 reindex）。

## 5. 三形态映射契约

三形态实现同一函数集（§3），除明示例外能力集一致（Engram 03 §5；TC-15/16/17/18）：

- 形态一 = **dyad 源码包**（宿主 import 直接调用，Dyad 无独立二进制库产物概念）；
- 形态二 = **本机 HTTP**（std.http.Server，仅绑 127.0.0.1，REST/JSON）；
- 形态三 = **本地 MCP**（stdio 换行分隔 JSON-RPC 2.0，stdout 只写协议消息）。

明示例外（V1.6）：`set_token_counter` 与 `reindex_embeddings`/`reindex_pending`/`reindex_submit` **库形态专属**；HTTP 的 `consolidate`/`decay`/`reindex_status` 需独立 admin 令牌（MCP stdio 以本机进程信任边界运行，全局治理直接可用）；HTTP 鉴权为访问令牌绑定 user 命名空间，请求体全部 user_id（含 draft 内）须与令牌一致，不一致 403。

端点/工具名映射**逐行沿用 Engram 03 §5 表**（端点路径与工具名为语言无关契约，本文不复制防漂移）；错误→HTTP 状态码映射同样沿用：`InvalidQuery`→400，`EmbedderMismatch`→409，`CapacityExceeded`→507，`Storage`/`CorruptedRecord`→500，trace 归属不符/不存在→404（统一不泄漏），非 admin 调治理/状态端点→403，令牌与请求体 user_id 不一致→403。

形态层附加契约（Dyad 形态特有）：

| 项 | 契约 |
|---|---|
| 服务器并发形态 | std.http.Server 当前为单线程顺序处理（interp 后端）——事件循环语义天然匹配，每请求经 `Channel[MemoryRequest](1024)` 入队；队列满降级：上层请求 join_timeout 超时 → 回投 `Busy`（衍生需求 §5） |
| 形态一宿主导入（T-DM4-02） | 包内多文件模块解析落地（依赖包入口本地 `use` 递归载入，包内模块继承包名，pub/D0115 可见性）；宿主 `use engram.{recall, commit_turn, ...}` 直达 `engine.dyad` 定义（24 门面函数 + `MemorySystem`/类型/嵌入器构造）；`engram_mcp.dyad` 为 MCP 外部入口 |
| MCP stdio（T-DM4-01） | `mcp.dyad`：`io.stdin_line()` 读请求行、stdout `println` 写响应行（仅协议消息，日志走 stderr）；方法 `initialize`/`ping`/`tools/list`/`tools/call`，通知（无 id）不产生响应行；协议错误码 -32700 解析错误 / -32600 非法请求 / -32601 方法不存在 / -32602 参数非法（未知工具、缺参、must 约束违规预校验）；工具业务错误 → result `isError:true` 且 content text 为 `{"error":{"type":"InvalidQuery|EmbedderMismatch|CapacityExceeded|Storage|CorruptedRecord|Busy|Internal","message":"..."}}`；工具 20 个（Engram 03 §5 表去 4 库形态专属）；`MemoryId` 参数接受 `"prefix:layer:seq"` 或 `{prefix,layer,seq}` 对象；返回 payload：List 结果直接数组、MemoryId 对象、计数 `{"count":n}`、Unit `{"ok":true}`、distill `{"experience":obj|null}` |
| 出网禁令 | std.http 仅作本机服务监听；内核无任何 client 出网代码路径（T-DM4-03 源码审计 0 命中，见 `Engram_Dyad版_隐私与出网审计报告.md`） |

## 6. 跨模块不变量

以 Engram 03 §6 INV-1~11 为语义权威，全部原样适用；仅以下三处 Dyad 形态注记：

- **INV-5 索引-存储一致**：单条改写内部任一步失败整笔回滚——Dyad 版事务模型为"内存副本构造→全部成功后一次性落盘+提交"（架构设计 Dyad 版 §3.4），TC-36 验证。
- **INV-6 版本链单调**：rollback 不删除既有凭证，回滚后下一 version = 当前最大 version + 1；快照为**显式深拷贝**（§2.2 条款）。
- **INV-9 崩溃恢复**：校验失败 = JSONL 行级 checksum 失败 → 跳行 + log.warn 不崩溃；任意时刻 kill 进程，重启后 checkpoint 前记录完好，最多丢失最近 5 秒写入。

## 7. 变更记录

| 日期 | 变更 | 原因 |
|---|---|---|
| 2026-12-08 | 初版：从 Engram 03 细化为 Dyad 形态——MemoryId 三元组、MemoryError enum、门面自由函数集、Embedder enum 派发、端点表引用不复制、INV Dyad 注记 | DM1 开发前的 Dyad 契约定稿 |
| 2026-12-08 | 定稿 | 用户确认（交叉一致性检查通过；user_id 字符口径差异挂架构设计 §8 同步项） |
| 2026-12-09 | T-DM1-01 落地修正：EmbedderMismatch 改元组载荷（Dyad enum 无命名字段载荷）；RecallReceipt 改留存向量副本（query_embedding_hash→query_embedding）；Float 字段暂不加 must range（支持未验证，校验走写入路径，T-DM2-02 回填） | engram/error.dyad、engram/api.dyad 编译实测 |
| 2026-12-09 | T-DM1-02 落地修正：§3 写路径 `Result[Unit, MemoryError]` 全部改 `Result[Bool, MemoryError]`（7 处：clear_user/end_session/pin/rollback/rollback_experience/upsert_relation/delete_relation；`Ok` 返回 true） | Dyad 无法字面构造 Unit 值（`()` 是空元组类型），且 `Ok(())` 的 E 推断缺陷（得 `Result[(), ?]`，注解绑定无效）；engram/storage.dyad 实测定案 |
| 2026-12-10 | C14 批回写：§3 上述 7 处写路径恢复 `Result[Unit, MemoryError]`（撤销上一行绕行）；engram 内部写路径同步（storage append_* 家族/verify_fingerprint、working wm_put 改 `Ok(())`） | Dyad C14 批落地：`()` 即 Unit 字面量，`Ok(())` 在 `Result[Unit, E]` 注解下 E 可推断（2026-12-09，全量测试绿）；engram 48/48 双后端回归通过 |
| 2026-12-10 | 最新能力回改批：§2.3 `EmbedderMismatch` 改 RFC-0007 命名字段 `EmbedderMismatch(expected:, actual:)`；鉴权改 RFC-0010 `Headers` 形参（`Authorization: Bearer <token>` 优先，query token 兼容）；路由改 RFC-0011 段内后缀 `/v1/memories/:id:pin` 等；错误体改 RFC-0012 递归 JSON `{"error": <value>}` | Dyad RFC-0007/0010/0011/0012 与 Map 字面量/Channel 类型实参/try_send 均落地；engram 65/65 双后端绿 |
| 2026-12-19 | T-DM4 回写：§5 形态层附加契约补「形态一宿主导入」（多文件包 `use engram.{门面}`）与「MCP stdio」细节（方法/错误码/工具错误 payload/参数与返回形态）；出网禁令注明审计报告 | DM4 实现定案（`mcp.dyad` + Dyad 多文件包支持） |
