# 里程碑与任务拆解 — Dyad 版

> 本文是**进度的唯一事实源**（Dyad 主线；Rust 主线见 Engram 仓库 04-里程碑任务）。规则：任务粒度 = 一次可提交的最小工作单元；每个任务绑定验收方式；状态只有 `todo / doing / done`；**完成定义 = 代码 + 验收命令通过 + 相关文档回写，三者齐备才允许勾选**。任务编号 `T-DMm-NN`，按依赖顺序排列而非按模块分组。
> **语义权威：[Engram 仓库 04-里程碑任务](../../Engram/docs/04-里程碑任务.md)**（任务模板与粒度基准）；阶段划分以[衍生需求 v1.1 §9](Engram衍生需求_Dyad版_v1.1.md)（DM1~DM4）为权威；用例清单见[测试计划 Dyad 版](Engram_Dyad版_测试计划.md)。
> 状态：**定稿**（2026-12-08，经用户确认）

## 1. 里程碑总览

出口条件以衍生需求 §9 为基线；具体验收以本文任务栏为准，TC 编号与测试计划一一对应。

| 里程碑 | 交付物 | 出口条件（可执行） | 状态 |
|---|---|---|---|
| DM1 | 存储层（JSONL 段+校验和+续号）+ L1/L2 + 占位嵌入器 + 精确 Top-K 召回 + HTTP 形态 | TC-01/05/16/23/29/30/34/37 通过；写入吞吐与 L1 延迟实测回填衍生需求 §7.1 | done（T-DM1-01~12 全部完成，`dyad test` 65/65 双后端绿） |
| DM2 | L3 语义记忆（巩固/冲突/衰减）+ 倒排索引 + clear_user compaction + 冷归档 + 命名空间 | TC-02/03/06/26/27/31/32/35/41 通过；重建时限实测回填；512 MB 分账回填 | done（T-DM2-01~07 全部完成，99/99 双后端绿；DM2 出口达标） |
| DM3 | L4 图谱 + 扩散激活 + RTR 全管线 + 经验沉淀 + 维度迁移 | TC-04/07~14/19/20/22/24/28/33/36/38/39/40/42 通过 | todo |
| DM4 | MCP stdio 形态 + 源码包形态 + 隐私验收 + 集成 | TC-15/17/25 通过，全量回归（42 条全绿） | todo |
| （挂账） | LSH 索引、FNV 正式嵌入器（HashFNV 变体） | 依赖 P1 RFC #8/#9 落地 | todo |

## 2. 任务清单

### DM1 存储层 + L1/L2 + 召回基线 + HTTP

- [x] **T-DM1-01 包骨架与 MemoryError**（done 2026-12-09）
  - 产出：`engram/` 包（dyad.toml entry=engram.dyad + 18 个 .dyad 文件）、error.dyad 完整 MemoryError enum、api.dyad 公共类型全集（25 个类型，字段以 SRS §5.1/§6 为准）、engram.dyad entry 跨文件导入冒烟
  - 依据：架构设计 Dyad 版 §1/§2；接口契约 Dyad 版 §1/§2
  - 验收：`dyad test engram/engram.dyad` 9/9 双后端（vm+interp）全绿 ✅；依赖方向符合架构设计 §2 白名单（entry→{error,api}，api/error 零依赖，15 个骨架文件无 use）✅；契约 §2.3/§2.4 已按编译实测回写（EmbedderMismatch 元组载荷、RecallReceipt 留存向量、Float must 挂 T-DM2-02）✅
  - 实测语法事实（后续任务直接沿用，勿再试错）：测试函数须 `fn test_xxx():`（发现规则=顶层 Item::Fn）；match 无载荷变体模式**必须带括号**（裸 `case X` 是绑定模式，匹配一切值）；`None` 裸构造不带括号；多语句 match 臂用块形式（`case P:` + 缩进）而非 `=>`；`dyad check/test` 命中 dyad.toml 即项目模式，报错以 entry 文件定位；`dyad test <任一文件>` 合并运行全包测试
  - 语言更新回访（2026-12-09 A+B 批）：裸变体模式已落地 checker 告警 **D0117**（Warning 级），engram 全部裸 `case None` 改 `case None()`，`dyad check` 零告警 ✅
  - 偏差：门面 struct MemorySystem 推迟至 T-DM1-07（Dyad 不支持空 struct，不放假字段）
  - 依赖：无
- [x] **T-DM1-02 JSONL 段存储与行级校验**（2026-12-09 完成）
  - 产出：`storage.dyad`——记录行编码（json.stringify + checksum 字段：码点加和商差法取模 M=2³¹）、段首 `_meta` 行（format=1 + 指纹）、尾 `_meta` 行 append-only 更新（max_seq）、`fs.append` 追加、读取校验失败跳行 + log.warn、墓碑行、compaction（fs.read 全量重写临时段 + `fs.rename` 原子替换，实测覆盖成功）、指纹校验
  - 形态偏差：写路径统一 `Result[Bool, MemoryError]`（契约 §3 已回写）；行形态 = 校验信封 `{"_c": checksum, "body": <记录 JSON 文本>}`（Dyad 无 Map 字面量/键赋值，无法对已 stringify 记录追加校验字段，嵌一层信封让 checksum 可对 body 原文独立复算——取舍已声明）
  - 验收：`dyad test engram/engram.dyad` **16/16 双后端（vm+interp）全绿** ✅；TC-37（meta+good1+篡改行+good2 → 有效记录 2 条、损坏 1 条、log.warn 告警、进程存活、tag b/d 断言）✅；encode→decode 往返 10,000 组（确定性序列由 i 派生）✅；compaction 后墓碑物理消失（文件无 "_t"）✅；指纹不符返回 `EmbedderMismatch(expected, actual)` ✅；尾 _meta max_seq 100→150 持久化 ✅
  - 实测语法事实（追加）：Dyad 字面量无 `\n` 转义、字面量禁跨行、json 的 `\uXXXX` 转义~~实测解析失败~~（"字符串未闭合"，**已随语言 A1 批修复 2026-12-09**）→ 换行路径 = JSON `"\\n"` 转义（`nl()` 夹具，语言修复后简化为 `json_str` 单行实现）；`%` 运算符不存在 → 商差法 `i - (i/2)*2`；json.parse 产 Map 的 V 是**单一统一变量**，同 Map 混取 Int/String 字段必 D0101 → json_int/json_str/json_float 重解析辅助（"按使用点绑定"探针结论作废）；字符串内 `{` 一律开插值，手写 JSON 文本须 `{{}}` 转义（D0013：插值内不许函数调用，先算局部量）；`fs.remove_all` ~~非幂等~~（**已随语言 A2 批修复 2026-12-09：路径不存在 → Ok**，清理分支由「match + log.warn 容忍」简化为 `let _ = fs.remove_all(dir)`）
  - 语言更新回访（2026-12-09 A+B 批）：`nl()` 夹具注释与实现更新（\uXXXX 可用）、3 处测试清理分支简化；**22/22 双后端回归绿** ✅
  - 依赖：T-DM1-01
- [x] **T-DM1-03 MemoryId 续号与命名空间表**（2026-12-09 完成）
  - 产出：`engine.dyad` 持久化子层（事件循环与 MemorySystem struct 仍随 T-DM1-07）——`ns_load`/`ns_ensure`（命名空间表 user_id → 注册序号 prefix，随 ns 段持久化重启恢复，重新分配路径不存在）、`commit_record`（MemoryId 三元组生成器：注册 prefix → `recover_next_seq` 续号 → 记录行 + 尾 _meta 行 max_seq 追加）、`storage.recover_next_seq`（重启续号 = max(最后一个 _meta 行 max_seq, 其后记录行 seq 最大值) + 1，损坏行跳过不计）
  - 形态偏差：架构设计写命名空间表 `Map[String, Int]`，Dyad Map 无插入原语（仅 get/keys/values/items/size）无法增量构建 → 内存态改 `List[(String, Int)]`（列表顺序即注册顺序，prefix = 表长，查找线性扫描，TC-26 口径 300 用户可接受）——架构设计 §2 已挂同步项
  - 语言更新回访（2026-12-09 C1 批）：**`Map.insert`/`Map.remove` 落地（std+interp+vm 双后端，parity 测试绿，全量 688 测试）**；ns 表回归 `Map[String, Int]` 原口径（get 直取替代线性扫描，空表构造走 `storage.empty_map` 辅助——Dyad 仍无 Map 字面量）；T-DM1-06 起/ns 持久化函数在 storage，架构设计 §2 同步项销号 ✅
  - 验收：`dyad test engram/engram.dyad` **22/22 双后端（vm+interp）全绿** ✅；写入 5 条 → 重启（内存表清空、全从段文件恢复）→ 续写 seq 5/6/7 与旧 seq 无冲突且严格递增、prefix 不变 ✅；注册序号两两唯一（0,1,2,3）、重复注册返回既有序号 ✅；F-7（删除尾 _meta 行后重启 → 续号取其后记录行 seq 最大值）✅；损坏行不参与续号不崩溃 ✅；layer 越界（0/6）→ `InvalidQuery` ✅
  - 实测语法事实（追加）：元组**不支持 `pair.0` 字段访问**（D0006）→ 遍历用 `for (uid, p) in table:` 解构；`case X =>` 后接**赋值语句**也报 D0006（`seq = n`），多语句/赋值臂一律块形式 `case P:`——本轮连犯 4 次
  - 语言更新回访（2026-12-09 A+B 批）：`case P =>` 后接换行块/赋值的报错定位已从块首行改到 `=>` 处，文案附「改用块形式 `case P:`」（B2）；`fresh_dir` 清理分支随 A2 幂等修复简化；**22/22 双后端回归绿** ✅
  - 依赖：T-DM1-02
