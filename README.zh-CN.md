# Dyad

> [English](README.md) | 简体中文

> 面向 AI 验证回路（HTTP API / 推理编排 / 并发任务）的静态类型语言。
> 语法贴 Python、类型贴 TypeScript、错误用 `Result[T, E]` + `?`、契约用 `must` 前后置条件、并发用结构化绿色线程。

定位与设计决策见 [语言定位声明](语言定位声明.md) 与 [开发路线图](开发路线图.md)；项目进度看板见 [待办清单](待办清单.md)。

## 快速开始

**方式一：预构建二进制（Linux x86_64 / macOS arm64，脚本安装）**

```bash
curl -fsSL https://raw.githubusercontent.com/liushuaiyu/dyad/main/install.sh | bash
```

安装到 `~/.local/bin`（可用 `DYAD_INSTALL_DIR` 改），sha256 校验后落盘。诚实边界：dyad 链接 libpython（pyo3 FFI），运行需目标机装有 python3。

**方式二：源码构建**（Windows 或其他平台）

```bash
git clone https://github.com/liushuaiyu/dyad.git dyad && cd dyad
cargo install --path crates/cli    # 二进制名 dyad

dyad new hello_app                 # 脚手架
dyad run hello_app                 # 运行
dyad repl                          # 交互式解释器
dyad check hello_app --json        # 结构化诊断（AI Agent 友好）
dyad fmt hello_app                 # 规范格式化
dyad doc main.dyad                 # ## 文档注释 + 签名 → markdown（doc_out/）
```

同一份源码可指定后端运行，行为逐字一致：

```bash
dyad run main.dyad --backend interp   # AST 解释器（默认）
dyad run main.dyad --backend vm       # 字节码虚拟机
dyad run main.dyad --backend native   # Cranelift JIT
dyad run main.dyad --backend wasm     # wasmtime
```

## 五分钟看个例子

```dyad
# HTTP API：类型注解 → 参数装配（路径参数 / query / JSON body / state 注入）
struct NewUser:
    name: String must len(1..=50)      # must 契约：校验失败 → 422

fn create_user(state: Store, u: NewUser) -> Result[User, Status]:
    let g = state.users.lock()
    defer g.unlock()
    let user = User(id: g.v.len() + 1, name: u.name)
    g.v.push(user)
    return Ok(user)                    # Ok → 200 + JSON；Err → 错误响应
```

完整可跑示例：

- [tutorial_api/](examples/tutorial_api/) —— FastAPI 等价 HTTP 服务（curl 13 场景实测）
- [tutorial_pytorch/](examples/tutorial_pytorch/) —— 真实 PyTorch 推理全链路（torch.load → tokenize → forward）
- [demo_api.dyad](examples/demo_api.dyad) / [demo_batch.dyad](examples/demo_batch.dyad) / [demo_channel.dyad](examples/demo_channel.dyad) —— 语言 tour 简化版

## 文档

| 文档 | 内容 |
|---|---|
| [语言教程 v0](docs/语言教程_v0.md) | 安装 → REPL → 语言 tour → PyO3 FFI（PyTorch 手把手）→ HTTP API → 并发 |
| [语法规格 EBNF](docs/语法规格_EBNF_v0.1.md) | 词法、产生式、优先级、语义约束、不支持清单 |
| [标准库 v1](docs/标准库_v1.md) | std.* 签名（契约来自 crates/syntax/std.dyi） |
| [诊断码表](docs/诊断码表.md) | D0001~D0113 逐码含义 + 修复建议（AI Agent 修复回路依据） |
| [接口文件 dyi v0](docs/接口文件_dyi_v0.md) | Python FFI 类型契约（`.dyi`）规格 |
| [RFC 流程](docs/RFC流程.md) + [rfcs/](docs/rfcs/) | 语言演进决策记录 |

## 开发

```bash
cargo test --workspace              # 全量测试（当前 68 套件 575 项）
cargo build --release               # release 二进制 → target/release/dyad
```

代码结构：`crates/syntax`（lexer/parser/AST/EBNF）→ `crates/check`（HM 推断 + 穷尽性 + 契约）→ 三执行后端 `crates/interp | vm | native | wasm` → `crates/cli`（check/run/repl/fmt/lsp/new/build/publish）。贡献流程见 [CONTRIBUTING](CONTRIBUTING.md)；适合新手的任务见 [good first issues](docs/good_first_issues.md)。

## 状态

Phase 3 检查点已达标（字节码 VM / native MVP / WASM 后端 / 包管理 v0），当前处于 Phase 4 教程与度量阶段。v0 已知边界诚实记录在 [待办清单](待办清单.md) 与各文档「已知边界」小节——**记录在案的 v0 限制，不是未声明的坑**。
