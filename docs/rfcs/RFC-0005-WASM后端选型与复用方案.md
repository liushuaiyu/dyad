# RFC-0005：WASM 后端选型与复用方案

**状态：定案（2026-11-13）。** 选型 wasmtime（JIT 编译，与 Cranelift native 后端同引擎）；复用 native 值模型运行时的三层拆解定案。**第 1~4 步全部完成（2026-11-20 收口，Linux / rustc 1.100.0）：parity 36 项 + CLI 验收 9 项全绿，release 编译延迟 4.2ms（红线余量 ~24 倍）；第 3 步 defer/spawn/py FFI 桥接（§7bis 串行化降级 + host 注入契约）；第 4 步四基准补测（附录 D：loop_sum 8.4x / fib 1.0x / map_closure 0.86x / interpolation 3.2x，调用密集边界实证）+ 部署示例（附录 D：最小 embedder 宿主，浏览器形态挂账 Phase 3）；Phase 3 生态两步渐进直调闭环（附录 D bis：Call 直调 fib 10.15x；附录 D ter：闭包/方法 shim 重入 wasm，map_closure 0.86x→1.68x，全后端 parity 零放宽）。**

| 项 | 内容 |
|----|------|
| 提出 | 2026-11-13（Cranelift native MVP 验收闭环后，按 RFC-0004 排期接续） |
| 背景 | 待办清单 WASM 后端五项挂账；决策 #17（不引入 LLVM）约束编译通路；RFC-0004 附录 B 挂账「WASM 阶段复用 native 值模型设计时一并检查 map_closure 边界」 |
| 关联 | 决策 #17、[RFC-0004](RFC-0004-Cranelift收益评估与周期兜底.md)、[待办清单](../../待办清单.md)、[emitter.rs](../../crates/wasm/src/emitter.rs)、[lib.rs](../../crates/wasm/src/lib.rs)、[hello.rs](../../crates/wasm/tests/hello.rs)、[parity.rs](../../crates/wasm/tests/parity.rs)、[latency.rs](../../crates/wasm/tests/latency.rs)、[wasm_backend.rs](../../crates/cli/tests/wasm_backend.rs) |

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
| 2 | 结构化控制流 lowering（loop 重入块法：Jump/JumpIfFalse/循环/MatchBare 全形态）+ 核心子集（struct/enum/闭包调用） | ✅ 完成（2026-11-20：跳转全形态经 `block $G_t` 阶梯 + `loop $dispatch` br_if 比较阶梯分发（br_table 语义为标签索引非匹配值，不可用——for_loop_parity 死循环根因）；核心子集全落地 + 三端 parity 22 项全绿） |
| 3 | 全指令覆盖 + defer/spawn/FFI 桥接：绿色线程 wasm 适配（无栈切换 → 串行化降级或 JSPI，结构化并发四条硬保证语义不破，写决策记录）；py FFI → host import 契约（.dyi 按目标过滤） | ✅ 完成（2026-11-20：defer 桥接 = RegisterDefer → h_register_defer（rt.defer_stack，fb 地址标识帧归属），正常返回 defer 展开已内联于 h_ret/h_ret_err，异常路径（-1/-2/-3）补 h_ret_err/h_abort_frame 收尾逐点对齐 native blk_err/blk_exit/blk_panic；defer 体经 rt.fptrs → wasm_fn_shim defer 分支（全量槽位快照 + 写回 + 错误吞没，VM 新增 exec_defer_frame_now）；spawn/join = SpawnSeq/SpawnCall → h_spawn_seq/h_spawn_call 复用 VM 调度器（**串行化降级定案**，§7bis）；py FFI = PushPy/CallPy/AsPy → h_push_py/h_call_py/h_as_py（真实调用/异常 err 侧/导入失败三端 parity 逐字一致，**host 注入契约定案**，§7bis）；parity 22→36 项全绿，过程修 interp defer 块作用域真 bug（坑 11）） |
| 4 | 四基准实测（加速比记附录）+ `dyad build --target wasm` CLI 集成 + 部署示例（浏览器/WASI demo）+ 文档回填 | ✅ 完成（CLI 集成 2026-11-20：`dyad build [dir] --target wasm` 产出 `<入口名>.wasm` + `dyad run --backend wasm` 接入 --backend 校验（vm\|interp\|native\|wasm）；四基准补测 + 部署示例 2026-11-20 收口：crates/wasm/tests/bench.rs 实测记附录 D（软指标口径 §5），部署示例 = 最小 embedder 宿主 + examples/deploy_wasm 样例（附录 D，浏览器形态挂账 Phase 3）；顺带修 CLI 契约提示硬编码 36→实际 helper 数） |

