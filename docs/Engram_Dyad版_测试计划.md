# 测试计划 — Dyad 版

> 把 SRS 第 9 章的验收条款落成**可执行**的测试（Dyad 形态）。**语义权威：[Engram 仓库 05-测试计划](../../Engram/docs/05-测试计划.md)**（TC 编号与步骤细节）与 [Engram 仓库 03-接口契约 §6](../../Engram/docs/03-接口契约.md)（INV-1~11）；Dyad 版处置以[衍生需求 v1.1 §8.1](Engram衍生需求_Dyad版_v1.1.md) 42 条映射为权威。TC 编号一一对应，不新增不重排；完成一个任务后在[里程碑任务 Dyad 版](Engram_Dyad版_里程碑任务.md)勾选并把本文"状态"列改为 done。
> 状态：**定稿**（2026-12-08，经用户确认）

## 1. 测试分层与命名

| 层 | 对象 | 位置 | 触发方式 |
|---|---|---|---|
| 单元 | 单模块纯函数与数据结构 | 内联于 `engram/<mod>.dyad`（`fn test_xxx():`） | `dyad test engram/<file>.dyad` |
| 集成 | 模块组合与不变量 | 包根 `engram/tests_*.dyad`（同目录才能 use 包内模块：Dyad use 不支持 `../`） | 同上 |
| 验收 | SRS TC-* 条款 | 包根 `engram/tests_<主题>.dyad`（文件名对齐下表"测试位置"列） | 同上 |
| 性能 | 衍生需求 §7.1 指标 | `engram/perf.dyad` + 外部压测脚本（time.mono_us 计时，自研统计 P50/P99） | `dyad run engram_perf.dyad`，人工/CI 脚本核对 |
| 形态 | HTTP/MCP/源码包 | `engram/tests_forms.dyad` + 脚本（curl / stdio 回环 / 宿主 import） | `dyad test` + 脚本断言 |

命名约定：测试函数名 = `fn test_tc<编号>_<snake 描述>():`（**无参 fn**，发现规则=顶层 Item::Fn），与本文表格一一对应；一条 TC 拆多个子断言时函数名加后缀 `_a/_b`。断言用 `assert`/`assert_eq`；时钟值一律外部注入（now 由调用方提供），计时用 `time.mono_us()` 差值（`mono_ms` 仅用于事件循环/轮询等毫秒级判定）。实测事实：`dyad test <包内任一文件>` 合并运行全包 test_ 函数（项目模式）；无载荷变体模式须带括号（`case CapacityExceeded()`），`None` 裸构造。

## 2. 用例清单

步骤细节以 SRS §9.1 与衍生需求 §8.1 为准，本表只列**测试位置 + 量化断言 + 实现任务**。断言一律写可判定值。原 Engram 05 中依赖位域/二进制段的断言已按衍生需求改写（TC-26/37/15 等），改写处注明。

