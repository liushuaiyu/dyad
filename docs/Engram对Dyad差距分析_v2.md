# Engram 对 Dyad 差距分析（v2）—— DM1 实测后的语言评估与 Rust 对照

> 对象：[Engram经验沉淀记忆层需求规格说明书](../Engram经验沉淀记忆层需求规格说明书.md) V1.6；[差距分析 v1](Engram对Dyad差距分析_v1.md)（需求条目映射，本文不重复）
> 基线：**Dyad v0 @ 2026-12-09**（语言 699 测试绿；A+B+C1+C2+C3+C4 批修复落地）；**engram 包 DM1 六任务完成：48 测试双后端（vm+interp）全绿**，`dyad check` 零告警（进度唯一事实源：[里程碑任务](Engram_Dyad版_里程碑任务.md)）
> v2 定位：v1 回答"需求能不能落在 Dyad 上"（判定分布）；**v2 回答"六个任务实测之后，Dyad 作为实现语言与 Rust 的真实差距是什么"**——逐维度对照 + 实测坑清单分类 + 语言级修复建议（新 RFC 候选）。所有证据来自 [里程碑任务](Engram_Dyad版_里程碑任务.md) 各任务"实测语法事实"栏，均有测试用例或编译器源码佐证，无臆测。

## 0　总评

**实测结论：v1 的"70% 业务逻辑在 Dyad 甜区"判断在 DM1 得到验证——48 条测试覆盖的存储/嵌入/L1/L2 业务行为全部可用 Dyad 表达；~~集合原语缺口（Map 无插入）~~（已落地 C1 批）与~~类型推断限制（`?` 统一变量函数级钉类型）~~（已修复 C2 批）在六个任务中反复造成降级设计——两大风险点已先后销项，~~List 无 remove~~ 也已随 C3 批落地；DM2 前的最大阻塞解除，while/break 缺口仍在（§3 #4）。**

| 维度 | 判定 | 一句话 |
|---|---|---|
| 业务逻辑表达 | ✅ 强项实测成立 | enum/must/Result/match 穷尽在 48 测试中零妥协 |
| 契约表达 | ✅ 亮点（Rust 无对应） | `must range(1..=1000)` 在构造点锁定边界（T-DM1-06 limit 即例证） |
| 集合原语 | ✅ 主体落地（C1/C3 批） | Map insert/remove、List pop/remove 已落地；List insert 仍缺（无实测需求） |
| 类型推断 | ✅ 已修复（C2 批） | json.parse `?` 统一变量改按使用点绑定（Map/List/标量三形态同函数共存） |
| 表达式完备性 | 🟡 可绕但磨损大 | 无 not/`%`/元组字段/Float cast（while/break 已随 C4 批补齐），六个任务累计绕行 10+ 次 |
| 工具链 | 🟡 改善中 | B2 报错定位落地后，"块形式"类错误秒修；D0117 类静默错误已消除；2026-12-10 起 D0119/D0120 + 项目模式尊重传入文件，模块静默跳过类假绿消除 |
| 性能 | ⚫ 预估 1~2 数量级慢 | 未实测（T-DM1-12 落表）；JSONL 明文 + 解释执行双税 |

## 1　DM1 实测坑清单（按任务，证据=测试用例）

### 已随语言修复销项（2026-12-09 A+B 批）
- json `\uXXXX` 转义解析（A1）；`fs.remove_all` 幂等化（A2）；checker 裸变体模式告警 D0117（B1）；`case X =>` 后接块的报错定位（B2，T-DM1-06 实测"指向 `=>` 处"秒修 3 次重犯）