- [x] **T-DM1-04 占位嵌入器与校准**（2026-12-09 完成）
  - 产出：`embedder.dyad`——`Embedder` enum（DM1 仅 `Placeholder(PhState)` 变体）+ 派发函数（is_local/embed/dim/id/calibrate，match 穷尽）+ `new_placeholder`（dim ∈ [1,128] 越界 `InvalidQuery`）+ `cosine` 一般形态余弦（零向量 → 0.0）；placeholder-v1（中文 bi-gram 单字兜底/英文数字连续块切分，标点分隔 → token 码点求和 → 商差法取模 dim → 计数 + L2 归一化，空文本零向量不除零）；`calibrate.dyad` 辅助入口——受控语料（5 正例对 + 5 负例对字面量，中英混合）校准报告 `CalibrateReport`（10 桶相似度分布 + positive_min/negative_max + 建议阈值）与 `fn main()`（`dyad run engram/calibrate.dyad` 输出报告）
  - 依据：衍生需求 §3.9；契约 §4
  - 验收：`dyad test engram/engram.dyad` **34/34 双后端（vm+interp）全绿** ✅；TC-30 同语料两次校准逐字段一致（INV-10）✅；报告含相似度分布与建议阈值 ✅；embed 同文同向量、‖v‖=1 ✅；dim 超 128 初始化失败（129/0/-1 → `InvalidQuery`）✅；TC-23 联验（dim=64 段头指纹 + dim=128 嵌入器 → `EmbedderMismatch(64, 128)`、recall 被拒，联验测试放入口文件——依赖白名单 embedder 横向不依赖 storage）✅
  - 阈值实测回填（衍生需求 §3.9 / 开放问题 #1）：**positive_min=0.1336 < negative_max=0.3333，正负例不分离**——码点求和碰撞噪声越过正例下界，§3.9"必然低于 hash-v1"的诚实边界实测坐实；建议阈值 = 中点恒取 → **0.2335**（`embedder.default_calibration`，分段报告如实呈现重叠事实；阈值规则：分离取中点即经典形态，重叠取中点为折中）
  - 实测语法事实（追加）：`assert_eq` 直比 List 恒 false（value_eq 对复合类型恒 false 既有边界）→ 逐元素比较辅助；无 `while`（源码确认无 While 关键字）→ 单遍 for + skip 标记实现 bi-gram 配对跳过；无 Float→Int 转换与 break → 分桶走 10 桶 else-if 链（`else if` 已支持）；辅助入口文件的 `fn main()` 在项目模式下 `dyad run <文件>` 可直接运行
  - 依赖：T-DM1-01
- [x] **T-DM1-05 WorkingMemory（L1）**（2026-12-09 完成）
  - 产出：`working.dyad`——`WorkingMemory`/`WorkingEntry`（uid 身份键）+ `wm_put`（同规范化键刷新去重）/`wm_hit`/`wm_set_pinned`/`wm_set_counter`（注入 + 全量重算 + 淘汰，返回淘汰条数）/`wm_end_session`（清空含 pin）+ `builtin_token_counter`（中文每字符 1/英文连续字母块 1/数字连续块 1/标点不计）；容量 16,384 tokens / 32 条目，LRU 淘汰（递归式，keep 本轮条目）
  - 依据：衍生需求 §3.1；契约 §2.1/§3
  - 验收：`dyad test engram/engram.dyad` **41/41 双后端（vm+interp）全绿** ✅；TC-01（32 轮满载 → 第 2 次同上下文命中 trim 后命中、mono_ms 差值 < 1 ms、单条返回）✅；TC-29（注入 big counter 后全量重算、超限淘汰条数 == 重算后超限数 3、`wm_set_counter(wm, builtin_token_counter)` 恢复内置计量）✅；pin 条目不被淘汰（pin 最旧 + 命中刷新 LRU 后第 33 条写入 → 淘汰的是未刷新旧条目）✅；分词单测覆盖中英数标点混合（含 a1=2、空格分块、纯标点=0）✅
  - 形态偏差（衍生需求 §3.1 预声明全部落地）：命中键 = 规范化字符串（无 FNV 降级）；键查找 List 线性扫描（Map 无插入原语，32 条目内 < 1ms 实测满足）；"32 轮" = 32 条目（每轮 1 条 put）；pin 按规范化键定位（MemoryId 映射随 T-DM1-07 接线）；单条自身超预算容忍保留、全 pin 时容忍整体超限
  - 实测语法事实（追加）：**struct 可持有 fn 类型字段**（`counter: fn(String) -> Int` 实测可用，TokenCounter 注入形态成立）；但 **fn 值不能以方法调用语法触达**（`wm.counter(x)` → D0101"没有方法 counter"）→ 先 `let f = wm.counter` 绑定局部量再调用；无 `not`/`!` 运算符（token 表确认）→ 条件取反用正分支结构；`String.trim()` 已有（Unicode 空白）
  - 语言更新回访（2026-12-09 C3 批）：**`List.pop`/`List.remove(i)` 落地（std+checker+interp+vm 双后端，parity 测试含 Panic 文案锁，全量 694 测试）**——上文"环形淘汰 = List 重建"形态偏差销项：`evict_until_fit` 改下标定位 + `entries.remove(idx)` 单次移除，`rebuild_without` 重建函数删除（键查找仍为 List 线性扫描，Map 字面量缺口不变）；**48/48 双后端回归绿** ✅
  - 语言更新回访（2026-12-09 C4 批）：**`while`/`break` 落地（语法规格 v0.1.4 修订 #16，保留字 26 个；interp Flow::Break + compiler Jump 组合，native/wasm 经既有指令自动支持；checker 新诊断码 D0118——break 在循环体外）**——上文"递归淘汰"形态偏差销项：`evict_until_fit` 改 `while true` + 双 break 迭代形态，10,000 条轮转（T-DM2-04）不再受递归深度约束；四端 while 条件非 Bool panic 文案逐字一致（JumpIfFalse guard:bool 升格 kind:u8，parity 锁）；**全量 699 测试绿 + engram 48/48 双后端绿** ✅——至此 DM2 前置序（Map insert/remove、`?` 按使用点绑定、List remove/pop、while/break）**全部清零**
  - 依赖：T-DM1-04
- [x] **T-DM1-06 EpisodeLog（L2 写入与过滤）**（2026-12-09 完成）
  - 产出：`episodic.dyad`——`EpisodicLog`（episodes/vectors 内存态 + ns 表 + 段头指纹）+ `ep_open`（重启全量恢复：条目/向量/续号/last_now）+ `ep_commit_turn`（双轮写入 query→User / reply→Assistant，返回 Assistant 条目 MemoryId；校验链：嵌入必填非空 INV-3 → dim == 段头 embedder_dim INV-4 → 时钟倒退拒绝，任一失败零副作用）+ `ep_query`（FR-L2-03 纯判定过滤：user_id 完整字符串身份 + session_id/from_ms/to_ms/role + limit 截断）+ `ep_vector`（embedding_ref → 向量，T-DM1-08 精排用）
  - 结构调整：`ns_load`/`ns_ensure` 由 engine **移入 storage**（episodic 等记忆层模块需复用；依赖方向 记忆层 → storage 白名单内，engine 经 use 复用，行为与测试不变）
  - 依据：衍生需求 §3.2；契约 §2.2/§3
  - 验收：`dyad test engram/engram.dyad` **48/48 双后端（vm+interp）全绿** ✅；TC-34（commit 后 User/Assistant 各 +1 条、embedding_ref 分别指向 query/reply 向量、返回 Assistant id）✅；无嵌入入库被拒且零副作用 ✅；dim 不匹配被拒 ✅；时钟倒退拒绝（含重启后恢复 last_now 仍拒绝）✅；重启恢复后续写 seq 严格递增、prefix 不变、向量引用延续 ✅；过滤四维 + limit 边界（1000 可用）✅
  - 形态偏差：**limit ≤ 1,000 由 `EpisodeFilter.must` 构造点锁定（契约 §2.4 权威），超限构造 = Panic 不进业务错误通道——milestone 旧文本"limit 超限 InvalidQuery"与契约 must 形态冲突，按权威优先级以契约为准并回改本行**；向量持久化 = `emb_csv` 逗号分隔字符串字段（f64 Display 最短往返表示，逐段标量解析精确还原，见实测语法事实）；grounded_keys DM1 恒空（T-DM2-02 扩展）、anchored 以 0/1 Int 编码
  - 实测语法事实（追加）：**json.parse 的 `?` 统一变量为函数级作用域**——同函数先 parse 出 Map，再 parse 任何其他形态都被钉成 `Map[String, ?]`（数组迭代元素、标量直接 return 均报 D0101）；规避法 = 独立小函数内 parse + `{"v": x}` 包一层走 `m.get("v")` 提取（json_float 同款模式），直接 `return ?` 为 Float 不行、`?`→Int 经 get 可行；**`Float(String)` cast 不存在**（D0102，parse_typed 仅 HTTP 装配用）；**模块名与函数名冲突**：包内存在 calibrate.dyad 时 `use embedder.{calibrate}` 会把 calibrate 解析为模块（实参报 Map）→ 经变体解构取值替代导入；`case P =>` 后接赋值须块形式——本轮再犯 3 次（B2 修复的报错定位准确指向 `=>` 处）；struct 字面量可作哨兵返回值（expect_open 兜底）
  - 语言更新回访（2026-12-09 C2 批）：**上文"`?` 统一变量为函数级作用域"实测结论修正**——根因是 json.parse 签名硬编码 `Result[Map[String, V], String]`（checker 内建表），与作用域无关（独立函数内同样钉 Map）；现签名 `Result[V, String]`（V 完全自由、按使用点绑定）：Map 用法（下标/get/keys/insert/remove）、List 迭代、标量 return 三形态可同函数共存，运行时顶层同步放开（任意 JSON 值可解析，替代"仅收顶层对象"）；`episodic.parse_f` 已简化为直接标量形态（去掉 `{"v": x}` 包层，csv 存储格式不动）。连带发现并修复：自由 Var 接收者方法分派候选搜索"首个单化成功者胜出"错误物化（`m.get(key)` 被 Materialize 成 `Server[?]`），加元数过滤 + 回归锁。**全量 691 测试绿 + engram 48/48 双后端绿** ✅
  - 依赖：T-DM1-02、T-DM1-04
