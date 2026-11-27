# 示例 2：PyTorch 批量推理管线（FFI 验证）

> 用途：验证 FFI 语法——Python 生态复用、异常桥接、资源释放、GIL 透明性（Phase 0 示例 2/3）
> 前置：[示例 1](示例1_HTTP_API.md)（其语法决策 #1~#15 全部沿用，本文只标注新增决策）
> 文件：`infer.dyad`

---

## 1. 目标代码

```python
# infer.dyad ─ 示例 2：BERT 风格文本分类批量推理
# 管线：CSV 输入 → tokenizer 编码 → 分批推理 → top-1 → JSONL 输出
# 验证目标：不重造 tensor/模型加载，Python 生态直接复用

use std.env
use std.fs
use std.csv
use std.json
use std.log

use py.torch        as torch         # py. 前缀 = Python FFI；类型来自生成的 torch.dyi
use py.transformers as transformers

# ── 配置：类型即规约（决策 #4 沿用示例 1） ────────────────────

struct Config:
    model_path : String   must fs.exists
    device     : String   must one_of("cpu", "cuda")
    batch_size : Int      must range(1..=256)

struct Label:
    text  : String
    id    : Int     must range(0..)
    score : Float   must range(0.0..=1.0)

# ── 错误：自家错误收敛 + 包裹 Python 异常 ─────────────────────

enum PipelineError:
    BadData(String)
    Empty(String)
    Py(PyError)                      # PyError 为运行时内建类型

## Python 异常经这一个 impl 收敛，管线内只需面对一种错误类型。
impl From[PyError] for PipelineError:
    fn from(e: PyError) -> PipelineError:
        return PipelineError.Py(e)

impl PipelineError:
    fn message(self) -> String:
        return match self:
            case BadData(m) => "bad data: {m}"
            case Empty(m)   => "empty input: {m}"
            case Py(e)      => "python: {e}"

# ── FFI 调用层 ───────────────────────────────────────────────

## tokenizer 编码。命名参数原样透传为 Python kwargs。
fn tokenize(tokenizer: Py, texts: List[String]) -> Result[Tensor, PipelineError]:
    let enc = tokenizer(texts, padding: true, truncation: true, return_tensors: "pt")?
    guard let ids = enc["input_ids"].as[Tensor]() else:      # Py 句柄显式下转
        return Err(PipelineError.BadData("output 'input_ids' missing"))
    return Ok(ids)

## 推理一批。返回元组（top-1 索引, 置信度）。
fn classify(model: Py, ids: Tensor, mask: Tensor) -> Result[(List[Int], List[Float]), PipelineError]:
    let logits = model(input_ids: ids, attention_mask: mask)?    # forward，声明 throws
    let probs  = logits.softmax(dim: -1)?

    let top  = probs.argmax(dim: -1)?.cpu().to_list()?           # List[Int]
    let conf = probs.amax(dim: -1)?.cpu().to_list()?             # List[Float]
    return Ok((top, conf))

# ── 管线主体 ─────────────────────────────────────────────────

fn run_pipeline(cfg: Config, input_path: String) -> Result[List[Label], PipelineError]:
    ## Py 句柄：所有方法调用都经 .dyi 接口静态检查
    let model = torch.load(cfg.model_path, map_location: cfg.device)?
    model.eval()                          # 接口声明为不抛异常 → 无需 ?
    defer model.close()                   # 作用域退出即释放，不等 GC

    let tokenizer = transformers.AutoTokenizer.from_pretrained("bert-base-uncased")?
    defer tokenizer.close()

    let rows = csv.read(input_path)?      # List[Map[String, String]]，本地无 FFI
    guard rows.len() > 0 else:
        return Err(PipelineError.Empty(input_path))

    let mut out: List[Label] = []             # 默认不可变，mut 显式声明
    for batch in rows.chunks(cfg.batch_size):
        let mut texts: List[String] = []
        for row in batch:
            guard let text = row["text"] else:
                return Err(PipelineError.BadData("missing 'text' in {row}"))
            texts.push(text)

        let (ids, mask) = tokenize(tokenizer, texts)?      # 元组解构
        let (top, conf) = classify(model, ids, mask)?

        for i in 0..top.len():
            out.push(Label(text: texts[i], id: top[i], score: conf[i]))

    return Ok(out)

fn main():
    let cfg = Config(
        model_path: env.required("MODEL_PATH"),
        device:     env.get("DEVICE") orelse "cpu",  # Option 回退默认值（决策 #4）
        batch_size: 64,
    )

    match run_pipeline(cfg, env.required("INPUT_CSV")):
        case Ok(labels):
            log.info("done: {labels.len()} predictions")
        case Err(e):
            log.error("{e.message()}")
            exit(1)
```

---

## 2. FFI 边界：接口文件 `.dyi`

类型信息不靠猜测，而是由工具从 **Python 自己的 type hints** 生成接口文件（AI 生态标注日益完善，这正是可复用的资产）：

```python
# torch.dyi ─ 由 `dyad py stub torch` 生成（节选），随包版本锁定
py module torch:
    fn load(path: String, map_location: String = "") -> Py          throws
    fn cuda.is_available() -> Bool                                  # 无 throws → 调用不返回 Result

py class torch.Tensor:
    fn softmax(self, dim: Int) -> Tensor     throws
    fn argmax(self, dim: Int) -> Tensor      throws
    fn cpu(self) -> Tensor                   # 无 throws
    fn to_list(self) -> List[Float]          throws
```

