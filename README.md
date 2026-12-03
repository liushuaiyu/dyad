# Dyad

> English | [简体中文](README.zh-CN.md)

> A statically typed language designed for AI verification loops (HTTP API / inference orchestration / concurrent tasks).
> Python-style syntax, TypeScript-style types, `Result[T, E]` + `?` for errors, `must` contracts for pre/post conditions, and structured green threads for concurrency.

Design rationale and decisions: [Language Positioning Statement](语言定位声明.md) and [Roadmap](开发路线图.md) (Chinese). Project board: [待办清单](待办清单.md) (Chinese). Most in-repo documentation is currently written in Chinese.

## Quick Start

**Option 1: prebuilt binary (Linux x86_64 / macOS arm64, script install)**

```bash
curl -fsSL https://raw.githubusercontent.com/liushuaiyu/dyad/main/install.sh | bash
```

Installs to `~/.local/bin` (override with `DYAD_INSTALL_DIR`) after sha256 verification. Honest caveat: dyad links libpython (pyo3 FFI), so the target machine needs python3 installed.

**Option 2: build from source** (Windows or other platforms)

```bash
git clone https://github.com/liushuaiyu/dyad.git dyad && cd dyad
cargo install --path crates/cli    # installs the `dyad` binary

dyad new hello_app                 # scaffold a project
dyad run hello_app                 # run it
dyad repl                          # interactive REPL
dyad check hello_app --json        # structured diagnostics (AI-agent friendly)
dyad fmt hello_app                 # canonical formatting
dyad doc main.dyad                 # ## doc comments + signatures -> markdown (doc_out/)
```

The same source runs on four backends with byte-for-byte identical behavior:

```bash
dyad run main.dyad --backend interp   # AST interpreter (default)
dyad run main.dyad --backend vm       # bytecode VM
dyad run main.dyad --backend native   # Cranelift JIT
dyad run main.dyad --backend wasm     # wasmtime
```

## A Five-Minute Taste

```dyad
# HTTP API: type annotations drive parameter assembly (path params / query / JSON body / state injection)
struct NewUser:
    name: String must len(1..=50)      # must contract: validation failure -> 422

fn create_user(state: Store, u: NewUser) -> Result[User, Status]:
    let g = state.users.lock()
    defer g.unlock()
    let user = User(id: g.v.len() + 1, name: u.name)
    g.v.push(user)
    return Ok(user)                    # Ok -> 200 + JSON; Err -> error response
```

Complete runnable examples:

- [tutorial_api/](examples/tutorial_api/) — FastAPI-equivalent HTTP service (13 curl scenarios tested)
- [tutorial_pytorch/](examples/tutorial_pytorch/) — end-to-end real PyTorch inference (torch.load → tokenize → forward)
- [demo_api.dyad](examples/demo_api.dyad) / [demo_batch.dyad](examples/demo_batch.dyad) / [demo_channel.dyad](examples/demo_channel.dyad) — condensed language tours

## Documentation

| Doc (Chinese) | Contents |
|---|---|
| [语言教程 v0](docs/语言教程_v0.md) | Install → REPL → language tour → PyO3 FFI (hands-on PyTorch) → HTTP API → concurrency |
| [语法规格 EBNF](docs/语法规格_EBNF_v0.1.md) | Lexical rules, productions, precedence, semantic constraints, unsupported features |
| [标准库 v1](docs/标准库_v1.md) | `std.*` signatures (contracts sourced from crates/syntax/std.dyi) |
| [诊断码表](docs/诊断码表.md) | D0001–D0113 per-code meaning + fix suggestions (basis for AI-agent repair loops) |
| [接口文件 dyi v0](docs/接口文件_dyi_v0.md) | Python FFI type-contract (`.dyi`) spec |
| [RFC 流程](docs/RFC流程.md) + [rfcs/](docs/rfcs/) | Language evolution decision records |

## Development

```bash
cargo test --workspace              # full test suite (currently 68 suites / 575 tests)
cargo build --release               # release binary -> target/release/dyad
```

Code layout: `crates/syntax` (lexer/parser/AST/EBNF) → `crates/check` (HM inference + exhaustiveness + contracts) → three execution backends `crates/interp | vm | native | wasm` → `crates/cli` (check/run/repl/fmt/lsp/new/build/publish). See [CONTRIBUTING](CONTRIBUTING.md) (Chinese) for contribution flow and [good first issues](docs/good_first_issues.md) (Chinese) for newcomer tasks.

## Status

Phase 3 checkpoints are met (bytecode VM / native MVP / WASM backend / package management v0); the project is now in Phase 4 (tutorials & measurement). Known v0 limitations are honestly tracked in the [project board](待办清单.md) and each doc's "known boundaries" section — **documented v0 limitations, not undeclared traps**.