- [x] **T-DM1-07 engine 骨架与事件循环**（2026-12-10 完成）
  - 产出：`engine.dyad`——`MemorySystem` 门面 struct（config/ns+seg 路径/嵌入器/EpisodicLog/会话 Map/凭据表/令牌计数/checkpoint 计数/队列深度/可注入时钟）；`MemoryRequest`（Recall/CommitTurn/EndSession/Pin/QueryEpisodes）+ `MemoryResponse`（Hits/Id/Unit/Episodes）随行响应 Channel 分发；`ms_loop_once`（select 收请求 + 默认臂 `ms_maybe_checkpoint`）与 `ms_run`；`ms_enqueue`（容量内入队、满则 `false` 交形态层回投 Busy）；1,000 条写入 / 5,000 ms 双阈值 checkpoint（DM1 仅推进计数，写入已逐条落盘）；`ms_recall_l1`（trim 后 L1 直查，层过滤，恒生成留存 RecallReceipt，候选/向量深拷贝，单会话 10,000 FIFO）；`end_session`（清 L1 会话与本会话凭据，幂等）；`pin`/`set_token_counter`/`query_episodes` 落地；其余门面函数统一返回 `InvalidQuery("<name>: not implemented in DM1")`，`reindex_status` 返回 Idle 报告
  - 验收：`dyad test engram/engram.dyad` **54/54 双后端（vm+interp）全绿** ✅；TC-01（L1 命中 1 条、score=1.0、mono_ms 差值 <1 ms、凭据留存且深拷贝、仅请求 Episodic 时不命中 L1）✅；定时源单测（注入时钟：无请求 `ms_loop_once` 5s 触发；1,000 条写入触发）✅；队列满返回 false 且不阻塞、消费后可再入队 ✅；end_session 后 L1/凭据清空且二次调用幂等 ✅；pin 跨用户/非 Working 层拒绝 ✅；max_memory_mb/dim 档位/队列容量校验 ✅
  - 形态偏差：**队列满采用「形态层前置深度计数 + 非阻塞拒绝」**（等价 try_send 语义），未用 `join_timeout`——interp 后端满发送会 Panic，且需求验收要求不阻塞接收；容量仍由 `config.event_queue_capacity`（默认 1024）约束，形态层须以同容量建 Channel。**pin 无 session 维度**：按 user 会话范围扫描 `id.seq` 首个命中（DM1 单会话场景；跨会话同 uid 歧义留待契约修订）。**TC-01 全链路的 commit_turn 段**由 T-DM1-09 补齐，本轮以直接填充 L1 验证召回/凭据链路
  - 实测语法事实（追加）：`Channel[T](n)` 不是构造语法（会被解析为下标访问）→ 用 `let q: Channel[T] = Channel(n)` 由标注/使用点推断；`Map[String, V]` 无构造原语（`empty_map` 仅 Map[String,Int]）→ 引擎内 `json.parse("{{}}")` 按返回标注绑定 V（`empty_sessions`）；struct 字段 Option 初值用 `None`（`None()` 仅模式臂）；`case P =>` 后接赋值的块形式规则再次命中
  - 依赖：T-DM1-05、T-DM1-06
- [x] **T-DM1-08 精确 Top-K 召回与综合评分**（2026-12-10 完成）
  - 产出：`engine.dyad`——`recall` 融合 L1（直查命中，score=1.0）与 L2（全量扫描 user 的 Episode → `ep_vector` → `embedder.cosine`（math.sqrt）→ `sim ≥ min_similarity`）；`composite_score` 逐项落地 SRS §7.1（`math.exp` recency / `math.min` frequency 封顶 / 五层 layer_weight / Experience `(1-0.2·a)` 折扣）；`hits.sort_by(cmp_hit)` 分数降序 + `(layer,seq)` 升序稳定 tie-break；Top-K 截断；RecallReceipt 候选集取最终 Top-K 并仍走 10,000 FIFO；层过滤（layers 空=不过滤）
  - 依据：衍生需求 §3.5/§6/FR-R-05；SRS §7.1；契约 §3
  - 验收：`dyad test engram/engram.dyad` **56/56 双后端（vm+interp）全绿** ✅；INV-10 确定性（3 轮 commit → 6 条 L2 候选按分降序；同输入两次 id/score/content 及凭据候选序列逐项一致；top_k=2 截断；min_similarity=2.0 全滤除）✅；权重单测（Episodic 0.78 / access=10 封顶 0.98 / Semantic 0.79 / Working 0.8 / Experience a=1 折扣 0.632 / 半衰期 7 天 recency）✅
  - 形态偏差：DM1 只有 L1/L2，L3/L4/L5 候选随 DM2/DM3 接入；L2 暂不按 prefix 快速过滤（T-DM1-10）；is_critical 恒 false（Fact 在 DM2）；`ms_recall_l1` 兼容别名已删除，统一走 `recall`
  - 依赖：T-DM1-07
- [x] **T-DM1-09 commit_turn 编排与消费校验链**（2026-12-10 完成）
  - 产出：`engine.dyad`——`commit_turn` 校验链：`recall_tokens` 非空且按 (user_id, session_id, token) 命中留存凭据 → `query_embedding` 与至少一个凭据向量逐点比对（ε=1e-9）→ `consumed` 逐项 ⊆ 凭据候选并集 + 归属校验（L1 查会话条目、L2 查 prefix+seq+user）→ 重复 ID 去重；全过后双 Episode 写入（`ep_commit_turn`）→ L1 `wm_put(query_text, ctx.now)` → 非 L1 消费项 `access_count += 1`、`last_access = ctx.now` → 两次 `ms_note_write`；RTR 触发点留空注释（T-DM3-05 接入）；任一校验失败在写入前返回，零副作用
  - 依据：衍生需求 §3.5 FR-RW-01；架构设计 §3.2；Engram 02 §3.1；契约 §3/INV-2
  - 验收：`dyad test engram/engram.dyad` **58/58 双后端（vm+interp）全绿** ✅；正向链（2 条 Episode + L1 1 条 + L2 消费项 access_count=1/last_access=2000）✅；伪造 token / 未召回 / 嵌入不符 / 跨用户 consumed / 跨会话 token / 时钟倒退 均 `InvalidQuery` 且 Episode 数不变、L1 未写入 ✅；重复 consumed ID 只 +1 ✅
  - 形态偏差：DM1 无 L3~L5 与 RTR，消费改写留空；`access_count/last_access` 目前仅内存更新（DM1 段格式无增量更新行，持久化随 DM2 倒排/治理重写落盘）；`ep_commit_turn` 在 User 写入成功、Assistant 写入失败时存在半提交（存储层事务化留待 DM2 段格式修订）
  - 依赖：T-DM1-08
- [x] **T-DM1-10 归属校验与拒绝埋点（DM1 范围）**（2026-12-10 完成）
  - 产出：`engine.dyad`——`valid_user_id` 统一身份校验（1..=256，`recall`/`commit_turn`/`pin`/`end_session`/`query_episodes` 共用）；`log_reject` 按契约 §2.5 四元组 `(caller,user_id,reason,摘要)` 输出 `log.warn` 并计数 `reject_log_count`；`reject_invalid` 统一「记录+返回 InvalidQuery」；`id_owner_user` 反查归属以区分 `cross_user`/`invalid_source`；`commit_turn` 各拒绝分支与 `pin` 全部分类埋点；L2 候选扫描先按命名空间 prefix 快速过滤再做完整 user_id 字符串判定；`query_episodes` 补 user_id/limit 校验
  - 依据：衍生需求 §3.5 FR-R-04；架构设计 §6；契约 §1/§2.5
  - 验收：`dyad test engram/engram.dyad` **59/59 双后端（vm+interp）全绿** ✅；TC-05 DM1 范围（bob 对 alice 的 L1 ID 连续 pin 两次 → 两次 InvalidQuery，`reject_log_count` 恰 +2；跨用户 consumed → +1 且分类 `cross_user`；bob 召回不到 alice 的 L2；alice 条目 pinned 未被改动）✅
  - 联验完成：HTTP 令牌与请求体 user_id 不一致 → 403（T-DM1-11 `http_recall`/`http_commit_turn`/`http_end_session` 等统一前置校验，单测 + curl 冒烟双证）✅
  - 依赖：T-DM1-03、T-DM1-07