第 1 步已覆盖的复用通路验证（hello.rs 10 项）：Int 内联算术 / h_binop 慢路径（Float）/ 常量池镜像 + h_push_const / h_call_builtin（log.info）/ h_neg / exit 透传（-2 协议）/ panic 文案（-3 协议）/ Bool 镜像拷贝 / let 绑定 MatchBare 融合 / 范围守卫（Jump 明确报错）。

## 7. 踩坑记录（第 2/3 步 emitter 演进必读）

1. **spec 校验 unreachable 不跨块传播**：`block {return} end` 或 `if{return}else{return} end` 之后的代码按「可达、栈=块结果类型」验证（wasmparser visit_end/pop_ctrl 源码证实，wasmi/wasmtime 行为一致）——此类模式后必须补 `unreachable` 指令（运行时永不执行）才能通过函数 End 校验。
2. **wasm 内存 store 栈序**：`i64.store` 要求 `[addr, value]`——addr 先入栈，value 后入栈（与 x86 反序）。
3. **helper 签名逐一核对**：`h_match_bare(rt, fb, src, name_c, dst)` **不接收 sp**（只收静态槽下标）；emitter call_helper 统一压 sp 导致栈残留 → 函数 End 报「values remaining on stack」。新增 helper 接入时以 helpers.rs 的 `extern "C" fn` 签名为准，对照 real_args/real_args_wasm 两张表。
4. **let/for 裸 Ident 绑定的字节码形态**：`[PushConst/…, StoreLocal(temp), MatchBare{slot:temp,name,dst}, Jump(t), PanicShow(死块)]`——Jump 无条件、死块按构造不可达；直线 emitter 用 MatchBare+Jump 融合特判（pc 直落 t）。
5. **`panic()` 直调的编译产物**：编译器判为未知调用目标 → `Panic("未知调用目标：panic")`；interp（AST 解释器）与 wasm 文案逐字一致——parity 断言以双侧一致为准，不要断言用户原文。
6. **buf_sizes 负 delta 回绕**（顺带修的 native 真 bug）：Panic 后不可达代码 delta 不平衡时 `as usize` 回绕 usize::MAX 污染 max → native lower.rs 改 `(d + delta).max(0)` 钳位（可达代码字节码平衡，钳位零影响）。
7. **Rust 2021 不支持 let-chains**：嵌套 match 展开（workspace 为 edition 2021）。
8. **Cmp 序比较快路径不能用 f64 转换**：栈上 `[a, b]`（b 顶）连打两条 `f64.convert_i64_s`，第一条已把栈顶变成 f64，第二条报 `expected i64, found f64`——且 Int 序比较语义本就是 i64 有符号比较（native apply_binop 同源），直接用 `i64.lt_s` 系列（wasm-encoder 变体名带 `_S` 后缀）。另注意 wasm store 栈序 `[addr, value]`（坑 2）：比较结果 i32 先 `i64.extend_i32_u` 借 res 局部中转，再 `store_addr(a, 8, LocalGet(res))` 按 addr-先 value-后 收口。
9. **wasm 混合模式的闭包 shim 参数错位**（VM 真 bug）：native 侧所有 code object 都是真 JIT 函数，`exec_frame_now` 只服务 impl 方法（无捕获，args 从 slot 0 起正确）；wasm 侧**所有**调用经 `wasm_fn_shim → exec_frame_now`，而闭包槽位布局是 `[captures..., params...]`——args 压到 slot 0 导致参数读成 Unit（parity 抓到：闭包内 `+` 报「不支持的 +：() 与 37」）。修复：Vm 新增 `exec_closure_frame_now`（call_buf 已写入全量 locals，直接按槽位压帧，对齐 call_value_push 的 Closure 路径），wasm_fn_shim 按有无捕获分流。
10. **ABORT_FRAME 是 4 参 helper**（wasm 侧 3 参 fb/sp/mark）：abort_return 收尾若不压 mark 占位 → 「expected i64 but nothing on stack」校验失败。同坑 3——新 helper 接入以 helpers.rs `extern "C" fn` 签名为准（h_abort_frame(rt, fb, sp, mark)，mark 不被读取）。
11. **interp defer 块作用域真 bug**（wasm 第 3 步 parity 抓到）：eval_block 成功路径先弹块作用域，而 defer 在 call_fn_def 边界求值——defer 体引用函数体局部变量（如 `defer log.info("x={x}")`）查名失败且被 `let _ =` **静默吞掉**（无 log、无报错）；native/VM 共享槽位语义下正常可见。修复：函数体作用域改手动管理（`eval_stmts_and_tail` 不推弹层，call_fn_def 在 defer 循环后才弹）——defer 求值时块内绑定仍可见，对齐 VM/native。已知残余限制：嵌套块（if/for）内 let 的 defer 引用仍会被吞（块弹出早于函数边界），VM/native 无此限制；defer 通常引用参数或体级绑定，先记录不深修。

