# .dyi 接口文件规范 v0（Dyad ↔ Python FFI）

> 落地 Phase：PyO3 FFI（决策 #10 销号、#16~#19/#26）。
> 一句话：**Python 只能经 `.dyi` 接口进入 Dyad**——没有接口就没有类型、没有检查、没有运行时调用。

## 1. 文件形态与位置

- 后缀 `.dyi`，UTF-8 文本，行式语法（`#` 行注释）。
- 与 `.dyad` 源文件**同目录**（checker 与 CLI 均按源文件目录加载全部 `.dyi`，构建 `DyiRegistry`）。
- 无 `.dyi` 时 FFI 相关诊断宽容（v0 原型行为：不产 D0111）；有 `.dyi` 时严格。

## 2. 语法（EBNF）

```ebnf
dyi_file     = { module_block | class_block } ;

module_block = ( "py" | "std" ) "module" IDENT ":" NEWLINE INDENT { fn_sig } DEDENT ;
class_block  = ( "py" | "std" ) "class" dotted_name ":" NEWLINE INDENT { fn_sig } DEDENT ;
; std 前缀（2026-11-21，[标准库 v1 §6](标准库_v1.md)）：声明**内建**符号，实现可见，
; 仅承担类型契约（checker 校验 / LSP 悬停补全 / 文档生成）；落点 crates/syntax/std.dyi，
; 随编译器分发（DyiRegistry::stdlib()），不并入 FFI 注册表——zero-dyi 宽容语义不受影响。
; std 契约的类型语言扩展：元组 (A, B)、函数 fn(T) -> U、泛型具名 Result[T, E]（类型变量单大写字母）。

fn_sig       = fn_path "(" [ params ] ")" ["->" dyi_type] throws_flag NEWLINE ;
fn_path      = IDENT { "." IDENT } ;          (* 类块内为方法名；模块块内允许 a.b 点路径 *)
params       = param { "," param } ;
param        = IDENT [ ":" dyi_type ] [ "=" literal ] ;   (* ty 省略 = self（接收者） *)
throws_flag  = "throws" | "no-throws" ;
literal      = STRING | INT | FLOAT | "true" | "false" | "none" ;
```

示例（`examples/torch.dyi`）：

```
# 行注释
py module torch:
    load(path: String, map_location="cpu") -> nn.Module throws
    cuda.is_available() -> Bool throws

py class torch.Tensor:
    softmax(dim) -> Tensor throws       # dim 参数无类型标注 → 不透明
    cpu() -> Tensor no-throws

py class torch.nn.Module:
    eval() -> Unit no-throws            # self 显式保留；无返回标注 → Unit
```

## 3. 类型映射（Python ↔ Dyad）

| Python 注解 | Dyad 类型 | 运行时转换 |
|---|---|---|
| `int` | `Int` | 按值 `i64` |
| `float` | `Float` | 按值 `f64` |
| `bool` | `Bool` | 按值（bool 在 int 之前判定） |
| `str` | `String` | 按值 |
| `list[T]` / `List[T]` | `List[T]` | 逐元素递归 |
| `dict[str, T]` | `Map[String, T]` | 逐值递归（键限字符串） |
| `tuple[...]` | `Tuple[...]` | 按值 |
| `None` 返回 | `Unit` | `py.None` |
| `Optional[T]` / `X \| None` | `Option[T]` | — |
| 本包内的类（如 `nn.Module`） | `Named`（.dyi 类，可 isinstance） | `as[T]()` 下转判据 |
| 其他（第三方类） | `Py` | 不透明句柄 `PyHandle` |

无标注参数 → `Py`（不透明）；字符串注解 → 解引号后按上表处理。

## 4. 生成器（scripts/dyi_gen.py，纯标准库）

```
PYTHONPATH=<mock或真实包路径> python scripts/dyi_gen.py <模块名> \
    -o examples/<模块>.dyi \
    --include torch.load --include "torch.Tensor.*" --include "torch.nn.Module.*" \
    --no-throws torch.Tensor.cpu --no-throws torch.nn.Module.eval
```

- `--include`：模式选择导出面（支持 `a.b.*` 通配）；默认全部公开符号。
- `--exclude`：剔除。
- `--no-throws`：将函数/方法标为 `no-throws`（运行时不包装 Result）。
- 实例方法显式保留 `self`；`classmethod` 隐去 `cls`；默认值按字面量渲染。
- 测试：`python scripts/dyi_gen_test.py`（33 项）。

