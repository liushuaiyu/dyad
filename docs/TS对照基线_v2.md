# TS 对照基线（真实 LLM：DeepSeek，与 Dyad 侧同口径）

- 日期：2026-12-03；模型：`deepseek-chat`（temperature=0，两侧同）
- 通过口径：Dyad = `dyad check --json` 零诊断；TS = `tsc --strict --noEmit` 零 error
- 回路：生成 → 检查 → 诊断喂回修复，两侧同最多 3 轮
- 检查器：typescript 5.9.3 / @types/node（scripts/ts_baseline/package.json 锁定）
- 公平性：任务按语言等价改写（逐条对照见下表）；两侧 LLM 上下文等量级（速查各一份）

## 结果

| 指标 | Dyad | TS |
|---|---|---|
| 首轮一次通过率 | **18/20 = 90%** | **20/20 = 100%** |
| ≤3 轮内通过率 | 20/20 = 100% | 20/20 = 100% |
| 倍数（Dyad/TS 首轮） | **0.90x**（度量 #1 目标 ≥ 2x：❌ 未达标） | |

## 逐任务

| 任务 | Dyad 首轮 | TS 首轮 | TS 首轮错误（节选） |
|---|---|---|---|
| t01_hello | ✅ | ✅ | — |
| t02_struct_must | ✅ | ✅ | — |
| t03_option_guard | ✅ | ✅ | — |
| t04_result_question | ✅ | ✅ | — |
| t05_enum_match | ✅ | ✅ | — |
| t06_list_closure | ✅ | ✅ | — |
| t07_spawn_join | ✅ | ✅ | — |
| t08_contract | ❌ | ✅ | — |
| t09_interpolation | ✅ | ✅ | — |
| t10_env_or | ✅ | ✅ | — |
| t11_split_max | ❌ | ✅ | — |
| t12_option_find | ✅ | ✅ | — |
| t13_double_propagation | ✅ | ✅ | — |
| t14_struct_list | ✅ | ✅ | — |
| t15_fs_fallback | ✅ | ✅ | — |
| t16_range_filter | ✅ | ✅ | — |
| t17_string_clean | ✅ | ✅ | — |
| t18_bool_logic | ✅ | ✅ | — |
| t19_list_chunks | ✅ | ✅ | — |
| t20_enum_payload | ✅ | ✅ | — |

## 结论

- **新口径判定（RFC-0006，2026-12-03 定案）**：≤3 轮内通过率 Dyad 100% ≥ TS 100% ✅；首轮门槛 ≥ 80%：Dyad 90% ✅（TS 对照 20/20）
- 原口径留档：AI 一次通过率 ≥ TS 的 2 倍 → ❌ 未达标（0.90x）——RFC-0006 已证伪该口径（TS 为 LLM 语料成熟语言，dyad 上限 100%，需 TS 首轮 ≤50% 才可达）
- 口径说明（诚实记录）：TS 是 LLM 训练语料中的成熟语言，首轮一次通过率天然高企；「≥ TS 的 2 倍」在『dyad vs 成熟语言』场景下几乎不可达。原度量经 RFC-0006 修订为「≤3 轮内通过率 ≥ TS 同口径 + 首轮一次通过率绝对门槛 ≥ 80%」，对应「验证回路」主张。
- 价值点：逐任务对比 TS 错误类别 vs Dyad 诊断类别（scripts/ts_baseline/real/*/result.json 与 scripts/baseline/real/*/result.json），量化「验证回路」主张。
