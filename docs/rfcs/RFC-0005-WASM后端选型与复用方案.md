# RFC-0005：WASM 后端选型与复用方案

**状态：定案（2026-11-13）。** 选型 wasmtime（JIT 编译，与 Cranelift native 后端同引擎）；复用 native 值模型运行时的三层拆解定案；第 1 步（选型 RFC + crates/wasm 骨架 + hello parity 10 项）完成，实测编译延迟 0.55ms，距 100ms 红线余量 180 倍。

| 项 | 内容 |
|----|------|
| 提出 | 2026-11-13（Cranelift native MVP 验收闭环后，按 RFC-0004 排期接续） |
| 背景 | 待办清单 WASM 后端五项挂账；决策 #17（不引入 LLVM）约束编译通路；RFC-0004 附录 B 挂账「WASM 阶段复用 native 值模型设计时一并检查 map_closure 边界」 |
| 关联 | 决策 #17、[RFC-0004](RFC-0004-Cranelift收益评估与周期兜底.md)、[待办清单](../../待办清单.md)、[emitter.rs](../../crates/wasm/src/emitter.rs)、[lib.rs](../../crates/wasm/src/lib.rs)、[hello.rs](../../crates/wasm/tests/hello.rs)、[selection.rs](../../crates/wasm/tests/selection.rs) |

## 1. 要回答的两个问题

1. **运行时选型**：wasmtime（JIT 编译执行）vs wasmi（纯解释执行）——编译延迟红线（<100ms）是否约束选型？
2. **编译通路与复用边界**：现有字节码指令集 → wasm 模块的 lowering 怎么做，才能让 290+ 项语义测试资产（interp/native/vm 三端 parity、44 个 helper、panic/defer/FFI 语义）零改动继承？

## 2. 复用方案：native 值模型运行时三层拆解（定案）

对照 dyad-native 的分层，wasm 侧只重做「表示层 + 装配层」，语义层 100% 复用：

| 层 | native 侧 | wasm 侧 | 复用度 |
|----|----------|---------|--------|
| 语义层 | Rt + 44 个 `extern "C"` helper（helpers.rs） | **原样复用**：helper 经 wasmtime host import 注册，闭包内换算 fb 指针后直调 | 100% |
| 表示层 | fb 帧缓冲 = `Vec<Value>`（80B/槽） | fb 帧缓冲进 **wasm 线性内存，原样承载 Value 位布局**（tag@0/payload@8）；生成代码只做位拷贝/tag 检查/Int 内联 | 重做（一次性 ~300 行 emitter） |
| 装配层 | buf_sizes 预分配 + llvm-dlltool 机器码装配 | emitter 产出模块（consts 镜像进线性内存 0 号区）+ wasmtime JIT | 重做 |

关键设计点（全部已落地验证）：

- **堆值指针透传不解引用**：Value 是 repr(u64) 80B 枚举，堆值 payload 里是 host 指针——wasm 生成代码照原值位拷贝存取但**永不解引用**；只有 helper（host 侧）解引用，且闭包内 `mem_base + fb` 换算出真实指针。Rt 结构零改动。
- **常量池双份**：rt.consts 留在 host 侧（helper 读取路径 h_push_const/h_panic_c 不变）；wasm 内联 PushConst 需 compile-time 已知字节 → 线性内存 0 号区放 consts 的 80B/条镜像。两份均不可变，无一致性问题。
- **非堆常量内联口径**：Int/Float/Duration 载荷全 8 字节有定义 → tag/payload 双 `i64.const` 内联；**Bool 载荷仅 1 字节有定义**（repr(u64) 枚举填充字节是垃圾），必须走线性内存镜像整值拷贝（对齐 native copy_val 语义，禁 payload 内联）。
- **Store<T>: Send 绕开**：Rt 含 Rc/裸指针不可 Send → Store 数据只存 `RtState { rt_addr, mem_base }` 两个 usize（Send ✓）；Rt 本体归 WasmBackend Box 持有（地址稳定），helper 闭包经 Caller 每次取地址。
- **线性内存不得 growth**：growth 会搬移数据区 → Rt.fb 换算悬空。模块内存按 buf_sizes 预分配，run 期间所有写入都在预分配区内。
- **返回协议**：helper 返回 >=0=新 sp / -1=err / -2=Exit / -3=Panic；wasm 侧 `protocol` 展开为逐码 br_if 出块 + return（status 0=Done/1=Uncaught/2=Exit/3=Panic），driver 按协议映射 RunOutcome——与 native blk 协议逐字对齐。

## 3. 实测数据（选型依据）