## 7bis. WASM 目标语义边界（待办清单挂账项的落点）

- **py FFI（✅ 2026-11-20 定案，第 3 步）**：采用「host import 直连」契约——PushPy/CallPy/AsPy 三条指令 emit 为 h_push_py/h_call_py/h_as_py host import，py 交互（pyo3 进程内桥接，dyad_interp::py）由宿主侧 VM 语义层统一承接，wasm 侧零 py 代码、无需另行注入交互函数。实测三端 parity：真实调用（`use py.json` + `json.dumps`）、Python 异常 → Err(PyError) 沿 err 侧返回（protocol -1 → h_ret_err 边界收尾）、导入失败文案逐字一致。.dyi 按目标过滤（决策 #10）：**✅ 2026-11-24 落地「警告仍产出」**——`dyad build --target wasm` 遇 `use py.*` 产出 .wasm 但提示产物经 host import 依赖宿主 py 环境、不可独立运行（CLI 验收 9→10 项，见附录 D bis）。
- **绿色线程（✅ 2026-11-20 定案，第 3 步）**：**串行化降级**——SpawnSeq/SpawnCall → h_spawn_seq/h_spawn_call 复用 VM 调度器（Pending 任务 + join/join_timeout 步数时钟 + 遗留收尾 join_leftover_tasks 全走 VM），wasm 侧零调度代码、无需栈切换/JSPI；结构化并发四条硬保证语义不破（未 join 遗留任务在边界收尾跑完/报错，wasm 经 h_ret/h_abort_frame 同一 helper）。JSPI 作为浏览器场景后备选项保留，触发条件：未来 spawn 出现真实阻塞 I/O 需求且串行化降级可感知（Call 直调 + 闭包/方法 shim 重入 wasm 后混合模式残余面收窄为内建调用 + 一次绑定往返，后备形态不变、再评估门槛已解锁，见附录 D bis / D ter）。对照口径：interp v0 spawn 为顺序语义（任务体即刻执行、无 Elapsed 路径），调度类语义（join_timeout Elapsed / 遗留任务 panic）用 vm/wasm 两端对照（parity_vm_wasm），三端对照保留纯 spawn/join。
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

## 附录 B：第 2 步 + CLI 集成实测（2026-11-20，Linux / rustc 1.100.0）

复现：`cargo test -p dyad-wasm --test latency -- --nocapture`（代表程序：fib 递归 + struct + 闭包 map + for-range + 插值，8 个 code object / 36 helper import）：

| 项 | debug | release | 说明 |
|---|---:|---:|------|
| parse | 108 µs | — | 语义层（前端不变，RFC-0004 基线一致） |
| 字节码编译 | 71 µs | — | dyad-compiler 两遍编译 |
| wasm emit | 298 µs | **73 µs** | 字节码 → wasm 模块字节 |
| emit + wasmtime JIT 装配 | 47 ms | **4.2 ms** | WasmBackend::new 全口径；模块自第 1 步膨胀（8→36 helper、全控制流阶梯块） |

**编译延迟红线核对（判据②）**：release 全程（字节码编译 + 装配）≈ 4.3ms < 100ms，余量 ~24 倍 ✅；debug 47ms 亦达标（<10ms 预警线仅 release 口径触发，未触发）。模块膨胀 10 倍余量推断成立，无需 opt none 兜底档。

**parity 硬门槛核对（判据①）**：

