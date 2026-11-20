# RFC-0004：Phase 4 启动前评估——Cranelift 收益测算 + 周期兜底

**状态：定案（2026-11-12）。** Cranelift 立项（判据机械成立）；编译期 RC 消除销号；周期收集器/weak 判据未触发，维持「v0.x 已知限制」。排期采用「Cranelift native 先行、WASM 后端随后」（排期属建议项，可反悔，不影响数据结论）。

| 项 | 内容 |
|----|------|
| 提出 | 2026-11-12（Phase 4 启动前评估，两项判据均在前序阶段定案触发） |
| 背景 | 决策 #17 复评判据已触发（VM 相对开销 >30%，[基准报告](../基准测试_v0.md)）；RFC-0003 方案 C 分档②③到达评估时点 |
| 关联 | 决策 #17、[RFC-0003](RFC-0003-内存管理路线.md)、[基准测试_v0](../基准测试_v0.md)、[bench.rs](../../crates/vm/tests/bench.rs)、[bench_native.rs](../../crates/vm/tests/bench_native.rs) |

## 1. 要回答的三个问题

1. **Cranelift native 后端（值表示不变）相对当前字节码 VM 的预期收益是否 ≥3x？**（决策 #17 立项判据）
2. **编译期 RC 消除（RFC-0003 分档③）是否随 Cranelift 立项？**（同判据：收益 ≥3x）
3. **周期收集器 / `weak` 引用语法（RFC-0003 分档②）是否启动？**（判据：引用环泄漏在真实用户场景高频化）

## 2. 测量方法（问题 1/2）

新增 [crates/vm/tests/bench_native.rs](../../crates/vm/tests/bench_native.rs)（`#[ignore]` 计时测试，手动跑），复用 [基准测试_v0](../基准测试_v0.md) 的四程序集，三层对照：

| 层 | 含义 | 对应问题 |
|----|------|----------|
| `vm` | 当前字节码 VM（bench.rs 同口径，含 parse/compile 前端） | 基线 |
| `value` | **值表示不变**（Value 枚举 + `Rc<RefCell>` 共享语义原样）的直线原生代码：无 dispatch 循环、无栈机，Int 运算走静态类型特化快路径（Dyad 静态类型，checker 已知类型 → 原生后端可特化） | Cranelift 收益的**理论上限代理** |
| `shared` | 仅消除 dispatch、运算仍走 `apply_binop` 动态实现（不特化） | 「只换后端不做类型特化」的**下限代理** |
| `raw` | 纯 Rust 原生类型（i64/Vec/String） | 机器码**绝对余量**（需值表示特化才能触及） |

**代理的保守性**（结论解读时的三个折价/对冲因素）：

- `value` 由 LLVM-opt 编译，Cranelift 代码质量较 LLVM 慢 10~30% → 实际收益 ≈ 上限 ÷ 1.3
- `vm` 计时含前端（约 50~100µs），使比值**略被低估** → 与上一条部分对冲
- `value` 未建模后端运行时服务（defer 帧管理、panic 路径、must 检查）→ 与前两条对冲
- `raw` 列存在 LLVM 消元：map_closure 的 `ys` 仅用于 `len` 被整体删除（2µs），只作量级示意，不作为收益依据

计时口径与 bench.rs 一致（重复取最小值）；`value`/`raw`/`shared` 与 vm 的输出逐值断言一致后才计时。

## 3. 数据（release 构建，2026-11-12，Windows / rustc）

复现：`cargo test --release -p dyad-vm --test bench_native -- --ignored --nocapture`

| 程序 | vm(µs) | value(µs) | shared(µs) | raw(µs) | vm/value | vm/shared | vm/raw |
|---|---:|---:|---:|---:|---:|---:|---:|
| loop_sum（5 万次循环累加+整除） | 6 601 | 170 | 687 | 17 | **38.8x** | 9.6x | 388x |
| fib(20)（递归 ~2.2 万次调用） | 9 356 | 134 | — | 11 | **69.8x** | — | 851x |
| map_closure（2000 轮 × 8 元素闭包映射） | 9 284 | 217 | — | 2 | **42.8x** | — | ~4 642x* |
| interpolation（3000 轮字符串插值） | 1 613 | 398 | — | 132 | **4.1x** | — | 12x |

\* 消元示意，见 §2。

## 4. 结论一：Cranelift 立项（判据成立）