复现：`cargo test --release -p dyad-wasm --test selection -- --nocapture`（release，2026-11-13，Windows / rustc 1.99.1，hello 程序 `fn main() -> Int: return 40 + 2`）：

| 项 | 实测 | 说明 |
|---|---:|------|
| emitter emit | 76 µs | 字节码 → wasm 模块字节（纯内存操作） |
| wasm 模块体积 | 580 B | hello 单函数 + 8 helper import |
| wasmtime JIT（opt speed） | **552 µs** | 5 轮取最小；Cranelift 与 native 后端同款代码生成 |
| wasmtime JIT（opt none） | 568 µs | 兜底档位，与 speed 档几乎无差（模块太小） |
| wasmi 翻译 | 247 µs | 验证 + 内部表示构建，无机器码生成 |
| native 装配（emit+JIT 全程） | 1 262 µs | 既有基线（RFC-0004 附录 A：1.3~2.3ms） |

**编译延迟红线核对（验收③口径）**：wasmtime 全程（emit 76µs + JIT 552µs ≈ 0.63ms）< 100ms，余量 ~160 倍 ✅。

## 4. 结论一：选型 wasmtime（判据成立）

- **红线远未触及**：100ms 红线为 JIT 编译延迟设计，实测 0.55ms——即使第 2/3 步控制流 lowering 使模块膨胀 10~100 倍仍有数量级余量；opt none 兜底档位不需要。
- **依赖协同**：wasmtime 的执行引擎就是 Cranelift——与 native 后端共享同一代码生成资产，维护面单一（决策 #17「Cranelift 纯 Rust + wasmtime 同款」的自然延伸）。
- **wasmi 不入选**：纯解释执行（翻译 247µs 更快，但无机器码），加速比判据对其不适用；作对照依赖保留在 dev-deps（校验第二意见，本轮 spec 校验语义二分定位即用它交叉验证）。
- **放弃项**：wasm-CLI 独立 wasm 生成目标（`dyad build --target wasm` 产出独立 .wasm 交给外部宿主）——待 CLI 集成步评估，MVP 先走「进程内 wasmtime 宿主」形态。

## 5. 结论二：验收判据定案（用户定案口径）

- **硬门槛**：① parity 四后端全绿（interp/vm/native/wasm 同源码行为对照）；② 单文件编译延迟 <100ms。
- **软指标**：wasm vs vm 加速比只实测记录进本 RFC 附录，**不作回退判据**（wasm 主场景是浏览器/边缘部署，与 vm 的比较口径受 host import 边界往返成本支配，非 lowering 质量问题——与 RFC-0004 附录 B map_closure 的架构边界同理）。
- **回退条件**：硬门槛不达标 → 回退维持 vm/native，WASM 后端降级为已知限制。

## 6. 分步计划

| 步 | 内容 | 状态 |
|----|------|------|
| 1 | 选型 RFC + crates/wasm 骨架（driver + emitter 直线子集）+ hello parity 10 项 | ✅ 完成（本文档 + [hello.rs](../../crates/wasm/tests/hello.rs)） |
| 2 | 结构化控制流 lowering（loop 重入块法：Jump/JumpIfFalse/循环/MatchBare 全形态）+ 核心子集（struct/enum/闭包调用） | 待启动 |
| 3 | 全指令覆盖 + defer/spawn/FFI 桥接：绿色线程 wasm 适配（无栈切换 → 串行化降级或 JSPI，结构化并发四条硬保证语义不破，写决策记录）；py FFI → host import 契约（.dyi 按目标过滤） | 待启动 |
| 4 | 四基准实测（加速比记附录）+ `dyad build --backend wasm` CLI 集成 + 部署示例（浏览器/WASI demo）+ 文档回填 | 待启动 |

第 1 步已覆盖的复用通路验证（hello.rs 10 项）：Int 内联算术 / h_binop 慢路径（Float）/ 常量池镜像 + h_push_const / h_call_builtin（log.info）/ h_neg / exit 透传（-2 协议）/ panic 文案（-3 协议）/ Bool 镜像拷贝 / let 绑定 MatchBare 融合 / 范围守卫（Jump 明确报错）。

## 7. 踩坑记录（第 2/3 步 emitter 演进必读）