- [x] **T-DM1-11 本机 HTTP 形态**（2026-12-10 完成）
  - 产出：`httpd.dyad`（文件名见形态偏差 1）——`HttpState`（ms + 请求 Channel + 令牌表 + admin 令牌）、`http_state`/`http_bind_ok`/`http_serve`；19 条路由：recall/turn/episodes:query/end_session/pin/trace/conflicts 走真实门面（入队 + `ms_loop_once` + 随行 Channel 回投），facts:submit/relations:submit/cold_archive:query/clear_user/rollback/rollback_experience/governance:consolidate|decay/distill/graph 端点鉴权后回 400（DM1 未实现门面），embedder:status 返回真实 `reindex_status`；错误映射 `InvalidQuery→400`、`EmbedderMismatch→409`、`CapacityExceeded→507`、`Storage/CorruptedRecord→500`、trace 不存在→404、非 admin→403、令牌与请求体 user_id 不一致→403、队列满→503（`Busy` 降级）；仅 `127.0.0.1` 可绑
  - 依据：衍生需求 §4；架构设计 §2（http）；契约 §5
  - 验收：`dyad check engram/engram.dyad` **304 个顶层声明通过** ✅；`dyad test engram/engram.dyad` **64/64 双后端（vm+interp）全绿**（新增 5 项 HTTP 单测：绑定校验、令牌/请求体不一致 403、错误映射 400/404、admin 门槛 403、队列满 503）✅；真实 127.0.0.1:18081 curl 冒烟（interp）逐条验证：`/v1/conflicts` 无令牌 403 / 有令牌 400、`/v1/embedder:status` 用户令牌 403 / admin 200、`/v1/memories/0:2:1/trace` 404、`/v1/recall` 空命中 200 `[]`、body 与令牌不符 403、缺字段 422、`/v1/episodes:query` 200、`/v1/sessions:end` 200、治理端点用户 403 / admin 400、`/v1/reindex:submit` 与 `/v1/token_counter`（库形态专属）404 ✅；0.0.0.0/缺 host/缺端口 bind 一律拒绝 ✅
  - 形态偏差：**① 文件名 `httpd.dyad` 而非 `http.dyad`**——模块系统 v0 将 `http` 列为内建前缀（NON_LOCAL），同名本地模块无法被 `use` 导入，会被静默当作外部依赖（dyad check 不加载、测试不发现）；`engram.dyad` 显式 `use httpd.{...}` 纳入包编译与测试。**② 动作端点路径降级为子路径**——契约 `{id}:pin`/`{id}:rollback`/`{id}:rollback_experience` 写作 `/v1/memories/:id/pin` 等，因 `std.http` 路由按 `/` 分段且 `:name` 必须捕获整段，不支持「参数 + 字面后缀」；路径 id 与请求体 id 同时存在，不一致回 400（`trace` 仍为 `/v1/memories/:id/trace`，契约原形）。**③ 访问令牌经 query 参数 `token`**——`std.http.Server` 不向 handler 暴露请求头。**④ HttpError 响应体**收敛为 `{"error": "<display>"}`（std 对含 enum 字段的 struct 不可 JSON 序列化），状态码不受影响。**⑤ HTTP 单测为 handler 级**（`Server.run()` 阻塞且仅 interp），真实可达性由 /tmp 副本包 + curl 冒烟覆盖，冒烟脚本不提交
  - **2026-12-10 回改批（Dyad 最新能力重做）**：上述偏差 ②③④ 全部退役——② 路由改 RFC-0011 段内参数+字面后缀，契约原形 `/v1/memories/:id:pin`、`:id:trace`、`:id:rollback`、`:id:rollback_experience` 直接落地（先 URL 解码整段再去尾缀，复合 luid `0:2:1` 正确捕获）；③ 鉴权改 RFC-0010 全局 `Headers` 形参——新增 20 个 `ep_*` 入口包装读取 `Authorization: Bearer <token>`（裸令牌兼容，空头回退 query token），原 `http_*` 核心保留供 handler 级单测；④ 错误体改 RFC-0012 递归 JSON 序列化 `{"error": <value>}`。另：令牌表与队列构造改 Map 字面量 / `Channel[T](n)`；新增 `test_http_bearer_token_rules`。验收：`dyad check` **338 个顶层声明通过**，`dyad test` **65/65 双后端绿**
  - 依赖：T-DM1-09、T-DM1-10
- [x] **T-DM1-12 DM1 性能实测与回填**（2026-12-10 完成）
  - 产出：`engram/perf.dyad`（`PerfStats`/`PerfBundle`/`perf_run`：L1 批量采样、写入全链吞吐、JSONL 单条口径、Busy 压测）+ 外部入口 `engram_perf.dyad`（`dyad run engram_perf.dyad --backend vm|interp`）；结果已回填衍生需求 §7.1/§7.2 与测试计划 §7 附录
  - 依据：衍生需求 §7.1/§10（开放问题 #2/#4）；测试计划 §4
  - 验收：**L1 P99 < 1 ms 达标**——vm dim=64、32 轮满载、100 次/样本 × 50 样本：P50 **0.05 ms** / P99 **0.07 ms** / Max 0.07 ms（interp P99 0.06 ms）✅；**写入吞吐落表**：200 turn=3,589 ms → **55.7 turn/s ≈ 111 Episode/s**（vm dim=64 512 MB 档；turn P50 16 ms / P99 42 ms）✅；**JSONL 口径**：672.1 字符/Episode → 4 GiB ≈ **639 万条**（ASCII 语料上界）✅；**Busy 降级确认**：容量 64 连续 500 次 enqueue 全部非阻塞拒绝（总耗时 0 ms），排空后 enqueue 成功并收到响应 ✅（开放问题 #4 销项）
  - 顺手修复（代码审查发现）：`ms_receipt_add` 原每次召回对全表凭据计数（O(n)），凭据至 5,000 时 L1 P99 被拖到 2.01 ms；改为「全局 ≤10,000 快路径」后降至 0.07 ms；同时把 `test_tc01` 的单次 `mono_ms < 1` 脆弱断言放宽为 `< 50 ms`（精确延迟改由 perf 批量采样承载，避免调度抖动误报）
  - **2026-12-10 回改批（release 重测，microsecond 口径）**：perf 改用 `time.mono_us()` 计时（消除毫秒量化对亚毫秒 P50/P99 的失真）、`fs.size` 累加段字节数（退役逐行读文件数字符）、`Float.to_int` 采样分位、`List.fold` 求最大。release 构建 vm 实测：L1 **P50 0.0505 / P99 0.0724 ms**；写 200 turn=**3,674 ms → 54.43 turn/s**（turn P50 16.663 / P99 45.701 ms）；**672.135 B/Episode → 4 GiB ≈ 639 万条**；busy 500 拒 0 ms 且排空恢复。interp：L1 P99 0.1158 ms、41.10 turn/s（4,865 ms）、turn P99 60.942 ms。两后端 `VERDICT: PASS`
  - 依赖：T-DM1-11

### DM2 L3 语义记忆 + 倒排 + 冷归档 + 命名空间收口

- [x] **T-DM2-01 倒排索引**（done 2026-12-10）
  - 产出：`index.dyad`——分词（中文 bi-gram 单字兜底 + 英文/数字连续块，标点/空白分隔，while 游标，与 embedder 同规则）、token 键 → List[MemoryId] 倒排（`index_add` 幂等 + 同文档重复 token 去重 + ID 拷贝入列引用隔离）、`index_lookup` 粗筛候选生成（token 序 × 入库序，文档键去重，确定性 INV-10）、`index_rebuild` 全量重建；engine 接线——MemorySystem.index 字段、ms_new 从 ep_open 恢复的 episodes 全量重建（索引不落盘）、commit_turn 双 Episode 增量入索引、recall 候选生成接入（ms_l2_hits 两遍合并：粗筛候选优先精排 + 其余条目全量并集补全，单条精排抽取 `score_episode`）
  - 依据：衍生需求 §2.5/FR-R-05；架构设计 §2（index）
  - 验收：`dyad test engram/engram.dyad` **73/73 双后端（vm+interp）全绿** ✅；中文/英文/混合查询候选生成单测（bi-gram/单字兜底/词块/标点分隔/无命中/纯标点/重复 token 去重）✅；重启从段文件重建全量一致性（commit_turn 增量索引 vs 重启重建索引逐 token 候选一致 + 重建后召回结果逐元素一致）✅；并集语义回归锁（清空索引后 recall 与有索引完全一致，6/6 命中）✅；`cargo test --workspace` 全绿 ✅；`dyad check` 零告警 ✅
  - 形态偏差：token 键 = 类型前缀+数值（`b:46004`/`c:20013`/`w:294`）——Dyad 无 str.chr 与子串切片，无法由码点构造 token 文本；数值键与 embedder token 数值化同源（粗筛与占位嵌入器语义一致），类型前缀消除跨类碰撞（单字码点 vs bigram/词块码点和可能相等）；**粗筛不作裁剪**——placeholder-v1 码点求和桶碰撞下 token 覆盖不是余弦匹配超集（无共享 token 仍可撞桶得分），裁剪会漏召回，故 recall 采用「粗筛候选优先 + 全量并集补全」（两遍合计 = 全量扫描，结果与纯全量扫描一致），粗筛升格裁剪式加速层随 HashFNV/LSH 挂账；依赖白名单 index 仅 api（is_cjk/is_word 本地副本，不引 embedder）
  - 实测语法事实（追加）：Map 值为 List 的引用语义未背书 → remove+insert 落盘式更新（两态皆正确）；空 Map 字面量在 struct 构造实参位置可由字段类型推断（RFC-0009 后首次实测）；`case X => 赋值` 报 D0006 再犯 1 次（块形式肌肉记忆待养成）；跨 MemorySystem 比分需同注入时钟（mono_ms 实时值进 recency 致 0.779997 ≠ 0.78 级微差）
  - 依赖：T-DM1-01
