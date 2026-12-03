# 贡献指南（CONTRIBUTING）

感谢关注 Dyad！这份指南覆盖环境搭建、代码结构、规范与提交流程。语言定位与设计哲学见 [语言定位声明](语言定位声明.md)，语言演进走 [RFC 流程](docs/RFC流程.md)。

## 环境搭建

```bash
git clone <repo-url> dyad && cd dyad
cargo build --release              # Rust 1.75+（2021 edition）
cargo test --workspace             # 全量测试必须全绿
cargo install --path crates/cli    # 本地安装 dyad CLI
```

Python FFI 相关测试（`examples/tutorial_pytorch/`）需要本机 python3 + torch（CPU 版即可）：

```bash
python3 -m pip install --user --break-system-packages torch --index-url https://download.pytorch.org/whl/cpu
python3 -m pip install --user --break-system-packages transformers
cd examples/tutorial_pytorch && python3 prep.py    # 生成测试产物（已 gitignore）
```

## 代码结构

```
crates/
  syntax/     lexer（缩进栈/文档注释）+ parser（递归下降+Pratt）+ AST + EBNF 规格 + std.dyi
  check/      HM 推断、match 穷尽性、must 契约校验、捕获规则（诊断码 D01xx）
  interp/     AST 树遍历解释器（http server / csv / json 内建在此）
  compiler/   AST → 字节码（两遍编译）
  vm/         字节码虚拟机（绿色线程调度）
  native/     Cranelift JIT 后端
  wasm/       wasmtime 后端（RFC-0005）
  fmt/        AST → 规范文本（幂等，两遍零 diff）
  lsp/        语言服务器（诊断推送/悬停/跳转）
  diagnostics/ 结构化诊断框架（code/位置/修复建议，JSON 信封）
  cli/        dyad 子命令与端到端测试
docs/         规格、教程、RFC、码表（全中文）
examples/     可跑示例（编号示例设计文档 + 教程配套目录）
editors/      VS Code 插件（TextMate 高亮 + LSP client）
scripts/      基线测量、agent 演示、dyi 生成器
```

## 提交规范

[![CI](https://github.com/`<org>`/dyad/actions/workflows/ci.yml/badge.svg)](https://github.com/`<org>`/dyad/actions/workflows/ci.yml)

1. **测试先行**：新增语言能力必须带测试（check 正反例 + 各执行后端 parity 对照）；修复必须先有暴露 bug 的失败测试。
2. **格式化**：`dyad fmt <你改的 .dyad 示例> --check` 必须通过；`cargo test --workspace` 全绿。
3. **性能门禁**：涉及 interp/vm/编译层的改动须通过 `python3 scripts/bench_gate.py`（CI `perf-gate` job 同款：min-of-3 墙钟 + vm/interp 比值阈值；阈值校准见脚本文档注释）。
4. **诊断码**：新增诊断必须进 [诊断码表](docs/诊断码表.md)（含义/典型触发/修复建议/稳定性约定），码号顺延不跳号；错误用例进 `crates/check/tests/` 或 `crates/syntax/tests/`。
5. **文档回填**：语言语义变更同步更新 EBNF 规格、标准库文档与教程；设计决策走 [RFC 流程](docs/RFC流程.md)（草案 → 定案 → 落地销号）。
6. **诚实边界**：已知限制写进对应文档「已知边界」小节与 [待办清单](待办清单.md)（如 interp 头注释、教程诚实声明），不静默吞掉。

## 提交信息

遵循仓库惯例：`feat: <中文摘要>`（feat/fix/docs/test/refactor 前缀），正文列出改动面与验证方式（测试数、实测证据）。

## 寻找任务

- [`good first issue` 清单](docs/good_first_issues.md) —— 适合新手的真实任务，带落点与验收标准
- [待办清单](待办清单.md) —— 全量进度看板（Phase 0~4）
- [骨架待扩充项](docs/语言教程_v0.md) —— 教程增量（文档类贡献首选）