- 三端 parity（[parity.rs](../../crates/wasm/tests/parity.rs)）22 项全绿：interp/vm/wasm 同源码结果 + logs 逐字一致，panic 文案逐字一致。覆盖：Int 序比较全 6 形态（快路径，含负数）/ Float 慢路径 / 递归 / 闭包捕获与调用 / 内建方法 + impl 方法 / struct 字段读写 / 列表下标读写 / enum match 穷尽 / `?` 传播 / guard / for-range 与元组模式 zip / 插值 / exit / Uncaught / panic 文案 / 短路 or-and。
- CLI 进程级验收（[wasm_backend.rs](../../crates/cli/tests/wasm_backend.rs)）9 项全绿：四后端（interp/vm/native/wasm）stdout+退出码逐字对照、exit(7) 透传、未捕获 Err、panic 文案、defer/spawn 明确拒绝文案、`build --target wasm` 产物（wasm 魔数 + 宿主契约提示 + 产物可回装运行）、`--target` 用法错误、缺 dyad.toml 拒绝。
- 第 2 步过程修复 3 个真 bug：①Cmp 序比较快路径 f64 转换序错误（坑 8）②比较结果写回违反 store 栈序——校验可过但把值写到「地址=比较结果」处，静默踩常量镜像（坑 8）③闭包 shim 参数错位（坑 9，VM 侧补 `exec_closure_frame_now`）。①②为既有 12 项测试未覆盖的盲区（无序比较用例），parity 22 项补齐。

## 附录 C：第 3 步桥接实测（2026-11-20，Linux / rustc 1.100.0）

复现：`cargo test -p dyad-wasm --test parity`（36 项全绿）+ `cargo test -p dyad-cli --test wasm_backend`（9 项全绿）+ 全 workspace 回归（唯一失败 = 既有 dyad-pkg path_dep_locates 挂账）。

**桥接落点对照**（emitter.rs USED 36→43 helper，lib.rs real_args_wasm 同步）：

| 语义 | 指令 | emit 落点 | 收尾路径 |
|------|------|----------|----------|
| defer 注册 | RegisterDefer | h_register_defer（无栈效应） | h_ret/h_ret_err 正常边界已内联展开；panic/exit 经 h_abort_frame |
| defer 体执行 | — | rt.fptrs → wasm_fn_shim defer 分支 | VM exec_defer_frame_now：全量槽位快照 + 写回（共享槽位可见性）+ 错误吞没 + 嵌套 defers LIFO |
| 异常收尾 | -1/-2/-3 协议 | protocol/gen_branch 补 h_ret_err（err 侧边界）/h_abort_frame（Exit/Panic） | 逐点对齐 native blk_err/blk_exit/blk_panic；defer 内控制流/错误一律吞没 |
| spawn/join | SpawnSeq/SpawnCall | h_spawn_seq/h_spawn_call | VM 调度器复用（串行化降级，§7bis）；join 经 CALL_METHOD → vm.call_method |
| py FFI | PushPy/CallPy/AsPy | h_push_py/h_call_py/h_as_py | 宿主侧 pyo3 承接；异常 → Err(PyError) err 侧 → protocol -1 |

**parity 新增 14 项**（22→36）：

- defer 七项：主帧 LIFO 序 / 被调帧跨帧序 / 边界求值（共享槽位读，注册后修改可见）/ 堆值方法调用写可见（`defer xs.push(4)`）/ panic 路径收尾（logs + 文案三端一致）/ exit 路径收尾（Exit(7) 透传 + defer 先跑）/ 全指令 emit 接入。
- spawn/join 四项：SpawnCall+join / SpawnSeq 闭包任务 / join err 侧（Result 原样呈现，三端一致）/ join_timeout Elapsed + 未 join 遗留任务 panic（vm/wasm 两端——interp v0 顺序语义无 Elapsed，对照口径见 §7bis）。
- py FFI 三项：`use py.json` 真实调用（json.dumps）/ Python 异常 err 侧 → Uncaught（JSONDecodeError 文案一致）/ 导入失败三端同文案。
- 过程修复：interp defer 块作用域真 bug（坑 11——defer 引用块内局部变量被静默吞掉，函数体作用域改手动管理对齐 VM/native）；CLI 边界测试「尚未支持」拒绝文案随桥接完成改为 defer/spawn/py 正向 parity（9 项维持全绿）。