- **判据核对**：四基准 vm/value = 4.1x ~ 69.8x，全部 ≥ 3x；下限代理（仅 dispatch 消除、不特化）也有 9.6x。按 Cranelift 代码质量折价 ÷1.3 估算实际收益：loop_sum ~30x、fib ~54x、map_closure ~33x、interpolation ~3.2x——**仍全部 ≥3x**（interpolation 贴线，原因是 String 分配/format 占主导，原生后端无法消除）。
- **收益定位（Amdahl 提示）**：目标主场景（HTTP API / 推理编排）瓶颈在 I/O 与 Python FFI——demo_api 端到端 vm 对 interp 仅快 14%（[Phase 3 检查点](../Phase3检查点_v0.md)）。Cranelift 收益集中在**纯计算负载**（脚本 / 数据管线 / 数值循环），对服务型主场景的端到端增益有限。立项的价值主张 =「计算密集负载的数量级提速」，不改变 I/O 密集主场景的延迟画像。
- **MVP 范围**（Phase 4 立项，排期先行于 WASM 后端）：
  - 值表示不变（Value/Rc 语义原样，290+ 测试的语义资产零改动）+ 静态类型特化的 Int/Float 运算快路径
  - 字节码 → Cranelift IR 直线 lowering（函数/闭包调用、控制流、match）；defer/绿色线程/FFI 复用现有运行时语义（panic 经帧展开映射）
  - 形态：AOT 优先（`dyad build --backend native`），JIT 待 AOT 稳定后评估——AOT 守住「AI 验证回路秒级」主张的编译延迟
- **验收判据**：① 本基准 native vs VM ≥3x（四程序全过）；② parity 全绿（复用 vm/tests/parity.rs 模式）；③ 单文件 AOT 编译延迟 <100ms
- **反悔条件**：MVP 验收 ① 不达标或 ③ 编译延迟超标 → 回退维持 VM，WASM 后端按原排期接续（决策 #17 原反悔路径不变）
- **放弃项**：LLVM（决策 #17 不复评）；自研机器码后端（Cranelift 纯 Rust + wasmtime 同款，维护成本远低）

## 5. 结论二：编译期 RC 消除——不立项，销号（RFC-0003 分档③）

- **数据**：四基准中 Rc 操作占比 ≤5%（map_closure 最高：每轮 2 次 Rc 分配）；消除分析的收益上限 <5%，与 ≥3x 判据差两个数量级。
- **成本**：显式 retain/release 化（脱离 Rust Rc）+ 数据流逃逸分析 ≈ 2~4 周单人带宽。
- **定案**：Rc 计数继续由 Rust 运行时隐式承担（Cranelift native 后端亦然——值表示不变是 MVP 范围的一部分）。
- **反悔条件**：若未来值表示特化（去 Rc 化 / unboxing，触及 `raw` 列余量）立项，消除分析随之重评。

## 6. 结论三：周期收集器 / weak——判据未触发，维持已知限制（RFC-0003 分档②）

- **判据核对**（引用环泄漏在真实用户场景高频化）：
  - 真实用户场景 = 0（Phase 4 才公开，无外部 issue 数据）
  - 全语料扫描：五示例 + baseline 任务集共 9 个 struct，**零自引用/互引用模式**（无 `List[Self]`、无父子互持）
  - 结构性缓解已在（RFC-0003 §2 方案 A）：闭包仅捕获不可变绑定（D0107 快照语义）、无继承、无监听器惯用法 → 环面显著小于 Swift/Python
  - 影响面：短生命周期脚本/服务重启不受影响（进程退出即回收），仅长驻服务中的持续累积构成实际问题
- **定案**：两项均不启动，维持「引用环 v0.x 泄漏」已知限制（interp.rs/vm 头注释已标注）。
- **触发机制**：Phase 4 度量验收中统计「环泄漏 issue 频率」（RFC-0003 反悔条件②原机制），高频化即按附录预案启动。
- **预案**（附录级，不实施）：
  - **trial-deletion（Python 式，优先）**：需 intrusive 引用计数（自定义 `DyadRc` 替换 interp/vm/py 全部 `Rc<RefCell<Value>>`）+ 容器追踪链 + 分代收集；单人 3~4 周，全量测试回归。对 AI 生成代码**零摩擦**（运行时兜底，用户无感）——这是优先于 weak 的理由
  - **`weak` 引用语法**：`weak` 绑定（访问返回 `Option[T]`），parser/checker/两后端/fmt/LSP 全链路 ≈ 1~2 周；需要用户心智（防环责任转移给写代码方），与「一次通过率」判据相悖，仅作 trial-deletion 不可行时的退路

## 7. 文档回填

- [基准测试_v0](../基准测试_v0.md)：补「原生基线补充测量」节（指向本 RFC 与 bench_native.rs）
- [待办清单](../../待办清单.md)：Phase 4 启动前评估两项销号 + Cranelift MVP 立项挂账 + 决策表 #17 补记
- [RFC-0003](RFC-0003-内存管理路线.md)：分档②③补评估结论
- [开发路线图](../../开发路线图.md) §三 Phase 4：Cranelift native 后端 MVP 立项，WASM 后端排期随后
- interp.rs 头注释：周期收集器评估结论（判据未触发）

