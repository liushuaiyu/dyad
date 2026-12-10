# Engram 经验沉淀记忆层

> 需求规格说明书

面向通用对话 Agent 的零外部依赖经验沉淀记忆系统 · 让能力随使用而积累
文档版本：V1.6　　文档状态：评审稿
编制日期：2026-12-07
适用对象：通用对话型大模型 Agent

## 修订记录

| 版本 | 日期 | 变更摘要 |
| --- | --- | --- |
| V1.0 | 2026-12-07 | 初稿：四层记忆、Rust 骨架、需求与测试基线 |
| V1.1 | 2026-12-07 | 新增读时改写（RTR）与经验沉淀机制、三种本地接入形态；补齐数据结构、接口、非功能需求与测试用例 |
| V1.2 | 2026-12-07 | 修复架构与数据模型缺口：长任务不阻塞事件循环、RTR 查询嵌入闭合、命名空间碰撞防护、access_count/reuse_count/value 字段、分层保真度、关键步骤标注、抽象度消费方、冷归档查询接口 |
| V1.3 | 2026-12-07 | 收尾：事件循环补齐全部治理操作通道；删除无基线支撑的 token 偏差量化承诺，将 tokenizer 计量覆盖入口落为 set_token_counter 接口 |
| V1.4 | 2026-12-07 | 深度评审修复：L3/L4 结构化抽取归属上层、保真度改为可失效、锚定持久化为状态、L2/L4 补齐可改写字段、异步嵌入与定时触发、图谱阈值独立、全接口命名空间校验、经验指导文本、回复文本入库、索引更新与 LSH 删除语义、CRC 重同步、凭证归档可回滚 |
| V1.5 | 2026-12-08 | 评审修复：内核不调用远程 Embedder（草稿与轨迹携带嵌入，远程迁移改为分批提交）、删除保真度 F（护栏仅保留漂移）、单事件可支撑多个事实、多召回凭据、改写快照保留窗口、L4 相似度归一化、HTTP 令牌绑定命名空间、实体接口、迁移结果字段、清除与治理分片；同步 02-架构设计定稿：FactDraft 增加 critical、模块表补齐 engine/rtr/embedder/experience 与 MemoryStore 归属、快照归档按双窗口语义统一 |
| V1.6 | 2026-12-08 | 同步 03-接口契约：trace/conflict_history 改为 Result；TraceResult 按 SNAPSHOT_KEEP 窗口定义 oldest_available_version；rollback 不删除既有凭证、下一版本取最大 version +1；巩固改为提交时写入；清除凭证改为审计日志；reindex 组限定库形态、HTTP/MCP 仅 admin status；L2 半衰期统一为 7 天；三形态能力集加明示例外；confidence 合并取最大值 |

---

## 目录

