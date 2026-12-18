# 架构设计（ADD）— Dyad 版

> 从 [衍生需求 v1.1](Engram衍生需求_Dyad版_v1.1.md) 细化而来，回答"用 Dyad 怎么做"。**语义权威：[Engram 仓库 02-架构设计](../../Engram/docs/02-架构设计.md)**——语言无关的模块职责、数据流、存储布局、错误模型、约束落实、不做什么引用其章节号，不复制正文防漂移；本文只写 Dyad 形态差异与 Dyad 特有设计。
> 权威优先级：[接口契约 Dyad 版](Engram_Dyad版_接口契约.md) > 衍生需求 v1.1 > **本文** > [测试计划 Dyad 版](Engram_Dyad版_测试计划.md)。与 Engram 02 冲突时：接口形态以 Dyad 版接口契约为准，模块归属以本文为准。
> 状态：**定稿**（2026-12-08，经用户确认）

## 1. 架构总览

Dyad 版 Engram 是**单一 .dyad 源码包** + 两个形态可执行入口。内核在**单线程事件循环**内串行处理一切状态变更——与 Engram 02 §1 的骨架一致；差异只在形态层载体：库形态 = 宿主 Dyad 程序 import 源码包（Dyad 无独立二进制库产物概念）；HTTP/MCP 形态 = 同包内入口文件。四层记忆（L1/L2/L3/L4）加经验库共享同一套索引与 JSONL 段式存储。

```
                    形态一：宿主 Dyad 程序 import 源码包
Dyad Agent ─────────────────────────────────────────┐
其他 Agent ── HTTP(127.0.0.1, std.http.Server) ──┐    │
MCP 宿主 ── stdio(JSON-RPC, io.stdin_line) ──────┤    │
                                                 ▼    ▼
                            ┌── 形态适配（解析+入队） ──┐
                            │ Channel[MemoryRequest](1024) │  ← 满则 join_timeout 超时回投 Busy（P1 RFC #10 前）
                            └──────────────┬───────────────┘
                                           ▼
                    ┌──────── 事件循环（单线程主任务，唯一状态变更点） ────────┐
                    │  engine：门面函数集 + 归属校验 + 分片任务推进            │
                    │   ├── working    L1 环形缓冲（List，会话级）            │
                    │   ├── episodic   L2 事件流水                           │
                    │   ├── semantic   L3 事实 + 冲突历史                    │
                    │   ├── graph      L4 实体/关系 + 扩散激活               │
                    │   ├── experience 经验库 + 蒸馏校验                     │
                    │   ├── rtr        读时改写（三通道 + 漂移护栏）          │
                    │   ├── governance 巩固/衰减/清除（分片状态机）           │
                    │   ├── index      倒排（DM1/DM2 精确 Top-K 替代 LSH）   │
                    │   └── storage    JSONL 段 / 向量段 / 冷存储 / 审计段    │
                    └────────────────────────────────────────────────────────┘
                                           ▼
                        data_dir/ 下的 JSONL 段文件（唯一持久化）
```

总览叙述（对应 Engram 02 §1，Dyad 差异）：

- 所有请求先经形态适配层（源码包调用直通；HTTP/MCP 解析后经 `Channel` 入队），进入唯一事件循环——Dyad 版循环即主任务 `for req in ...` + `select`，定时唤醒用 `time.mono_ms()` 差值轮询（Dyad 无 sleep，FR-G-02 降级形态，衍生需求 §5）。
- 嵌入向量一律由上层预计算后随请求提交；内核只对 `is_local()=true` 的本地占位嵌入器在循环内同步计算——与 Engram 02 §1 语义一致。
- 长任务（迁移/清除/治理）分批推进，批末自然让出（单线程协作式）——语义等价于原文"每批让出循环"。

## 2. 模块划分

包组织：**单一 .dyad 源码包 `engram`**，包根 `engram.dyad` 导出门面函数集（形态一），`http.dyad` 与 `mcp.dyad` 为形态二/三入口，另有辅助入口 `perf.dyad`（性能基准）与 `calibrate.dyad`（阈值校准，TC-30）。不拆多包：零三方依赖下拆分只增加版本管理成本，且源码包体积目标 < 200 KB（衍生需求 §7.2 替代条款）。

以下模块职责/对外接口/依赖/不负责/线程模型逐项**引用 Engram 02 §2.1~§2.13 为语义权威**；本节只列 Dyad 形态差异与落点。