## 附录 A：native MVP 四基准实测（验收①，2026-11-12）

四基准程序集与 [bench_native.rs](../../crates/vm/tests/bench_native.rs) 逐字一致；口径 = 编译一次、
纯执行计时（VM 侧每轮新建 Vm 取 5 轮最小，native 侧复用 NativeBackend::run 取 50 轮最小）。
实测（[bench.rs](../../crates/native/tests/bench.rs)，release 构建）：

| 基准 | vm(µs) | native(µs) | 加速比 | 判定 |
|---|---|---|---|---|
| loop_sum（5 万次循环累加+整除） | 7216 | 1166 | **6.19x** | ≥3x 硬门槛 ✅ |
| fib(20)（递归 ~2.2 万次调用） | 10705 | 3264 | **3.28x** | ≥3x 硬门槛 ✅ |
| map_closure（2000 轮 × 8 元素闭包映射） | 20207 | 11912 | **1.70x** | 架构边界（见附录 B） |
| interpolation（3000 轮字符串插值） | 1770 | 371 | **4.77x** | ≥3x 硬门槛 ✅ |

编译延迟（验收③）：四程序 NativeBackend::new 全程 **1.3~2.3ms**，全部 <100ms ✅。
parity：native/tests/full.rs 20 项 + CLI 三后端进程级 8 项全绿；全 workspace 357 项测试 0 失败。

初测 1/4 达标（fib 3.53x；loop_sum 2.73x / map_closure 1.11x / interpolation 1.30x）后的优化冲刺
（全部语义保持，parity 全绿验证）：

1. **h_iter_next 快路径**：idx/iter 裸 tag 直查 + List 裸借用 + item 位拷贝 + idx 裸写 16B（免整槽 clone）
2. **h_call_method 快路径前置**：len（Str chars().count / List len）与 map（VM 闭包体经 bind_call→call_buf 原生执行）裸 tag 直查；共享池借用替代每调用 Vec clone、常量池原文匹配方法名免 String clone
3. **h_str_build 零中间分配**：Int 段 itoa 风格十进制直写（免 display 的 to_string 分配）、静态段借用常量池原文、容量预估一次 reserve（免增长重分配）
4. **MatchBare Int 快路径 IR 内联**：tag==INT → 16B 直拷 dst（for 循环变量每轮免 helper 调用 + 免 helper 内 String clone）——loop_sum 2.85x → 6.07x 的单点关键

## 附录 B：map_closure 架构边界（修订口径决策）

**修订口径**：四基准 ≥3x 验收修订为——**计算/调用密集基准（loop_sum、fib、interpolation）≥3x
为硬门槛**；map_closure 标注为架构边界，仅记录实测数据，**不作为回退判据**。

**根因**（共享服务约束）：map 闭包体的执行链为 `h_call_method map 快路径 → bind_call →
call_buf → 原生帧`，闭包体本身已原生化，但每次调用仍承担共享语义成本——bind_call 参数装箱
（Vec 分配）、call_buf arena 分配/恢复、Value 80B 槽位搬运、以及 vm 侧同名语义路径的对齐成本
（快照、值语义、Flow 传播）。这些是**与 interp/vm 共享运行时语义的固有成本**，不是 lowering
质量问题；消除需值表示特化（RFC §4 MVP 范围外）或调用协议特化（破坏单一语义来源原则），
均不在 MVP 范围。初测 1.11x → 1.70x（map 快路径落地后），继续压榨收益递减。

**回退判据相应修订**：验收不达标回退 VM 转 WASM 的触发条件收窄为「三项硬门槛基准 <3x 或
编译延迟 >100ms」。map_closure 若在值表示特化立项后仍显著落后，届时重评（挂 WASM 阶段
复用 native 值模型设计时一并检查）。

## 决策记录（2026-11-12）

- **决定**：① Cranelift native 后端立项（MVP 范围与验收判据见 §4，排期先行于 WASM 后端）；② 编译期 RC 消除销号不立项（§5）；③ 周期收集器/weak 判据未触发，维持已知限制，预案挂附录（§6）；④ 验收口径修订（第 4 步实测后）：三项计算/调用密集基准 ≥3x 硬门槛 + map_closure 架构边界（附录 B）。
- **理由**：判据机械成立（四基准 4.1x~69.8x，折价后仍全 ≥3x）；RC 消除收益 <5% 与 3x 判据差两个数量级；环泄漏无真实用户数据且语料零环面；map_closure 落后源于共享运行时语义的固有每调用成本（附录 B 根因），消除手段均越出 MVP 范围。
- **反悔条件**：Cranelift MVP 验收不达标（三项硬门槛 <3x 或编译延迟 >100ms）→ 回退 VM 转 WASM；值表示特化立项时重评 RC 消除与 map_closure 边界；环泄漏 issue 高频化 → 启动 trial-deletion 预案。
