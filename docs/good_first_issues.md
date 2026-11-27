# Good First Issues（新手任务清单）

> 面向首次贡献者的真实任务，按类型分组。每项给出**落点**（代码位置）与**验收标准**。
> 领取方式：在对应 issue 下留言「认领」即可；本清单与 [待办清单](../待办清单.md) 保持同步。
> 动手前先读 [CONTRIBUTING](../CONTRIBUTING.md)（测试先行 / fmt --check / 诊断码回填三条铁律）。

## Rust 代码类

### 1. interp：开区间 range 的运行时支持

- **落点**：`crates/interp/src/interp.rs`（for 循环求值，搜「开区间」——checker 的 must 谓词 `range(0..)` 已支持无上界，仅 for 循环运行时缺失）
- **任务**：`for i in 0..n` 已支持，补 `for i in 0..:` 形态（无上界，需配合循环体 break 退出；vm 后端同步）
- **验收**：interp/vm parity 测试各 +1（正常 break 退出 + 无 break 时的诚实行为——报错或文档声明）；教程 §3.2 循环形态清单更新

### 2. interp：defer 内控制流的诚实报错

- **落点**：`crates/interp/src/interp.rs`（defer 块求值，搜「defer」——当前 defer 内 return/break 被静默忽略，记录在 interp.rs 头注释）
- **任务**：defer 块内出现控制流语句时改为显式 Panic（文案指名「defer 内不支持 {语句}」），或实现语义——二选一，先写 RFC 草案说明取舍
- **验收**：反向用例测试 +1；头注释与「已知边界」文档同步

### 3. fmt：块内空行保留

- **落点**：`crates/fmt/src/lib.rs`（注释保留机制已落地——lexer 旁路表 `Comment`，空行可复用同一机制：在旁路表加 `Blank{line}` 记录）
- **任务**：格式化时保留语句间空行（连续多空行规范为一个）
- **验收**：fmt 幂等断言（两遍零 diff）+ 空行用例测试；五示例 fmt 前后 `dyad run` 行为不变

### 4. LSP：struct/enum 字段类型补真实 span

- **落点**：`crates/check/src/checker.rs`（记录在案：struct/enum 字段类型诊断位置暂 0:0）
- **任务**：类型注解表达式补 Span，字段类型错误诊断落到真实行列
- **验收**：`crates/check/tests/` 位置断言 +1；LSP 诊断推送测试覆盖字段错误场景

### 5. checker：D0110（spawn 未 join 提示）流敏感化

- **落点**：`crates/check/src/checker.rs`（当前为流不敏感跟踪——任何非 join 引用即记逃逸不提示）
- **任务**：引入轻量 CFG，区分「spawn 后首引用即逃逸」与「条件分支内 join」；提示率提升但不误报（现有 6 项 D0110 测试不许变红）
- **验收**：新正反例各 ≥1；全量测试全绿

## 文档类（无需深入 Rust）

### 6. 教程待扩充项②：泛型 + From 专节

- **落点**：[docs/语言教程_v0.md](语言教程_v0.md) 尾部「骨架待扩充项②」
- **任务**：语言 tour 补 struct 泛型（`fn pick[T](x: T) -> T` 已支持，见 `crates/check/tests/generics.rs` 用例）与 `?` 跨错误类型 From 转换专节（参考 §6.3 的 `impl From[String] for Status` 实例）
- **验收**：全部片段 `dyad run` 实测通过，输出原文贴进教程

### 7. 教程待扩充项④：并发章任务树观测

- **落点**：[docs/语言教程_v0.md](语言教程_v0.md) §5；`spawn` 命名（`crates/syntax/tests/spawn_named.rs`）与观测 API 已有测试可参照
- **任务**：spawn 命名 + `task.status()` + `concurrent.dump()` 三件套的教程化
- **验收**：同上，双后端（interp/vm）实测

### 8. 教程待扩充项⑤：常见诊断码速查表

- **落点**：[docs/语言教程_v0.md](语言教程_v0.md) 终章
- **任务**：「新手高频诊断码 → 修法」速查（D0101/D0102/D0108/D0112/D0113），从 [诊断码表](诊断码表.md) 精炼为教程语境的速查卡片
- **验收**：每条修法附最小正反例代码

### 9. VS Code 插件：内建方法补全

- **落点**：`editors/vscode/` + `crates/lsp/src/lib.rs`（已有悬停/跳转，无补全）
- **任务**：接收者类型已知时补全内建方法（数据源 `crates/syntax/std.dyi` 契约）
- **验收**：LSP completion 单测 +1（String/List 接收者各一组）

## 工具链类

### ~~10. CI 工作流~~ ✅ 已销号（2026-11-27 落地）

- **落点**：`.github/workflows/ci.yml` ✅
- **任务**：PR 触发 `cargo fmt --check` + `cargo test --workspace` + `dyad fmt examples --check`（示例规范格式）✅（dyad fmt 暂只支持单文件，CI 以循环遍历实现，目录支持留作后续 CLI 扩展）
- **验收**：CI 绿；CONTRIBUTING「提交规范」节挂上 CI 徽章 ✅（徽章仓库地址为 `<org>` 占位，仓库公开时替换）

---

**认领后遇到文档与实现不符**：以实测为准，在 issue 里指出，文档回填同样是贡献的一部分。