### 已随语言修复销项（2026-12-09 C1/C2 批）
- 坑 4 的 Map 侧（Map 无字面量/键赋值仍缺，但 Map 可增量构建——insert/remove 落地，ns 表回归原口径，C1）；坑 11、12 的 json.parse 侧（V 按使用点绑定 + 顶层放开，`?` 直接 return 标量、Map/List/标量三形态同函数共存，episodic.parse_f 已去掉 `{"v": x}` 包层，C2）
- **坑 11 的实测结论修正**：T-DM1-06 记录的"`?` 统一变量为函数级作用域"不准确——探针证实独立函数内同样钉 Map，根因是 json.parse 签名硬编码 `Result[Map[String, V], String]`（checker 内建表），与作用域无关；修复即改签名为 `Result[V, String]`。附带发现：自由 Var 接收者的方法分派候选搜索会"首个单化成功者胜出"错误物化（`m.get(key)` 被 Materialize 成 `Server[?]`），已加元数过滤修复并加回归锁（crates/check/tests/infer.rs json_parse_var_receiver_*）

### 已随 std 原语/语法小项销项（2026-12-10）
- `List.fold(init, f)` 与 `List.sum()`：DM1 中手写 for 循环累加的场景可直接表达（sum 支持 Int/Float）。
- `Float.to_int()`：分桶/百分位不再依赖 else-if 链或纯 Int 运算绕行；截断语义对齐 Rust。
- `Channel[Int](1)` 显式类型实参构造：无用绑定注解即可钉住 T；fmt 保留 `[T]`。

### 已随工具链修复销项（2026-12-10）
- **项目模式尊重传入文件**：`dyad check/run/test <file>` 不再忽略路径（此前固定跑 manifest entry，T-DM1-11 冒烟被迫改 entry）；指定文件即作为主程序，依赖仍按 manifest 发现。
- **D0119 内建前缀同名告警**：本地存在 `http.dyad` 而 `use http` 未写 `./` 时告警（此前静默按外部依赖、check/test 跳过——T-DM1-11 改名 `httpd.dyad` 的根因）；新增显式相对导入 `use ./http` 强制本地优先（fmt 保留 `./`）。
- **D0120 孤儿模块告警**：按入口加载时，入口不可达的包内 `.dyad`（含 `test_*`）告警，消除"检查 315 声明但测试静默漏文件"的假绿（此前 T-DM1-11 的 253→304 声明数跳变即此坑）。

### 规避法可绕（已文档化为项目模式，记录于里程碑各任务"实测语法事实"）
| # | 坑 | 规避法 | 首次实测 |
|---|---|---|---|
| 1 | 无 `%` | 商差法 `i - (i/n)*n` | T-DM1-02 |
| 2 | 无 `\n` 字面量转义 | `nl()` 夹具 / JSON `\\n` | T-DM1-02 |
| 3 | json.parse 产 Map 的 `V` 单一统一变量，混取 Int/String 必 D0101 | json_int/json_str/json_float 重解析辅助 | T-DM1-02 |
| 4 | 无 Map 字面量/键赋值 → Map 无法增量构建 | json.parse 拼串构造；**Map 状态一律降级 List 线性扫描** | T-DM1-02/03 |
| 5 | 元组无 `.0/.1` 字段访问 | for-in 解构 | T-DM1-03 |
| 6 | 无 while（源码无 While 关键字）/无 break | for-in range + skip 标记；递归（深度受控） | T-DM1-04/05 |
| 7 | 无 `not`/`!` 运算符 | 正分支结构 | T-DM1-05 |
| 8 | 无 Float→Int 转换 | 分桶 else-if 链 | T-DM1-04 |
| 9 | `assert_eq` 对 List/Tuple 恒 false（value_eq 复合类型边界） | 逐元素比较辅助 | T-DM1-04 |
| 10 | fn 值经 struct 字段不能方法调用语法触达（`wm.counter(x)` D0101） | 先绑定局部量 `let f = wm.counter` | T-DM1-05 |
| 11 | ~~`?` 统一变量**函数级作用域**：同函数先 parse 出 Map 后，再 parse 数组/标量全被钉成 `Map[String,?]`；`?` 直接 return 为 Float 不行（经 `.get()` 为 Int 可行）~~ ✅ C2 批销项（结论修正见上：根因是签名硬编码 Map 形态，非作用域） | ~~独立小函数 + `{"v": x}` 包层提取~~ | T-DM1-06 |
| 12 | `Float(String)` cast 不存在（D0102；parse_typed 仅 HTTP 装配用） | 逐段 json.parse 标量（C2 批后直接标量解析，无需包层） | T-DM1-06 |
| 13 | **模块名与导入符号名冲突**：包内有 calibrate.dyad 时 `use embedder.{calibrate}` 解析为模块 | 变体解构替代导入（或改名） | T-DM1-06 |
| 14 | `case P =>` 后接赋值须块形式 | 块形式 `case P:`（B2 后报错定位精准） | T-DM1-03/06 三犯 |
| 15 | must 违规 = 不可捕获 Panic，与"边界错误应 InvalidQuery"的业务预期冲突 | 契约形态对齐（limit 超限按 must 锁定，非运行时错误） | T-DM1-06 |