| 模块 | 落点文件 | Dyad 形态差异（相对 Engram 02 对应节） |
|---|---|---|
| api | `api.dyad` | 原文 trait 定义 → 门面 struct `MemorySystem` + 自由函数集（契约 §3）与跨模块公共类型（struct/enum）；`MemoryError` 定义于 `error.dyad`，此处仅引用 |
| engine | `engine.dyad` | `LocalEngine` → 门面 struct；`run_event_loop` 为主任务 `for`+`select`+mono_ms 差值轮询；`MemoryRequest` 为 Dyad enum；命名空间表注册序号（衍生需求 §2.2），随 ns 段持久化重启恢复（实现形态 `Map[String, Int]`，T-DM1-06 起 ns 持久化移入 storage，C1 批 Map.insert 后回归本口径）；**ClearTask 分片状态机落 engine 协调层**（T-DM2-06 实测：持有 sessions/receipts/index/episodic/semantic 全量状态，阶段 Tombstone→Compact→Verify→Audit→Done） |
| working | `working.dyad` | 环形缓冲 = List 淘汰（头出尾进）；命中判定键 = 规范化字符串（trim 后原文作 Map 键，衍生需求 §3.1）；近似 tokenizer 用 `String.codepoints()` 逐字符分类；pin、set_token_counter 全量重算语义原样 |
| episodic | `episodic.dyad` | 写入走 `storage` JSONL 追加；单会话 10,000/全局 50,000 双层容量、冷归档、过滤查询语义原样；checkpoint 由 engine 计数 1,000 条或 mono_ms 差值 5 秒触发 |
| semantic | `semantic.dyad` | Fact/冲突历史/巩固（≥3 事件跨 1h，提交时写入）语义原样；critical 原样落库 |
| graph | `graph.dyad` | 邻接表 `Map[String, List[Relation]]`；BFS 队列用 List（头部消费 O(n) 可接受）；"已扩展"集合 `Map[String, Bool]`；Top-K 用 `List.sort_by` |
| experience | `experience.dyad` | 轨迹历史表、V 计算、结构化保真校验（四项，无保真度 F）、superseded 链语义原样 |
| rtr | `rtr.dyad` | 三通道纯函数管线（enum `RewriteChannel` + match 穷尽）；**快照一律显式深拷贝**（衍生需求 §2.3 条款）；`context_hash` = turn 序号 Int |
| governance | `governance.dyad` | 衰减 math.exp、治理编排（L2/L3 衰减 + L3 容量清理）；clear_user 分片状态机由 engine 协调、记忆层提供墓碑/compaction 子层（T-DM2-06 实测落点，语义原样：墓碑→compaction→P3 复扫→**审计日志段追加**，衍生需求 §3.6）；治理周期两形态见 §3.5 |
| index | `index.dyad` | 倒排索引 `Map[String, List[MemoryId]]`（bi-gram 用 codepoints 实现）；**无 LSH**——DM1/DM2 精确 Top-K 全量扫描（衍生需求 §2.5/FR-R-05），LSH 挂账 P1 RFC #8/#9（DM3+ 可选加速层）；索引不落盘，重启从段文件重建 |
| storage | `storage.dyad` | 见 §4；`fs.append` 追加、`json.stringify` 行编码、行级 checksum、`fs.rename` 原子 compaction、墓碑、冷存储、审计段 |
| embedder | `embedder.dyad` | enum 派发（契约 §4）；DM1 仅 `Placeholder(PhState)` 变体（placeholder-v1），`HashFNV` 变体待 RFC |
| http / mcp | `http.dyad` / `mcp.dyad` | 形态适配：解析+入队/响应回投，不含业务逻辑；`set_token_counter` 不在 HTTP/MCP 暴露；能力集例外与 admin 令牌口径见契约 §5 |

**依赖方向**（对应 Engram 02 §3 开头，语义原样）：`http/mcp → {api, engine}`；`engine → {working, episodic, semantic, graph, experience, rtr, governance}`；记忆层 → `{index, storage, embedder} → error`。同层横向白名单：`experience → semantic`、`governance → {semantic, graph, experience}`、`rtr → index`；其余横向与反向依赖禁止。rtr 不得绕过 engine 直接改索引（事务边界由 engine 持有，§3.4）。辅助入口 `calibrate → {embedder, error}`（T-DM1-04 实测补记，与 perf/http/mcp 同属入口层，不进内核依赖面）。

## 3. 关键数据流

六条数据流（写入/召回/抽象提交/消费改写/治理/迁移）**语义以 Engram 02 §3.1~§3.6 为权威**，步骤编号逐一沿用；本节只写 Dyad 版的事务模型与降级形态差异。