**跨界数据转换规则（运行时约定）**

| 数据 | 规则 |
|------|------|
| `Int / Float / Bool / String` | 与 Python 基本类型自动互转 |
| `List[T] / Map[K,V] / 元组` | 跨界时按值拷贝（安全边界）；大数组零拷贝通道见待定项 #3 |
| Python 对象 | 不透明 `Py` 句柄，仅可调用 `.dyi` 声明过的方法；句柄由本语言 GC 追踪，销毁时释放 Python 引用 |
| 命名参数 / struct 字段 | 自动映射为 Python kwargs |

**GIL 与并发约定**：本语言代码跑在绿色线程上；进入 Python 调用自动获取 GIL，Python 侧阻塞（如 CUDA 同步）不阻塞其他线程调度；纯本语言计算不持锁。

---

## 3. 本示例新增的语法决策（接示例 1 的 #15）

| # | 语法元素 | 决策 | 理由 |
|---|----------|------|------|
| 16 | FFI 导入 | `use py.<模块> [as 别名]` | `py.` 前缀一眼区分 FFI 与本语言代码 |
| 17 | 类型来源 | `.dyi` 接口文件 + `dyad py stub` 生成工具 | 类型来自 Python type hints，不发明类型推断魔法；未标注部分退化为不透明 `Py` |
| 18 | 不透明句柄 | `Py` 类型 + `.as[T]()` 显式下转 | 下转可失败 → 与 `guard` 组合显式处理，拒绝隐式 any |
| 19 | 异常桥接 | `.dyi` 中 `throws` 声明决定调用是否返回 `Result`；`impl From[PyError] for E` + `?` 收敛 | Python 异常绝不静默；业务代码只面对一种错误类型 |
| 20 | 资源释放 | `defer expr` 作用域退出执行 | 模型/文件句柄确定性释放，不等 GC——无 GC 停顿主张的资源管理配套 |
| 21 | 可变性 | `let` 默认不可变，`let mut` 显式 | AI 生成代码的最常见错误源是意外共享可变状态，mut 是显式标记 |
| 22 | 循环 | `for x in expr:` + 范围 `0..n` | 唯一的循环结构，无 while 之外的第三种（while 待示例 3 定） |
| 23 | Option 回退 | `expr orelse 默认值` | `env.get(k) orelse "cpu"`；决策 #4（2026-11-27）拆分：`or` 仅 Bool 逻辑或，Option 回退专用 `orelse`（对齐 Rust `unwrap_or`/Swift `??`） |
| 24 | 元组 | `(A, B)` 类型 + `let (a, b) = ...` 解构 | 多返回值不用 out 参数/可变容器 |
| 25 | match 臂 | `case P => expr` 单表达式；`case P:` + 缩进块 多语句 | 两种臂形式对应两种场景，可数、可教 |
| 26 | kwargs 透传 | 命名参数直通 Python kwargs | FFI 调用写法与 Python 原版逐字对应，迁移成本最低 |

**关键词更新**：在示例 1 的 16 个之上新增 `as  defer  mut`，共 **19 个**。

---

## 4. 对照定位声明自检

| 定位主张 | 本示例落实点 |
|----------|--------------|
| #5 FFI 一等公民 | `use py.torch` 与标准库同一语法；kwargs 逐字对应 Python 写法 |
| #2 类型即规约 | `.dyi` 接口 = FFI 的类型文档 = AI 生成调用的提示词 |
| #1 诊断回路 | Py 下转失败、Python 异常的诊断均携带 Python traceback + 本语言调用链（结构化输出） |
| #3 确定性 | 无隐式 any：FFI 边界要么有类型（`.dyi`），要么显式 `Py` + `as` |

**诚实备注**：`Py` 下转错误发生在运行期而非编译期——这是动态 FFI 的固有代价，缓解手段是 stub 工具覆盖率和诊断质量，而非假装静态。

---

## 5. 验证结论与遗留待定项

**结论**：FFI 语法成立——三个关键场景（kwargs 调用、异常收敛、句柄下转）都有唯一且显式的写法，且 Python 开发者的肌肉记忆（`torch.load(..., map_location=...)`）几乎零改动迁移。

| 待定项 | 说明 |
|--------|------|
| 1 | **闭包/lambda 语法**：本示例刻意用 for 循环规避；`batch.map(fn(r) ...)` 这类表达力缺口需在示例 3 或 Phase 1 补 |
| 2 | `.dyi` 语法细则：stub 缓存、与 Python 包版本锁定、未标注 API 的降级策略 |
| 3 | 大数组零拷贝通道（buffer protocol / DLPack）——对 AI 场景性能关键，v0.2 候选 |
| 4 | `PyError` 结构化程度：暴露异常类型名/属性供 AI 精确修复（倾向 yes） |
| 5 | 元组 vs 小 struct 的取舍边界（>3 字段强制 struct？） |
| 6 | `while` 循环是否保留（当前所有迭代皆 `for` + 范围/迭代器） |