### DM2 新增规避/已修模式（2026-12-18 回填，源自 T-DM2-01~07）
| # | 坑 | 规避法 / 现状 | 首次实测 |
|---|---|---|---|
| 16 | Map 值为 List 的 `get` 引用语义未背书 | 当时 remove+insert 落盘式更新；**P0 已用 parity 测试锁定共享引用语义**（RFC-0003） | T-DM2-01/02 |
| 17 | 空 Map 字面量注解不参与推断（`let mut m: Map[Int, Bool] = {}` → D0122） | 非字符串键字符串化 `"{ref}"`；**✅ RFC-0015（2026-12-19）已修**：`MapKey` 支持 String/Int/Bool/Float，空 Map 注解/实参/返回/字段上下文参与推断，非字符串键字面量可用 | T-DM2-04 |
| 18 | postfix 链 `X[i].field[j]` 解析失败（D0006） | 拆局部量；**P0 已修 parser**（仅 `[...](` 视为泛型方法实参） | T-DM2-02 |
| 19 | 导入 struct 的字段依赖类型未显式导入报 D0102（`Context` 带出 `MemoryId`） | 显式导入；**P0 已修 checker**（字段声明类型解析关闭模块作用域过滤） | T-DM2-04 |
| 20 | 无 `str.chr`/子串切片 → 无法由码点构造 token 文本 | 倒排键 = 类型前缀+数值；**P1 已补 `String.slice` / `Int.chr`** | T-DM2-01 |
| 21 | 无 `print`/`println` → 探针诊断只能用 `log.warn` | log.warn；**P1 已补 print/println 内建** | T-DM2-04 |
| 22 | `case P =>` 后接赋值/多语句反复 D0006（DM2 再犯 4+ 次） | 块形式 `case P:`；**P1 已支持 `=>` 同行赋值与缩进块臂** | T-DM2-01/02/05/06 |
| 23 | 内存口径依赖 Linux `/proc/self/status` 手解析 | 独立进程 + codepoints 手算数字；**P2 已升格跨平台 `process.rss_kb()` 内建**（Linux /proc → Unix ps → Windows PowerShell） | T-DM2-07 |
| 24 | 跨 MemorySystem 实例比分未注入同钟出现 0.78 级微差 | 重建一致性断言注入同一时钟或只比分值/序 | T-DM2-01 |

**DM2 实现模式（非语言缺口，供 DM3 沿用）**：墓碑 + 同 seq 重写恢复必须用两遍终态判定（先定每 id 最后行存活/墓碑，再正向解析）；强制 compaction 必须按内存终态重写而非只过滤目标用户；ns 续号用 `max(表内最大 prefix+1, 段尾 _meta.max_seq)` 单调化；ClearTask 已从同步驱动接入事件循环跨 tick 分片队列（P1）；`Value` 已从 80B 瘦身到 32B（P0，EnumVariant 装箱 + Struct 名 `Rc<str>`）；RFC-0016（2026-12-19）struct 共享形状驻留 + `StructInst{shape, values: Box<[Value]>}` 紧凑字段数组（MemoryId 自动值化），512MB 原容量投影 1,220.6→890.4 MB，剩余主因为嵌入向量 `List[Float]`（Float32Array 迁移另立任务）。