### 3.1 事务模型（Dyad 特有，支撑 INV-5/INV-9）

Dyad 引用语义下无 Rust 式编译期回滚，统一采用**副本-提交事务模型**：

1. 事务内先在**深拷贝副本**上执行全部内存状态变更（含索引更新）；
2. 全部成功后一次性落盘（`fs.append` 追加记录行 + 尾元数据行），再以副本替换正式状态；
3. 任一步失败：丢弃副本、不落盘、返回对应错误——内存与段文件均无半提交状态。

代价声明：深拷贝是 O(记录大小) 额外开销，换取整笔回滚语义；性能影响随 DM1 实测（写入吞吐留白待测，衍生需求 §7.1）。

### 3.2 写入流 commit_turn（语义 = Engram 02 §3.1）

步骤 1~4 原样适用：凭据校验链（recall_tokens 存在、query_embedding 哈希与凭据一致、consumed ⊆ 候选并集且归属）→ 同一事务内 RTR（非 Working 层）→ 双 Episode 追加 → L1 更新 → 非 L1 消费项 access_count/last_access 更新 → checkpoint 计数。Dyad 落点：嵌入哈希比对 = 上层提交的 `query_embedding` 与凭据内留存向量逐点比较（无位域哈希，语义等价：凭据唯一性由 token 保证，比对防伪）；任一 RTR 步骤失败整笔回滚不写 Episode（§3.1 事务模型）。

### 3.3 召回流 recall（语义 = Engram 02 §3.2）

L1 规范化字符串命中直接返回（<1 ms，DM1 实测定案）并生成留存 RecallReceipt；未命中按 `q.layers` 多路收集候选——**DM1/DM2 无 LSH**：L2/L3/Experience 候选 = 全量扫描 + 手写点积 + math.sqrt 余弦（≥ min_similarity）；L4 扩散激活（≥ min_activation=0.10，similarity = min(1.0, activation×2)）；engine 按 SRS §7.1 综合评分合并排序取 Top-K，生成凭据随命中回传；命中项刷新 L1 但**不更新持久化 last_access/access_count**（语义原样）。LSH 在 RFC 落地后作为可选加速层接入，候选语义不变。

### 3.4 抽象提交流（语义 = Engram 02 §3.3）

草稿确定性校验、巩固提交时写入、轨迹先登记再算 V、矛盾 superseded、`log_reject` 记日志——全部原样。Dyad 差异：不调用任何 NLP 的边界由"零三方依赖 + 纯判定逻辑"保证（TC-21）。

### 3.5 消费改写流 RTR（语义 = Engram 02 §3.4）

入口 Working 层跳过；anchored/critical 短路通道一；三通道 w'+0.10 / e'=normalize((1-0.03)e+0.03q) / a'+0.02；漂移 D>0.15 锚定落盘（本次抽象度仍按通道三提交）；凭证 version = 当前最大 version + 1；事务内 RewriteDelta 追加→embedding_ref 更新→索引移除/插入。Dyad 落点：e'/快照计算全用手写点积 + math.sqrt 归一化；索引事务在倒排（不动）与向量段上按 §3.1 副本-提交模型执行；anchored 状态为 JSONL 条目字段更新。

### 3.6 治理流（语义 = Engram 02 §3.5）

- 循环唤醒：Dyad 版为 mono_ms 差值轮询（每次循环检查距上次治理/checkpoint 的时间差），不依赖请求到达——语义等价原文 100 ms recv_timeout。
- 每 10 分钟治理：巩固容量检查、衰减（L2 7d / L3 30d / Exp 60d / L4 取 L3，L1 不衰减）、孤儿节点回收，批 ≤10,000 条。
- **周期驱动两形态**（衍生需求 §3.6 FR-G-02）：嵌入式档 = 上层显式调用 decay(now)/consolidate()；服务器档 = spawn 空任务 + join_timeout 构造延时轮询（可行但非正规，DM3 实测后决定是否挂账 time.sleep 内建）。
- clear_user：`ClearTask` 入列 → 墓碑 → 强制 compaction（fs.read 全量重写临时段 + fs.rename 原子替换，分批）→ P3 复扫（按完整 user_id 字符串）→ 清除凭证**追加审计段** → 回复调用方；不存在/已清除幂等 Ok。

### 3.7 嵌入维度迁移流 reindex（语义 = Engram 02 §3.6）