1. **spec 校验 unreachable 不跨块传播**：`block {return} end` 或 `if{return}else{return} end` 之后的代码按「可达、栈=块结果类型」验证（wasmparser visit_end/pop_ctrl 源码证实，wasmi/wasmtime 行为一致）——此类模式后必须补 `unreachable` 指令（运行时永不执行）才能通过函数 End 校验。
2. **wasm 内存 store 栈序**：`i64.store` 要求 `[addr, value]`——addr 先入栈，value 后入栈（与 x86 反序）。
3. **helper 签名逐一核对**：`h_match_bare(rt, fb, src, name_c, dst)` **不接收 sp**（只收静态槽下标）；emitter call_helper 统一压 sp 导致栈残留 → 函数 End 报「values remaining on stack」。新增 helper 接入时以 helpers.rs 的 `extern "C" fn` 签名为准，对照 real_args/real_args_wasm 两张表。
4. **let/for 裸 Ident 绑定的字节码形态**：`[PushConst/…, StoreLocal(temp), MatchBare{slot:temp,name,dst}, Jump(t), PanicShow(死块)]`——Jump 无条件、死块按构造不可达；直线 emitter 用 MatchBare+Jump 融合特判（pc 直落 t）。
5. **`panic()` 直调的编译产物**：编译器判为未知调用目标 → `Panic("未知调用目标：panic")`；interp（AST 解释器）与 wasm 文案逐字一致——parity 断言以双侧一致为准，不要断言用户原文。
6. **buf_sizes 负 delta 回绕**（顺带修的 native 真 bug）：Panic 后不可达代码 delta 不平衡时 `as usize` 回绕 usize::MAX 污染 max → native lower.rs 改 `(d + delta).max(0)` 钳位（可达代码字节码平衡，钳位零影响）。
7. **Rust 2021 不支持 let-chains**：嵌套 match 展开（workspace 为 edition 2021）。

## 7bis. WASM 目标语义边界（待办清单挂账项的落点）

- **py FFI**：wasm 目标不可直接 dlopen Python → host import 契约（宿主注入 py 交互函数），.dyi 生成器按目标过滤；第 3 步定案。
- **绿色线程**：wasm 无栈切换 → 优先串行化降级（spawn 退化为顺序执行 + 同步 join，结构化并发四条硬保证语义不破）；JSPI 作为浏览器场景的后备选项；第 3 步写决策记录。
- **RFC-0004 附录 B 挂账核对**（map_closure 边界）：wasm 侧复用同一 helper 调用链，闭包体执行成本画像与 native 同源——第 4 步四基准实测时一并记录，不作回退判据。

## 附录 A：hello parity 实测通路（第 1 步验收）

10/10 全绿（`cargo test -p dyad-wasm --test hello`），每例对应一条复用通路：

| 测试 | 通路 |
|------|------|
| int_arithmetic_inline / int_division_semantics | Int 内联快路径（i64.div_s 截断语义与 native sdiv 一致） |
| int_neg_inline | Neg 快路径（0 - payload）+ h_neg 回退 |
| bool_const_inline | Bool 镜像整值拷贝（填充垃圾规避） |
| locals_push_store | MatchBare 融合 + Int 快路径 16B 直拷 + h_match_bare 慢路径 |
| float_slow_path_via_h_binop | h_binop host import（fb 指针换算） |
| builtin_log_and_push_const_heap | 常量池镜像 + h_push_const + h_call_builtin 双通路 |
| exit_code_passthrough | -2 协议 → status 2 → driver Exit |
| panic_message_parity | -3 协议 → driver Err（文案与 interp 逐字一致） |
| unsupported_jump_rejected_with_clear_error | 第 1 步范围守卫 |

## 决策记录（2026-11-13）

- **决定**：① WASM 后端选型 wasmtime（wasm-encoder 产模块 + Cranelift JIT，wasmi 仅 dev-dep 对照）；② 复用方案按 §2 三层拆解定案（语义层 100% 复用 helpers.rs，表示层 fb 进线性内存原样承载 Value 位布局，常量池双份）；③ 验收判据按 §5 定案（parity + 编译延迟硬门槛，加速比软指标只记录不回退）；④ 第 2/3/4 步按 §6 排期。
- **理由**：编译延迟实测 0.55ms 距红线余量 160 倍且与 native 后端共享 Cranelift 资产；复用方案让 290+ 项语义测试资产与 44 个 helper 零改动继承（第 1 步 10 项 parity 一次验证 8 条通路）；加速比受 host import 边界成本支配，不反映 lowering 质量（与 RFC-0004 附录 B 同理）。
- **反悔条件**：第 2/3 步控制流/闭包 lowering 使编译延迟逼近红线（>10ms 预警）→ 切 opt none 档；仍超 → 重评 wasmi（牺牲加速比判据）；parity 硬门槛不达标 → 回退 vm/native，WASM 降级已知限制。
