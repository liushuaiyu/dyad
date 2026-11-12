# Phase 3 检查点验收 v0（2026-11-12）

> 路线图 §三：Phase 3 检查点 = 「FastAPI 等价示例（demo_api）性能与部署体验达标」。
> 本文档记录判据、实测数据与结论。数据采集环境：Windows / debug 构建 / PowerShell Measure-Command 中位数。

## 1. 性能判据与实测

**判据**：VM 后端端到端（进程启动+解析+编译+执行）不劣于解释器；指令级执行相对解释器加速比 ≥1.1x
（决策 #17 复评判据的姊妹条件：加速不足 3x 不立项 Cranelift，但 VM 相对解释器必须有正收益才值得维护双后端）。

| 指标 | interp | vm | 结论 |
|------|--------|-----|------|
| demo_api 端到端中位数（20 次，含进程启动） | 51.4 ms | 44.0 ms | **vm 快 14%** ✅ |
| 指令级基准（crates/vm/tests/bench.rs，release） | 基线 | loop_sum 2.14x / fib(20) 1.14x / map_closure 1.10x / 插值 1.15x | 全部 ≥1.10x ✅ |
| 解释循环开销占比（决策 #17 判据） | — | >30% | 触发 Cranelift 评估项，Phase 4 前评估（收益≥3x 才立项） |

**结论：性能达标。** 小程序端到端已被编译开销摊薄后仍正收益；VM 开销占比判据继续挂在决策 #17。

## 2. 部署体验判据与实测

**判据**（对照路线图「部署体验」）：
1. manifest 项目全流程可用：`dyad new → add → build → run` 单命令闭环
2. 构建开销可忽略：单命令 build + run 在百毫秒级
3. 依赖解析错误可诊断：E_* 码消息清晰（docs/包管理_v0.md §7）

**实测**（crates/cli/tests/pkg.rs 10 项进程级集成测试，总耗时 0.6s，单命令均在百毫秒内）：

- ✅ registry 依赖 build/run + 锁文件钉版本（新版本出现不升级、锁内容不重写）
- ✅ 双后端 run 一致（interp/vm 输出逐字一致）
- ✅ path 依赖、git 依赖（本地仓库 clone→缓存）端到端
- ✅ `dyad new`/`dyad add` 骨架与依赖追加；重复 add 报「已存在」
- ✅ E_USE_ITEM（use 条目缺失/包未声明）、E_MISSING、E_DUP 均给出可操作消息
- ✅ 无 manifest 目录保持单文件行为不变（向后兼容）

**结论：部署体验达标。** v0 限制见 docs/包管理_v0.md §8（无发布命令、无哈希校验、features 不支持）。

## 3. Phase 3 收尾状态

| 项 | 状态 |
|----|------|
| 字节码 VM（RFC-0002、compiler、调度器、parity、bench） | ✅ |
| PyO3 FFI（.dyi 生成器/三端接入/示例 2 双后端跑通） | ✅ |
| checker 收紧（D0102 销号 + Result 严格检查） | ✅ |
| 决策 #6 内存管理定案（RFC-0003 方案 C） | ✅ |
| 包管理（manifest/锁/semver/registry/git 过渡） | ✅（本文件） |
| Phase 3 检查点 | ✅（本文件） |

Phase 3 全部主线项闭环，下一步进入 Phase 4（WASM/Cranelift 评估、内存周期收集器评估）或按待办清单长线项推进。