## 附录 D：第 4 步四基准 + 部署示例实测（2026-11-20，Linux / rustc 1.100.0）

**四基准加速比**（软指标，§5 定案：只记录不回退）。复现：`cargo test --release -p dyad-wasm --test bench -- --ignored --nocapture`（[bench.rs](../../crates/wasm/tests/bench.rs)；程序集与 RFC-0004 附录 A / crates/native/tests/bench.rs 逐字一致；口径 = 编译一次纯执行计时，VM 每轮新建、wasm 复用后端 logs 清空，VM_RUNS=5 / WASM_RUNS=50 取最小；两轮复跑值稳定，下表记区间）：

| 基准 | vm(µs) | wasm(µs) | 加速比 | 编译(ms) | 对照 native（RFC-0004 附录 A） |
|---|---:|---:|---:|---:|---|
| loop_sum（5 万次循环累加+整除） | 5185~5214 | 613~627 | **8.3~8.5x** | 2.2~2.9 | 6.19x |
| fib(20)（递归 ~2.2 万次调用） | 5702~5798 | 5580~5639 | **1.0x** | 2.0~2.1 | 3.28x |
| map_closure（2000 轮 × 8 元素闭包映射） | 7284~7442 | 8572~8632 | **0.86x（慢于 vm）** | 3.2~3.3 | 1.70x |
| interpolation（3000 轮字符串插值） | 917~937 | 279~304 | **3.0~3.4x** | 2.4~2.5 | 4.77x |

- **判据②核对**：四基准编译延迟 2.0~3.3ms，全部 <100ms ✅。
- **边界归因**（与 RFC-0004 附录 B 同理，不作回退判据）：混合模式下所有 Call（h_call/h_call_value/h_call_method）与闭包体执行均经 host import 往返 → VM 解释（§2 复用方案定案）——无调用/低调用的 loop_sum、interpolation 吃满 wasm 直线/控制流收益（3~8.5x），调用密集的 fib 归零（host 往返成本 ≈ VM 解释本身）、map_closure 倒挂（每元素闭包体执行叠加往返）。改善路径 = Call 全 wasm 化（需把 rt.vm 调度器/call_buf 语义 wasm 化，规模远超 MVP），挂 Phase 3 生态。

**部署示例**（浏览器/WASI demo 落点定案）：

- 形态：**最小 embedder 宿主**（wasmtime 边缘/服务端）——[deploy_embedder.rs](../../crates/wasm/examples/deploy_embedder.rs) + 样例工程 [examples/deploy_wasm](../../examples/deploy_wasm/)（app.dyad：纯计算 + 内建 log + defer 收尾，最小部署面）。三段演示：①产物（emit_module 与 `dyad build --target wasm` 同一确定性函数，磁盘产物 7154B 逐字节一致）②契约（43 个 "dyad" host import 清单 + memory 导出 + 常量池镜像 15 条×80B + 主帧偏移 1200）③装载（wasmtime JIT 执行，logs 与 defer LIFO 序、退出码、返回值与 vm/interp 三端一致）。
- 复现：`dyad build examples/deploy_wasm --target wasm` → `cargo run --release -p dyad-wasm --example deploy_embedder`（可选参数：工程目录）。
- **浏览器形态挂账 Phase 3 生态**：JS 侧宿主需实现 43 个 host import（值模型语义 + 内建全量）——等价于 JS 重写 VM，MVP 不可行；且 Call 混合模式需宿主持有字节码 prog，纯 .wasm 独立装载待 Call 全 wasm 化后开放（同改善路径）。当前部署单元口径 = 源码 + Dyad 运行时宿主；.wasm 产物 + host import 契约已就位，JSPI 后备选项见 §7bis。
- 过程修复：CLI 契约提示硬编码「36 个」host import 过期（第 3 步后 43 个），改为 emitted.used_helpers.len() 实际值。

## 附录 D bis：Phase 3 生态第一步——Call 直调 wasm 化 + .dyi 按目标过滤（2026-11-24）

附录 D 边界归因的改善路径（Call 全 wasm 化）以**渐进直调**形态落地第一步：