- [x] **T-DM2-02 FactDraft 校验与巩固**（done 2026-12-10）
  - 产出：`semantic.dyad`——SemanticStore（facts 内存态 + facts-0001.jsonl 段持久化 + next_seq 续号）+ `sem_open`（重启恢复：跳墓碑行 + 同 id 多版本"后记录胜出"去重）+ `sem_submit`（整批 all-or-nothing 校验 → 逐草稿巩固判定 → 写入/合并）——校验链：user_id 长度/嵌入必填 INV-3/dim 与嵌入器一致/证据存在且同 user（cross_user 记日志）/非 L2 层引用/无证据/grounded_keys 同事件同键异客体/批内互检（同批同键异值共享证据）→ InvalidQuery 零副作用；巩固判定（≥3 事件且跨度 >1h，按 source_episodes 的 created_at）；合并（source_episodes 并集、confidence 取 max、critical 逻辑或，持久化 = 墓碑+同 seq 重写，MemoryId 稳定）；created_at = max(证据 created_at)（确定性 INV-10，不依赖时钟）；grounded_keys 回填证据 episode（幂等，重启从 facts.source_episodes 重建）。engine 接线：MemorySystem.semantic 字段 + ms_new（facts 段指纹校验 + 恢复 + grounded_keys 重建）+ `submit_fact_drafts` 门面（空批 = Ok(0) 空操作；Err 计数 reject_log_count，semantic 自身按契约 §2.5 格式 log.warn——依赖白名单不含 engine 防环，计数由包装层负责）
  - 依据：衍生需求 §3.3；架构设计 §3.4；契约 §3
  - 验收：`dyad test engram/engram.dyad` **86/86 双后端（vm+interp）全绿** ✅；TC-02（3 事件跨 2h → Fact 数 +1，字段按提交值/证据确定，经 ms 门面）✅；TC-31（仅草稿提交驱动 Fact 增长，双键均入库；未达阈值草稿不落库）✅；TC-41（同事件双事实键均入库、重复提交 Fact 数不变 + 证据并集 + confidence == max + critical 逻辑或、同键异值同事件两路径〔共享证据/grounded_keys〕整批拒绝零副作用）✅；TC-32（引用他人 Episode 草稿被拒 cross_user 日志 + 条目数 +0 + reject_log_count +1）✅；重启恢复 + 合并更新持久化（墓碑+同 seq 重写后重启仍合并态）✅；批内互检单测 ✅；`cargo test --workspace` 全绿 ✅；`dyad check` 零告警 ✅
  - 形态偏差：未达巩固阈值（<3 事件或跨度 ≤1h）的草稿不落库不报错（Ok 计数 0）——DM2 无 pending 草稿暂存形态（声明，consolidate() 治理周期补写随 T-DM2-05 接线）；Fact 无 user_id 字段，归属 = MemoryId.prefix（ns 表注册序号，契约 §2.1），同键冲突扫描经 table.get 不注册（校验阶段零 ns 写副作用）；grounded_keys 不持久化到 episode 记录（内存态，重启从 facts 回填）；Fact 更新 = 墓碑 + 同 seq 重写（read_segment 返回全部记录，sem_open 按 id 去重"后记录胜出"，compaction 时物理合并）；api.dyad `FactDraft.confidence` 回填 `must range(0.0..=1.0)`（Float must range 实测可用，越界 = 调用方 bug Panic，契约 §2.4 挂账销号）；同键异值异事件本任务双写（冲突消解/conflict_history 随 T-DM2-03）
  - 实测语法事实（追加）：**一条 postfix 链上两个下标解析失败**（`X[i].field[j]` → D0006"此处应为类型"，`g[0].0` 局部变量下标+元组字段可用）→ 链式取元组拆局部量；`case Some(p) => prefix = p` 赋值臂 D0006 再犯（块形式）；**python 辅助改文件风险实例**：`l[:-0]` = 空串清空了 9 行（已恢复）——脚本改动必须逐行 diff 校验；Map 引用语义实测成立（ns_ensure 插入对调用方 Map 可见，批内多草稿共享注册）
  - 依赖：T-DM1-06
- [x] **T-DM2-03 冲突消解与历史**（done 2026-12-10）
  - 产出：`semantic.dyad` 冲突消解与历史子层 + engine 门面接线——`sem_conflict_champion`（键冠军/生效事实动态判定：同键全部事实中 confidence 最高者，平局取 created_at 更新者，再平局取 seq 更大者即后写入）+ `sem_conflict_history`（同键全部事实版本按时间序〔created_at 升序，平局按 seq 升序，fact_time_cmp + List.sort_by 稳定排序〕返回；未注册用户返回空表——无任何事实即无历史）+ engine `conflict_history` 门面替换 not_implemented（user_id 长度违规走 reject_invalid 计数 reject_log_count；查表经 ms.episodic.table，与 submit_fact_drafts 同源）。写入路径不变：同键异值异事件草稿照常经巩固门限落库（挑战失败者亦保留），消解语义 = 生效事实动态判定，不引入额外状态字段
  - 依据：衍生需求 §3.3（FR-L3-03 原文：保留置信度更高者、平局保留时间戳更新者并标记冲突历史、被替换者不物理删除按 (subject,predicate) 保留、conflict_history 按时间顺序查完整历史）；契约 §3
  - 验收：`dyad test engram/engram.dyad` **89/89 双后端（vm+interp）全绿** ✅；TC-03 双层实现——semantic 层 `test_tc03_conflict_resolution_and_history`（高置信度 0.9 者为生效事实、挑战者 0.7 落库保留、conflict_history 长度 == 2 且按时间序〔订单 created 7200000 在前、日志 18000000 在后〕、未注册用户空表、重启后双方保留 + 冠军不变 + 历史不丢）+ engine 层 `test_tc03_conflict_via_ms`（门面口径：User 轮 0/2/4 与 Assistant 轮 1/3/5 两不相交证据集，生效事实 = 高置信度者，history 长度 2 且按时间序〔created_at 同刻平局按 seq 升序〕，user_id 长度违规 InvalidQuery + reject_log_count == 1）✅；平局规则单测 `test_conflict_tie_newer_created_at_wins`（同置信度 0.9 → created_at 更新者 18000000 易主生效，旧生效者保留、历史完整）✅；同键异值同事件两路径拒绝语义不变（回归）✅；`cargo test --workspace` 全绿 ✅；`dyad check` 零告警（410 顶层声明）✅
  - 形态偏差：「标记冲突历史」不引入 superseded 状态字段/独立段——同键全部事实版本共同构成冲突历史，生效者动态判定（重启后按同规则重判，INV-10 确定性；L3 recall 未接线，生效/被替换区分的召回级可见性随 DM3 L3 精排接线兑现）；「被替换者保留」= 挑战失败者照常经巩固门限落库（不提前淘汰），后续同客体草稿合并进该事实（confidence max 可反超易主，动态判定自然处理）；同键异值同事件仍整批拒绝（同事件内矛盾是采集错误，不可消解，T-DM2-02 语义不变）；conflict_history 为只读接口，门面直调不经事件队列（与 query_episodes 同模式）
  - 实测语法事实（追加）：命名函数作值传递 `out.sort_by(fact_time_cmp)` 实测可用（先例 `hits.sort_by(cmp_hit)`）；`let mut best: Fact? = None` 类型注解 + 裸 None 初始化实测可用
  - 依赖：T-DM2-02
- [x] **T-DM2-04 L2 轮转与冷归档**（done 2026-12-10）
  - 产出：`episodic.dyad` 轮转子层 + `index.dyad` 出索引 + engine 接线——①`ep_rotate(ep, referenced)`（engine 在 commit_turn 成功后调用）：单会话轮转（会话键 len:user:sid 分组计数，任一会话 ≥ `session_cap` → 该会话最旧 floor(count/10) 条〔episode_time_cmp：created_at 升序、平局 seq 升序〕转冷归档，**不跳过被引用**——归档保留记录，溯源不悬空）+ 全局淘汰（活跃总数 ≥ `global_cap` → 按 created_at 淘汰最旧事件直至 < cap，**跳过被引用事件**〔引用集合 = 调用方传入 Fact.source_episodes，DM3 补 Experience.source_trace；episodic 依赖白名单不含 semantic，防环〕）；②冷归档持久化 = 冷段（`episodes-cold-0001.jsonl`，惰性建段、段头指纹与主段一致、只追加不墓碑）+ 主段墓碑；淘汰 = 仅墓碑不进冷段；③`ep_open` 两遍扫描跳过主段墓碑行（续号含墓碑 seq 只进不退）+ 冷段恢复 `archived` 列表（不加载冷向量，ref 复用无害已文档化）；④`ep_cold_archive`（user 精确匹配 + since_ms 下界 + limit 截断，archived 追加序 = 时间序）；⑤`ep_set_caps`（测试/调参入口，默认 10,000/50,000）；⑥`index_remove`（docs 反查 token 键 → postings 逐键摘除 → 删 docs 条目；T-DM2-01 预留兑现）；engine commit_turn 轮转后对移出事件逐一出索引 + `query_cold_archive` 门面替换 not_implemented（user_id/limit〔1..=1000〕违规走 reject_invalid 计数）
  - 依据：衍生需求 §3.2（FR-L2-02 原文：单会话 10,000 轮转、最旧 10% 转冷归档而非直接删除、全局 50,000 按 created_at 淘汰最旧非归档事件、全局淘汰跳过被引用事件、冷归档不参与召回、query_cold_archive 显式查询）；架构设计 §2；契约 §3
  - 验收：`dyad test engram/engram.dyad` **93/93 双后端（vm+interp）全绿** ✅；TC-27 双层——episodic 层 `test_tc27_cold_archive_rotation`（默认上限 10,000/50,000 断言；session_cap=10 达限 → 最旧 1 条〔seq 0〕归档、活跃 9、向量同步移出；query user 过滤/since_ms 下界/limit 截断；未达限零归档幂等；重启墓碑跳过 + 冷段恢复 + 续号含墓碑）+ engine 层 `test_tc27_cold_via_ms`（commit_turn 自动轮转；归档事件不进常规召回 hits、不出现在倒排粗筛候选；query_cold_archive 门面可查；limit 违规 InvalidQuery + reject_log_count）✅；引用保护单测 `test_global_eviction_skips_referenced`（global_cap=8：淘汰序 seq0→跳过被引用 seq1→seq2/seq3 淘汰至 7<8 停、淘汰≠归档、重启后被引用者仍在）✅；`index_remove` 回归 `test_index_remove_and_readd`（摘除/未入库 false/再入幂等键释放/共享 token 键余项保留）✅；`cargo test --workspace` 全绿 ✅；`dyad check` 零告警（425 顶层声明）✅
  - 形态偏差：①"最旧 10%" 实现取 floor(count/10)（10,000 恰为 1,000；count 超限时近似 10%）；②归档事件向量不随冷段恢复内存（archived 不进召回，embedding_ref 可能与活跃 ref 复用——next_ref 只按活跃记录推算；ref 仅经 ep_vector 解析活跃向量，无碰撞路径）；③轮转/淘汰的移出判定每 commit_turn 全量扫描（O(活跃数)/commit，受控规模可接受；增量计数随 T-DM2-07 分账实测一并评估）；④全局淘汰遇全量被引用时零淘汰（best-effort，FR 未要求报错）
  - 实测语法事实（追加）：**空 Map 字面量默认推断 Map[String, ?]**——`let mut m: Map[Int, Bool] = {}` 报 D0122「空 Map 字面量缺少类型上下文」且注解不参与推断 → 非字符串键用字符串化键规避（`"{ref}"`）；`Map.items()` 迭代中重建列表字段安全（counts 先建后用）
  - 依赖：T-DM2-02