指纹比对 → 迁移任务（影子索引，256 条/批）；`reindex_embeddings`/`reindex_pending`/`reindex_submit` 库形态专属，HTTP/MCP 只暴露 `reindex_status`（HTTP 需 admin）；远程嵌入器调用 `reindex_embeddings` 返回 InvalidQuery，改走 pending 领取 (id, 原文) → 上层循环外预算 → submit 提交；迁移期双写新旧索引，全部完成原子切换段头指纹与校准阈值，失败丢弃影子索引 `RolledBack`。Dyad 落点：分批让出 = spawn + Channel（Dyad 并发原语标准用法）；嵌入器以 enum 派发传入（契约 §4）。

## 4. 存储与文件布局

JSONL 段文件布局（对应 Engram 02 §4 表，形态改写依据衍生需求 §2.4）：

| 路径 | 内容 | 格式 | 创建时机 |
|---|---|---|---|
| `<data_dir>/segments/seg-NNNN.jsonl` | L2 事件、L3 事实、L4 实体/关系、经验的记录段 | JSONL：记录行 + checksum 字段；单段 100,000 行轮转 | 首条对应类型记录写入 |
| `<data_dir>/segments/vec-NNNN.jsonl` | 向量段：初始嵌入 + RewriteDelta（RTR 新表示） | 同上；条目按 embedding_ref 偏移取回 | 首条带嵌入记录写入 |
| `<data_dir>/segments/rcpt-NNNN.jsonl` | 改写凭证版本链 | 同上；在线上限 100 万条 FIFO 归档 | 首次改写 |
| `<data_dir>/segments/ns-NNNN.jsonl` | 命名空间表（user_id → 注册序号 prefix） | 同上 | 首次注册前缀 |
| `<data_dir>/segments/audit-NNNN.jsonl` | 清除凭证审计日志（user_id/删除计数/P3 结果/完成时间） | 同上 | 首次 clear_user |
| `<data_dir>/cold/cold-NNNN.jsonl` | L2 冷归档事件、归档凭证及其快照 | 同上 | 首次轮转/归档 |
| 段首元数据行（每文件第 1 行） | `{"_meta": true, "format": 1, "embedder_id", "embedder_dim", "calibration"}` | JSONL | 文件创建 |

关键机制（对应 Engram 02 §4 叙述，Dyad 形态）：

- **行级校验和**：每行末附 `checksum` 字段 = 内容码点加和对 M=2³¹ 取模（`String.codepoints()` 求和 + `%` 运算符，Rust 截断取余语义；C5 批 `%` 落地后商差法 `sum - (sum/M)*M` 退役，仅非负适用口径不变）；读取失败 → 跳行 + log.warn，不崩溃。
- **seq 续号**：记录行自带完整 MemoryId.seq；段尾元数据行持久化 `max_seq`（append-only 更新 = 追加新 `_meta` 行，读取取最后一个；compaction 时清理中间 `_meta` 行）；重启续号 = max(最后一个 _meta 行 max_seq, 其后记录行 seq 最大值)——语义等价原文"段头持久化"。
- **命名空间表持久化**（V1.6 FR-R-04）：prefix 注册序号随 ns 段持久化并在启动时恢复，**不得仅靠记录扫描重新分配**。
- **索引不落盘**：倒排/邻接表/（挂账的）LSH 全为内存结构，重启从段文件全量重建；时限指标见测试计划（DM2 实测回填）。
- **段总量上限 4 GB 保留**；JSONL 体积换算随 DM1 实测回填。
- **compaction**：fs.read 全量重写临时段 → fs.rename 原子替换（fs.rename 已落地实测）；墓碑行 compaction 后物理消失。

## 5. 错误模型

错误类型枚举 `MemoryError` 以**契约 §2.3（Dyad 定义）为权威**；分层规则语义沿用 Engram 02 §5：`storage` 只产 `Storage`/`CorruptedRecord`；`index` 不产错误（内存结构，损坏即重建）；各记忆层产 `CapacityExceeded`/`InvalidQuery`；行校验失败不崩溃——跳行并 log.warn 重同步；有载荷错误的信息必须含 user_id 或 MemoryId 之一；公共接口禁止 panic 逃逸（Dyad Panic 仅程序员 bug：类型不符、must 失效、Int 溢出——溢出属 P1 RFC #9，实现中禁止逼近 i64 上界的计数设计，容量计数以条数而非字节为主口径规避）。

## 6. 技术约束落实