- **直调定案**：静态已知 code object 的 `Instr::Call{code, argc}` emit 为「线性内存帧栈直调」——$frame_sp 全局 bump 分配（4MB 预分配，run 期间不得 growth 以免 RtState.mem_base 悬空；溢出守卫转 Panic 文案，常量池尾部追加）→ 被调帧 memory.fill 清零（[np..nl) 局部槽）+ 实参 memory.copy 整块 → **h_direct_pre**（host 侧 rt.ret/rt.cur_idx 经新增 Rt.ret_stack 保存恢复；arity 由 checker D0101 保证，直调不再运行时校验）→ `call $dyad_fn_{code}`（被调函数体全程 wasm 执行，跳过 host import 往返与 VM 解释）→ h_direct_post 恢复 → status 分派（0/1=Ok、2=Exit、3=Panic → abort 收尾）。CallIndirect（闭包）/CallMethod（方法分派）/内建仍走 helper → wasm_fn_shim → VM 解释（混合模式残余）。
- **过程修复两个 lowering 真 bug**（36 项 parity 全绿后收口）：① Call lowering 的 memory.copy src 地址漏一次 I32Add——fb 与 (sp−argc×VSZ) 未合并成单项，实际执行 `dst=fb, src=0`（把镜像 slot0 拷进调用方 fb+0，被调帧参数全零读成 Unit；WAT offset 对照定位，补第二次 I32Add）；② RetErr 误用 h_ret_err——该 helper 读 `*rt.ret`（仅服务 protocol -1「helper 已写 *rt.ret」的 blk_err 收尾），栈式帧下 *rt.ret 是调用方落点槽、读到残留值（`match double(-1)` 报「match 无匹配分支：-1」）；对齐 native lower.rs 改 h_ret（读栈顶 fb[sp−VSZ]）+ 返回 status 1（err 侧边界，call_buf/直调分派对 0/1 同为值语义）。
- **bench 复测**（同口径同程序集，对照附录 D 混合模式基线；VM_RUNS=5/WASM_RUNS=50 最小值单轮）：

| 基准 | vm(µs) | wasm(µs) | 加速比 | 对照 2026-11-20 混合模式 |
|---|---:|---:|---:|---|
| loop_sum | 4833 | 622 | **7.77x** | 8.3~8.5x 持平（无调用路径不变） |
| fib(20)（~2.2 万次递归调用） | 5479 | 540 | **10.15x** | 1.0x → 10x（直调收益主场景） |
| map_closure（2000 轮 × 8 元素闭包映射） | 7564 | 8449 | **0.90x** | 0.86x 持平（闭包仍走 shim→VM） |
| interpolation | 876 | 280 | **3.13x** | 3.0~3.4x 持平 |

- 判据②：编译延迟 ~2.4ms < 100ms ✅。框架回归：全 workspace 68 套件 574 项 0 失败（parity 36 全绿、CLI wasm_backend 10 项）。
- **.dyi 按目标过滤（决策 #10 拍板「警告仍产出」）**：`dyad build --target wasm` 扫描 `use py.*`，产出 .wasm 但提示「产物经 host import（PushPy/CallPy/AsPy）依赖宿主 py 环境，不可独立运行」——对齐 hint 级诊断不拦 wasm 产出的口径，测试 wasm_backend 9→10 项。
- **浏览器 JS 宿主挂账维持**：直调化后静态 Call 不再依赖宿主持有字节码（被调函数体已进 .wasm），但闭包/方法/内建仍需 host import——JS 宿主仍等价于重写 VM，触发条件不变（待闭包/方法 wasm 化或 JSPI 成熟，§7bis）。

## 附录 D ter：Phase 3 生态第二步——闭包/方法 wasm 化（2026-11-25）

D bis 挂账项「待闭包/方法 wasm 化或 JSPI 成熟」以 **shim 重入 wasm** 形态落地，附录 D 边界归因（map_closure 倒挂）就此闭环：