| TC | 测试位置 | 量化断言要点 | 任务 | 状态 |
|---|---|---|---|---|
| TC-01 | `tests_working.dyad::test_tc01_cache_hit` | 第 2 次同上下文命中；`mono_ms` 差值 < 1 ms（32 轮满载）；返回条数 1 | T-DM1-05 | done |
| TC-02 | `tests_consolidate.dyad::test_tc02_consolidate` | 3 事件跨 2h 草稿提交后 Fact 数 +1；confidence == 提交值（首次取草稿值；重复提交取 max 由 TC-41 断言） | T-DM2-02 | done |
| TC-03 | `tests_consolidate.dyad::test_tc03_conflict` | 同键异值保留高置信度者；conflict_history 长度 == 2 且按时间序 | T-DM2-03 | done |
| TC-04 | `tests_graph.dyad::test_tc04_diffusion` | 2 跳候选按激活值降序；结果集不含第 3 跳节点（深度均 ≤2） | T-DM3-02 | todo |
| TC-05 | `tests_namespace.dyad::test_tc05_isolation` | A 对 B 的 ID 执行 pin/trace/rollback → 各返回 `InvalidQuery`；HTTP 令牌 A 请求 user_id=B → 403；拒绝日志条数 == 操作次数（DM1 先验 pin+403，DM3 补 trace/rollback 后复验全表） | T-DM1-10 / T-DM4-04 | doing（DM1 范围已验：跨用户 pin 拒绝 + 403 + reject_log_count；trace/rollback 随 DM3） |
| TC-06 | `tests_namespace.dyad::test_tc06_clear` | clear_user 后：该用户 recall 空结果；P3 复扫（按完整 user_id 逐行扫描全部段与审计段）残留 == 0 | T-DM2-06 | done（`engine.dyad::test_tc06_clear_user`；审计段计数/P3 结果、他用户完整、幂等均验） |
| TC-07 | `tests_rtr.dyad::test_tc07_assimilation` | 5 次同向消费后 receipt.drift_after 严格递增；cos(e', q) > cos(e0, q) | T-DM3-03 | todo |
| TC-08 | `tests_rtr.dyad::test_tc08_drift_guard` | D>0.15 后 `anchored==true` 持久化（JSONL 条目字段）；随后 20 次消费 channel 恒为 Anchored、e==e0；rollback 至未锚定版本后 anchored==false | T-DM3-03/04 | todo |
| TC-09 | `tests_rtr.dyad::test_tc09_critical` | 50 次消费后 e 与 a 与初值逐元素相等；权重 == min(1.0, w0+50×0.10)；通道恒 Reinforcement | T-DM3-03 | todo |
| TC-10 | `tests_rtr.dyad::test_tc10_rollback` | 改写 5 次 rollback 至 v2：e/w/anchored/abstraction == v2 快照（深拷贝恢复）；trace 版本链长度 == 6（v0~v5） | T-DM3-04 | todo |
| TC-11 | `tests_experience.dyad::test_tc11_distill` | n=3 → V==0.60（±1e-6）；第 3 次后候选池含该轨迹；保真校验通过入库 | T-DM3-06 | todo |
| TC-12 | `tests_experience.dyad::test_tc12_fidelity` | 覆盖率 0.8 → 返回 Ok(None)；日志 reason==low_fidelity；经验库条数不变 | T-DM3-06 | todo |
| TC-13 | `tests_experience.dyad::test_tc13_reuse` | 相似度 0.8 任务召回含该经验；hit.content == guidance 原文；召回并经 commit_turn 消费后 reuse_count 与 access_count 各 +1（recall 本身不更新持久化计数） | T-DM3-06 | todo |
| TC-14 | `tests_experience.dyad::test_tc14_conflict` | 新 V > 旧 value → 旧经验 `superseded_by == 新 id`；溯源链含判定依据标记（结构化/显式） | T-DM3-06 | todo |
| TC-15 | `tests_forms.dyad::test_tc15_lib`（改写） | 宿主 import 源码包：同一操作序列与 HTTP 形态语义相等（content/score/receipt 值相等；浮点经 JSON 序列化不要求逐字节一致） | T-DM4-02 | todo |
| TC-16 | `tests_forms.dyad::test_tc16_http` | 127.0.0.1:port 可达；0.0.0.0 bind 被拒（脚本断言）；同序列结果一致（除库形态专属接口与 admin 限制外能力集一致） | T-DM1-11 | done（DM1：回环可达/非回环拒绝/curl 冒烟通过；跨形态同序列一致随 T-DM4-02 复验） |
| TC-17 | `tests_forms.dyad::test_tc17_mcp` | stdio 子进程双向 JSON-RPC 往返成功（io.stdin_line 回环）；stdout 无协议外字节；除库形态专属接口外能力集一致（全局治理直接可用） | T-DM4-01 | todo |
| TC-18 | `tests_forms.dyad::test_tc18_single_facade`（改写） | 源码扫描：门面函数集仅 1 处定义（api.dyad 导出面）；三形态同用例回归通过 | T-DM4-02 | todo |
| TC-19 | `tests_rtr.dyad::test_tc19_trigger_chain` | consumed=2（均非 Working 层）→ receipt 恰 2 条；Working 层 consumed 不产生凭证；双召回合并提交通过；伪造 token / 跨用户 consumed → `InvalidQuery` 且 0 条 Episode、0 条 receipt | T-DM3-03/05 | todo |
| TC-20 | `tests_rtr.dyad::test_tc20_guard_scope` | 删除/替换来源 Fact 后继续消费 → 仍走 Assimilation（不锚定）；RewriteReceipt struct 无 fidelity 字段（编译期保证） | T-DM3-03 | todo |
| TC-21 | `tests_experience.dyad::test_tc21_no_nlp` | 提交 ExperienceDraft 全程无 NLP 调用（零三方依赖 + 行为断言）；依赖面 == Dyad std 全集 | T-DM3-06 | todo |
| TC-22 | `tests_graph.dyad::test_tc22_caps` | 注入 200,001 节点后 node_count ≤ 200,000；edge_count ≤ 1,000,000；淘汰边为全图 strength 最小者（容量逻辑；性能部分按 2 万节点口径走 §4） | T-DM3-01 | todo |
| TC-23 | `tests_fingerprint.dyad::test_tc23_mismatch` | dim=64 段 + dim=128 Embedder 启动 → `EmbedderMismatch{expected:64, actual:128}`；recall 被拒 | T-DM1-02 / T-DM1-04 | done |
| TC-24 | `tests_migration.dyad::test_tc24_reindex` | 迁移期并发召回可用；切换后段首 _meta 行指纹 == 新 Embedder id/dim；注入失败 → status==RolledBack；成功 → Succeeded 且 failed==0 | T-DM3-07 | todo |
| TC-25 | `tests_privacy.dyad::test_tc25_p123` | P1：API 面无向量反演接口（签名审计）；P2：JSONL 行扫描命中数 == 0（身份证/银行卡/API Key 模式）；P3：clear_user 后按完整 user_id 复扫 == 0 | T-DM4-03 | todo |
| TC-26 | `tests_namespace.dyad::test_tc26_prefix`（改写） | 300 用户注册：prefix 序号两两唯一（0..299 连续分配）；各自写入/读取/清除互不影响；清除其一后其余用户数据完整；身份判定按完整 user_id（原"碰撞加盐重算"场景不复存在，衍生需求 §2.2） | T-DM2-06 | done（`engine.dyad::test_tc26_prefix_allocation_and_clear_isolation`；新注册续号 300 不复用） |
| TC-27 | `tests_episodic.dyad::test_tc27_cold` | 轮转触发后 query_cold_archive 返回 ≥1 条；常规 recall 候选中不含归档 ID | T-DM2-04 | done |
| TC-28 | `tests_engine.dyad::test_tc28_abstraction` | a=0.9 与 a=0.2 同查询：得分差 == base×0.2×0.7（±1e-6）；凭证含 a | T-DM3-06 | todo |
| TC-29 | `tests_working.dyad::test_tc29_counter` | 注入计数器后条目按新计量重算；超限淘汰条数 == 重算后超限数；以 `builtin_token_counter` 重新注入后恢复内置近似计量（无独立移除接口） | T-DM1-05 | done |
| TC-30 | `engram/calibrate.dyad::main` | 受控语料输出相似度分布 + 建议阈值（placeholder-v1，**不沿用 0.55**）；同语料两次运行结果一致；阈值回填衍生需求 §3.9 | T-DM1-04 | done（阈值 0.2335，正负例不分离见 §3.9 回填） |
| TC-31 | `tests_draft.dyad::test_tc31_drafts` | 仅提交 FactDraft/RelationDraft（无任何 NLP 路径）→ Fact 与边数正确增长 | T-DM2-02 | done（DM2：FactDraft 驱动增长；RelationDraft 边数随 T-DM3-01） |
| TC-32 | `tests_draft.dyad::test_tc32_cross_user` | 引用他人 Episode/Fact 的草稿被拒且条目数 +0；日志 reason==cross_user | T-DM2-02 / T-DM3-01 | doing（Episode/Fact 侧已验；Relation 随 T-DM3-01） |
| TC-33 | `tests_experience.dyad::test_tc33_guidance` | 复用时 hit.content == guidance；空/超 2048 拒绝入库 | T-DM3-06 | todo |
| TC-34 | `tests_episodic.dyad::test_tc34_reply` | 先 recall 取得有效 recall_tokens，commit 后 User/Assistant 各 +1 条 Episode，embedding_ref 分别指向 query/reply 向量 | T-DM1-06 | done（DM1 范围：凭据校验链随 T-DM1-09 接入，当前双轮写入与向量引用已验） |
| TC-35 | `tests_event_loop.dyad::test_tc35_timer` | 空闲 10min/5s（时钟注入加速 + mono_ms 差值轮询实测）→ 治理与 checkpoint 执行计数 ≥1；迁移任务推进 ≥1 批 | T-DM2-05 / T-DM3-07 | doing（治理/checkpoint 时钟注入双档已验；迁移批推进随 T-DM3-07） |
| TC-36 | `tests_rtr.dyad::test_tc36_tx_a/_b` | a：注入索引更新失败 → 向量段无新 RewriteDelta、embedding_ref 未变、无悬挂状态（副本-提交回滚）；b：注入 RTR 失败 → 0 条 Episode、L1 与 access_count 不变（commit_turn 整笔回滚） | T-DM3-05 | todo |
| TC-37 | `engram/storage.dyad::test_tc37_corrupted_line_skipped`（内联） | 篡改 1 行 JSONL 内容使 checksum 失配 → 重读时跳过该行 + log.warn 1 条 + 进程存活；其余 N-1 行全部可读 | T-DM1-02 | done |
| TC-38 | `tests_rtr.dyad::test_tc38_archive` | >100 万凭证触发 FIFO → trace.archived_count>0；oldest_available_version == 窗口内最早可回滚版本；rollback 至归档且窗口内版本成功（冷存储读取）；至窗口外返回 InvalidQuery | T-DM3-04 | todo |
| TC-39 | `tests_migration.dyad::test_tc39_remote` | 远程路径下 reindex_embeddings → InvalidQuery；pending/submit 分批期间并发召回可用；内核 embed 调用计数（本地占位嵌入器埋点）== 0 | T-DM3-07 | todo |
| TC-40 | `tests_graph.dyad::test_tc40_activation_threshold` | 激活 0.2 的 2 跳节点 + min_similarity=0.55 → 返回该节点 | T-DM3-02 | todo |
| TC-41 | `tests_consolidate.dyad::test_tc41_reuse` | 同事件双事实键均入库；重复提交后 Fact 数不变、source_episodes 长度增加、confidence == max(旧值, 新草稿值)；同键异值同事件被拒 | T-DM2-02 | done |
| TC-42 | `tests_rtr.dyad::test_tc42_snapshot` | 改写 20 次（v21）→ rollback v21 成功；rollback v1 → InvalidQuery；trace 可查 v1 元数据 | T-DM3-04 | todo |

## 3. 不变量测试

来自契约 §6（语义权威 Engram 03 §6，INV-1~11），每条 INV 至少一个测试；多数由 TC 覆盖，此处只列**无对应 TC**的补充项。

| INV | 测试位置 | 构造方法 | 断言 |
|---|---|---|---|
| INV-3 嵌入恒可取 | `tests_episodic.dyad::test_inv3_embedding_required` | 构造无嵌入 Episode 入库 | 返回 `InvalidQuery`；库里 Episode 数 +0 |
| INV-4 维度一致 | `tests_engine.dyad::test_inv4_dim` | 各接口携带 dim-1 的嵌入 | 全部 `InvalidQuery` |
| INV-6 版本链单调 | `tests_rtr.dyad::test_inv6_version` | 改写至 v4 → rollback v3（凭证不删除，最大仍为 v4）→ 再改写 | 新 receipt.version == 5（当前最大 v4 + 1，不从 v3+1 重号） |
| INV-8 远程零阻塞 | `tests_migration.dyad::test_inv8_no_embed_call` | 远程路径全流程 + 内核 embed 埋点计数 | 计数 == 0 |
| INV-9 崩溃恢复 | `tests_crash.dyad::test_inv9_recovery`（见 §5 F-1） | 见故障注入 F-1 | checkpoint 前记录完好；丢失窗口 ≤5s |
| INV-10 确定性 | `tests_engine.dyad::test_inv10_determinism` | 同序列跑 2 遍（同 now） | recall 结果与 receipt 序列逐元素相等 |
| 快照深拷贝 | `tests_rtr.dyad::test_snapshot_deepcopy` | 取 rollback 快照后修改原对象各字段 | 快照各字段不变（衍生需求 §2.3 强制条款） |

INV-1/2/5/7/11 分别由 TC-05/32、TC-19、TC-36、TC-41、TC-09 覆盖，不重复建测试。

## 4. 性能基准

工具：`perf.dyad` + 外部压测脚本，time.mono_us 自研统计 P50/P99；阈值在脚本层断言（CI 波动余量 ×1.2，超标即失败复核）。指标目标以衍生需求 §7.1 降档为准：

| 指标 | 命令 | 规模 | 达标线 | 说明 |
|---|---|---|---|---|
| L1 命中 | `perf.dyad --l1` | 32 轮满载 | P99 < 1 ms | DM1 实测定案 |
| L2 召回 | `perf.dyad --l2` | 10,000 条 | P99 < 200 ms | 精确 Top-K 路径 |
| L3 召回 | `perf.dyad --l3` | 100,000 条 | P99 < 500 ms | dim=128 全量扫描；LSH 接入后可回撤 |
| 图谱扩散 | `perf.dyad --graph` | 20,000 节点、2 跳 | P99 < 1,000 ms | 容量条款仍按 20 万节点保留 |
| 写入吞吐 | `perf.dyad --write` | 服务器档批量 | **留白**——DM1 实测回填 | 不虚标 |
| 索引重建 | `engram_perf_mem.dyad`（`perf_rebuild_run(100000)`） | 10 万条 | ≤ 60 s（实测回填：**5.58 s vm（P0 瘦身后）/ 7.28 s interp**） | T-DM2-07 实测；同测 RSS 增量 ≈ 663.6 MB（瘦身前 946.7 MB） |
| 内存分账 | `engram_perf_mem.dyad`（`perf_mem_run`） | 两档定案容量 | ≤ 512 MB / ≤ 64 MB | T-DM2-07 + P0 瘦身复测：512MB 档 DM2 139.4 MB + 基线 18.4 MB = 157.8 MB（余 354.2 MB；L2 10k/L3 6k/凭据 500）；64MB 档 DM2 13.8 MB + 基线 18.4 MB = 32.2 MB（余 31.8 MB；L2 1k/L3 1k/凭据 200） |

## 5. 故障注入

崩溃/损坏类场景用集成测试在真实 JSONL 段文件上构造：

| 编号 | 场景 | 构造方法 | 断言 | 覆盖 |
|---|---|---|---|---|
| F-1 | 运行中 kill 进程 | 写入 N 条后 kill 宿主进程（`dyad run` 宿主 / http 子进程），重启实例 | checkpoint 前记录完好；丢失写入时间窗 ≤5s | INV-9 |
| F-2 | 行内容损坏（checksum 失配） | 写入后篡改 1 行载荷内容 | 跳过该行 + 告警 1 条 + 进程存活；其余记录完好 | §9.2、TC-37 |
| F-3 | 行截断/乱码 | 覆盖 1 行为非法 JSON | 跳行重同步；仅损失 1 条 | TC-37 |
| F-4 | 索引损坏（内存态） | 篡改内存索引引用后触发重建路径 | 从段文件全量重建；一致性断言（时限已回填：5.91 s @10 万 vm / 7.28 s interp） | §8.3 |
| F-5 | 迁移中途失败 | 影子索引构建第 2 批注入错误 | 旧索引可服务；status==RolledBack；数据零丢失 | TC-24 |
| F-6 | 断电窗口边界 | checkpoint 后写入 1 条再 kill | 该条丢失且计入 ≤5s 窗口；checkpoint 前记录完好 | §8.3 |
| F-7 | seq 续号文件截断 | 删除最后一个尾 `_meta` 行后重启 | 续号取其后记录行 seq 最大值，无冲突 | T-DM1-03 |

## 6. 执行规则

- 提交前最低集合：`dyad test`（单元 + 集成 + 已实现的验收用例）
- 验收测试与里程碑出口绑定：里程碑任务 Dyad 版各 DM 出口条件引用的 TC 必须全绿，才允许勾选里程碑
- 性能与内存基准在每个里程碑收口时跑一次，结果记入本文附录（跑测日期 + 数值）
- 测试失败排查顺序：构造脚本 → 测试环境 → 被测代码；同一测试连续 2 次失败且非代码原因 → 记 ADR
- P0 定义（数据丢失、跨用户泄露、进程崩溃）任何一条出现即阻断合入，修复前不得推进后续任务
- 每处 🟡 降级条款（衍生需求 §3 各判定表）实现完成后，须与其"语义差异声明"逐条对照验收

## 7. 基准记录

| 日期 | 基准项 | 数值 | 结论 |
|---|---|---|---|
| 2026-12-10 | L1 命中延迟（release vm，dim=64，32 轮满载，mono_us 计时，10×50 样本） | P50 0.0505 ms / P99 0.0724 ms | 达标（<1 ms）；同口径 interp P50 0.0514 / P99 0.1158 ms |
| 2026-12-10 | 单条写入吞吐（release vm，dim=64，512 MB 档，recall+commit_turn 全链含 JSONL 双写） | 200 turn=3,674 ms → 54.43 turn/s ≈ 108.9 Episode/s；turn P50 16.663 ms / P99 45.701 ms | 实测回填衍生需求 §7.1；瓶颈为同步 fs.append（interp 41.10 turn/s，P99 60.942 ms） |
| 2026-12-10 | JSONL 段总量口径（dim=64，ASCII 语料，fs.size 字节口径） | 672.135 B/Episode → 4 GiB ≈ 6,391,320 条 Episode | 回填衍生需求 §7.2 段总量换算（中文语料实际更大） |
| 2026-12-10 | 队列满 Busy 降级（容量 64，真实填满底层 Channel + 500 次 try_send） | 500/500 拒绝，总耗时 0 ms；排空后 try_send 成功并收到响应 | 确认非阻塞可恢复且可回真判满（衍生需求 §5） |
| 2026-12-18 | 每条记忆常驻内存（vm，VmRSS 增量；受控规模 Episode 5k×2 / Fact 3k+2k / 凭据 2k×2 / 索引 5k） | Episode dim128 13,490.6 B、dim64 8,529.5 B；索引 5,742.6 B/条；Fact dim128 14,241.8 B、dim64 9,121.8 B；凭据 dim128 17,715.2 B、dim64 12,595.2 B；空载基线 18.6 MB（interp 偏差 <3%） | 回填 §7.2；原容量投影 2,444.3 MB → **512 MB 档容量重定 L2 10k/L3 6k/凭据 500**（DM2 273.4 + 基线 18.6 = 292.0 MB，余 220.0 MB）；**64 MB 档 L2 1k/L3 1k/凭据 200**（DM2 24.7 + 基线 18.6 = 43.3 MB，余 20.7 MB） |
| 2026-12-18 | 索引重建时限（10 万条内存态 Episode → 倒排索引，mono_us） | vm 5,910 ms（5.91 s，59.1 ms/千条）/ interp 7,279 ms（7.28 s）；RSS 273,372→1,242,788 kB（增量 ≈ 946.7 MB） | 达标（≤ 60 s）；RSS 增量佐证 10 万条全量 > 512 MB；回填 §7.1/§7.2 |
| 2026-12-18 | P0 值模型瘦身后复测（Value 80B→32B：EnumVariant 装箱 + Struct 名 Rc<str>；`value_size_is_32` 回归锁） | Episode dim128 6,311.1 B / dim64 4,479.4 B；索引 3,733.1 B/条；Fact dim128 6,851.2 B / dim64 4,800.5 B；凭据 dim128 9,252.9 B / dim64 7,202.8 B；基线 18.4 MB；重建 5,582 ms；重建 RSS 151,384→830,868 kB（增量 ≈ 663.6 MB） | 内存整体降 ~50%；512MB 档 DM2 157.8 MB（余 354.2 MB）；64MB 档 32.2 MB（余 31.8 MB）；原容量投影仍 1,220.6 MB（1.19 GB），后续 struct/MemoryId 紧凑编码列 P1 |

> 复现：DM1 基准 `dyad run engram_perf.dyad --backend vm`（或 `--backend interp`）；T-DM2-07 内存分账/重建时限 `dyad run engram_perf_mem.dyad --backend vm`（或 `--backend interp`，独立进程避免 DM1 分配干扰 RSS 口径）；基准实现 `engram/perf.dyad`，外部入口 `engram_perf.dyad` / `engram_perf_mem.dyad`。