- [x] **T-DM2-05 衰减与容量治理**（done 2026-12-10）
  - 产出：`governance.dyad`（常量 + 纯函数 + 编排；Dyad 无 const 声明 → 零参 pub fn 定案：half_life_ms_episodic 7 天/semantic 30 天/experience 60 天〔L4 取 L3，随 DM3〕、l3_capacity_default 100,000、l3_cleanup_min_weight 0.1、govern_interval_ms 10 分钟、shard_max 10,000）+ 记忆层衰减循环——`ep_decay`/`sem_decay`（分片 while 双层循环批 ≤shard 条；w2 < f.weight 严格变小才改写 = now ≤ last_access 时钟不前推零副作用；衰减值随 last_access 单调确定；改写 = 内存引用突变 + 墓碑 + 同 seq 重写持久化〔`ep_persist_update`/`sem_persist_update`（T-DM2-02 私有改名公开）〕；decay_fn 由 governance 传入避免治理 → 记忆层反依赖成环）+ `sem_cleanup`（facts ≥ capacity*9/10 触发线 → 移除 weight < min_weight 条目〔墓碑物理删除不归档〕，单次 ≤shard 条余量下次治理继续，未达触发线零副作用）+ `sem_set_capacity`（测试覆盖入口）+ engine 接线——`gov_decay_weight` 纯函数（exp(-Δt/τ)，基准 last_access）、`gov_decay_all`（L2+L3 一次跑完）、`gov_cleanup_l3`、MemorySystem += last_governance_ms/governance_count（ms_new/expect_ms 两处构造 + ms_reset_timers 重置）、`ms_governance_pass`（衰减 + 清理，失败仅 log.warn 不中断循环、成功才推进基准与计数）、`ms_maybe_governance`（ms_now 差值 ≥ 10 分钟触发，服务器档挂在 ms_loop_once 空闲滴答）、`decay`/`consolidate` 门面替换 not_implemented（now<0 走 reject_invalid 计数；consolidate = gov_cleanup_l3，巩固不重复写 FR-L3-02）
  - 依据：衍生需求 §3.6 FR-G-01/FR-G-02、FR-L3-04；架构设计 §3.6；契约 §3
  - 验收：`dyad test engram/engram.dyad` **97/97 双后端（vm+interp）全绿** ✅；TC-35 双形态——`test_tc35_governance_timers`（时钟注入：1000000 重置基准 → 1004999 滴答双计数 0〔未达 5s/10min 档〕→ 1005000 checkpoint 1/governance 0〔空闲 5s 档〕→ 1600000 governance 1/checkpoint 2〔空闲 10 分钟档〕）+ 嵌入式档 `test_gov_decay_and_consolidate_via_ms`（decay 门面：L2 6 条 + L3 1 条全部改写 n==7、L1 条目数不变、ep0.weight < 1e-4〔exp(-42.9)〕、f0.weight < 0.1〔exp(-10)〕、now<0 InvalidQuery + reject_log_count；consolidate 门面：L3 90% 清理）✅；衰减层单测 `test_ep_decay_weights`（7 天档：时钟不前推 n==0、now = last_access+1τ 全部改写 n==6、末条 weight ∈ (0.367,0.368)、更早条目衰减更深〔单调确定〕、重启墓碑+同 seq 重写恢复权重）+ `test_sem_decay_and_capacity_cleanup`（30 天档 + capacity=2 触发线 1：A〔Δt≈11τ，w≈1.7e-5〕清理、B〔Δt=1τ，w≈0.368〕保留、重启删除不复活、未达触发线零副作用）✅；治理接线回归（test_tc35 之后全量 97 项含既有 TC 全绿）✅；`cargo test --workspace` 全绿 ✅；`dyad check` 零告警（449 顶层声明）✅；服务器档轮询可靠性结论落开放问题 #5（连续运行偏差实测报告随 DM3 轮询任务，本任务交付时钟注入单档实测）
  - 形态偏差：①「半衰期」= 指数时间常数 τ（衰减与综合评分 recency 同式 exp(-Δt/τ)，非严格减半周期，命名沿用规格原文）；②重复治理对同一 last_access 区间产生复利衰减（偏离连续衰减理论值，声明；访问强化 DM3 RTR 重置基准后自然缓解）；③清理阈值 0.1 为 Dyad 版定案（原文未定值）；④episodic/semantic 测试持本地 t_decay 函数副本（依赖白名单 governance → {episodic, semantic} 单向防环，公式一致性由 engine 层 gov 回归锁定）；⑤治理失败仅日志不推进基准（下轮重试，不中断事件循环）
  - 实测语法事实（追加）：**「墓碑 + 同 seq 重写」更新与正向恢复扫描冲突**——ep_open 正向两遍扫描〔先收集全部墓碑键再跳过〕会把墓碑**之后**的同 seq 重写行误判为墓碑命中，衰减过的条目重启后**全部消失**（探针实测：reopen episodes=0）；sem_open 正向「后记录胜出」去重则相反——清理墓碑位于衰减重写行**之后**时不感知，被清理事实复活（reopen facts=2≠1）。正确形态 = **两遍终态判定**：第一遍记录每 id 最后行位置 + 最后一行是记录（存活）还是墓碑（已删），第二遍正向仅解析存活 id 的最终记录行（跳过被重写覆盖的旧版本与已删除 id，保持提交顺序）；**逆序单遍扫描不可取**——恢复顺序颠倒（episodes[0]=seq5）破坏提交序断言。`case Err(_) =>` 后赋值/多语句必须块形式 `case Err(_):`（ms_governance_pass 再犯同修）
  - 依赖：T-DM2-03
- [x] **T-DM2-06 clear_user 与命名空间收口**（done 2026-12-18）
  - 产出：`ClearTask` 分片状态机（`ClearPhase`：Tombstone → Compact → Verify → Audit → Done）落 engine.dyad；记忆层子层 `ep_clear_tombstone`/`ep_clear_compact`（活跃 Episode 墓碑 + 向量移除、冷归档墓碑、主段按内存终态重写、冷段按完整 user_id 物理剔除）、`sem_clear_user`/`sem_clear_compact`（Fact 按 prefix 墓碑 + facts 段重写）；storage 新增 `rewrite_segment`/`compact_segment_drop_user`/`ns_remove`/`append_audit`/`p3_scan_user`，`ns_ensure` 续号改「max(表内最大 prefix+1, ns 段尾 meta.max_seq)」单调分配；清除范围 = L1 会话 + 召回凭据 + L2 活跃/冷归档/向量 + L3 Fact + 倒排索引 + ns 表项；清除凭证写 `segments/audit-0001.jsonl`（`kind=clear_user`/user_id/deleted_records/deleted_vectors/deleted_credentials/p3_residual/completed_at），不经返回值暴露；不存在/已清除幂等 Ok
  - 依据：衍生需求 §3.6 FR-G-03；架构设计 §3.6/§4；契约 §3
  - 验收：`dyad test engram/engram.dyad` **99/99 双后端（vm+interp）全绿** ✅；`dyad check` 466 顶层声明零告警 ✅；TC-06（alice 活跃 9 + 冷归档 1 + Fact 1 → 清除后 recall 三层全空、段文件物理无 alice 残留、P3 复扫含审计段 == 0、审计 deleted_records=11/vectors=10/credentials=5/p3_residual=0；bob 2 条 Episode 与凭据/会话/前缀完整；已清除与不存在幂等 Ok；user_id 非法 InvalidQuery + reject_log_count；重启恢复无残留）✅；TC-26 改写版（300 用户各 1 轮 = 600 Episode、prefix 0..299 唯一连续；清除 user150 后 598 条、表 299、ns 段物理无 user150、其余用户数据完整、重启后 prefix 不变；新注册 prefix=300 不复用已清除序号）✅
  - 形态偏差：① **ClearTask 落 engine 协调层**（持有 sessions/receipts/index/episodic/semantic 全量状态，记忆层只提供墓碑/compaction 子层）——架构设计 §2 governance 行同步修正；② **同步驱动**：clear_user 门面单次调用内逐阶段驱动至 Done（阶段内按 `shard_max` 批处理；未引入跨 tick pending 队列，与现有同步门面/单线程形态一致）；③ 审计计数口径：deleted_records = 活跃 Episode + 冷归档 Episode + Fact；deleted_vectors = 活跃向量 + 冷归档记录内嵌向量（每条 1）；deleted_credentials = 清除的召回凭据数（改写凭证链随 DM3）；④ **ns 表项随清除移除**并按完整 user_id 物理清除 ns 记录，续号靠 ns 段尾 `_meta.max_seq` 单调推进（清除最高 prefix 用户后也不复用序号）；⑤ 段重写保留 `next_seq` 续号 meta，`ep_open`/`sem_open` 恢复续号纳入 `meta.max_seq`（修正 compaction 后 seq 回退隐患）
  - 实测语法事实（追加）：`case Some(_): 赋值` 内联冒号臂报 D0006「此处应为 Newline」——赋值臂一律换行块形式 `case P:`，单表达式用 `=>`；无新增语言缺口
  - 依赖：T-DM2-04、T-DM1-03