### 语言级能力缺口（Rust 平凡、Dyad 缺原语）
- trait 对象（`Arc<dyn Embedder>`）→ enum 派发：能用，但**新增变体须改全部派发点**（T-DM4-04 新增 HashFNV 变体时兑现：embedder 五方法派发 + 各模块穷尽 match）；Rust dyn 零改动
- `Vec` remove/pop、`HashMap` insert/remove：DM1 全项目绕行
- 位运算/Bytes/f32/u128：**2026-12-19 已落地位运算 `& | ^ << >>` + Int 环绕（RFC-0013）与 f32/Float32Array/axpy（RFC-0014）**；Bytes/u128 仍挂账（P1）
- struct 无空形（MemorySystem 门面推迟 T-DM1-07）；enum 无命名字段载荷

## 2　与 Rust 逐维度对照

| 维度 | Rust（实现 Engram 的原生形态） | Dyad v0 实测 | 差距定性 |
|---|---|---|---|
| trait/多态 | `Arc<dyn Embedder>` 注入即用 | enum 派发 5 方法 × match；加变体改全部派发点 | 🟡 可用，DM3 加变体时付一次性成本 |
| 集合 | `HashMap::insert`/`Vec::remove` 平凡 | Map **无插入原语**（仅 get/keys/values/items/size）、List 无 remove → ns 表/命中表全降级 List 扫描 | 🔴 **最痛缺口**；DM2 倒排索引 `Map[String, List[MemoryId]]` 增量构建将被卡死 |
| 错误处理 | `Result<T, E>` + `?` + thiserror 语义分层 | Result/Option 原生、`?` 传播、match 穷尽 ✅；但 `?` 统一变量钉类型是 checker bug 级 | 🟡 语义 ✅、推断 🔴 |
| 契约/不变量 | 依赖 serde 验证/debug_assert，散落 | `must` 字段级锁定（len/range），构造点强制——**Rust 无原生对应** | ✅ Dyad 反超 |
| 数值类型 | f32/u128/u64/位运算原生 | i64/f64 + `Float32Array`（f32 存储）；位运算 `& \| ^ << >>` 与 Int 环绕已落地（RFC-0013/0014）；u128 仍缺 | 🟡 主要缺口已收口 |
| 控制流 | while/for/break/continue/闭包 | for-in + 递归 + skip 标记；闭包无（fn 值可存字段但不能方法调用） | 🟡 绕行磨损大 |
| 持久化 | 二进制段 + CRC32 + Bincode 平凡 | JSONL + 行级校验和 + fs.rename 原子替换（实测✅）；明文税：体积↑解析慢↑，但 P2 审计天然友好 | 🟡 有意取舍（衍生需求 §2.4 已声明） |
| 并发 | Rayon/tokio 多选 | 事件循环 + spawn/Channel 单模型——恰好匹配 Engram 单线程内核约束（C4） | ✅ 形态契合 |
| 测试 | cargo test + 生态 | `dyad test` 双后端（vm+interp）内建、零依赖跑全包、测试即顶层函数 | ✅ 亮点（双后端一致性还白送语言回归） |
| 报错体验 | rustc 顶级 | B2 后可用（赋值臂错误定位 `=>` 处）；但 D0101 类"钉类型"错误信息不指因 | 🟡 |
| 性能 | 基线 | 预估慢 1~2 数量级（解释执行 + JSONL）；L1 <1ms（TC-01）在 32 条目内存扫描下实测满足，热路径 DM1 尚无压力 | ⚫ T-DM1-12 落表 |