## 5. 运行时语义（决策 #16~#19、#26）

| 场景 | 语义 |
|---|---|
| `use py.<模块> [as 别名]` | 程序加载时导入（失败 → run 报错「检查 PYTHONPATH」）；别名进作用域，值 = `PyHandle` |
| 模块前缀调用 `torch.load(...)` / `torch.cuda.is_available()` | getattr 链 + call；命名实参 → Python kwargs |
| 实例调用 `model(...)`、`tokenizer(...)` | 返回值包装 `Ok(...)`（checker 契约 `Result[Py, PyError]`） |
| 方法调用 `probs.softmax(dim: -1)` | getattr(name) + call；throws 按 .dyi 方法池首个声明包装 `Ok(...)`；kwargs 透传 |
| Python 异常 | **绝不静默**（#19）：收敛为 `Err(PyError)`，显示为 `类型: 消息`；沿 `?` 传播；顶层未捕获 → Uncaught |
| `?` 传播 + From 收敛 | err 载荷类型 ≠ 当前函数错误类型时，经 `impl From[PyError] for E` 的 `from` 转换（决策 #19） |
| `x.as[T]()` | isinstance 下转 → `Option[T]`（#18）；类短名经 `.dyi` 解析全名 |
| `x["k"]` / `x.attr` | `__getitem__` / `getattr` 直通，返回值经类型映射转 Dyad 值 |
| `no-throws` 声明 | 返回裸值（不包装 Result），不可用 `?`（checker D0103） |

## 6. checker 行为

- `use py` 声明 → 别名入 `py_modules`；模块调用按 `module_fn(模块, 路径段)` 解析返回类型。
- `Py` 值方法调用 → 方法池 `method_pool(方法名)`（跨 .dyi 类合并）取首个声明。
- `.dyi` 类命名实参 → 按签名绑定；非结构体接收者带命名实参 → 报错。
- FFI 实参宽松（Py ↔ .dyi 类 compat）；未声明调用 → D0111。
- `as[T]()` → `Option[Tensor]` 等（决策 #18）。
- 模块函数名命中帧依赖内建名单 → D0114 提示级警告（每符号一次，见 §6.1）。

### 6.1 FFI 无帧调用边界清单（D0114，2026-12-02）

嵌入解释器（pyo3）直调**依赖调用者帧**的 Python 内建时，Python 侧没有 Dyad 调用者的帧，
报 `SystemError: frame does not exist`。checker 对 `.dyi` 声明且模块函数名命中下表的调用点
发提示级警告（不阻断；每符号一次），须在 Python helper 函数体内包装：

| 内建 | 无帧直调行为 | 包装范式 |
|---|---|---|
| `eval` / `exec` / `compile` | 不带 globals 时从调用者帧取 locals/globals → SystemError | helper 函数体内调用（`py.calc(expr)` 内部 `eval(expr)`，见 tutorial_react/react_llm.py 的 calc） |
| `input` | 无交互 stdin 上下文即失败；无帧叠加 | helper 内捕获或改传参 |
| `locals` / `globals` / `vars` | 返回的是**调用者帧**的名字空间；跨 FFI 返回的是 helper 自己的帧，语义不符预期 | 明确传入所需数据，不在 FFI 边界取帧 |

不在名单：`dir`、`breakpoint`（无帧安全或与 Dyad 运行时无关）。类实例方法（对象方法）
不依赖调用者帧，不提示；`torch.eval` 等非 `py.` 模块前缀的同名符号不受影响。

## 7. 双后端一致性

interp 与字节码 VM 共用同一 FFI 面（`dyad_interp::py` + `dyad_interp::csv_read_rows`）：
新指令 `PushPy`（模块句柄）、`CallPy`（模块前缀调用）、`AsPy`（isinstance 下转）；
`?` 的 From 收敛由 code object 的 `err_ty`（编译期自返回类型提取，决策 #19）驱动。
对照测试：`crates/vm/tests/ffi.rs`（6 项，跑在 `scripts/py_mocks` 上）。

## 8. 示例 2（examples/infer.dyad）

```
PYTHONPATH=scripts/py_mocks \
MODEL_PATH=examples/torch.dyi INPUT_CSV=examples/input.csv DEVICE=cpu \
dyad run examples/infer.dyad            # interp 后端
dyad run --backend vm examples/infer.dyad  # VM 后端
```

预期：`done: 4 predictions`，退出码 0（torch/transformers 真包需联网下载 BERT，mock 包接口面与真实包一一对应，生成器对真实包同样适用）。