- [x] **T-DM2-07 内存分账与重建时限实测回填**（done 2026-12-18）
  - 产出：`perf.dyad` 新增 `perf_mem_run`/`perf_rebuild_run`（`MemBundle`/`RebuildBundle`）+ 独立入口 `engram_perf_mem.dyad`（独立进程，避免 DM1 基准分配干扰 RSS 增量口径）；`/proc/self/status` VmRSS 增量法测每条常驻内存（Dyad 装箱：`Value` 枚举 80 B、struct = `Rc<RefCell<HashMap>>`）；10 万条内存态 Episode → `index_rebuild` 计时；512 MB / 64 MB 档分账表精确化与定案；结果已回填衍生需求 §7.1/§7.2/§10 #3 与测试计划 §4/§7
  - 依据：衍生需求 §7.2/§10（开放问题 #3）；测试计划 §4
  - 验收：分账表回填落表、留白销项 ✅；**512 MB 压测定案** ✅：
    - 实测每条常驻（vm，interp 偏差 <3%）：Episode dim128 **13,490.6 B** / dim64 **8,529.5 B**（嵌入向量 ≈ dim×80 B）；倒排索引 **5,742.6 B/条**；Fact dim128 **14,241.8 B** / dim64 **9,121.8 B**；召回凭据 dim128 **17,715.2 B** / dim64 **12,595.2 B**；空载基线 RSS 18.6 MB
    - 原容量上限投影（L2 5 万 + L3 10 万 + 凭据 1 万 + 索引随 L2）= **2,444.3 MB（≈2.39 GB，512 MB 的 4.8 倍）** → 原"512 MB 保留"在 Dyad v0 值模型下不可承载原容量
    - **定案**：512 MB 档位保留为硬预算，容量上限重定 **L2 10,000 / L3 6,000 / 凭据 500**（dim≤128）→ DM2 分账 273.4 MB（L2 128.7 + 索引 54.8 + L3 81.5 + 凭据 8.4）+ 基线 18.6 MB = 292.0 MB，余 220.0 MB 预留 DM3 图谱/经验/改写凭证与运行；**64 MB 档定案 L2 1,000 / L3 1,000 / 凭据 200**（dim≤64）→ DM2 24.7 MB + 基线 18.6 MB = 43.3 MB，余 20.7 MB（原缩减口径投影 844.2 MB，DM3 图谱/经验该档关闭或另裁）；若需保留原容量，服务器档预算须上调 ≥4 GB 或先做值模型优化（后续候选，不在 DM2 范围）
    - **索引重建时限实测**：**5.91 s @ 10 万条（vm）/ 7.28 s（interp）**，达标（≤ 60 s）；同测 RSS 273,372→1,242,788 kB（增量 ≈ 946.7 MB），佐证 10 万条全量常驻已超 512 MB
  - 实测语法事实（追加）：String 无 `parse_int`/`starts_with` → VmRSS 行用 `codepoints()` 手解析数字、`contains` 定位行；`fs.read("/proc/self/status")` 可读；RSS 口径须独立进程（同进程先跑 DM1 基准会使释放内存被复用而低估）；无新增语言缺口
  - 依赖：T-DM2-05（实际执行顺序在 T-DM2-06 之后）

### DM3 L4 图谱 + RTR 全管线 + 经验沉淀 + 维度迁移

- [ ] **T-DM3-01 图谱与关系草稿**
  - 产出：`graph.dyad`——实体名规范化合并（trim/小写/空白压缩）、`RelationDraft` 校验（来源 Fact 同 user）、(from,to,predicate) 去重累边、`upsert_entity`/`upsert_relation`/`delete_relation`（upsert_relation 要求两端实体已存在且归属同 user）、20 万节点/100 万边容量与边权淘汰、孤儿节点治理回收
  - 依据：衍生需求 §3.4；架构设计 §2（graph）；契约 §3
  - 验收：TC-22（注入 200,001 节点后 node_count ≤ 200,000、淘汰边为 strength 最小者——容量逻辑；性能部分按 2 万节点口径）；显式 upsert_relation 对不存在或跨用户端点 `InvalidQuery`；跨用户草稿拒绝（TC-32 复验）
  - 依赖：T-DM2-03
- [ ] **T-DM3-02 扩散激活**
  - 产出：SRS §7.3 伪代码逐条翻译——(node, depth) 队列、"已扩展" Map、衰减 0.5、2 跳截断、`min_activation=0.10` 独立阈值、sort_by 排序输出
  - 依据：衍生需求 §3.4/§6；架构设计 §3.3
  - 验收：TC-04（2 跳候选按激活降序、不含第 3 跳节点）；TC-40（激活 0.2 的 2 跳节点 + min_similarity=0.55 仍返回）
  - 依赖：T-DM3-01