- **定案**：[wasm_fn_shim](../../crates/wasm/src/lib.rs) 非 defer 分支从「交 VM 解释」改为**重入 wasm 执行**——call_buf 按 bind_call 语义写好全量 locals 后，shim 将 locals 整块拷进线性内存帧栈（$frame_sp 与 Call 直调共用同一帧栈：指针存镜像区末尾 8B 槽位，wasm 与 host 直读写；溢出守卫文案同源）→ `TypedFunc<i32, i32>` 调 `$dyad_fn_{cur_idx}`，status 协议与 main/直调一致。CallIndirect（h_call_value → bind_call → call_buf → shim）与 CallMethod（h_call_method → vm.call_method → `MethodOut::Frame(idx, args)` → call_buf → shim）的被调函数体**全程 wasm 执行**——残余 host 边界收窄为一次绑定/分派往返 + 内建调用；defer 体维持共享槽位快照分支（对齐 native run_defers 可见性语义，勿动）。
- **三项热路径优化**：① 帧栈指针从 wasmtime Global 改为线性内存镜像区末尾槽位（免 Global API 每次读写的 store 屏障，bump/回收×2 ≈ 每调用省 ~50ns×3）；② 全 code object 预提取 `TypedFunc` 句柄表（`Box::leak` 落位 WasmRt，免每调用 Val 装箱）；③ h_call_method map 快路径内联闭包绑定（共享池 nnames==0 且方法名 map、argc==1 且 recv=List/arg=VmClosure 时跳过 vm.bind_call 分支树，直接 arity 检查 + captures.clone() + call_buf——map 每元素省一次完整分派）。
- **过程修复 lowering 真 bug（SIGSEGV）**：`store_frame_sp` 的 i32.store 把 `I32Const(meta_off)` 压在已计算的 fsp 值**之后**，而 wasm store 弹栈序是 value 先、address 后（坑 2 同源）→ 运行时变成 `mem[fsp] = meta_off`：bump 写坏镜像区真槽位、帧回收读到陈旧 fsp 再写错位 → **4 字节 store 恰好覆盖 h_ret 刚写入的闭包 tag** → 下一条 MatchBare clone 出 tag=400 的假值解引用崩溃。魔法数实验定位（被覆盖字 word20 = `0xC0FFEE11_00000190`：高 4B 魔法完好、低 4B 被 400 覆盖，锁死 4 字节 store 窗口）。修复：值经 TMP_LOCAL 局部中转、address 常量先压。**教训**：主帧直调 case 侥幸通过（垃圾落在未读槽位），闭包返回后继续执行才暴露——直调帧栈是跨指令的长生命周期状态，单指令级 lowering 验证不足，必须覆盖「直调返回 → 调用方继续」的完整链路（parity case2 于此抓到）。
- **bench 复测**（同口径同程序集，对照附录 D bis 单轮数据；VM_RUNS=5/WASM_RUNS=50 最小值单轮，跨次运行有抖动）：

| 基准 | vm(µs) | wasm(µs) | 加速比 | 对照 D bis（Call 直调后） |
|---|---:|---:|---:|---|
| loop_sum | 4825 | 766 | **6.30x** | 7.77x（无调用路径，抖动范围持平） |
| fib(20)（~2.2 万次递归调用） | 5644 | 658 | **8.58x** | 10.15x（抖动范围持平） |
| map_closure（2000 轮 × 8 元素闭包映射） | 7366 | 4385 | **1.68x** | **0.90x → 1.68x（本次收益主场景，附录 D 倒挂 0.86x 彻底反转）** |
| interpolation | 980 | 389 | **2.52x** | 3.13x（抖动范围持平） |

- 判据②：编译延迟 2.4~3.1ms < 100ms ✅。回归：dyad-wasm parity 36 全绿、全 workspace **68 套件 574 项 0 失败**。
- **残余面与 JS 宿主挂账更新**：内建调用 + 每次闭包/方法调用一次绑定往返（host 边界）为混合模式残余。JS 宿主的核心成本（值模型 + 内建全量 host import ≈ 重写 VM）未因本次消除，挂账触发条件维持 §7bis；但「闭包/方法 wasm 化」已达成，JSPI 后备与浏览器形态的再评估门槛就此解锁（§7bis 绿色线程行同步更新）。

## 决策记录（2026-11-13）

- **决定**：① WASM 后端选型 wasmtime（wasm-encoder 产模块 + Cranelift JIT，wasmi 仅 dev-dep 对照）；② 复用方案按 §2 三层拆解定案（语义层 100% 复用 helpers.rs，表示层 fb 进线性内存原样承载 Value 位布局，常量池双份）；③ 验收判据按 §5 定案（parity + 编译延迟硬门槛，加速比软指标只记录不回退）；④ 第 2/3/4 步按 §6 排期。
- **理由**：编译延迟实测 0.55ms 距红线余量 160 倍且与 native 后端共享 Cranelift 资产；复用方案让 290+ 项语义测试资产与 44 个 helper 零改动继承（第 1 步 10 项 parity 一次验证 8 条通路）；加速比受 host import 边界成本支配，不反映 lowering 质量（与 RFC-0004 附录 B 同理）。
- **反悔条件**：第 2/3 步控制流/闭包 lowering 使编译延迟逼近红线（>10ms 预警）→ 切 opt none 档；仍超 → 重评 wasmi（牺牲加速比判据）；parity 硬门槛不达标 → 回退 vm/native，WASM 降级已知限制。