## 3　语言级修复建议（新 RFC 候选，按 DM2 阻塞度排序）

| 优先级 | 建议 | 级别 | 理由 |
|---|---|---|---|
| 1 | ~~**Map 插入/删除原语** `map.insert(k, v)` / `map.remove(k)`~~ ✅ **已落地（2026-12-09 C1 批）**：std.dyi+checker+interp+vm 双后端，parity 测试绿，全量 688 测试；engram ns 表已回归 `Map[String, Int]` 原口径（架构设计 §2 同步项销号） | 🔶 内建小改 | DM2 倒排索引/冲突历史/引用保护的阻塞解除 |
| 2 | ~~**`?` 统一变量改按使用点绑定**（每次 json.parse 独立推断，或最小化：同函数允许两种形态）~~ ✅ **已落地（2026-12-09 C2 批）**：签名改 `Result[V, String]`（V 完全自由），Index/for 迭代在使用点物化对应形态、标量直接统一，运行时顶层同步放开（任意 JSON 值可解析）；checker 方法分派自由 Var 接收者元数过滤修复（连带 bug）；全量 691 测试绿 + engram 48/48 双后端绿 | 🔴 checker 修复 | 函数级钉 Map 迫使"独立小函数+包层提取"模式扩散；DM2 读记录字段频繁，磨损放大 |
| 3 | ~~List `remove`/`pop`/`insert`~~ ✅ **remove/pop 已落地（2026-12-09 C3 批）**：std.dyi+checker+interp+vm 双后端，parity 测试绿（含 Panic 文案锁），全量 694 测试；engram working.dyad 淘汰路径已回归 remove 原语口径（rebuild_without 重建函数删除）。insert 无实测需求挂缓 | 🔶 | ~~环形缓冲/轮转/队列全靠 List 重建，每次 O(n) 重建是纯税~~；remove(0) 即 FIFO 取前端，T-DM2-04 轮转直接可用 |
| 4 | ~~`while`/`break`（或 `break` 单项）~~ ✅ **已落地（2026-12-09 C4 批）**：语法规格 v0.1.4（保留字 26 个、修订 #16）；while 条件循环（条件 Bool 约束同 if）+ break 跳最内层（checker D0118 循环外拒绝）；interp 加 Flow::Break 循环体处拦截，compiler Jump 组合 + break 占位统一 patch（for 体同步接入 break 出口），native/wasm 经既有 Jump/JumpIfFalse 指令自动支持（guard:bool 升格 kind:u8 文案选择，四端 panic 文案逐字一致）；全量 699 测试绿 | 🔶 | ~~递归淘汰深度受控但不可扩展（10,000 条轮转 T-DM2-04）~~；有界等待/重试/轮转模式可用 |
| 5 | `not`/`!` + `%` + Float(String) cast | 🔶 打包 | 微语法三件套，六任务累计绕行 10+ 次 |
| 6 | 模块名与导入符号冲突解析（后绑定优先） | 🔶 checker | calibrate 案例；不修则模块命名受函数名牵制 |
| 7 | 元组 `.0/.1` 字段访问 | 🔶 | 已定案解构可行，磨损低，可缓 |
| 8 | fn 字段方法调用语法 | 🔶 | TokenCounter 注入形态已通，磨损低 |

已修项（A1/A2/B1/B2）证明 🔶 级修复成本低、收益即时——**建议 DM2 开工前落地 #1~#4**。（2026-12-09 更新：#1~#4 已全部落地 C1/C2/C3/C4 批，DM2 前置序清零）

## 4　结论