| 约束（出处） | Dyad 版设计落实 |
|---|---|
| C1 仅 Dyad std（衍生需求 §1） | 全部模块零三方包；编解码（json.stringify/parse）、分词（codepoints）、校验和（码点加法）自研于 storage/index/embedder |
| C2 嵌入上层注入（衍生需求 §1） | Embedder enum 注入（契约 §4）；内核仅对本地占位实现在循环内调用；远程路径全部预计算随请求提交 |
| C3 JSONL 段（衍生需求 §2.4） | storage 段文件 + 行级 checksum，无数据库依赖 |
| C4 单进程单实例 | 单线程事件循环为唯一状态变更点（§2）；HTTP/MCP 接收路径只入队 |
| G3 可裁剪 / 64 MB 档 | `max_memory_mb` 512/64 两档；64 MB 档无 LSH（本就未建）、降各层容量、dim 硬上限 64，超限初始化失败 |
| 内存分账 ≤512 MB（衍生需求 §7.2） | dim 硬上限 128（f64 补偿：10 万条 × 128 维 × 8B ≈ 102 MB）；其余组件装箱开销未知，DM1/DM2 受控规模实测回填精确分账 |
| 断电 ≤5 秒丢失 | 1,000 条或 5 秒（mono_ms 差值）触发 checkpoint（§3.2/§3.6）；fs.append 每写即落盘 |
| 数据不出本机 | 仅绑 127.0.0.1 / stdio；内核无出网代码路径；远程嵌入网络发生在上层进程 |
| 跨用户隔离（FR-R-04） | engine 统一完整 user_id 字符串归属校验；prefix 注册序号仅快速过滤（序号唯一，误筛不可能） |
| 隐私 P1~P3 | 无向量反演接口；轨迹仅存 args_digest 摘要串；清除走墓碑+强制 compaction+P3 复扫+审计段（§3.6） |
| 嵌入器指纹（FR-G-04） | 段首元数据行 embedder_id/dim/calibration，启动比对，不一致 `EmbedderMismatch` 并禁止召回 |
| 引用语义深拷贝（衍生需求 §2.3） | 所有不可变快照（anchor、rollback 版本）显式深拷贝，配 dyad test 锁定（§3.1/§3.5） |

## 7. 不做什么

以 Engram 02 §7 为权威，全部条目原样适用（不解析自然语言、不重放工具调用、不主动出网、不支持多进程共享数据目录、不做多读并发、不提供向量还原文本、不做 SNAPSHOT_KEEP=16 窗口外回滚、不做语义修复）；Dyad 版追加：

- 不引入 dyad-pkg 三方包（v0 阶段标准库即全量依赖面）
- 不做 LSH / FNV / 位域 / f32 / trait——全部挂账 P1 RFC #8/#9/#10/#11/#13，落地前以精确 Top-K、占位嵌入器、三元组 MemoryId、enum 派发为最终形态，不做兼容垫片
- 不做 `Channel.try_send` 依赖设计——队列满拒绝以 join_timeout+Busy 降级（P1 RFC #10 落地前）
- 不做独立二进制库产物——交付物即 .dyad 源码包（衍生需求 §7.2 替代条款）

## 8. 文档同步项

本文定稿后，以下事项按权威顺序回写：

- 契约 §3 函数集与本文 §2 模块落点一一对应；如实现中发现 Dyad v0.x 表达力缺口，先改本文 §2 再同步契约。
- 衍生需求 §2.1 "段尾每追加一条即更新 max_seq" 细化为 append-only 尾元数据行方案（本文 §4）——语义等价、成本可控；如与衍生需求后续修订冲突，以衍生需求为准并回改本文。
- user_id 长度口径：衍生需求 §3.1 写"256 字符"、§3.5 FR-R-04 写"256 字节"；Dyad String.len() 为字符数，契约 §2.4 取**字符口径**并在字段约束注明差异（多字节 user_id 字节长度可能超 256，属于对原文的口径放宽，须在衍生需求下次修订时统一）。
- 命名空间表内存形态：本文 §2 原写 `Map[String, Int]`，T-DM1-03 实测 Dyad Map 无插入原语（仅 get/keys/values/items/size）无法增量构建 → 实现曾降级 `List[(String, Int)]`（列表顺序即注册顺序，查找线性扫描）；**✅ 2026-12-09 C1 批 `Map.insert`/`Map.remove` 落地后已回归本文原口径 `Map[String, Int]`**（engram/storage.dyad `ns_load`/`ns_ensure`，get 直取替代线性扫描；ns 段持久化与重启恢复语义不变），本同步项销号。
- 测试计划 Dyad 版按本文 §3/§4 的量化断言逐条核对。