**决策记录（2026-11-20，第 4 步收口）**：

- **决定**：① 四基准补测落 crates/wasm/tests/bench.rs（与 native bench 同程序集同口径），数据记附录 D，软指标不断言（§5）；② 部署示例按最可行路径落地 = 最小 embedder 宿主（wasmtime），浏览器形态挂账 Phase 3（触发条件：Call 全 wasm 化后 JS 宿主可按 host import 契约独立装载）。
- **理由**：① 无调用/低调用基准（loop_sum 8.4x、interpolation 3.2x）证实 wasm 直线路径质量，fib/map_closure 的归零/倒挂是混合模式 host 边界的预期结果（§2 复用方案换来的 290+ 项测试资产零改动继承），不构成回退信号；② 浏览器 demo 需 JS 实现 43 个 host import（等价重写 VM），投入产出远劣于 embedder 形态——契约已由 `dyad build` 提示与附录 D ②固定，挂账可随时接续。

**决策记录（2026-11-24，Phase 3 生态第一步）**：

- **决定**：① Call 全 wasm 化按**渐进直调**落地第一步——静态已知 code object 的 Call emit 为线性内存帧栈直调（h_direct_pre/post + Rt.ret_stack 保存恢复），闭包/方法/内建维持混合模式；② .dyi 按目标过滤（决策 #10）定案「警告仍产出」；③ 浏览器 JS 宿主与 JSPI 后备维持挂账（触发条件不变，残余面收窄为闭包/方法/内建）。
- **理由**：① 直调使 fib(20) 从 1.0x 跃升 10.15x（递归调用密集正是附录 D 归因的收益主场景），而全量 wasm 化 rt.vm 调度器规模远超单步——渐进形态用最小改动吃到主要收益且 36 项 parity 零放宽；② .dyi 裁剪会让同一源码在不同 target 语义分叉（wasm 后端 py FFI 本就经 host import 三端 parity 一致），警告不阻断对齐 hint 级诊断口径；③ JS 宿主的核心成本（43 个 host import ≈ 重写 VM）未因直调消除，触发条件待闭包/方法 wasm 化或 JSPI 成熟再评。

**决策记录（2026-11-25，Phase 3 生态第二步）**：

- **决定**：① 闭包/方法 wasm 化按 **shim 重入 wasm** 落地——wasm_fn_shim 非 defer 分支经线性内存帧栈 + TypedFunc 重入 `$dyad_fn`，CallIndirect/CallMethod 被调函数体全程 wasm 执行；绑定/分派语义维持 vm.bind_call/vm.call_method 单一来源（不 wasm 化调度器），defer 体共享槽位快照分支不变；② 帧栈指针下沉线性内存镜像槽位（免 wasmtime Global API）+ TypedFunc 句柄表预提取 + h_call_method map 快路径内联闭包绑定；③ 浏览器 JS 宿主触发条件「待闭包/方法 wasm 化或 JSPI 成熟」前者已达成——JSPI 后备与浏览器形态解锁再评估，但 JS 宿主核心成本（值模型 + 内建全量）未变，挂账不主动启动。
- **理由**：① 重入 wasm 复用 Call 直调的帧栈/协议资产（增量仅 shim 拷贝 + 调用 ~60 行），map_closure 0.90x→1.68x 证实绑定往返一次的边界成本已被 wasm 体执行收益覆盖，且 574 项回归零放宽（含 defer/spawn/py FFI 全语义面）；② 三项优化针对 shim 热路径实测占比最高的三段开销（Global API 屏障 / Val 装箱 / bind_call 分派树），map 快路径以 helper 内联换取每元素一次分派的消除，语义仍以 vm.bind_call 为单一来源（非快路径形态走原分支）；③ store_frame_sp 操作数序 SIGSEGV 证明直调帧栈 lowering 需覆盖「直调返回 → 调用方继续」完整链路（已由 parity case2 固化），风险面收敛。