1. **DM1 验证了"降级可用"策略成立**：六任务 48 测试全绿，全部业务语义无损落地；代价是 15 条已文档化规避模式（里程碑各任务栏，后续任务直接沿用勿再试错）。
2. **Dyad 与 Rust 的真实差距不在表达力，而在集合原语与类型推断**：前者是 DM2 阻塞级（倒排索引），后者是 checker bug 级修复。二者都不是语义级新增，符合 🔶/修复 定性，成本远低于 v1 预估的 P1 位运算族。
3. **must 契约与双后端测试是 Dyad 的实测亮点**，Rust 需额外宏/框架才能达到同等契约强度；这两点建议保留为 Dyad v1 的招牌特性。
4. **继续 DM2 判定：可行**，前置条件 = RFC 候选 #1（Map insert）与 #2（`?` 统一变量）~~落地~~**均已落地（C1/C2 批）**；若暂不落地，DM2 倒排索引按 `List[(String, List[MemoryId])]` 降级设计先行（架构设计 §2 已有 List 先例）——现可按 Map 原口径直接开工。
5. Rust 对照基线（若改判 Rust 直接实现 Engram）：DM1 六任务对应的 Rust 代码量预估与 Dyad 相当（JSONL/校验和/续号逻辑相同），trait/集合/位运算三类直接消除全部 15 条规避模式——但失去 must 契约与双后端回归，且与"Dyad 主线"定位冲突。当前证据**不支持换语言**。

## 修订记录

- v2（2026-12-09）：DM1 六任务（T-DM1-01~06）实测后重估；新增 §1 实测坑清单（15 条规避 + 5 项已修）、§2 Rust 逐维度对照、§3 RFC 候选（8 项）、§4 结论。v1 的需求条目判定映射继续有效，本文不重复。
- v2.1（2026-12-09 C2 批）：§3 #2（`?` 统一变量按使用点绑定 + 顶层放开）落地销项；§1 新增 C1/C2 批销项节，坑 11 实测结论修正（根因 = json.parse 签名硬编码 Map 形态，非函数级作用域）并记录自由 Var 方法分派连带 bug；§0 总评与判定表同步；§4 #4 DM2 前置条件全部就绪。
- v2.2（2026-12-09 C3 批）：§3 #3 List remove/pop 落地销项（insert 无实测需求挂缓）；§0 集合原语判定 🔶→✅（主体落地）；engram working.dyad L1 淘汰回归 remove 原语口径；DM2 前置仅剩 #4 while/break。
- v2.3（2026-12-09 C4 批）：§3 #4 while/break 落地销项（语法规格 v0.1.4 修订 #16、诊断码 D0118）；DM2 前置序（#1~#4）全部清零，DM2 可按原口径直接开工。
- v2.4（2026-12-18）：DM2 实测（T-DM2-01~07）回填：新增 §1「DM2 新增规避/已修模式」#16~#24 与实现模式；P0 4 项（Value 80B→32B、postfix 链、导入 struct 字段类型、Map/List 引用语义锁）与 P1 4 项（String/Int 标准库、print/println、`=>` 赋值/块臂、ClearTask 事件循环队列）已落地；P2 内存读数升格跨平台 `process.rss_kb()`；剩余缺口：struct/MemoryId 二次瘦身、Map 非字符串键、HashFNV/LSH（依赖位运算/Bytes RFC）。
- v2.5（2026-12-19）：T-DM4-04 增补 RFC-0013（位运算 `& | ^ << >>` + Int 64 位二补数环绕）与 RFC-0014（`math.f32`/`math.axpy`/`Float32Array` + HashFNV + LSH + 冲突冠军缓存 + 有界 Top-K）；§1/§2 数值类型差距收口为 🟡；剩余：Bytes/u128、struct/MemoryId 紧凑编码、Map 非字符串键。
- v2.6（2026-12-19）：RFC-0015（Map 非字符串键字面量与空 Map 注解推断）与 RFC-0016（struct 共享形状驻留 + 紧凑字段数组，MemoryId 自动紧凑）落地销项；§1 #17 更新为已修；DM2 实现模式补 RFC-0016 内存复测（原容量投影 890.4 MB）；剩余语言级挂账：Bytes/u128。