- [ ] **T-DM3-03 RTR 三通道与漂移护栏**
  - 产出：`rtr.dyad`——Working 层入口跳过（不产生凭证）、anchored 短路、critical 豁免（仅通道一）、三通道 w'+0.10/e' 同化/a'+0.02、漂移 D>0.15 锚定落盘（本次抽象度仍按通道三提交）、anchor 快照**显式深拷贝**
  - 依据：衍生需求 §3.7；架构设计 §3.5；契约 §3/INV-11
  - 验收：TC-07（5 次同向消费 drift 严格递增、cos(e',q)>cos(e0,q)）；TC-08（锚定后 20 次消费通道恒 Anchored、e==e0）；TC-09（critical 50 次仅权重变化）；TC-19 前半（consumed=2 → 凭证恰 2 条、Working 层无凭证）；TC-20（删/换来源 Fact 后仍只按漂移护栏改写、RewriteReceipt 无保真度字段——编译期保证）；深拷贝锁定用例（快照后修改原对象，快照不变）
  - 依赖：T-DM1-09、T-DM3-01
- [ ] **T-DM3-04 凭证链与 rollback / 快照窗口**
  - 产出：RewriteReceipt 落盘（rcpt 段，version = 当前最大 version + 1）、`trace`（版本链 + archived_count + oldest_available_version）、`rollback`/`rollback_experience`（深拷贝快照恢复）、SNAPSHOT_KEEP=16 窗口判定、凭证 FIFO 冷归档（100 万上限）与归档后读取
  - 依据：衍生需求 §3.7；契约 §3/INV-6
  - 验收：TC-10（改写 5 次 rollback 至 v2、trace 长度 == 6）；TC-38（归档后 rollback 成功、archived_count 正确、窗口内归档版本可回滚）；TC-42（改写 20 次 rollback v21 成功、rollback v1 → InvalidQuery 且元数据可查）；INV-6（rollback v3 后再改写 → version == 5）
  - 依赖：T-DM3-03
- [ ] **T-DM3-05 事务一致性与 commit_turn 原子性**
  - 产出：副本-提交事务模型落地（架构设计 §3.1）——RTR 接入 commit_turn（跳过 Working 层）：同一事务内 RTR → 双 Episode → L1 更新 → 访问计数；注入点暴露（测试用：索引更新失败/RTR 失败注入）
  - 依据：架构设计 §3.1/§3.2/§3.5；契约 INV-5
  - 验收：TC-19 后半（双召回合并提交通过；伪造 token/跨用户 consumed → 0 条 Episode、0 条凭证）；TC-36（注入索引更新失败 → 向量段无新 RewriteDelta、embedding_ref 未变、无悬挂状态；注入 RTR 失败 → 0 条 Episode、L1 与 access_count 不变）
  - 依赖：T-DM3-03、T-DM1-09
- [ ] **T-DM3-06 经验沉淀全管线**
  - 产出：`experience.dyad`——轨迹历史表（1 万条/时间淘汰，先登记再算 V）、V 计算（0.4·freq+0.3·success+0.3·reuse，math.min 相似簇精确余弦）、结构化保真校验四项（R≥0.9/D≤0.25/来源 Fact 同 user/guidance 1~2048）、矛盾判定 (a)/(b) 与 superseded 链、复用入召回（≥calibrate、hit.content 取 guidance、abstraction 折扣 1-0.2a）、5,000 条容量与权重淘汰、`rollback_experience`
  - 依据：衍生需求 §3.8；架构设计 §3.4；契约 §3
  - 验收：TC-11（n=3 → V==0.60±1e-6、第 3 次后候选池含该轨迹）；TC-12（覆盖率 0.8 → Ok(None) + 日志 low_fidelity、条数不变）；TC-13（复用 hit.content == guidance 原文、commit_turn 消费后 reuse_count/access_count 各 +1）；TC-14（旧经验标 superseded、溯源链含判定依据）；TC-21（零三方依赖 + 无 NLP 路径）；TC-28（a=0.9 与 a=0.2 得分差 == base×0.2×0.7±1e-6）；TC-33（空/超 2048 guidance 拒绝）；重复 source_trace → None + duplicate_trace
  - 依赖：T-DM3-02、T-DM1-08
- [ ] **T-DM3-07 嵌入维度迁移（reindex 组）**
  - 产出：启动指纹比对、reindex 分批迁移（256 条/批、spawn+Channel 让出、影子索引双写、原子切换段头指纹与校准阈值、失败 RolledBack）、`reindex_pending`/`reindex_submit` 远程路径（reindex_embeddings 对远程形态 `InvalidQuery`；submit 中无原文/归属不符/维度不符计 failed 不中断）
  - 依据：衍生需求 §3.6 FR-G-05；架构设计 §3.7；契约 §3
  - 验收：TC-23（dim=64 段 + dim=128 嵌入器启动 → `EmbedderMismatch{64,128}`、recall 被拒——主体在 DM1 T-DM1-02/04 完成）；TC-24（迁移期并发召回可用、切换后段头指纹 == 新 id/dim、注入失败 → RolledBack）；TC-39（远程形态内核 embed 调用计数 == 0、未预计算嵌入写入被拒、分批提交期间召回可用）
  - 依赖：T-DM3-05
- [ ] **T-DM3-08 服务器档周期任务实测定案**
  - 产出：spawn 空任务 + join_timeout 轮询的长时间稳定性实测；time.sleep 内建需求结论（挂账/不挂账）
  - 依据：衍生需求 §10（开放问题 #5）；架构设计 §3.6
  - 验收：轮询形态连续运行偏差实测报告；结论回填衍生需求开放问题 #5
  - 依赖：T-DM2-05

### DM4 MCP + 源码包 + 隐私验收 + 集成

- [ ] **T-DM4-01 本地 MCP 形态**
  - 产出：`mcp.dyad`——stdio 换行分隔 JSON-RPC 2.0、契约 §5 工具映射表（排除库形态专属 4 函数）、stdout 纯协议
  - 依据：衍生需求 §4；契约 §5
  - 验收：TC-17（stdio 子进程双向 JSON-RPC 往返成功、stdout 无协议外字节、除库形态专属外能力集一致——全局治理直接可用）
  - 依赖：T-DM3-05
- [ ] **T-DM4-02 源码包形态与发布**
  - 产出：包结构与导出面收敛（门面函数集唯一入口）、`dyad build`/publish 流程验证、源码包体积 < 200 KB
  - 依据：衍生需求 §4/§7.2；契约 §5
  - 验收：TC-15（宿主 import 源码包，同一操作序列与服务形态语义相等）；TC-18（门面函数单一模块定义审查 + 三形态同用例回归）；包体积达标
  - 依赖：T-DM4-01
- [ ] **T-DM4-03 隐私验收 P1~P3**
  - 产出：P1 API 面签名审计（无向量反演接口）、P2 JSONL 行扫描（身份证/银行卡/API Key 模式命中 == 0）、P3 clear_user 后按完整 user_id 复扫 == 0、出网禁令代码审计（内核无 client 调用路径）
  - 依据：衍生需求 §7.4；架构设计 §6
  - 验收：TC-25 三项全过 + 审计报告
  - 依赖：T-DM2-06、T-DM4-02
- [ ] **T-DM4-04 全量验收与性能收口**
  - 产出：全量 42 条 TC 回归 + 故障注入（测试计划 §5 F-1~F-6）+ §7.1 降档性能压测（L2<200ms/L3<500ms/图谱<1s@2万节点）+ 开放问题清单销项核对
  - 依据：衍生需求 §8.2/§9；测试计划 §4/§5/§6
  - 验收：42 条全绿；降档指标达标；P0 缺陷为零；每处 🟡 降级条款与其语义差异声明逐条对照通过
  - 依赖：T-DM4-01~T-DM4-03、T-DM3-08

## 3. 任务规则

- 开始任务前：读该任务"依据"栏列出的章节全文，不凭记忆写
- 每个任务完成时同步勾选本文，并在测试计划 Dyad 版把对应 TC 状态改为 done
- 发现拆分有误（过大/过小/顺序错）：直接改本文并记入 §4 变更记录
- 阻塞超过一轮对话：升级为 ADR（设计分歧）或拆新任务（实现缺口）；P1 RFC 落地触发的形态回归（LSH/FNV/try_send）一律走挂账行，不挤占 DM1~DM4

## 4. 变更记录

| 日期 | 变更 | 原因 |
|---|---|---|
| 2026-12-08 | 初版：DM1~DM4 拆解为 31 个任务 + 挂账行；阶段边界与 TC 分配对齐衍生需求 §9/§8.1 | Dyad 主线里程碑定稿 |
| 2026-12-08 | 定稿 + TC-23 归位 DM1（T-DM1-02/04） | 用户确认；对齐衍生需求 §8.1 阶段分配 |
| 2026-12-09 | T-DM1-01 完成（engram/ 骨架 + MemoryError + 公共类型，9/9 双后端全绿）；语法事实清单记入任务栏 | Dyad 主线开工 |
| 2026-12-09 | T-DM1-02 完成（JSONL 段存储与行级校验，16/16 双后端全绿；TC-37 关闭）；写路径 Bool 化回写契约 §3；行形态取校验信封；换行走 JSON `\n` 转义、`%` 缺失走商差法、V 单变量规则记入任务栏 | storage.dyad 编译实测（详见任务栏） |
| 2026-12-09 | T-DM1-03 完成（MemoryId 续号与命名空间表，22/22 双后端全绿）；命名空间表 Map→`List[(String, Int)]`（Dyad Map 无插入原语），挂架构设计 §2 同步项；元组 `.0` 不支持与臂内赋值坑记入任务栏 | engine.dyad + storage.recover_next_seq 编译实测（详见任务栏） |
| 2026-12-09 | 语言更新 A+B 批（Dyad 本身）：json `\uXXXX` 转义修复（A1）、fs.remove_all 幂等（A2）、裸变体模式告警 D0117（B1）、`case =>` 报错定位修正（B2）；T-DM1-01~03 代码回访——裸 `case None` 改 `case None()`、`nl()` 简化、4 处清理分支简化，`dyad check` 零告警、22/22 双后端回归绿 | 全量 687 测试绿 + release 构建（详见待办清单「语言更新批」） |
| 2026-12-09 | T-DM1-04~06 完成（占位嵌入器与校准 34/34、WorkingMemory 41/41、EpisodeLog 48/48 双后端绿）；TC-30/34 关闭 | 详见任务栏 |
| 2026-12-10 | T-DM1-07~12 完成（engine 骨架 54/54、精确 Top-K 召回 56/56、commit_turn 校验链 58/58、归属校验 59/59、HTTP 形态 65/65、性能实测回填）；**DM1 出口达标**（TC-01/05/16/23/29/30/34/37 通过） | 详见任务栏与测试计划 §7 |
| 2026-12-10 | T-DM2-01~05 完成（倒排索引 73/73、FactDraft 巩固 86/86、冲突消解 89/89、L2 轮转冷归档 93/93、衰减与容量治理 97/97 双后端绿）；TC-02/03/27/31/41 关闭，TC-05/32/35 按 DM2 范围部分验收 | 详见任务栏；下一步 T-DM2-06 |
| 2026-12-10 | 文档同步修正：总览表状态列（DM1 done / DM2 doing）、待办清单下一步与 json.parse 已知限制表述、测试计划 TC 状态列 | 消除文档滞后 |
| 2026-12-18 | T-DM2-06 完成（clear_user 分片状态机 + ns 收口，99/99 双后端绿）；TC-06/TC-26 关闭；DM2 余 T-DM2-07 | 详见任务栏 |
| 2026-12-18 | T-DM2-07 完成（内存分账实测 + 索引重建 5.91 s@10 万 + 512 MB 档容量定案）；**DM2 出口达标**（T-DM2-01~07 全部完成） | 详见任务栏；下一步 DM3 |
| 2026-12-18 | DM2 暴露 P0 缺口 4 项修复：Value 80B→32B 瘦身、postfix 链 `X[i].field[j]`、导入 struct 字段依赖类型可见性、Map/List 引用语义契约锁定；§7.2 内存实测复测回填（Episode 6.3 KB、索引 3.7 KB/条、重建 RSS 增量 663.6 MB） | 详见待办清单实测教训 |
| 2026-12-18 | P1 缺口 4 项修复：String.parse_int/starts_with/ends_with/slice + Int.chr、print/println、`case P =>` 赋值/缩进块臂、ClearTask 跨 tick 事件循环队列（HTTP clear 走队列）；engram 测试 100/100 双后端绿 | 剩余 P1：struct/MemoryId 二次瘦身、Map 非字符串键、HashFNV/LSH |
| 2026-12-18 | P2 缺口 3 项完成：差距分析 v2 回填 DM2 规避模式（v2.4）、`process.rss_kb()` 跨平台内建 + engram perf 接入、HTTP 门面测试期望同步；剩余 P2 仅 clear_user 改写凭证链清除随 DM3 | 详见待办清单实测教训 |