- [执行摘要](#执行摘要)
- [1　引言](#1-引言)
  - [1.1　编写目的](#11-编写目的)
  - [1.2　范围](#12-范围)
  - [1.3　定义与术语](#13-定义与术语)
  - [1.4　参考资料](#14-参考资料)
- [2　总体描述](#2-总体描述)
  - [2.1　产品定位](#21-产品定位)
  - [2.2　设计目标与原则](#22-设计目标与原则)
  - [2.3　约束与假设](#23-约束与假设)
    - [约束](#约束)
    - [假设](#假设)
  - [2.4　仿生记忆模型](#24-仿生记忆模型)
- [3　系统架构](#3-系统架构)
  - [3.1　分层架构](#31-分层架构)
  - [3.2　模块划分](#32-模块划分)
  - [3.3　数据流](#33-数据流)
- [4　功能需求](#4-功能需求)
  - [4.1　工作记忆（L1）](#41-工作记忆l1)
  - [4.2　情景记忆（L2）](#42-情景记忆l2)
  - [4.3　语义记忆（L3）](#43-语义记忆l3)
  - [4.4　知识图谱（L4）](#44-知识图谱l4)
  - [4.5　召回与排序](#45-召回与排序)
  - [4.6　记忆治理](#46-记忆治理)
  - [4.7　读时改写机制](#47-读时改写机制)
  - [4.8　经验沉淀机制](#48-经验沉淀机制)
- [5　数据模型与存储设计](#5-数据模型与存储设计)
  - [5.1　核心数据结构](#51-核心数据结构)
  - [5.2　持久化格式](#52-持久化格式)
  - [5.3　索引结构](#53-索引结构)
- [6　接口定义（Rust 骨架）](#6-接口定义rust-骨架)
  - [6.1　存储 trait](#61-存储-trait)
  - [6.2　嵌入 provider](#62-嵌入-provider)
  - [6.3　召回接口](#63-召回接口)
  - [6.4　错误类型](#64-错误类型)
  - [6.5　读时改写接口](#65-读时改写接口)
  - [6.6　接入方式与部署形态](#66-接入方式与部署形态)
  - [6.7　并发模型与事件循环](#67-并发模型与事件循环)
- [7　关键算法](#7-关键算法)
  - [7.1　综合评分](#71-综合评分)
  - [7.2　巩固算法](#72-巩固算法)
  - [7.3　扩散激活](#73-扩散激活)
  - [7.4　读时改写算法](#74-读时改写算法)
  - [7.5　经验沉淀算法](#75-经验沉淀算法)
- [8　非功能需求](#8-非功能需求)
  - [8.1　性能](#81-性能)
  - [8.2　资源占用](#82-资源占用)
  - [8.3　可靠性](#83-可靠性)
  - [8.4　安全与隐私](#84-安全与隐私)
- [9　测试与验收](#9-测试与验收)
  - [9.1　功能测试](#91-功能测试)
  - [9.2　性能与可靠性测试](#92-性能与可靠性测试)
  - [9.3　验收标准](#93-验收标准)
- [10　里程碑与风险](#10-里程碑与风险)
  - [10.1　里程碑](#101-里程碑)
  - [10.2　风险与应对](#102-风险与应对)
- [11　附录：与仿生记忆机制的对应关系](#11-附录与仿生记忆机制的对应关系)

---

# 执行摘要

| 目标：为通用对话型大模型 Agent 构建一套独立自研的经验沉淀记忆层，提供会话内缓存、跨会话记忆、关联检索、记忆治理与经验沉淀五类能力，使 Agent 具备连续性与个性化记忆能力。<br>核心约束：全链路零外部依赖——不依赖 Redis、Milvus、FAISS、PostgreSQL 等任何外部缓存、向量或数据库服务，存储、索引、检索、持久化全部由本程序自身实现，以 Rust 标准库为基座。<br>设计主线：借鉴人脑记忆机制，划分工作记忆（L1）、情景记忆（L2）、语义记忆（L3）、知识图谱（L4）四层，形成"快而少 → 慢而多"的梯度；通过巩固、衰减、命中回写实现记忆的自组织。<br>关键指标：工作记忆命中 < 1 ms；语义记忆召回 P99 < 50 ms（10 万条规模）；服务器档内存 ≤ 512 MB，嵌入式档可裁剪至 64 MB。 |
| --- |
| 核心机制：读时改写（RTR）与经验沉淀——第4.7/6.5/7.4节定义三通道改写、可测量漂移与不可变改写凭证，将仿生读时改写从隐喻升级为确定性工程实现；第4.8/6.3/7.5节定义经验识别、结构化抽象保真与复用，使 Agent 能力随使用而积累。 |

# 1　引言

## 1.1　编写目的

本文档定义项目 Engram（忆痕）——一套面向通用对话型大模型 Agent 的经验沉淀记忆层——的完整需求，作为设计、实现、测试与验收的统一依据。该系统以**独立自研程序**形态交付，不依赖 Redis、Milvus、FAISS、PostgreSQL 或任何外部缓存/向量/数据库中间件，全部存储、索引与检索能力由本程序自身实现。文档面向研发工程师与架构评审委员会，所有需求均应可评审、可实现、可验证。

需要特别说明的是，本系统的设计灵感来源于人脑的记忆机制：工作记忆对应有限容量的高速缓存，情景记忆对应带时间戳的事件流水，语义记忆对应提炼后的稳定事实，知识图谱对应概念之间的关联链接。这一仿生映射贯穿全文，但系统实现不依赖任何神经科学运行时，仅是架构隐喻。

## 1.2　范围

本系统为大模型 Agent 提供五类能力：

- **会话内缓存：**在单轮与多轮对话中暂存高频上下文，降低重复计算与重复调用模型的开销。

- **跨会话记忆：**持久化保存用户偏好、领域事实与历史交互，使 Agent 在后续会话中具备连续性。

- **关联检索：**基于语义相似度与结构化关联召回相关记忆，供 Agent 组装提示词。

- **经验沉淀：从反复出现的成功交互轨迹中识别可复用做法，经抽象泛化形成经验条目，在后续相似任务中自动复用，使 Agent 能力随使用而积累。**

- **记忆治理：**通过巩固、衰减、冲突消解与容量控制，维持记忆的有效性、时效性与资源边界。

系统在 Agent 架构中的位置是"可插拔的经验沉淀记忆层"：它以三种形态接入——进程内库（静态链接/FFI）、本机 HTTP 服务（仅绑 127.0.0.1）、本地 MCP server（stdio 子进程）；三种形态共享同一套 Rust 内核，上层 Agent 通过明确定义的接口读写，下层由本程序自研的存储引擎承接，不侵入 Agent 的推理主循环。所有形态默认纯本地运行，数据不出本机。

## 1.3　定义与术语

| 术语 | 英文 | 定义 |
| --- | --- | --- |
| 工作记忆 | Working Memory | 会话级高速缓存，容量受限、生命周期短，对应当前对话的活跃上下文 |
| 情景记忆 | Episodic Memory | 带时间戳与上下文的事件记录，描述"何时发生了什么" |
| 语义记忆 | Semantic Memory | 从情景中提炼出的稳定事实与偏好，描述"已知什么" |
| 知识图谱 | Knowledge Graph | 实体与关系的显式关联网络，对应概念之间的"超链接" |
| 巩固 | Consolidation | 将高频、重要的短期记忆转化为长期稳定记忆的过程 |
| 衰减 | Decay | 未被访问记忆的相关性权重随时间下降的过程 |
| 召回 | Recall | 根据查询从各记忆层检索候选并排序返回的过程 |
| 嵌入向量 | Embedding | 文本的低维稠密表示，用于语义相似度计算 |
| 段 | Segment | 自研持久化日志的基本轮转单元，固定大小、顺序追加 |
| 经验沉淀 | Experience Distillation | 从多次交互轨迹中抽象出可复用做法，形成经验条目并在相似任务中复用 |
| 经验 | Experience | 经抽象泛化形成的程序性记忆，描述"如何做"而非"是什么" |
| MCP | Model Context Protocol | Agent 调用外部工具的开放协议；本系统以本地 stdio server 形态提供可选接入 |
| stdio 传输 | stdio Transport | MCP 的本地传输方式，Agent 以子进程启动 server，经 stdin/stdout 通信，零网络 |
| 读时改写 | Read-Time Rewriting (RTR) | 命中项被实际消费时，按权重强化、语境同化、抽象度提升三通道改写其表示，并记录可追溯凭证的机制 |
| 改写凭证 | RewriteReceipt | 不可变的单条改写记录，含版本、通道、漂移前后值、上下文哈希与时间戳，构成版本链 |
| 锚定 | Anchored | 漂移触顶时的护栏状态：表示锁定为原始向量，后续仅允许权重强化 |
| 消费确认 | commit_turn | 接口方法 commit_turn(ctx)，由 Agent 回传与召回同源的 Context（含 query_embedding 与 consumed）；RTR 仅对 ctx.consumed 中的命中触发，同化方向取自 ctx.query_embedding |
| 冷归档 | Cold Archive | L2 事件轮转时最旧 10% 事件的归档区，不参与常规召回，可通过 query_cold_archive 显式查询 |
| 交互轨迹 | TaskTrace | 上层 Agent 提交的结构化轨迹：带 step_id 的步骤序列、成功标志与复用计数；记忆层不解析自然语言 |
| 经验草稿 | ExperienceDraft | 上层 Agent 抽象产出的可迁移步骤结构，以 step_id 引用原轨迹，附嵌入与来源事实锚点 |
| 嵌入器指纹 | Embedder Fingerprint | 段头记录的嵌入器标识、维度与校准阈值，用于换 Embedder 时检测不兼容并触发重建 |
| 事实草稿 | FactDraft | 上层 Agent 从情景记忆中结构化抽取的 (subject, predicate, object) 候选及来源事件引用；记忆层只做证据校验，不执行 NLP |
| 关系草稿 | RelationDraft | 上层 Agent 结构化抽取的实体关系候选及来源事实引用；记忆层只做去重与证据校验 |
| 召回凭据 | RecallReceipt | 召回时内核生成并随命中返回的句柄，含查询嵌入哈希与本次候选 ID 集合；commit_turn 回传它以供同源校验 |
| 经验指导文本 | guidance | 上层 Agent 抽象出的、可原样注入提示词的人类可读操作指导；由 ExperienceDraft 提交，记忆层只校验非空与长度 |
| 锚定状态 | anchored | 持久化布尔标记：一旦漂移触顶即锁定表示，后续消费仅允许权重强化，不再重新漂移 |

## 1.4　参考资料

- IEEE Std 830-1998《IEEE Recommended Practice for Software Requirements Specifications》

- GB/T 9386-2008《计算机软件测试文档编制规范》

- Agent 记忆相关公开研究：生成式 Agent 的记忆流（Memory Stream）架构思想

- Model Context Protocol 规范（2025-06-18 / 2026-07-28），定义 stdio 与 Streamable HTTP 两种传输

- MemGPT（Letta）、Mem0、Zep/Graphiti 等Agent记忆系统的公开架构与设计思想

# 2　总体描述

## 2.1　产品定位

本系统定位为**通用对话 Agent 的经验沉淀记忆层：不仅记录"发生过什么"，更要从反复交互中把有效做法抽象为可复用的经验，使 Agent 的能力随使用而积累。它以进程内库（crate/FFI）、本机 HTTP 服务、本地 MCP server（stdio）三种形态交付，共享同一套 Rust 内核。它不与特定模型厂商绑定，也不要求特定的 Agent 框架；自研 Agent 优先以库形态接入，企业既有 Agent 可采用本机服务或 MCP 形态。所有形态默认纯本地运行，不依赖任何外部缓存、向量库或数据库服务，数据不出本机**。

## 2.2　设计目标与原则

| 编号 | 目标 | 说明 |
| --- | --- | --- |
| G1 | 零外部依赖 | 不引入任何外部缓存、向量库、数据库服务；持久化与索引自研 |
| G2 | 仿生分层 | 按工作/情景/语义/图谱四层组织，各层有独立的容量、时效与治理策略 |
| G3 | 可裁剪 | 通过配置在服务器档与嵌入式档之间切换，内存占用可低至 64 MB |
| G4 | 可评审 | 接口、数据结构与算法均有明确定义，配 Rust 骨架代码 |
| G5 | 可验证 | 所有关键指标给出量化目标与测试方法 |
| G6 | 数据可控 | 用户数据本地存储，支持按用户命名空间隔离与彻底清除 |
| G7 | 经验沉淀 | 从交互轨迹中抽象可复用经验，支持复用、衰减与更新，使能力随使用积累 |
| G8 | 多形态本地接入 | 库/本机服务/本地 MCP 三种形态共享内核，默认纯本地，数据不出本机 |

设计原则：**简单机制优先**。在自研约束下，优先选择可预测、可调试、无隐藏依赖的机制（如倒排索引、局部敏感哈希、确定性衰减函数），避免为了指标好看而引入难以维护的复杂结构。

## 2.3　约束与假设

本节明确系统实现必须遵守的硬性约束，以及设计所依赖的前提假设，二者共同界定了方案的适用范围。

### 约束

- **C1：**实现语言为 Rust，仅依赖标准库；若引入第三方 crate，须为纯 Rust 实现且可离线编译，不得引入需要外部服务的依赖。

- **C2：**嵌入向量由上层 Agent 通过 Embedder trait 注入；系统默认提供基于 token 哈希的离线向量实现（中文 bi-gram、英文词），保证在完全离线、无模型环境下仍可运行。召回阈值由 Embedder::calibrate() 按嵌入器给出，不作为全局常量。

- **C3：**持久化格式为本程序自研的二进制格式，不兼容也不依赖任何现有数据库文件。

- **C4：**单进程单实例；多进程共享由上层通过锁或代理层解决，不在本期范围。

### 假设

- **A1：**Agent 每次提示词组装时会主动调用本系统召回记忆，而非由本系统主动推送。

- **A2：**用户标识由上层传入，本系统仅按其做命名空间隔离，不负责身份认证。

- **A3：**运行环境提供基本文件系统与时钟；嵌入式档允许关闭持久化，仅保留内存态。

## 2.4　仿生记忆模型

系统将记忆划分为四层，各层的职责、容量与生命周期严格区分，形成从"快而少"到"慢而多"的梯度，与缓存层次结构一致。

| 层级 | 仿生对应 | 计算机对应 | 默认容量 | 生命周期 | 访问延迟目标 |
| --- | --- | --- | --- | --- | --- |
| L1 工作记忆 | 工作记忆 | CPU 缓存 | 16K 近似 tokens / 32 轮 | 会话结束即失效 | < 1 ms |
| L2 情景记忆 | 情景记忆 | 内存日志 | 10,000 条/会话 | 7 天半衰期 | P99 < 20 ms |
| L3 语义记忆 | 语义记忆 | 持久化索引 | 100,000 条 | 长期，可衰减 | P99 < 50 ms |
| L4 知识图谱 | 语义网络 | 图索引 | 200,000 节点 | 长期 | P99 < 100 ms |

四层之间不是简单堆叠，而是存在信息流动：L1 中反复被引用的上下文在会话内直接复用；L2 记录原始交互事件；L3 由 L2 经巩固提炼而来，丢弃时间信息、保留稳定事实；L4 从 L3 中抽取实体与关系，形成可沿链接扩散激活的关联网络。这一流动对应人脑中"工作记忆经海马体巩固进入皮层长期存储"的过程。

# 3　系统架构

## 3.1　分层架构

系统自顶向下分为四层，层间只通过接口通信：

- **接口层（API Layer）：**对外暴露记忆读写、召回、治理的 Rust trait 与函数，负责参数校验与命名空间路由。

- **记忆编排层（Orchestration Layer）：**实现四层记忆的协同逻辑，包括写入时的分层决策、召回时的多路合并与重排序、巩固与衰减的调度。

- **索引与检索层（Index & Retrieval Layer）：**自研倒排索引、局部敏感哈希索引与图邻接索引，负责候选生成与相似度计算。

- **存储层（Storage Layer）：**自研 append-only 日志段、内存态结构与持久化编解码，负责可靠性与容量轮转。

## 3.2　模块划分

| 模块 | 职责 | 关键类型 |
| --- | --- | --- |
| api | 对外接口定义 | MemorySystem, MemoryStore |
| engine | 编排与事件循环 | LocalEngine, MemoryRequest |
| working | 会话内缓存 | WorkingMemory, RingBuffer |
| episodic | 事件流水 | Episode, EpisodeLog |
| semantic | 事实存储 | Fact, FactStore |
| graph | 实体关系 | Entity, Relation, GraphIndex |
| experience | 经验沉淀 | TaskTrace, ExperienceDraft, Experience |
| rtr | 读时改写 | ReadTimeRewriter, RewriteReceipt |
| index | 自研索引 | InvertedIndex, LshIndex |
| storage | 持久化 | SegmentLog, Codec |
| embedder | 嵌入与近似计量 | Embedder, HashEmbedder |
| governance | 巩固与衰减 | Consolidator, DecayPolicy |

`MemoryStore` 定义于 `api`、由 `LocalEngine` 实现，仅内核与记忆层可见。

## 3.3　数据流

**写入流：**Agent 提交交互事件 → 接口层校验 → 工作记忆即时更新 → 情景记忆追加落盘 → 上层 Agent 从情景/语义记忆中结构化抽取并提交 FactDraft / RelationDraft → 记忆层做证据校验与巩固计数 → 满足条件则写入语义记忆 / 更新知识图谱。语义抽取全程由上层承担，记忆层只做确定性判定与存储。

**召回流：**Agent 提交查询 → 工作记忆命中则直接返回 → 未命中则并行查询情景、语义、图谱三层 → 各层返回候选 → 编排层按相关性与时效性合并重排序 → 取 Top-K 返回 → 命中项回写工作记忆并提升其权重。

这一"命中即回写、访问即重构"的机制已由第4.7节与第7.4节的读时改写机制（RTR）实现：每次被消费的命中都按权重强化、语境同化、抽象度提升三通道改写记忆表示，并记录可追溯的改写凭证。它对应人脑"每次回忆都会重构记忆痕迹"的特性，是本系统区别于普通缓存的关键。

# 4　功能需求

## 4.1　工作记忆（L1）

- **FR-L1-01**　系统应维护一个会话级环形缓冲区，按内置近似 tokenizer 计量容量，默认上限 16,384 近似 tokens，最大保留 32 个对话轮次，超出时按最久未使用策略淘汰。近似规则：中文每字符计 1、英文每连续词计 1、数字每连续块计 1、标点不计。该规则仅用于无外部 tokenizer 时的粗略预算控制，系统不承诺与任何特定模型 tokenizer 的数值偏差区间；需要按具体模型精确控制上下文预算时，上层应通过第 6.3 节 set_token_counter 注入自身 tokenizer 计数，替换内置近似计量（见 TC-29）。

- **FR-L1-02**　工作记忆命中应在 1 ms 内返回，命中判定基于消息的规范化哈希与会话标识。

- **FR-L1-03**　会话结束或显式调用 end_session 时，工作记忆应清空，但其内容已由情景记忆持久化，不得丢失。

- **FR-L1-04**　工作记忆应支持"钉住"（pin）操作，被钉住的条目不参与淘汰，适用于系统提示词与关键约束；通过第 6.3 节 pin 接口设置或解除（pinned=false 即解除），pin 状态随会话存续，end_session 时随工作记忆一并清空。

## 4.2　情景记忆（L2）

- **FR-L2-01**　系统应以 append-only 方式记录每个交互事件，每条事件包含唯一标识、会话标识、用户标识、时间戳、角色、内容、附加元数据与嵌入向量引用。用户轮与助手轮各写一条 Episode：commit_turn(ctx) 的 ctx.query_text 归入 Role::User，ctx.reply_text 归入 Role::Assistant，二者均须携带由上层预计算的嵌入（分别为 ctx.query_embedding / ctx.reply_embedding）。嵌入引用为必填，无有效嵌入者拒绝入库，以保证 RetrievalHit.embedding 始终可取。**嵌入计算不得在事件循环内同步调用远程 Embedder**：仅当当前嵌入器为本地 HashEmbedder 等纯函数实现时，内核可在循环内即时计算；远程/模型 Embedder 必须由上层在入队前预计算并随 Context 提交，否则事件循环会被网络等待阻塞（见 6.2 节与 6.7 节）。

- **FR-L2-02**　单个会话的事件上限默认 10,000 条，达到上限时按时间轮转，最旧 10% 事件转入冷归档而非直接删除，冷归档不参与常规召回，但可通过 query_cold_archive(user_id, since_ms, limit) 显式查询（第 6.3 节）。另有全局 L2 事件上限默认 50,000 条（表8-1 计入预算），超出时按 created_at 淘汰最旧的非归档事件；单会话上限与全局上限同时生效。全局淘汰跳过仍被 Fact.source_episodes 或 ExperienceDraft.source_trace 引用的事件，避免溯源引用悬空。

- **FR-L2-03**　情景记忆应支持按时间范围、会话、用户、角色进行过滤查询。

- **FR-L2-04**　情景记忆写入应异步刷盘，累计 1,000 条写入或间隔 5 秒触发一次 checkpoint，兼顾性能与可靠性。

## 4.3　语义记忆（L3）

- **FR-L3-01**　稳定事实的语义抽取由上层 Agent 完成：上层从情景记忆中提交结构化事实草稿 FactDraft（subject、predicate、object、confidence、critical、source_episodes），系统不解析自然语言、不自行推断三元组。`critical` 由上层显式标注，缺省 false，内核不推断。FactDraft 须携带上层预计算的 embedding（三元组文本的嵌入，内核不现算）。系统只做确定性校验：source_episodes 中的事件须存在且属于同一 user；同一条事件可以支撑多个不同 (subject, predicate) 的事实，但不得作为同一 (subject, predicate) 下不同客体的证据。校验通过后以"主体—谓词—客体"三元组形态存储，并附置信度、来源事件引用与最后访问时间。巩固计数与时间跨度判定见 7.2 节。

- **FR-L3-02**　巩固触发条件：同一事实在至少 3 个不同事件中被观察到，且这些事件的时间跨度超过 1 小时；满足条件时在本次 `submit_fact_drafts` 提交内写入语义记忆。治理周期不重复写 Fact，只做容量检查与衰减清理（与 03-接口契约 §3.3/§3.4 一致）。

- **FR-L3-03**　语义记忆应支持冲突消解：当同一主体—谓词出现不同客体时，保留置信度更高者；置信度相同时保留时间戳更新者，并标记冲突历史。被替换者不物理删除，按 (subject, predicate) 保留其客体、置信度与时间戳；通过第 6.3 节 conflict_history 接口按时间顺序查询完整冲突历史。

- **FR-L3-04**　语义记忆默认上限 100,000 条，达到 90% 时触发衰减清理，移除权重低于阈值的条目。

## 4.4　知识图谱（L4）

- **FR-L4-01**　实体与关系的语义抽取由上层 Agent 完成：上层从语义记忆中提交结构化关系草稿 RelationDraft（两端实体名、谓词、强度、source_fact_ids），系统不解析自然语言。RelationDraft 须携带两端实体名的嵌入 from_embedding / to_embedding（上层预计算，内核不现算）；合并到已有节点时沿用该节点已有嵌入。实体名规范化规则：去除首尾空白、统一为小写、连续空白压缩为单个空格。系统只做确定性校验：source_fact_ids 须存在且属于同一 user，随后按实体名规范化合并节点、按 (from, to, predicate) 去重并累加边权，构建有向带权图；节点表示实体，边表示关系，边权表示关系强度。

- **FR-L4-02**　系统应支持"扩散激活"式关联召回：从种子节点出发，沿边传播激活，传播深度默认 2 跳，衰减系数 0.5，返回激活值最高的关联节点。

- **FR-L4-03**　图谱应支持显式增删实体与关系，供 Agent 或用户纠正错误关联：实体通过第 6.3 节 upsert_entity 新增或更新；关系通过 upsert_relation / delete_relation 增删，`upsert_relation` 要求两端实体已存在且归属同一用户（不存在的实体先经 upsert_entity 创建）；某实体的全部关系被删除后，该节点在治理时一并移除。

- **FR-L4-04**　图谱默认节点上限 200,000，边上限 1,000,000；超出时按边权淘汰最弱关联。上限依据：L3 默认 100,000 条事实，每条事实最多贡献 2 个实体（subject 与 object），故节点理论上限约 200,000；边上限按平均每节点 5 条关系设定。

## 4.5　召回与排序

- **FR-R-01**　召回接口应接受查询文本、查询嵌入（由上层 embed(text) 生成，与消费确认时回传的 Context.query_embedding 同源）、用户标识、会话标识、Top-K（默认 8）与最小相似度阈值。min_similarity 只适用于基于余弦相似度的向量召回层（L1/L2/L3/Experience）；L4 图谱扩散命中不使用相似度阈值，改用独立的最小激活阈值 min_activation（默认 0.10，表7-2），因为 2 跳激活上限仅 0.25，套用 0.55 的向量阈值将导致图谱命中恒为空。阈值不写死全局值：默认取当前 Embedder::calibrate() 的返回值（离线 HashEmbedder 为 0.55），上层可覆盖，但须保证阈值与所用嵌入器配对。风险声明：阈值是嵌入器相关的经验参数，跨模型直接复用会导致召回过量或为空；系统应在配置中记录阈值来源与校准语料。L4 命中计入综合评分时的 similarity 取归一化激活值 min(1.0, activation × 2)，即 1 跳满强度边为 1.0、2 跳上限为 0.5；实体自身的嵌入只用于读时改写，不参与图谱命中的相似度计算。

- **FR-R-02**　召回结果应按综合得分排序，综合得分由语义相似度、时效性权重、访问频次权重与层级权重加权得到，默认权重比为 0.5 : 0.2 : 0.2 : 0.1。访问频次权重取记忆条目持久化的 access_count（见 7.1 节与第 5.1 节 Fact/Experience 结构），命中并经消费确认时加一，与 last_access 同步更新。

- **FR-R-03**　召回结果应返回记忆来源层级与来源引用，供 Agent 判断可信度并在提示词中标注。

- **FR-R-04**　系统应支持命名空间隔离：不同用户的记忆互不可见，查询必须携带用户标识。用户标识为长度不超过 256 字节的字符串，内部以 FNV-1a 64 位哈希作为索引键与 MemoryId 命名空间位；MemoryId 高 16 位前缀仅作快速过滤，身份判定与清除校验一律以记录内完整 user_id 字符串为准。前缀冲突时由命名空间表分配唯一前缀（以 64 位哈希加盐重算并记录映射），不得仅凭哈希判定归属。拒绝表现为接口层返回明确的权限错误码，而非返回空结果；仅当查询合法但无匹配记忆时才返回空。

## 4.6　记忆治理

- **FR-G-01**　系统应实现确定性衰减函数：记忆权重按指数衰减，语义记忆默认半衰期 30 天（HALF_LIFE_MS_SEMANTIC，见第 5.1 节）；每次访问按第 7.4 节通道一的步长提升权重（默认 +0.10，上限 1.0），不直接置满，避免与衰减及综合评分重复计数。衰减与 recency 均以 last_access 为时间基准。

- **FR-G-02**　系统应提供后台治理任务，按可配置周期（默认每 10 分钟）执行容量检查与衰减清理；Fact 巩固已在提交时完成，治理周期不重复写 Fact。任务可在嵌入式档关闭，改由显式调用触发。

- **FR-G-03**　系统应支持按用户标识彻底清除该用户全部记忆，包括各层索引、持久化段中的记录及该用户的改写凭证链。流程为：先对受影响记录打墓碑，再触发受影响段的强制 compaction 物理擦除，最后校验索引与段中均无法按该用户标识检索到任何记录，并生成可验证的清除凭证写入审计日志（含 user_id、删除记录/向量/凭证计数、P3 校验结果与完成时间；不通过接口返回值暴露）。清除不可逆，不保留逻辑删除残留。事件循环按分片推进该流程，全部完成后才回复调用方（第 6.7 节）。

- **FR-G-04**　嵌入器指纹校验：段文件头记录嵌入器标识、维度与校准阈值（见 5.2 节）。启动或打开已有数据目录时，系统应比对当前 Embedder 的 id()/dim() 与段头指纹；不一致时返回 EmbedderMismatch 并禁止在该数据目录上执行召回与改写，不得静默丢弃或混用存量向量。

- **FR-G-05**　嵌入维度迁移：系统提供 reindex_embeddings(new_embedder) 启动增量迁移，默认每批 256 条。内核只对 is_local()=true 的嵌入器在循环内调用 embed 重建向量；远程嵌入器下 reindex_embeddings 直接返回 InvalidQuery，改由上层分批预计算：reindex_pending(limit) 领取待重建的 (id, 原文)，上层计算嵌入后经 reindex_submit(batch) 提交，每提交一批即让出事件循环。`reindex_embeddings` / `reindex_pending` / `reindex_submit` 均含 `Arc<dyn Embedder>` 入参或全库原文，**仅库形态可用**；HTTP/MCP 仅暴露 `reindex_status`，且需独立 admin 令牌。每批在单线程事件循环内构建影子索引后立即让出循环处理积压请求，故不阻塞在线召回与写入。迁移期间的新写入同时更新旧索引与影子索引（双写）；全部完成后一次性原子切换索引指针并更新段头指纹与校准阈值，任一步失败则丢弃影子索引、保留旧索引并报告 processed/failed。无原文、归属不符或维度不符者保留旧向量并计入 failed。进度与结果通过 reindex_status() 查询（processed/failed/total，以及 status：Idle / Running / Succeeded / RolledBack）。

## 4.7　读时改写机制

- 读时改写（Read-Time Rewriting，RTR）把第3.3节所述的“命中即回写、访问即强化”从单一的权重重置，扩展为三通道、有护栏、可追溯的确定性改写管线。所有改写均为纯函数计算，不引入随机性，保证同一输入序列产生同一结果。

- **FR-RW-01　触发条件：仅当召回命中项被 Agent 实际写入提示词并经 commit_turn(ctx) 的 ctx.consumed 确认消费时触发改写；语境同化的查询向量 q 取 ctx.query_embedding，该向量必须与触发本次召回的 RetrievalQuery.embedding 逐元素相同（不得使用回复文本嵌入）。该约束由内核校验：每次 recall 生成召回凭据 RecallReceipt（token、query_embedding_hash、候选 ID 集合）；一轮内可多次召回，commit_turn 以 ctx.recall_tokens 取回全部凭据，要求 ctx.query_embedding 的哈希与其中至少一个凭据一致，且 ctx.consumed 是这些凭据候选集并集的子集、每个 ID 归属 ctx.user_id。凭据随 end_session 清除，单会话最多保留 10,000 条，超出按先进先出淘汰；任一不满足返回 InvalidQuery 并拒绝触发 RTR，不做静默忽略。仅进入候选而未被采用的命中不触发，避免无关召回污染记忆。**

- **FR-RW-02　三通道改写：每次改写依次经过权重强化、语境同化、抽象度提升三个通道，各通道参数独立可配置，默认值见7.4节。**

- **FR-RW-03　有界性：改写后表示相对原始表示的总漂移必须受限；超过漂移上限时，将持久化字段 anchored 置 true 并落盘，此后只执行权重强化通道，不再从 e0 重新漂移（杜绝锯齿）。回滚按版本快照恢复 anchored。**

- **FR-RW-04　可追溯：每次改写生成一条不可变改写凭证（RewriteReceipt），记录改写前后指纹、命中上下文哈希与通道参数，可通过 trace 查询某条记忆的完整改写历史。此处「不可变」指凭证在版本链存续期间不可修改或覆盖；用户通过 FR-G-03 彻底清除时其凭证链随同删除，是唯一例外。**

- **FR-RW-05　可回滚：系统应支持将某条记忆回滚到指定版本，回滚后其表示、权重、anchored 与抽象度恢复至该版本快照，后续改写基于该版本继续演进。既有凭证不删除；回滚后下一次改写的 version 取当前最大 version + 1（不从目标版本 +1 重号）。每条记忆只保留最近 SNAPSHOT_KEEP 个版本的表示快照（默认 16，表7-2），更早版本在 compaction 时回收，回滚到已回收版本返回 InvalidQuery；对应凭证元数据仍可查询。全局凭证 FIFO 归档只改变凭证与快照的在线/冷存储位置，不改变可回滚性；可回滚性一律由 SNAPSHOT_KEEP 窗口决定。**

- **FR-RW-06　关键事实豁免：被标记为 critical 的语义事实（如用户明确声明的偏好）不参与语境同化与抽象度提升，仅允许权重强化，保证核心事实不被回忆过程扭曲。**

## 4.8　经验沉淀机制

- 经验沉淀（Experience Distillation）是本系统区别于普通记忆层的核心能力：它不只为 Agent 保存"发生过什么"，更从反复出现的成功交互轨迹中抽象出"如何做"的可复用经验，使 Agent 的能力随使用而积累。经验沉淀以第 4.7 节的读时改写机制为基础——RTR 的抽象度维度提供经验抽象度初值，漂移护栏提供保真约束，改写凭证为经验的来源提供溯源。自然语言抽象由上层 Agent（LLM）完成，本系统不执行 NLP、不重放工具调用，只接收结构化草稿并做评分、校验、存储与检索，保持零外部依赖。

- **FR-EX-01　经验识别：系统应在每次任务成功后，接收上层 Agent 提交的交互轨迹 TaskTrace（工具调用序列、提示词模板、纠错过程的结构化记录，并携带上层预计算的轨迹嵌入 embedding），计算复用价值分 V = 0.4·freq + 0.3·success + 0.3·reuse，其中：freq = min(1.0, n / FREQ_SAT)，n 为历史成功轨迹中 cos(t, t_i) ≥ calibrate() + CLUSTER_MARGIN 的条数（含本次），CLUSTER_MARGIN 默认 0.10（表7-2，比召回阈值更严格），FREQ_SAT 默认 4（表7-2）；内核把每条轨迹嵌入登记到轨迹历史表（上限 10,000 条，按时间淘汰）用于相似簇计数；success ∈ {0,1} 由上层 Agent 在 TaskTrace.success 中判定任务是否达成目标，记忆层只校验其为合法布尔值、不自行推断；reuse = min(1.0, reuse_count / REUSE_SAT)，REUSE_SAT 默认 10。V ≥ 0.6 的轨迹进入候选池。示例：第 3 次同类成功任务 n=3、success=1、reuse=0 时 freq=0.75、V=0.60，恰好达标（对应 TC-11）。**

- **FR-EX-02　抽象生成与校验：抽象生成由上层 Agent 完成，其产出 ExperienceDraft 为已剥离具体实体名与一次性参数的可迁移步骤结构（以 step_id 引用原轨迹）。本系统只做结构化保真校验：检查 draft 引用的 step_id 在原始 TaskTrace 中存在且顺序一致，覆盖率 R = 匹配步骤数 / 关键步骤数 ≥ 0.9 方可入库，否则丢弃并记日志。关键步骤定义为 TaskTrace.steps 中 is_key=true 的 step_id 集合（由上层 Agent 标注，记忆层不推断；若未标注任何关键步骤，则退化为全部步骤）。系统不解析自然语言、不执行工具调用回放。**

- **FR-EX-03　经验复用：经验条目必须携带供注入提示词的可读指导文本 ExperienceDraft.guidance（由上层 Agent 抽象产出，1～2048 字符、非空；记忆层只做长度与非空校验，不修改其语义）。当新任务的嵌入与经验条目相似度 ≥ 当前 Embedder 的校准阈值时，该经验进入召回候选，按综合评分参与排序；命中时 RetrievalHit.content 取该经验的 guidance 原样注入提示词，使"可复用做法"真正可用。复用发生后记录一次 reuse 计数与命中凭证。**

- **FR-EX-04　经验衰减与更新：经验的权重随 last_access 按半衰期 60 天衰减；当出现与之矛盾且 V 更高的新经验时，旧经验标为 superseded 而非物理删除，保留溯源链。“矛盾”采用可确定性校验的判定，不做语义对立推断，满足任一条件即成立：(a) 结构化冲突——新经验 draft.source_fact_ids 中存在与旧经验相同 (subject, predicate) 但不同 object 的关键 Fact（复用 4.3 节 FR-L3-03 的冲突定义）；(b) 显式声明——上层 Agent 在 draft.conflicts_with 中列出旧经验 ID，记忆层仅校验该 ID 存在且属于同一用户命名空间。判定结果记入溯源链。**

- **FR-EX-05　可追溯与回滚：每条经验记录来源轨迹 ID 列表、抽象前后指纹、生成时间与 successive 版本；支持按经验 ID 查询其派生链，并通过第 6.3 节 rollback_experience(id, version) 回滚到历史版本——回滚同时恢复权重、抽象度与 superseded 链状态，后续改写基于该版本继续演进。版本号规则同 FR-RW-05：既有凭证不删除，回滚后下一次改写取当前最大 version + 1。**

- **FR-EX-06　规模上限：经验条目默认上限 5,000 条，超出后按权重衰减淘汰最旧/权重最低者后插入；若淘汰后仍无法插入则返回 CapacityExceeded。嵌入式档可下调至 500 条。**

# 5　数据模型与存储设计

## 5.1　核心数据结构

系统核心类型以 Rust 结构体表达，字段设计兼顾检索效率与可审计性。

```rust
// MemoryId(u128) 编码规则：
//   高 16 位 = 用户命名空间前缀（仅为快速过滤，非身份依据；完整身份以记录内 user_id 字符串为准）
//              前缀冲突时由命名空间表以 64 位哈希加盐重算并分配唯一前缀（见 FR-R-04）
//   次高 8 位 = 层类型（1=Working, 2=Episodic, 3=Semantic, 4=Graph, 5=Experience）
//   低 104 位 = 进程内单调递增序号，写入段头持久化；重启时从段头最大值续号
pub type MemoryId = u128;
pub const HALF_LIFE_MS_SEMANTIC: u64 = 30 * 24 * 3600 * 1000;   // 语义记忆 30 天
pub const HALF_LIFE_MS_EXPERIENCE: u64 = 60 * 24 * 3600 * 1000; // 经验 60 天
pub const W_MAX: f32 = 1.0;
pub const MAX_USER_ID_BYTES: usize = 256;   // 用户标识最大长度

#[derive(Clone, Debug)]
pub enum MemoryLayer { Working, Episodic, Semantic, Graph, Experience }  // 经验作为第五类来源层，与 MemoryId 层类型位 5 对应

// 一次推理的上下文快照；召回时由上层构造，消费确认时原样回传。
// query_embedding 必须与触发本次召回的 RetrievalQuery.embedding 逐元素相同，RTR 语境同化以该向量为 q（非回复文本嵌入）。
#[derive(Clone, Debug)]
pub struct Context<'a> {
    pub user_id: &'a str,               // 字符串身份，不限定 u64
    pub session_id: u64,
    pub now: u64,                       // Unix 毫秒
    pub query_text: &'a str,
    pub query_embedding: Vec<f32>,      // RTR 语境同化所需的查询嵌入 q
    pub recall_tokens: Vec<u64>,       // 本轮全部召回凭据的 token，用于同源与 consumed 归属校验
    pub consumed: Vec<MemoryId>,        // 本轮实际写入提示词的命中 ID（须 ⊆ 这些凭据候选集的并集）
    pub reply_text: &'a str,            // 助手回复原文，写入 Role::Assistant 的 Episode（FR-L2-01）
    pub reply_embedding: Vec<f32>,      // 上层预计算的回复嵌入；远程 Embedder 不得在事件循环内现算
}

// 结构化提炼草稿：由上层 Agent 从情景/语义记忆中抽取，记忆层不执行 NLP
#[derive(Clone, Debug)]
pub struct FactDraft {
    pub user_id: String,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub embedding: Vec<f32>,           // 三元组文本的嵌入，由上层预计算，内核不现算
    pub confidence: f32,
    pub critical: bool,                // 关键事实标记，由上层显式提交；内核不推断（FR-RW-06）
    pub source_episodes: Vec<MemoryId>,   // 须存在且属于同一 user
}
#[derive(Clone, Debug)]
pub struct RelationDraft {
    pub user_id: String,
    pub from_name: String,
    pub to_name: String,
    pub from_embedding: Vec<f32>,     // 两端实体名的嵌入，由上层预计算，内核不现算
    pub to_embedding: Vec<f32>,
    pub predicate: String,
    pub strength: f32,
    pub source_fact_ids: Vec<MemoryId>,   // 须存在且同一 user
}

#[derive(Clone, Debug)]
pub struct Episode {
    pub id: MemoryId,
    pub user_id: String,
    pub session_id: u64,
    pub role: Role,
    pub content: String,
    pub created_at: u64,
    pub weight: f32,
    pub last_access: u64,
    pub access_count: u32,          // 累计被召回并消费次数（FR-R-02）
    pub abstraction: f32,           // 可改写条目的抽象度 a，参与 RTR 通道三
    pub anchored: bool,             // 锚定状态：true 后仅允许权重强化（FR-RW-03）
    pub grounded_keys: Vec<(String, String, String)>,  // 该事件已支撑的 (subject, predicate, object)，用于证据冲突校验（7.2 节）
    // 当前表示向量：改写后写入向量段并令本引用指向新偏移，旧偏移保留供 rollback（见 5.2 节）
    pub embedding_ref: u64,         // 必填：L2 入库时由 Embedder 计算并写入向量段，禁止 None（FR-L2-01）
}

#[derive(Clone, Debug)]
pub struct Fact {
    pub id: MemoryId,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub confidence: f32,
    pub embedding: Vec<f32>,        // RTR 保真校验使用
    pub critical: bool,             // 关键事实豁免标记
    pub abstraction: f32,           // 抽象度 a，参与 RTR 通道三
    pub source_episodes: Vec<MemoryId>,
    pub created_at: u64,
    pub last_access: u64,
    pub access_count: u32,          // 累计被召回并消费的次数，参与 §7.1 frequency_weight
    pub anchored: bool,             // 锚定状态持久化
    pub weight: f32,
}

#[derive(Clone, Debug)]
pub struct Entity {
    pub id: MemoryId,
    pub user_id: String,
    pub name: String,
    pub entity_type: String,
    pub embedding: Vec<f32>,        // 参与 RTR 语境同化；不参与图谱命中的相似度计算（FR-R-01）
    pub weight: f32,                // 可强化权重
    pub abstraction: f32,           // 通道三抽象度
    pub access_count: u32,
    pub last_access: u64,
    pub activation: f32,            // 扩散激活的瞬时值，非持久状态
    pub anchored: bool,
}

#[derive(Clone, Debug)]
pub struct Relation { pub from: MemoryId, pub to: MemoryId, pub predicate: String, pub strength: f32 }

// 交互轨迹由上层 Agent 提供，记忆层不解析自然语言
#[derive(Clone, Debug)]
pub struct TraceStep {
    pub step_id: u64,               // 结构化保真校验的锚点
    pub op: String,                 // 工具名或动作标识
    pub args_digest: u64,           // 参数摘要，不保存原文
    pub is_key: bool,               // 关键步骤标记，由上层 Agent 标注；记忆层不推断（FR-EX-02）
}
#[derive(Clone, Debug)]
pub struct TaskTrace {
    pub id: MemoryId,
    pub user_id: String,
    pub embedding: Vec<f32>,          // 轨迹嵌入，由上层预计算，内核不现算
    pub steps: Vec<TraceStep>,
    pub success: bool,
    pub reuse_count: u32,           // 上层观测的该做法历史复用次数（蒸馏输入信号；与 Experience.reuse_count 独立）
    pub created_at: u64,
}

// 经验草稿：抽象由上层 Agent 完成，此结构是其输出契约
#[derive(Clone, Debug)]
pub struct ExperienceDraft {
    pub source_trace: MemoryId,
    pub steps: Vec<TraceStep>,          // 引用原轨迹的 step_id
    pub embedding: Vec<f32>,
    pub source_fact_ids: Vec<MemoryId>, // 溯源引用：须存在且属于同一 user
    pub conflicts_with: Vec<MemoryId>,  // 上层 Agent 显式声明的冲突经验；记忆层只校验合法性与命名空间
    pub guidance: String,               // 可原样注入提示词的可读指导；记忆层只校验非空与长度（FR-EX-03）
}
#[derive(Clone, Debug)]
pub struct Experience {
    pub id: MemoryId,
    pub draft: ExperienceDraft,
    pub weight: f32,
    pub abstraction: f32,           // a：参与召回排序折扣（§7.1），非 NLP 摘要开关
    pub value: f32,                 // 蒸馏时刻的复用价值分 V，持久化；冲突比较取此值（FR-EX-04）
    pub access_count: u32,          // 累计被召回并消费次数，参与 §7.1 frequency_weight
    pub reuse_count: u32,           // 记忆层内部统计：入库后被召回并注入提示词的次数；与 TaskTrace.reuse_count 独立
    pub last_access: u64,
    pub anchored: bool,             // 锚定状态随版本快照持久化，rollback 一并恢复
    pub version: u32,
    pub superseded_by: Option<MemoryId>,
}
```

## 5.2　持久化格式

持久化采用自研二进制格式，按段（Segment）组织：

- 每个段文件固定 64 MB，顺序追加，不可原地修改。

- 记录采用"长度前缀 + 类型标签 + 载荷"编码，载荷使用紧凑变长整数与长度前缀字符串，避免通用序列化框架的开销与依赖。

- 记录编码为 `magic(4B) + 长度前缀(4B) + 类型标签 + 载荷 + CRC32(覆盖长度、标签与载荷)`，magic 固定为 0x454E4752（"ENGR"）用于损坏后重新同步。读取时若 CRC 失败但长度合法，跳过当前记录并按长度定位下一条；若长度前缀本身损坏（长度大于剩余字节或小于最小记录长），从当前偏移 +1 起逐字节滑动搜索下一个 magic 后重新同步，最多损失损坏点所在的一条记录，不导致后续整段丢失（§8.3）。

- 删除采用墓碑标记（tombstone），不物理擦除；常规 compaction 时统一回收。clear_user 须触发受影响段的强制 compaction 以物理擦除，compaction 按每批 64 MB 或 10,000 条记录分片执行，批末让出事件循环（FR-G-03）。

- RTR 改写不原地修改记录：新表示以 `RewriteDelta(MemoryId, version, new_embedding)` 追加写入向量段，条目的 embedding_ref 指向新偏移，旧偏移保留供 rollback 回放；段重建时按版本链回放得到当前表示。每条记忆只保留最近 SNAPSHOT_KEEP 个版本（默认 16，表7-2）的快照，更早的 RewriteDelta 在 compaction 时回收；对应的凭证元数据仍保留，可查询但不可回滚。

- 段文件头部记录格式版本号（当前为 2），以及嵌入器指纹：embedder_id、embedder_dim、calibration。指纹由 Embedder::id()/dim()/calibrate() 生成，用于启动兼容校验（FR-G-04）与维度迁移（FR-G-05）；版本 1 的旧段在读侧按缺省指纹处理并强制触发迁移提示。

## 5.3　索引结构

系统在内存中维护三类自研索引，均可通过持久化日志重建，不要求索引本身落盘：

- **倒排索引：**token → 事件/事实标识列表，用于关键词候选生成，采用哈希映射实现。分词采用内置确定性规则：中文按相邻二元组（bi-gram）切分并以单字作兜底，英文与数字按连续字母/数字块切分，标点作为分隔符；不依赖第三方分词库，保证零外部依赖。中文关键词召回依赖 bi-gram 重叠，长查询需配合 LSH 向量召回补足。

- **局部敏感哈希索引（LSH）：**将嵌入向量分带哈希，相似向量落入同一桶的概率随相似度上升，用于向量近邻候选生成，避免全量扫描。

- **图邻接索引：**节点 → 出边列表，用于图谱扩散激活。

LSH 采用 16 带 × 65,536 桶/带的稀疏哈希映射，只存非空桶，故 10 万条规模下每条约占 16 个桶项、平均桶内约 1.5 条，避免桶数过少退化为线性扫描。

索引更新契约：每次 RTR 提交在同一事务内按序完成——① 追加 RewriteDelta 并更新条目 embedding_ref；② LSH 按 MemoryId 从旧表示所在桶精确移除、再插入新表示所在桶（稀疏映射下为 O(带数)，不使用墓桶，查询时无需额外过滤）；③ 倒排索引不变，因为改写只动向量与权重、不改文本。任一步失败则整笔回滚，保证向量段、LSH 与倒排一致。

# 6　接口定义（Rust 骨架）

以下骨架定义核心 trait 与主结构，方法体留空或给出关键流程伪代码，作为实现与评审的契约。

## 6.1　存储 trait

```rust
// 并发说明：内核在单线程事件循环内串行调用，&mut self 即并发边界。
// Send + Sync 仅表示类型可跨线程转移所有权，不表示同一实例可并发调用。
pub trait MemoryStore {
    fn put_episode(&mut self, ep: Episode) -> Result<MemoryId, MemoryError>;
    fn get_episode(&self, id: MemoryId) -> Option<&Episode>;
    fn put_fact(&mut self, fact: Fact) -> Result<MemoryId, MemoryError>;
    fn upsert_relation(&mut self, rel: Relation) -> Result<(), MemoryError>;
    fn flush(&mut self) -> Result<(), MemoryError>;
}
```

## 6.2　嵌入 provider

```rust
// 并发说明：本地实现（如 HashEmbedder）为纯函数，可在事件循环内同步调用；
// 远程/模型实现必须在事件循环外预计算，把结果随 RetrievalQuery / Context / FactDraft /
// RelationDraft / TaskTrace 一并提交，内核在任何路径上都不等待网络。
// is_local() 用于区分两类实现：只有本地实现允许内核在循环内调用 embed（如嵌入维度迁移）。
pub trait Embedder: Send + Sync {
    fn is_local(&self) -> bool;
    fn embed(&self, text: &str) -> Vec<f32>;
    fn dim(&self) -> usize;
    // 稳定标识，写入段头指纹；更换实现或维度时用于检测不兼容
    fn id(&self) -> &'static str;
    // 返回该嵌入器在本系统默认语料上的建议召回阈值
    fn calibrate(&self) -> f32;
}

// 默认离线实现：中文 bi-gram + 英文词哈希，保证零外部依赖可用
pub struct HashEmbedder { dim: usize }
impl Embedder for HashEmbedder {
    fn is_local(&self) -> bool { true }   // 纯标准库计算，事件循环内同步调用不阻塞
    fn embed(&self, text: &str) -> Vec<f32> { /* 分词哈希 + L2 归一化 */ vec![] }
    fn dim(&self) -> usize { self.dim }
    fn id(&self) -> &'static str { "hash-v1" }
    fn calibrate(&self) -> f32 { 0.55 }   // 哈希嵌入无语义泛化；0.55 为初始建议值，须由校准集标定后确认（TC-30）
}
```

## 6.3　召回接口

```rust
// 全部接口在单线程事件循环内串行调用（见第 6.7 节）
#[derive(Clone, Debug)]
pub struct RetrievalQuery<'a> {
    pub text: &'a str,
    pub embedding: Vec<f32>,        // 由上层 embed(text) 生成；消费确认时原样回传至 Context.query_embedding（RTR 的 q）
    pub user_id: &'a str,
    pub session_id: Option<u64>,
    pub top_k: usize,            // 默认 8
    pub min_similarity: f32,     // 由 Embedder::calibrate() 给出（HashEmbedder 默认 0.55）
    pub layers: &'a [MemoryLayer],
}

#[derive(Clone, Debug)]
pub struct RetrievalHit {
    pub id: MemoryId,
    pub layer: MemoryLayer,
    pub score: f32,
    pub content: String,
    pub source_ref: Option<MemoryId>,
    pub embedding: Vec<f32>,     // RTR 语境同化的当前表示 e
    pub is_critical: bool,       // critical 事实豁免标记
    pub recall_token: u64,       // 该命中所属的召回凭据；commit_turn 通过 ctx.recall_tokens 回传
}

#[derive(Clone, Debug)]
pub struct ReindexReport {
    pub processed: usize,        // 已重建向量数
    pub failed: usize,           // 重建失败数（无原文/归属不符/维度不符，保留旧向量）
    pub total: usize,            // 待重建总数，用于进度查询
    pub running: bool,           // 迁移是否仍在进行
    pub old_dim: usize,
    pub new_dim: usize,
    pub status: MigrationStatus, // 迁移结果
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationStatus { Idle, Running, Succeeded, RolledBack }

// 远程嵌入器迁移：内核吐出待重建条目，上层计算嵌入后分批提交
#[derive(Clone, Debug)]
pub struct ReindexItem { pub id: MemoryId, pub text: String }

// L1 容量计量入口：上层注入自身 tokenizer 计数，替换内置近似规则（FR-L1-01）
pub type TokenCounter = Arc<dyn Fn(&str) -> usize + Send + Sync>;

// 召回凭据：内核在 recall 时生成并留存，commit_turn 据此校验同源与归属；
// 随 end_session 清除，单会话上限 10,000 条，超出按先进先出淘汰
#[derive(Clone, Debug)]
pub struct RecallReceipt {
    pub token: u64,
    pub query_embedding_hash: u64,
    pub candidate_ids: Vec<MemoryId>,
}

// 改写凭证查询返回：含归档与快照窗口信息（窗口内归档后仍可回滚）
#[derive(Clone, Debug)]
pub struct TraceResult {
    pub receipts: Vec<RewriteReceipt>,
    pub archived_count: usize,         // 已归档到冷存储的凭证数
    pub oldest_available_version: u32, // SNAPSHOT_KEEP 窗口内最早可回滚版本；更早已被 compaction 回收
}

// 情景记忆过滤查询（FR-L2-03）
#[derive(Clone, Debug)]
pub struct EpisodeFilter<'a> {
    pub user_id: &'a str,
    pub session_id: Option<u64>,
    pub from_ms: Option<u64>,
    pub to_ms: Option<u64>,
    pub role: Option<Role>,
    pub limit: usize,
}
// 跨线程投递用的 owned 版本，字段与 EpisodeFilter 一一对应
pub struct EpisodeFilterOwned {
    pub user_id: String, pub session_id: Option<u64>, pub from_ms: Option<u64>,
    pub to_ms: Option<u64>, pub role: Option<Role>, pub limit: usize,
}

// 全系统唯一门面 trait；三种接入形态均实现此 trait（第 6.6 节不重复定义）
// 所有按 ID / 会话操作均携带 user_id，内核以记录内完整字符串复核归属（FR-R-04）
pub trait MemorySystem: Send + Sync {
    fn recall(&mut self, q: &RetrievalQuery) -> Result<Vec<RetrievalHit>, MemoryError>;
    // ctx 由召回时的 RetrievalQuery 与消费结果共同构造；须回传同一 recall_token
    // 返回本轮 Role::Assistant 的 Episode ID（用户轮同时入库）
    fn commit_turn(&mut self, ctx: &Context) -> Result<MemoryId, MemoryError>;
    // FR-L3-01 / FR-L4-01：语义抽取由上层完成，此处只收结构化草稿做证据校验
    fn submit_fact_drafts(&mut self, drafts: &[FactDraft]) -> Result<usize, MemoryError>;
    fn submit_relation_drafts(&mut self, drafts: &[RelationDraft]) -> Result<usize, MemoryError>;
    fn consolidate(&mut self) -> Result<usize, MemoryError>;
    fn decay(&mut self, now: u64) -> Result<usize, MemoryError>;
    fn clear_user(&mut self, user_id: &str) -> Result<(), MemoryError>;
    fn end_session(&mut self, user_id: &str, session_id: u64) -> Result<(), MemoryError>;
    fn set_token_counter(&mut self, counter: TokenCounter);
    fn pin(&mut self, user_id: &str, id: MemoryId, pinned: bool) -> Result<(), MemoryError>;
    fn conflict_history(&self, user_id: &str, subject: &str, predicate: &str)
        -> Result<Vec<Fact>, MemoryError>;
    fn distill_experience(&mut self, trace: &TaskTrace, draft: &ExperienceDraft)
        -> Result<Option<Experience>, MemoryError>;
    fn trace(&self, user_id: &str, id: MemoryId) -> Result<TraceResult, MemoryError>;
    fn rollback(&mut self, user_id: &str, id: MemoryId, version: u32) -> Result<(), MemoryError>;
    fn rollback_experience(&mut self, user_id: &str, id: MemoryId, version: u32)
        -> Result<(), MemoryError>;
    // FR-G-05：以 Arc 共享嵌入器，切换后由内核持有并更新段头指纹
    fn reindex_embeddings(&mut self, new_embedder: Arc<dyn Embedder>)
        -> Result<ReindexReport, MemoryError>;
    fn reindex_status(&self) -> ReindexReport;
    // 远程嵌入器迁移（FR-G-05）：领取待重建条目 / 提交上层预计算的嵌入，每批让出事件循环
    fn reindex_pending(&mut self, limit: usize) -> Result<Vec<ReindexItem>, MemoryError>;
    fn reindex_submit(&mut self, new_embedder: Arc<dyn Embedder>,
                      batch: Vec<(MemoryId, Vec<f32>)>) -> Result<ReindexReport, MemoryError>;
    fn query_cold_archive(&mut self, user_id: &str, since_ms: u64, limit: usize)
        -> Result<Vec<Episode>, MemoryError>;
    // FR-L2-03 / FR-L4-03：补齐过滤查询与显式关系增删，除第 6.6 节明示例外保证三形态能力集一致
    fn query_episodes(&mut self, filter: &EpisodeFilter) -> Result<Vec<Episode>, MemoryError>;
    fn upsert_relation(&mut self, user_id: &str, rel: Relation) -> Result<(), MemoryError>;
    fn delete_relation(&mut self, user_id: &str, from: MemoryId, to: MemoryId,
                       predicate: &str) -> Result<(), MemoryError>;
    // FR-L4-03：实体新增或更新（嵌入由上层预计算）
    fn upsert_entity(&mut self, user_id: &str, name: &str, entity_type: &str,
                     embedding: &[f32]) -> Result<MemoryId, MemoryError>;
}
```

## 6.4　错误类型

```rust
#[derive(Debug)]
pub enum MemoryError {
    CapacityExceeded,
    InvalidQuery(String),
    Storage(String),
    CorruptedRecord(u64),   // 段内偏移
    EmbedderMismatch { expected: usize, actual: usize },  // 段头指纹维度 vs 当前 Embedder::dim()
}
```

## 6.5　读时改写接口

读时改写机制的公开入口是第 6.3 节 MemorySystem；以下 ReadTimeRewriter 为内核内部 trait，仅在门面完成 user_id 归属校验后调用，不对三种接入形态直接暴露。改写凭证不可变，按版本链存储，支持查询与回滚。

改写策略与凭证：

```rust
pub struct RewritePolicy {
    pub reinforce_step: f32,     // 权重强化步长，默认 0.10
    pub assimilation_rate: f32,  // 语境同化系数 α，默认 0.03
    pub abstraction_rate: f32,   // 抽象度提升系数 β，默认 0.02
    pub max_drift: f32,          // 累计漂移上限，默认 0.15
}

pub struct RewriteReceipt {
    pub memory_id: MemoryId,
    pub version: u32,
    pub channel: RewriteChannel,
    pub drift_before: f32,
    pub drift_after: f32,
    pub context_hash: u64,
    pub timestamp: u64,
}

pub enum RewriteChannel {
    Reinforcement,
    Assimilation,
    Abstraction,
    Anchored,   // 漂移触顶，锁定表示
}

pub trait ReadTimeRewriter {
    fn rewrite_on_consume(&mut self, hit: &RetrievalHit,
                          q: &[f32],                  // 本轮查询嵌入，语境同化所需
                          ctx_hash: u64, policy: &RewritePolicy)
        -> Result<RewriteReceipt, MemoryError>;
    fn trace(&self, id: MemoryId) -> Result<TraceResult, MemoryError>;   // 与门面返回类型一致
    fn rollback(&mut self, id: MemoryId, version: u32)
        -> Result<(), MemoryError>;
}
```

## 6.6　接入方式与部署形态

本系统以同一套 Rust 内核提供三种接入形态，按"进程边界"与"网络边界"逐级放宽，除明示例外能力集一致：`set_token_counter` 仅库形态可用；`reindex_embeddings` / `reindex_pending` / `reindex_submit` 因 Embedder 入参或全库原文仅库形态可用，HTTP/MCP 只提供 `reindex_status`；`consolidate` / `decay` 为全局治理，HTTP 需独立 admin 令牌（MCP stdio 以本机进程信任边界运行）。三种形态均为纯本地部署：不产生任何出网流量，不依赖外部服务，数据始终留在部署机器上。

形态一　进程内库（crate / FFI）：以静态库直接链接 Rust Agent，或以 cdylib + C ABI 供 C/C++/Go 等语言调用。零序列化、零进程间通信，延迟最低，适合自研 Agent 与嵌入式档。

形态二　本机 HTTP 服务：作为独立进程启动，仅绑定 127.0.0.1，通过 REST/JSON 暴露同一套能力；适合 Python/Java 等异构语言 Agent 与多 Agent 进程共享同一记忆实例。端口与访问令牌由配置指定，每个访问令牌绑定一个用户命名空间：HTTP 层从令牌解析 user_id，请求体中所有出现的 user_id（含 draft 内 user_id）须与之一致，否则返回权限错误；不监听 0.0.0.0。全局治理（consolidate/decay）与 reindex_status 使用独立 admin 令牌，不绑定普通用户命名空间。

形态三　本地 MCP server（stdio）：Agent 以子进程方式启动本程序，通过 stdin/stdout 上的换行分隔 JSON-RPC 交换 MCP 消息。零网络、零鉴权、可离线，数据不出本机；用于接入 Claude Code、Cursor 及支持 MCP 的企业 Agent 平台。MCP 是可选适配器，不是必需接入路径——不使用 MCP 时内核功能完全不受影响。

表6-1　三种接入形态对照

| 形态 | 进程边界 | 网络 | 典型接入方 | 主要代价 |
| --- | --- | --- | --- | --- |
| 进程内库 | 无 | 无 | Rust/FFI 自研 Agent | 需重编译集成 |
| 本机 HTTP | 独立进程 | 127.0.0.1 | Python/Java 异构 Agent | JSON 序列化开销 |
| 本地 MCP(stdio) | 子进程 | 无 | Claude Code/Cursor/企业平台 | 子进程常驻，stdio 协议开销 |
| 共享内核 | — | — | 三种形态共用 | 能力集除明示例外一致，无重复定义 |

接入层 trait 骨架（三种形态共用同一 MemorySystem 门面）：

```rust
pub struct MemorySystemConfig {
    pub data_dir: PathBuf,          // 本地数据目录，不出本机
    pub max_memory_mb: usize,       // 内存档位：512 或 64
    pub enable_rtr: bool,           // 读时改写开关
    pub enable_distillation: bool,  // 经验沉淀开关
    pub event_queue_capacity: usize, // 事件循环有界队列，默认 1024
}

// 三种形态均实现第 6.3 节定义的同一个 MemorySystem trait。
// 本节只给出构造与传输适配，不重复定义接口；除上述明示例外能力集一致。

// 形态一：进程内库 —— LocalEngine 直接 impl MemorySystem（见第 6.3 节）
pub struct LocalEngine { /* 自研存储/索引/图谱 */ }

// 形态二：本机 HTTP —— 仅绑 127.0.0.1，把 trait 方法映射为 REST 端点
pub struct LocalHttpServer { inner: LocalEngine, bind: SocketAddr }
impl LocalHttpServer {
    pub fn bind_localhost(port: u16) -> Self { /* 127.0.0.1:{port} */ }
}

// 形态三：本地 MCP —— stdio 子进程，把 trait 方法映射为 MCP tools
pub struct LocalMcpServer { inner: LocalEngine }
impl LocalMcpServer {
    pub fn serve_stdio(&mut self) -> Result<(), MemoryError> {
        // 换行分隔 JSON-RPC on stdin/stdout，stdout 只写协议消息
    }
}
```

## 6.7　并发模型与事件循环

本系统采用单线程事件循环作为唯一并发模型：所有状态变更（召回、提交、巩固、衰减、改写、经验沉淀）都在一个事件循环线程内串行执行，内核不使用内部锁。这一选择与各接口 &mut self 的形态一致，也符合第 2.2 节"简单机制优先"的设计原则。

形态二（本机 HTTP）与形态三（本地 MCP）在事件循环之外分别设有网络/stdio 接收线程，它们只负责协议解析与请求入队，不访问内核状态。请求投递到有界队列（默认 1024，见 MemorySystemConfig::event_queue_capacity），队列满时以错误响应拒绝，不阻塞接收线程。事件循环按 FIFO 顺序处理请求，并把结果投递回各自的响应通道。

长任务必须分片：嵌入维度迁移（FR-G-05）不在一次循环迭代内跑完全量数据，而是以默认 256 条为一批构建影子索引，每批结束回到队首处理积压请求；新写入在迁移期间同时更新旧索引与影子索引（双写），全部完成后原子切换。reindex_status() 供调用方轮询进度。定时工作由事件循环自身的 recv_timeout(TICK_MS，默认 100 ms) 驱动：10 分钟治理、5 秒 checkpoint 与迁移推进均在无外部请求时也照常执行，不依赖请求到达（FR-G-02 / FR-L2-04）。清除（FR-G-03）与治理（FR-G-02）同样按批推进：清除每批处理 64 MB 或 10,000 条记录，治理每批处理 10,000 条候选，清除全部完成后才回复调用方。

因此 Send + Sync 约束只表示相关类型可跨线程转移所有权，不代表同一实例可被并发调用。外部若需要多个写者，应共享同一个事件循环入口，而不是直接持有内核实例。嵌入式档可直接以单线程运行、不启用 HTTP/MCP 形态，队列退化为直接调用。若未来需要多读并发，可在不改动对外接口的前提下为只读索引引入 RwLock；本期不做，以保证确定性与可调试性。

事件循环骨架：

```rust
// 跨线程投递用的 owned 版本；字段与 Context 一一对应
pub struct ContextOwned { pub user_id: String, pub session_id: u64, pub now: u64,
                          pub query_text: String, pub query_embedding: Vec<f32>,
                          pub recall_tokens: Vec<u64>, pub consumed: Vec<MemoryId>,
                          pub reply_text: String, pub reply_embedding: Vec<f32> }

// 所有内核状态变更在单线程事件循环内串行执行；长任务分片，不独占循环
pub enum MemoryRequest {
    Recall(RetrievalQueryOwned, ReplySender<Result<Vec<RetrievalHit>, MemoryError>>),
    CommitTurn(ContextOwned, ReplySender<Result<MemoryId, MemoryError>>),
    // 以下治理/审计操作与 MemorySystem trait 一一对应，均走同一事件循环通道
    Consolidate(ReplySender<Result<usize, MemoryError>>),
    Decay(u64, ReplySender<Result<usize, MemoryError>>),                       // now 由调用方给定时钟
    ClearUser(String, ReplySender<Result<(), MemoryError>>),                   // 字符串身份，与 FR-R-04 一致
    EndSession(String, u64, ReplySender<Result<(), MemoryError>>),
    Trace(String, MemoryId, ReplySender<Result<TraceResult, MemoryError>>), // user_id 先校验归属再查凭证链
    Rollback(String, MemoryId, u32, ReplySender<Result<(), MemoryError>>),     // 通用记忆回滚；经验回滚见下
    Pin(String, MemoryId, bool, ReplySender<Result<(), MemoryError>>),
    ConflictHistory(String, String, String, ReplySender<Result<Vec<Fact>, MemoryError>>),
    Distill(TaskTrace, ExperienceDraft, ReplySender<Result<Option<Experience>, MemoryError>>),
    RollbackExperience(String, MemoryId, u32, ReplySender<Result<(), MemoryError>>),
    SubmitFacts(Vec<FactDraft>, ReplySender<Result<usize, MemoryError>>),
    SubmitRelations(Vec<RelationDraft>, ReplySender<Result<usize, MemoryError>>),
    QueryEpisodes(EpisodeFilterOwned, ReplySender<Result<Vec<Episode>, MemoryError>>),
    UpsertRelation(String, Relation, ReplySender<Result<(), MemoryError>>),
    DeleteRelation(String, MemoryId, MemoryId, String, ReplySender<Result<(), MemoryError>>),
    UpsertEntity(String, String, String, Vec<f32>, ReplySender<Result<MemoryId, MemoryError>>),
    Reindex(Arc<dyn Embedder>, ReplySender<Result<ReindexReport, MemoryError>>),
    ReindexPending(usize, ReplySender<Result<Vec<ReindexItem>, MemoryError>>),   // 远程嵌入器迁移：领取待重建条目
    ReindexSubmit(Arc<dyn Embedder>, Vec<(MemoryId, Vec<f32>)>, ReplySender<Result<ReindexReport, MemoryError>>),
    ReindexStatus(ReplySender<ReindexReport>),
    ColdArchive(String, u64, usize, ReplySender<Result<Vec<Episode>, MemoryError>>),
    SetTokenCounter(TokenCounter, ReplySender<()>),
    Shutdown,
}

pub fn run_event_loop(mut engine: LocalEngine,
                      queue: Receiver<MemoryRequest>) {
    let mut migration: Option<MigrationTask> = None;   // 影子索引构建状态
    let mut pending_clear: Option<ClearTask> = None;   // clear_user 分片状态，持有调用方的回复通道
    let mut governance: Option<GovernanceTask> = None; // 治理分片状态
    let mut last_governance = Instant::now();
    let mut last_checkpoint = Instant::now();
    loop {
        // 定时源：recv_timeout 让循环在无请求时也被唤醒，治理/checkpoint/迁移不依赖请求到达
        let incoming = match queue.recv_timeout(Duration::from_millis(TICK_MS)) {
            Ok(r) => Some(r),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if let Some(task) = migration.as_mut() {
            let state = engine.reindex_batch(task, REINDEX_BATCH_SIZE);  // 默认 256
            if state.done { migration = None; }
        }
        if let Some(task) = pending_clear.as_mut() {
            // 最后一批完成时由 clear_batch 回复调用方
            if engine.clear_batch(task, CLEAR_BATCH_RECORDS).done { pending_clear = None; }
        }
        if let Some(task) = governance.as_mut() {
            if engine.governance_batch(task, GOVERNANCE_BATCH).done { governance = None; }
        }
        if last_governance.elapsed() >= GOVERNANCE_INTERVAL {   // 默认 10 分钟
            governance = Some(GovernanceTask::new(now_ms()));   // 巩固与衰减分片执行，不独占循环
            last_governance = Instant::now();
        }
        if last_checkpoint.elapsed() >= CHECKPOINT_INTERVAL {   // 默认 5 秒
            engine.flush(); last_checkpoint = Instant::now();
        }
        let req = match incoming { Some(r) => r, None => continue };
        match req {
            MemoryRequest::Recall(q, reply) => {
                let _ = reply.send(engine.recall(&q.into()));
            }
            MemoryRequest::CommitTurn(ctx, reply) => {
                let _ = reply.send(engine.commit_turn(&ctx.into()));  // 借出为 Context 视图
            }
            MemoryRequest::Distill(trace, draft, reply) => {
                let _ = reply.send(engine.distill_experience(&trace, &draft));
            }
            MemoryRequest::Consolidate(reply) => {
                let _ = reply.send(engine.consolidate());
            }
            MemoryRequest::Decay(now, reply) => {
                let _ = reply.send(engine.decay(now));
            }
            MemoryRequest::ClearUser(uid, reply) => {
                pending_clear = Some(ClearTask::new(uid, reply));   // 分片执行，全部完成后回复
            }
            MemoryRequest::EndSession(uid, sid, reply) => {
                let _ = reply.send(engine.end_session(&uid, sid));
            }
            MemoryRequest::Trace(uid, id, reply) => {
                let _ = reply.send(engine.trace(&uid, id));   // 归属校验通过后返回结果
            }
            MemoryRequest::Rollback(uid, id, v, reply) => {
                let _ = reply.send(engine.rollback(&uid, id, v));
            }
            MemoryRequest::Pin(uid, id, pinned, reply) => {
                let _ = reply.send(engine.pin(&uid, id, pinned));
            }
            MemoryRequest::ConflictHistory(uid, s, p, reply) => {
                let _ = reply.send(engine.conflict_history(&uid, &s, &p));
            }
            MemoryRequest::RollbackExperience(uid, id, v, reply) => {
                let _ = reply.send(engine.rollback_experience(&uid, id, v));
            }
            MemoryRequest::SubmitFacts(drafts, reply) => {
                let _ = reply.send(engine.submit_fact_drafts(&drafts));
            }
            MemoryRequest::SubmitRelations(drafts, reply) => {
                let _ = reply.send(engine.submit_relation_drafts(&drafts));
            }
            MemoryRequest::QueryEpisodes(filter, reply) => {
                let _ = reply.send(engine.query_episodes(&filter.into()));
            }
            MemoryRequest::UpsertRelation(uid, rel, reply) => {
                let _ = reply.send(engine.upsert_relation(&uid, rel));
            }
            MemoryRequest::DeleteRelation(uid, from, to, pred, reply) => {
                let _ = reply.send(engine.delete_relation(&uid, from, to, &pred));
            }
            MemoryRequest::UpsertEntity(uid, name, entity_type, embedding, reply) => {
                let _ = reply.send(engine.upsert_entity(&uid, &name, &entity_type, &embedding));
            }
            MemoryRequest::Reindex(embedder, reply) => {
                match engine.start_migration(embedder) {   // 远程嵌入器返回 InvalidQuery，改走 ReindexPending / ReindexSubmit
                    Ok(()) => {
                        migration = Some(MigrationTask::default());      // 启动即返回
                        let _ = reply.send(Ok(engine.reindex_status()));
                    }
                    Err(e) => { let _ = reply.send(Err(e)); }
                }
            }
            MemoryRequest::ReindexPending(limit, reply) => {
                let _ = reply.send(engine.reindex_pending(limit));
            }
            MemoryRequest::ReindexSubmit(embedder, batch, reply) => {
                let _ = reply.send(engine.reindex_submit(embedder, batch));   // 每批让出事件循环
            }
            MemoryRequest::ReindexStatus(reply) => {
                let _ = reply.send(engine.reindex_status());
            }
            MemoryRequest::ColdArchive(uid, since, limit, reply) => {
                let _ = reply.send(engine.query_cold_archive(&uid, since, limit));
            }
            MemoryRequest::SetTokenCounter(counter, reply) => {
                engine.set_token_counter(counter);        // 立即重算 L1 已有条目
                let _ = reply.send(());
            }
            MemoryRequest::Shutdown => return,
        }
    }
}
```

# 7　关键算法

## 7.1　综合评分

召回候选的综合得分计算如下：

```text
score = 0.5 * similarity
      + 0.2 * recency_weight
      + 0.2 * frequency_weight
      + 0.1 * layer_weight

其中：
  recency_weight   = exp(-(now - last_access) / HALF_LIFE(layer))
  HALF_LIFE(Semantic)   = 30 天（HALF_LIFE_MS_SEMANTIC）
  HALF_LIFE(Experience) = 60 天（HALF_LIFE_MS_EXPERIENCE）
  HALF_LIFE(Episodic)   = 7 天；Graph 取 Semantic 值
  frequency_weight = min(1.0, access_count / 10)   // access_count：各层可改写条目持久化累计消费次数
  layer_weight     = { Working: 1.0, Episodic: 0.8, Semantic: 0.9, Graph: 0.7, Experience: 0.9 }
```

层级权重体现设计判断：语义记忆虽慢但更稳定，故权重高于情景记忆；经验是经抽象的可复用程序性记忆，与语义记忆同级（0.9）；图谱关联最发散，权重最低。L4 命中的 similarity 取归一化激活值 min(1.0, activation × 2)（见 FR-R-01），使 1 跳满强度边与余弦命中 1.0 同量纲，避免激活值上限 0.5 被重复压低。持久化字段 weight 不参与综合评分——FR-G-01 的 weight 用于衰减、淘汰与巩固判定，score 已由 access_count 表达访问频次，重复计入会双重计数；如需启用可配置 USE_WEIGHT_IN_SCORE（默认 false）。对 MemoryLayer::Experience 命中，最终得分再乘 (1 - ABSTRACTION_DISCOUNT × abstraction)，ABSTRACTION_DISCOUNT 默认 0.2（表7-2）——抽象度 a 越高越泛化，但在具体查询上的排序略降，这是 a 在召回侧的唯一消费方（非 NLP 摘要开关）。recency 采用 last_access 而非 created_at，与衰减同源，使老但常被访问的事实不会被重复惩罚；语义层常量 HALF_LIFE_MS_SEMANTIC 定义于第 5.1 节（30 天），经验层使用 HALF_LIFE_MS_EXPERIENCE（60 天）。

## 7.2　巩固算法

```text
# 输入：上层 Agent 提交的结构化 FactDraft 列表（记忆层不解析自然语言）
for draft in submitted_fact_drafts:
    episodes = resolve(draft.source_episodes)          # 事件须存在且 user_id 一致
    if not all_valid(episodes):
        log_reject(draft, reason='invalid_source'); continue
    key = (draft.subject, draft.predicate)
    # 同一事件可支撑多个不同事实键，但不得支撑同一事实键下的不同客体
    if any(key in ep.grounded_keys and object_of(ep, key) != draft.object for ep in episodes):
        log_reject(draft, reason='conflicting_evidence'); continue
    if episodes.len() >= 3
       and (max_time - min_time) > 3600_000 ms:
        existing = find_fact(key, draft.object)
        sources = union(existing.source_episodes, episodes)   # 重复提交合并证据，不产生重复 Fact
        confidence = max(existing.confidence if existing else 0.0, draft.confidence)
        critical = (existing.critical if existing else false) or draft.critical
        upsert Fact{subject, predicate, object: draft.object, confidence, critical,
                    source_episodes: sources}
        mark episodes grounded for (key, draft.object)
```

## 7.3　扩散激活

```text
MAX_HOPS = 2                      # 与 FR-L4-02 的默认传播深度一致
activation(seed) = 1.0
队列 = [(seed, 0)]                # 元素为 (节点, 距种子的跳数)
已扩展 = 空集
while 队列非空:
  (node, depth) = 出队
  if node in 已扩展: continue     # 每个节点只扩展一次，避免重复入队
  已扩展.add(node)
  if depth >= MAX_HOPS: continue # 第 2 跳节点保留激活值，但不再向外扩散
  for edge in graph[node]:
    next = edge.to
    candidate = activation[node] * edge.strength * 0.5
    if candidate > activation[next]:
      activation[next] = candidate
      入队 (next, depth + 1)      # 深度随边递增，杜绝全局跳数造成的第 3 跳
返回 activation ≥ MIN_ACTIVATION 的节点，按 activation 排序取 Top-K（排除 seed 自身）
```

激活值范围说明：边权 strength ≤ 1.0、每跳衰减 0.5，故 1 跳上限 0.5、2 跳上限 0.25。因此 L4 命中判定使用独立的 min_activation（默认 0.10），不走向量层的 min_similarity；扩散得分在 7.1 节以 layer_weight=0.7 计入综合评分。

## 7.4　读时改写算法

每次消费确认按权重强化、语境同化、抽象度提升三通道顺序执行。设记忆原始表示为 e0、当前表示为 e、当前查询嵌入为 q；q 严格取自 commit_turn(ctx) 的 ctx.query_embedding，该向量与触发本次召回的 RetrievalQuery.embedding 相同，不得用回复文本嵌入代替（见 FR-RW-01）；不可变快照 anchor 记录该记忆的原始表示 e0，作为漂移护栏的基准。参数默认值见表7-1。

通道一　权重强化（Reinforcement）：w' = min(W_MAX, w + reinforce_step)，与第 4.6 节 FR-G-01 统一：每次访问按步长提升而非置满，W_MAX 默认 1.0。

通道二　语境同化（Assimilation）：e' = normalize((1-α)·e + α·q)，即当前表示向本次查询方向小幅移动，使记忆带上被回忆时的语境色彩。α 默认 0.03。

通道三　抽象度提升（Abstraction）：提升表示的不确定度 a' = min(1.0, a + β)，a 越高表示该记忆越偏向概括性语义、细节越少。β 默认 0.02。a 不改写原始内容，其用途是在召回侧对经验命中施加排序折扣（见 7.1 节），并作为改写凭证中的审计元数据。

漂移与护栏：定义累计漂移 D = 1 - cos(e', e0)。锚点 anchor 在首次改写时记录 e0。**anchored 是持久化状态**（§5.1 各可改写条目均有该字段）：一旦 D > max_drift（默认 0.15），本通道以 e0 替换 e' 并把 anchored 置 true 落盘；此后每次消费在入口即检查该标记，只执行通道一（权重强化），不再从 e0 重新漂移，从而避免"重置—再漂移"的锯齿。rollback 时按目标版本快照同时恢复 anchored 状态。

护栏范围：漂移是唯一的改写护栏。记忆向量不作为查询向量使用，而改写也不改变记忆的文本、三元组与置信度，因此不设额外的保真度校验；记忆内容本身的准确性由 FR-L3-03 的冲突消解和 FR-EX-04 的矛盾判定负责。分层规则：L2 Episode、L3 Fact、L4 Entity、Experience 均只受漂移护栏约束；L1 Working 不参与 RTR。所有层级的 RetrievalHit.embedding 均为必填——Episode 入库时已强制计算嵌入并按 embedding_ref 取回，不允许 None；L1 命中返回本次 `RetrievalQuery.embedding` 的副本（L1 不入向量段）。

改写凭证：每次改写生成 RewriteReceipt，记录 version 递增、通道、漂移前后值、上下文哈希与时间戳，构成不可变版本链。rollback 将表示、权重、anchored 与抽象度恢复至指定版本快照（保留范围见 FR-RW-05）；既有凭证不删除，回滚后下一次改写的 version 取当前最大 version + 1（不从目标版本 +1 重号）。critical 事实仅走通道一。凭证容量策略见第 8.2 节：默认全局上限 1,000,000 条在线凭证，超出后按 FIFO 将最旧凭证**连同其版本快照移入冷存储文件（不删除）**；trace 返回 TraceResult，含 archived_count 与 oldest_available_version；rollback 到已归档但在 SNAPSHOT_KEEP 窗口内的版本时从冷存储读取快照，延迟较高但功能保持可用；超出窗口（已被 compaction 回收）的版本返回 InvalidQuery。

表7-1　读时改写参数默认值

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| reinforce_step | 0.10 | 每次消费的权重增量 |
| α（assimilation_rate） | 0.03 | 语境同化系数 |
| β（abstraction_rate） | 0.02 | 抽象度提升系数 |
| max_drift | 0.15 | 累计漂移上限 |

改写流程伪代码：

```text
function rewrite_on_consume(hit, q, ctx_hash, policy):
    anchor = immutable_original(hit.id)      # 含 e0
    e = hit.embedding                        # 当前表示，来自 RetrievalHit
    w = mutable_view(hit.id).weight
    a = mutable_view(hit.id).abstraction
    anchored = mutable_view(hit.id).anchored
    max_version = mutable_view(hit.id).max_version   # 版本链当前最大版本

    # 版本号一律取当前版本链最大 version + 1；回滚后不从目标版本 +1 重号（FR-RW-05）
    # 锚定状态优先：已锁定的记忆只走通道一，不再从 e0 重新漂移
    if anchored:
        w = min(W_MAX, w + policy.reinforce_step)
        receipt = RewriteReceipt(hit.id, max_version+1, Anchored,
                                 D_before=0, D_after=0,
                                 context_hash=ctx_hash, now())
        commit(w, receipt)                  # 表示与抽象度保持不变
        return receipt

    # critical 事实只走权重强化，不参与同化/抽象/锚定（FR-RW-06）
    if hit.is_critical:
        w = min(W_MAX, w + policy.reinforce_step)
        receipt = RewriteReceipt(hit.id, max_version+1, Reinforcement,
                                 D_before=0, D_after=0,
                                 context_hash=ctx_hash, now())
        commit(w, receipt)                  # 表示、抽象度与 anchored 均不变
        return receipt

    # 通道一：强化（与 FR-G-01 统一：按 step 提升，不置满）
    w = min(W_MAX, w + policy.reinforce_step)

    # 通道二：语境同化
    e_next = normalize((1 - policy.assimilation_rate) * e + policy.assimilation_rate * q)

    # 通道三：抽象度提升（不改原始内容；a 由 §7.1 在召回侧消费）
    a_next = min(1.0, a + policy.abstraction_rate)

    # 漂移护栏
    D = 1 - cosine(e_next, anchor.embedding)
    channel = Assimilation
    if D > policy.max_drift:
        e_next = anchor.embedding
        channel = Anchored
        set_anchored(hit.id, true)          # 持久化锁定，后续不再漂移

    receipt = RewriteReceipt(hit.id, max_version+1, channel,
                             D_before=1-cosine(e, anchor.embedding),
                             D_after=D,
                             context_hash=ctx_hash, now())
    commit(e_next, w, a_next, receipt, anchored=channel==Anchored)
    return receipt
```

## 7.5　经验沉淀算法

经验沉淀复用第 4.7 节 RTR 的抽象度维度，在其之上增加复用价值评估、结构化保真校验与复用匹配三步。自然语言抽象由上层 Agent 完成，本系统只做评分、校验、存储与检索，保持零外部依赖。设轨迹嵌入为 t，已有经验集合为 E，参数默认值见表7-2。

步骤一　复用价值分：V = 0.4·freq + 0.3·success + 0.3·reuse。freq = min(1.0, n / FREQ_SAT)，n 为历史成功轨迹中 cos(t, t_i) ≥ calibrate() + CLUSTER_MARGIN 的条数（含本次），CLUSTER_MARGIN 默认 0.10（表7-2），FREQ_SAT 默认 4；success ∈ {0,1} 取自 TaskTrace.success，由上层 Agent 判定任务目标是否达成，记忆层只校验合法性；reuse = min(1.0, reuse_count / REUSE_SAT)，REUSE_SAT 默认 10。V ≥ 0.6 进入候选池。

步骤二　接收上层草稿：本系统不执行自然语言抽象。上层 Agent 依据候选轨迹产出 ExperienceDraft（以 step_id 引用原轨迹的操作序列，附带 embedding、source_fact_ids 与 guidance 指导文本）；系统接收后设其抽象度 a = 0.5（继承 RTR 抽象度维度），进入校验。

步骤三　结构化保真校验：检查 draft.steps 引用的 step_id 在原始 TaskTrace 中存在且顺序一致，R = 匹配步骤数 / 关键步骤数 ≥ 0.9（关键步骤 = is_key=true 的 step_id，见 FR-EX-02）；同时校验 source_fact_ids 中的 Fact 均存在且属于同一 user，且 D = 1 - cos(draft.embedding, t) ≤ 0.25，以及 guidance 非空且不超过 2048 字符。四项均通过方可入库，否则丢弃并记录原因。本步骤不执行工具调用，也不从向量还原三元组。

步骤四　复用匹配：新任务嵌入 q 与经验 e 的余弦相似度 ≥ 当前 Embedder 校准阈值（表 7-2 的 SIM_THRESHOLD 取 calibrate() 返回值）时进入召回候选，参与第 7.1 节综合评分；命中后 Experience.reuse_count 与 access_count 各加一、last_access 更新；Experience.reuse_count 是记忆层内部统计（自入库起被召回并注入提示词的次数），与上层提交的 TaskTrace.reuse_count（历史观测信号，用于 V 计算）相互独立。冲突经验按第 4.8 节 FR-EX-04 标为 superseded。

表7-2　经验沉淀参数默认值

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| V_THRESHOLD | 0.6 | 进入候选池的复用价值分阈值 |
| FREQ_SAT | 4 | freq 归一化饱和次数：n=3 时 freq=0.75 |
| REUSE_SAT | 10 | reuse 归一化饱和次数 |
| SIM_THRESHOLD | calibrate() | 经验复用阈值，由当前 Embedder 校准给出（HashEmbedder 默认 0.55） |
| FIDELITY_MIN | 0.9 | 抽象后保真回放的关键步骤还原率下限 |
| MAX_DRIFT | 0.25 | 经验相对原始轨迹的最大漂移 |
| HALF_LIFE_DAYS | 60 | 经验权重衰减半衰期 |
| CLUSTER_MARGIN | 0.10 | 相似簇阈值 = calibrate() + CLUSTER_MARGIN，比召回阈值更严格 |
| ABSTRACTION_DISCOUNT | 0.2 | 经验命中排序的抽象度折扣系数（§7.1） |
| SNAPSHOT_KEEP | 16 | 每条记忆保留的可回滚版本快照数，更早版本在 compaction 时回收（FR-RW-05） |
| REINDEX_BATCH | 256 | 嵌入迁移每批条数，批末让出事件循环（§6.7） |
| MIN_ACTIVATION | 0.10 | L4 扩散命中的最小激活值，独立于向量层 min_similarity |
| MAX_GUIDANCE_CHARS | 2048 | 经验指导文本长度上限（§7.5） |

经验沉淀伪代码：

```text
function distill_experience(trace, draft, E, policy):
    # 前置：draft 由上层 Agent 抽象生成，本系统不执行 NLP
    t = trace.embedding                          # 轨迹嵌入，由上层预计算
    trace_history.insert(t, trace.id, now)       # 每条轨迹先登记（上限 10,000，按时间淘汰）
    n = similar_cluster_count(t, trace_history, policy)  # 相似簇计数，含本次
    freq = min(1.0, n / policy.FREQ_SAT)                   # FREQ_SAT 默认 4
    reuse = min(1.0, trace.reuse_count / policy.REUSE_SAT)
    V = 0.4*freq + 0.3*trace.success + 0.3*reuse            # success 由上层 Agent 判定
    if V < policy.V_THRESHOLD:
        return None

    # 结构化保真校验：step_id 引用存在且顺序一致，不重放工具调用
    R = step_coverage(draft.steps, key_steps(trace))  # is_key=true 集合
    D = 1 - cosine(draft.embedding, t)
    ok_facts = facts_valid(draft.source_fact_ids)  # 来源 Fact 存在且属于同一 user
    G = 0 < len(draft.guidance) <= MAX_GUIDANCE_CHARS  # 可注入提示词的指导文本
    if R < policy.FIDELITY_MIN or D > policy.MAX_DRIFT or not ok_facts or not G:
        log_reject(trace.id, R, D, ok_facts, G)
        return None

    # 矛盾判定：结构化同键异值，或上层显式声明（不做语义推断）
    conflict = find_conflict(E, draft)   # FR-EX-04 的 (a)/(b) 两条
    if conflict and conflict.value > V:   # V 本轮现场计算，conflict.value 为持久化值（FR-EX-04）
        return None
    exp = Experience(id=new_id(), draft=draft, weight=1.0, abstraction=0.5,
                     value=V, access_count=0, reuse_count=0,
                     last_access=now(), version=1, superseded_by=None)
    if conflict:
        mark_superseded(conflict.id, exp.id)
    E.insert(exp)
    return exp
```

# 8　非功能需求

## 8.1　性能

| 指标 | 目标 | 测试规模 |
| --- | --- | --- |
| 工作记忆命中延迟 | < 1 ms | 32 轮上下文 |
| 情景记忆召回 P99 | < 20 ms | 10,000 条 |
| 语义记忆召回 P99 | < 50 ms | 100,000 条 |
| 图谱扩散 P99 | < 100 ms | 20 万节点、2 跳 |
| 单条写入吞吐 | ≥ 10,000 条/秒 | 服务器档，批量写入 |

## 8.2　资源占用

- 服务器档默认内存占用不超过 512 MB，嵌入式档通过降低索引容量与关闭 LSH 可裁剪至 64 MB。为使预算可核验，嵌入维度设硬上限：服务器档 dim ≤ 256，嵌入式档 dim ≤ 64；Embedder::dim() 返回值超过上限时初始化失败并给出明确错误。各组件分账见表 8-1。

- 持久化段文件单个 64 MB，轮转后总量由容量策略约束，默认上限 4 GB，超出触发归档告警。

- 二进制产物在嵌入式档应小于 2 MB（含默认 HashEmbedder）。

- 表 8-1　服务器档内存分账（512 MB 上限）

| 组件 | 配置与上限 | 内存预算 |
| --- | --- | --- |
| 语义事实与嵌入 | 10 万条 × dim≤256 × f32 | ≤ 102 MB |
| LSH 索引 | 16 带 × 65,536 桶/带（稀疏，仅存非空桶），约 160 万个桶项 | ≤ 48 MB |
| 倒排索引 | token 数 ≤ 200 万 | ≤ 48 MB |
| 图邻接索引 | 20 万节点 / 100 万边 | ≤ 64 MB |
| 工作记忆与 L2 | 16K 近似 tokens + 5 万全局事件（向量维度与 L3 相同，来自同一 Embedder） | ≤ 72 MB |
| 改写凭证 | 100 万条，FIFO 归档 | ≤ 64 MB |
| 经验条目 | 5,000 条 | ≤ 8 MB |
| 运行预留 | 段缓存 / 有界队列 / 栈 | ≤ 104 MB |
| 合计 |  | ≤ 510 MB |

- 嵌入式 64 MB 档按同一分账等比缩减：L3 降至 5,000 条（dim ≤ 64，约 1.3 MB）、关闭 LSH、L4 降至 2 万节点、凭证上限 5 万条、经验 500 条、L1 降至 4K 近似 tokens；若嵌入维度超过 64，初始化直接失败而不静默降级。

## 8.3　可靠性

- 每次 checkpoint 后的数据应可完整恢复；断电场景下最多丢失最近 5 秒内的写入。

- 段记录 CRC 校验失败不得导致进程崩溃，应跳过并记录告警。

- 索引损坏时应能从持久化日志完整重建，重建时间不超过 60 秒（10 万条规模）。

## 8.4　安全与隐私

- 所有记忆数据本地存储，系统不得主动向外发起网络请求。

- 用户命名空间严格隔离，跨用户查询在接口层拒绝。

- clear_user 为强制行为：逻辑删除后必须执行物理擦除（FR-G-03），不提供跳过选项；以 P3 的段文件与索引扫描结果作为清除完成的唯一验收依据。

- 隐私验收项 P1（单向性）：系统不提供由嵌入向量还原文本的公开接口；embed 为单向映射，代码审计确认无反演路径。
- 隐私验收项 P2（明文扫描）：对持久化段文件做正则扫描，不得出现完整身份证号、银行卡号或 API Key 形态的敏感串；除用户显式提交的对话原文外，交互轨迹仅保存 args_digest，不保存工具参数原文。
- 隐私验收项 P3（删除可验证性）：clear_user 后对段文件与全部索引做扫描，以记录内完整 user_id 字符串为判定依据（16 位前缀仅作快速预筛，碰撞时不得误判或误删他人记录），不得检出该用户的任何记录、向量或改写凭证。
- 系统不存储模型密钥或凭据。

# 9　测试与验收

## 9.1　功能测试

| 用例 | 步骤 | 预期结果 |
| --- | --- | --- |
| TC-01 会话缓存命中 | 连续提交相同上下文两次 | 第二次命中工作记忆，延迟 < 1 ms |
| TC-02 巩固触发 | 提交引用 3 条事件（时间跨度 2 小时）的同一 FactDraft | 语义记忆新增一条 Fact |
| TC-03 冲突消解 | 同一主体—谓词提交不同客体 | 保留置信度高者，冲突历史可查 |
| TC-04 扩散激活 | 从种子节点召回 2 跳关联 | 返回按激活值排序的节点；队列元素按 (node, depth) 跟踪，深度≥2 不再扩展，不出现第 3 跳节点 |
| TC-05 用户隔离 | 以用户 A 的 user_id（HTTP 形态下使用 A 的访问令牌）对属于 B 的 MemoryId 依次执行 pin/trace/rollback，并以 A 的令牌请求 user_id=B 的 conflict_history | 所有按 ID / 按用户接口均返回权限拒绝错误（不返回空结果），并记录拒绝日志 |
| TC-06 彻底清除 | 调用 clear_user 后重查 | 无任何该用户记忆返回 |
| TC-07 语境同化可观测 | 对同一记忆施加同方向查询语境多次，q 取自 commit_turn(ctx).query_embedding 而非回复文本 | 改写凭证显示漂移D单调增，表示向量朝查询方向移动 |
| TC-08 漂移护栏 | 连续施加相反语境使D超过0.15，随后再施加 20 次同向语境 | 表示锁定为 e0、anchored=true 持久化；后续仅权重提升，凭证通道恒为 Anchored，无锯齿；rollback 至未锚定版本可恢复可改写状态 |
| TC-09 critical豁免 | 对critical事实施加50次改写 | 其表示与抽象度不变，仅权重提升，凭证通道为Reinforcement |
| TC-10 改写可回滚 | 对某记忆连续改写5次后rollback至v2 | 表示与权重恢复至v2快照，trace显示完整版本链 |
| TC-11 经验识别与入库 | 对同一类任务成功执行3次（相似度 ≥ calibrate()+CLUSTER_MARGIN），第3次结束后检查候选池 | n=3、FREQ_SAT=4 得 freq=0.75，success=1 时 V=0.60 达标，draft 通过结构化保真校验后入库 |
| TC-12 经验保真护栏 | 构造 draft 对 is_key=true 步骤覆盖率仅 0.8 的候选轨迹 | 经验被丢弃并记录拒绝日志，不污染经验库 |
| TC-13 经验复用与计数 | 提交与已有经验相似度0.8的新任务 | 经验进入召回候选，RetrievalHit.content 取 guidance 原样注入提示词，Experience.reuse_count 与 access_count 各加一 |
| TC-14 经验冲突消解 | 构造 source_fact_ids 含同键异值关键 Fact 的新经验（或 draft.conflicts_with 指向旧经验），且 V 更高 | 判定为矛盾，旧经验标为superseded而非删除，溯源链记录判定依据（结构化或显式） |
| TC-15 库形态接入 | Rust Agent以crate链接内核，执行召回与提交 | 零序列化、零进程间通信，结果与服务形态一致 |
| TC-16 本机HTTP接入 | 启动本机服务并确认仅绑127.0.0.1，从异构语言调用 | 端口可达且0.0.0.0不可达，除库形态专属接口与 HTTP admin 限制外能力集与库形态一致 |
| TC-17 本地MCP接入 | 以stdio子进程方式启动MCP server并调用工具 | 零网络、stdout仅协议消息、数据不出本机，除库形态专属接口外能力集一致（全局治理直接可用） |
| TC-18 单一trait一致性 | 检查第6.3节与第6.6节接口定义，分别以库/HTTP/MCP形态实例化 | 全文仅一个 MemorySystem trait，三形态除明示例外能力集一致，无重复定义 |
| TC-19 RTR触发链 | commit_turn(ctx) 的 ctx.consumed 只含2个实际写入提示词的 hit；一轮内先召回两次再合并提交；另构造伪造 recall_tokens 与跨用户 consumed | 仅这2个 hit 产生 RewriteReceipt；两次召回的命中合并提交时按凭据并集校验通过；伪造 token 或含他人 ID 时返回 InvalidQuery 且全部不改写 |
| TC-20 护栏范围 | 先消费一条记忆若干次，再删除或替换其来源 Fact，随后继续消费该记忆 | 该记忆仍只按漂移护栏改写，不因来源 Fact 变化被锚定；RewriteReceipt 不含保真度字段 |
| TC-21 抽象职责边界 | 上层 Agent 提交 ExperienceDraft，以仅标准库配置编译运行 | 系统不执行 NLP、不重放工具调用，零外部依赖约束保持 |
| TC-22 L4规模上限 | 向图谱注入超出 20 万节点的实体关系 | 按边权淘汰最弱关联，节点数不超过 200,000，边不超过 1,000,000 |
| TC-23 嵌入器不兼容检测 | 用 dim=64 的段文件以 dim=128 的 Embedder 启动 | 返回 EmbedderMismatch{expected:64, actual:128}，拒绝召回且不混用存量向量 |
| TC-24 嵌入维度迁移 | 以库形态调用 reindex_embeddings 切换到新 Embedder，迁移期间并发发送召回请求 | 每批 256 条让出循环，迁移期间召回 P99 仍达标；切换后段头指纹更新；失败时回滚至旧索引、status 为 RolledBack 并报告 processed/failed；成功时 status 为 Succeeded |
| TC-25 隐私验收 | 按 §8.4 P1~P3 审计接口、扫描段文件、执行 clear_user 后复扫 | 无向量反演接口、无敏感明文、清除后按完整 user_id 复扫无残留记录/向量/凭证 |
| TC-26 命名空间前缀碰撞 | 构造 300 个用户使 16 位前缀出现碰撞，分别写入并清除其中一人 | 前缀冲突由命名空间表分配唯一前缀；身份判定按完整 user_id，清除不误删他人记录 |
| TC-27 冷归档显式查询 | 触发 L2 轮转后调用 query_cold_archive(user_id, since_ms, limit) | 返回归档事件，且不进入常规召回候选 |
| TC-28 抽象度排序消费 | 对同一查询分别召回 a=0.2 与 a=0.9 的两条经验 | a=0.9 者得分按 (1-0.2×a) 折扣后更低，凭证中 a 可审计 |
| TC-29 L1计量入口覆盖 | 先按内置近似规则写满 L1，再注入自定义 tokenizer 计数 | 注入后 L1 现有条目按新计数重算并按 16,384 上限淘汰；未注入时按内置近似规则工作 |
| TC-30 离线嵌入器阈值校准 | 用固定校准语料统计 HashEmbedder 相似度分布，标定 calibrate() | 输出可复现的阈值建议与校准报告；0.55 仅为初始建议值，不宣称已验证 |
| TC-31 L3/L4 结构化草稿归属 | 仅提交 FactDraft / RelationDraft，不提供任何 NLP 依赖 | 系统按 source_episodes / source_fact_ids 校验后写入 Fact 与图关系；全程无自然语言解析 |
| TC-32 草稿与查询的命名空间 | 提交的 FactDraft 引用他人 Episode，RelationDraft 引用他人 Fact | 返回拒绝并记录日志，不产生跨用户事实或关系 |
| TC-33 经验指导文本注入 | 提交含 guidance 的 ExperienceDraft 并触发复用 | guidance 原样作为 RetrievalHit.content 注入提示词；空 guidance 被拒绝入库 |
| TC-34 回复文本入库 | commit_turn 同时传入 query_text/reply_text 及各自嵌入 | 情景记忆新增 Role::User 与 Role::Assistant 两条 Episode，各自携带正确嵌入 |
| TC-35 定时触发 | 事件循环空闲（无请求）超过 10 分钟与 5 秒，并启动一次迁移 | 治理、checkpoint 与迁移分批均照常执行，不依赖请求到达 |
| TC-36 索引事务一致性 | 对同一记忆连续改写并注入一次索引更新失败 | 向量段、LSH 与倒排保持一致；失败时整笔回滚，无悬挂桶条目 |
| TC-37 CRC 重同步 | 人为损坏某条记录的长度前缀字段 | 逐字节搜索 magic 后重新同步，仅损失该条记录，后续记录全部可读 |
| TC-38 凭证归档后回滚 | 注入超过 100 万条凭证触发 FIFO 归档，再 rollback 到已归档且仍在快照保留窗口内的版本 | trace 返回 archived_count 与 oldest_available_version；从冷存储读取快照后回滚成功 |
| TC-39 远程嵌入器不阻塞 | 以库形态注入 is_local()=false 的 Embedder：直接调用 reindex_embeddings；随后改用 reindex_pending / reindex_submit 分批提交预计算嵌入，期间并发召回 | reindex_embeddings 返回 InvalidQuery；分批提交期间事件循环不等待网络，召回 P99 达标；未预计算嵌入的写入被拒绝而非在循环内现算 |
| TC-40 图谱命中阈值独立 | 用激活值 0.2 的 2 跳关联节点召回，min_similarity=0.55 | 该节点按 min_activation=0.10 通过并返回；不再因向量阈值恒为空 |
| TC-41 事件复用与事实去重 | 用同一条事件分别提交 (subject, 谓词A, 客体) 与 (subject, 谓词B, 客体) 两个 FactDraft；再对同一事实重复提交引用新事件的草稿；最后提交同一事实键下不同客体且引用同一事件的草稿 | 前两个事实均可写入；重复提交后 Fact 不重复，source_episodes 为证据并集、confidence 取最大值；同一事实键下引用同一事件的不同客体草稿被拒绝 |
| TC-42 快照保留窗口 | 对某条记忆连续改写 20 次（版本 21），再分别 rollback 至 v21 与 v1 | rollback 至 v21 成功；rollback 至 v1 返回 InvalidQuery，trace 仍可查到 v1 的凭证元数据 |

## 9.2　性能与可靠性测试

- 按 8.1 规模压测各层召回延迟，P99 达标。

- 模拟断电（强制杀进程）后重启，验证 checkpoint 后数据完整、最多丢失 5 秒写入。

- 人为损坏段中一条记录，验证系统跳过并记录告警、进程不崩溃。

- 删除全部索引文件后重启，验证可从日志重建，耗时达标。

- 损坏记录长度前缀，验证 magic 重同步仅损失单条记录（TC-37）。

- 事件循环空闲状态下验证治理、checkpoint 与迁移推进由定时源触发（TC-35）。

## 9.3　验收标准

全部功能测试用例通过、性能指标达标、可靠性测试无数据丢失越界、安全需求逐项确认，方可验收。任何 P0 缺陷（数据丢失、跨用户泄露、进程崩溃）阻断发布；其中跨用户泄露按 TC-05/32 的全接口归属校验结果判定。

# 10　里程碑与风险

## 10.1　里程碑

| 阶段 | 交付物 | 关键出口条件 |
| --- | --- | --- |
| M1 | 存储层与编解码 | 段读写与 CRC 校验通过 |
| M2 | L1/L2 记忆 | 会话缓存与事件流水可用 |
| M3 | 索引与召回 | LSH 与倒排召回达标 |
| M4 | L3/L4 与治理 | 巩固、衰减、图谱可用；结构化草稿接入与命名空间校验通过（TC-31/32） |
| M5 | 读时改写（RTR） | 三通道改写、漂移护栏、凭证链与回滚可用，TC-07~10/20 通过 |
| M6 | 经验沉淀 | 上层 Agent 草稿接入、结构化保真校验与复用可用，TC-11~14/21 通过 |
| M7 | 集成与验收 | 全部测试用例（含 TC-30~42 的阈值校准、草稿归属、指导文本、回复入库、定时触发、索引事务、CRC 重同步、凭证归档回滚、异步嵌入与图谱阈值验收）通过 |

## 10.2　风险与应对

| 风险 | 影响 | 应对 |
| --- | --- | --- |
| LSH 召回率不足 | 语义检索遗漏相关记忆 | 提供桶数/带数配置，允许升级为精确检索（代价是延迟） |
| 自研格式兼容升级困难 | 版本迭代数据迁移 | 段头记录版本号，保留旧版本解码器 |
| 巩固误提炼噪声事实 | 记忆污染 | 提高确认阈值，保留来源事件便于人工纠正 |
| 嵌入式内存超预算 | 设备 OOM | 提供裁剪配置档，关闭 LSH 与图谱，仅保留 L1/L2 |
| 离线模式语义召回基本等同关键词匹配 | 无模型环境下语义泛化弱，经验复用退化为字面匹配 | 明确标注离线档为降级模式；提供 calibrate() 校准流程与 TC-30；生产档建议注入本地模型 Embedder |
| 远程 Embedder 阻塞事件循环 | 网络等待卡住全部请求 | Embedder::is_local() 区分；远程实现必须在入队前预计算向量并随请求提交（FR-L2-01 / §6.7）；远程嵌入器的迁移改用 reindex_pending / reindex_submit 分批提交（FR-G-05） |

# 11　附录：与仿生记忆机制的对应关系

| 系统机制 | 人脑对应 | 设计意图 |
| --- | --- | --- |
| 工作记忆环形缓冲 | 前额叶工作记忆 | 有限容量、快速淘汰，模拟"4±1 组块"约束 |
| 情景记忆事件流水 | 海马体情景记忆 | 带时间戳的原始记录，作为巩固的输入 |
| 巩固算法 | 海马体向皮层写回 | 反复且跨越时间的事件才转为稳定事实 |
| 语义记忆与衰减 | 皮层语义记忆 | 稳定但可遗忘，访问即强化 |
| 知识图谱与扩散激活 | 语义网络与联想回忆 | 沿链接扩散，模拟"触景生情"式召回 |
| 命中回写与读时改写（RTR） | 回忆强化神经链接 | 三通道改写 + 漂移护栏 + 改写凭证，使每次访问可测量地改变记忆且可追溯回滚 |

需要指出，人脑记忆是"内容寻址且读时改写"的系统。本设计通过第4.7节与第7.4节定义的读时改写机制（RTR）对此做了确定性工程实现：语境同化通道对应回忆时的语境染色，抽象度提升通道对应细节向语义的泛化，漂移护栏与改写凭证保证改写可控、可解释、可回滚。本系统不追求复制生物细节，仅借鉴其经过验证的组织原则，以在零外部依赖约束下获得可控、可解释、可裁剪的记忆能力。
