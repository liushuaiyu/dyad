# RFC-0007：enum 命名字段载荷

> 状态：已落地 Implemented（2026-12-10）

| 项 | 内容 |
|----|------|
| 提出 | 2026-12-10（T-DM1 编码实测：`EmbedderMismatch` 被迫写成元组载荷） |
| 背景 | enum 变体载荷目前只有位置元组形态 `V(T1, T2)`；真实业务错误需要「按名取字段」，否则字段语义只能靠注释与 Display 顺序记忆 |
| 关联 | [语法规格 §3](../语法规格_EBNF_v0.1.md)、[待办清单 P1](../../待办清单.md)、[差距分析 v2](../Engram对Dyad差距分析_v2.md)、RFC-0008（泛型 struct，命名载荷可共享字段模型）、RFC-0012（错误体序列化依赖 Display 稳定） |

## 1. 动机与现状证据

定位主张 #4「契约即类型」要求错误值本身可读、可验证。当前 enum 载荷只有位置形态：

```
enum EmbedderMismatch
    # 实际写法（T-DM1-04）
    DimMismatch(Int, Int)          # 哪个是期望、哪个是实际，只能写在注释里
    ModelMismatch(String, String)
```

现状证据（2026-12-10 实测）：

1. AST 只有位置载荷：`Variant { payload: Vec<Type> }`（[ast.rs](../../crates/syntax/src/ast.rs#L127-L135)），无字段名。
2. parser 只解析括号内类型列表；写 `CapacityExceeded(limit: Int, got: Int)` 报
   `D0006 此处应为 RParen，实际是 ':'`（[parser.rs](../../crates/syntax/src/parser.rs#L412-L445)）。
3. 构造 `E.V(args)` 按位置与变体元数（arity）强制对位（[interp.rs](../../crates/interp/src/interp.rs#L2034-L2042)），命名实参被 `require_args` 拒绝。
4. 模式只有位置载荷：`Pattern::Variant { path, payloads }`（[ast.rs](../../crates/syntax/src/ast.rs#L308-L318)），无法写 `case CapacityExceeded(limit: n)`。
5. 唯一绕行 = 把每个字段包成单字段 struct 或元组；前者命名空间翻倍，后者退化为位置语义。
6. Display 目前是位置拼接 `DimMismatch(3, 4)`（[value.rs](../../crates/interp/src/value.rs#L347-L356)），字段名完全丢失。

## 2. 目标与非目标

**目标**

1. 变体可声明命名字段，构造与模式匹配都按名书写，字段名成为签名的一部分（AI 可读的契约）。
2. 位置载荷形态**完全保留**，现有示例、测试与 RFC-0001~0006 的代码零改动。
3. 不新增关键字（`:` 与 `()` 均已存在）。
4. Display、`dyad doc`、LSP hover 能显示字段名；顺序按声明序稳定。

**非目标**

- 变体字段默认值 / 可选字段（v1 不做）。
- 变体级 `must` 约束（等 RFC-0001 扩展面稳定后再评估）。
- 单一变体内混写命名与位置字段（直接禁止，避免双轨歧义）。
- enum → JSON 的自动结构化映射（由 RFC-0012 单独定案）。

## 3. 方案对比

### 方案 A：变体载荷复用「命名实参」语法（推荐）

```
enum MemoryError:
    CapacityExceeded(limit: Int, got: Int)
    NotFound(id: String)
    Corrupt
```

- 构造：`MemoryError.CapacityExceeded(limit: 10, got: 12)`（复用现有 `Call + Arg{name}`，struct 构造 `User(id: 1)` 同构）。
- 模式：`case CapacityExceeded(limit: n, got: g):`；逐字段可用 `_` 忽略。
- 变体声明内部，要么全部位置 `(Int, Int)`，要么全部命名 `(limit: Int, got: Int)`；混写报诊断。

| 维度 | 说明 |
|------|------|
| 语法 | 零新关键字，与 struct 构造/函数命名实参同一套写法 |
| 类型检查 | `Variant` 增加字段名表；构造按名对位（重复/未知/缺失分别报错）；模式按名绑定，顺序无关 |
| interp | `Value::EnumVariant.payload` 仍为 `Vec<Value>`，按声明序存放；构造时按字段名重排 |
| vm/compiler | `MakeVariant` 携带字段名元数据（诊断/doc 用）；匹配按声明序索引提取，运行期零额外开销 |
| native/wasm | 共享 `Value` 模型与慢路径；仅元数据表透传，无独立语义 |
| fmt/诊断 | 命名与位置两形态原样格式化并保持幂等；错误信息指到具体字段名 |
| 兼容性 | 位置变体 AST 字段名表为空；现有源码与字节码语义不变 |

### 方案 B：大括号内联记录

```
CapacityExceeded { limit: Int, got: Int }
```

- 与 match 块形式 `case P:` 的 `{` 视觉/心理冲突（语法可区分，但 AI 生成易混）。
- struct 构造已统一用 `()`，再引入 `{}` 等于两套括号；与 `match`/闭包体的边界也更难讲清。
- 否决：心智模型成本 > 收益。

### 方案 C：载荷收敛为单一 struct 类型

```
struct CapacityDetails:
    limit: Int
    got: Int

enum MemoryError:
    CapacityExceeded(CapacityDetails)
```

- 这是当前绕行方案，能工作但每个变体配一个 struct，命名空间翻倍；模式匹配多一层嵌套，错误体多一层 JSON。
- 可作为兼容路径保留，但不应作为语言级答案。

### 对比结论

| 维度 | A 命名实参 | B 大括号 | C 单 struct |
|------|-----------|----------|-------------|
| 新关键字 | 0 | 0 | 0 |
| 与 struct 构造一致性 | 高 | 低 | 高 |
| 模式匹配可读性 | 高 | 中 | 低（双层解构） |
| 实现面 | 中（AST+checker+四后端元数据） | 中高（新括号语法） | 0（现状） |
| 兼容风险 | 低 | 中 | 无（但表达力差） |

## 4. 推荐方案与理由

**推荐方案 A。** 理由：

1. **一套心智模型**：`User(id: 1)` 与 `MemoryError.CapacityExceeded(limit: 10, got: 12)` 完全同构，AI 只需学一次命名实参。
2. **零关键字成本**：定位主张 #3 的关键字预算（当前 22 个）不受影响。
3. **向后兼容**：位置变体原样保留，现有测试基线无需改动。
4. **Display 可稳定**：字段名进入 Display 后，错误日志与 RFC-0012 的错误体映射都能稳定（对照 §1 第 6 条）。

## 5. 影响面

| 层 | 改动点 |
|----|--------|
| parser/AST | `Variant` 增加字段名（或 `Vec<VariantField>`）；`parse_enum` 解析 `name: Type`；模式解析 `name: pat`；命名/位置混写诊断 |
| checker | 变体字段表注册；构造按名对位；模式绑定按名；重复字段名/未知字段/缺失字段诊断（沿用 D0101 或新 D 码）；D0117 裸标识符告警逻辑不变 |
| interp | 构造按声明序重排 payload；模式解构按字段索引；Display 输出 `V(limit: 10, got: 12)` |
| vm/compiler | `MakeVariant` 增加字段名元数据；match 编译按索引；无运行期额外分配 |
| native/wasm | 共享 `Value`/`display`；仅元数据透传 |
| fmt | 命名与位置两形态格式化、幂等与注释保留 |
| 文档 | 语法规格 §3（variant 产生式）、语言教程 enum 节、示例 1 错误类型；`std.dyi` 无改动（内建 enum 不入 dyi） |

## 6. 风险与反悔条件

- **位置/命名双轨的 Display 分歧**：位置变体继续 `V(1, 2)`，命名变体 `V(limit: 1, got: 2)`——需在规格中写死，避免 fmt 与日志各自解释。
- **模式省略字段的语义**：若允许 `case V(limit: n)` 省略其余字段，必须规定省略字段视为 `_`，否则 AI 会误以为要求全绑定。草案建议 v1 要求全字段书写（或显式 `_`），把省略留作开放问题。
- **泛型变体**：`enum E[T]: V(value: T)` 的字段名与类型参数交互需 checker 同步实例化，实现时补单测。
- **反悔条件**：若命名载荷在真实项目中采用率低、且模式匹配实现复杂度显著上升，则撤回命名形态、保留位置形态（位置形态永远有效）。

## 7. 开放问题

1. 模式能否省略字段（`case V(limit: n):` 其余自动 `_`）？还是必须全字段书写？
2. 是否支持同名简写 `case V(limit, got):`（绑定变量与字段同名）？建议 v1 不做，减少隐式绑定。
3. 位置变体能否用命名模式解构？建议禁止（避免顺序耦合伪装成命名）。
4. Display 统一为 `V(limit: 10, got: 12)`（与 struct 同格式）是否可接受？
5. 命名载荷与 RFC-0012 的「enum → JSON」映射如何共用字段名（`{"variant": "...", "limit": 10}` vs `{"variant": "...", "data": {...}}`）？

## 8. 决策记录（2026-12-10 定案并落地）

- 采用方案 A；位置载荷与命名载荷并存，同一变体不可混写。
- 命名模式**必须全字段书写**（v1 不支持省略字段与同名简写），缺失字段报 D0101。
- 位置变体不接受命名构造/命名模式，命名变体不接受位置构造/位置模式（D0101）。
- 构造写法顺序无关，payload 按字段声明序存放；模式按字段名映射到声明序索引。
- Display 命名形态为 `V(field: value, ...)`；位置形态保持 `V(value, ...)`。
- `enum → JSON` 字段名映射归 RFC-0012 处理，本 RFC 只保证字段元数据可查询；RFC-0012 最终采用「enum → Display 字符串」（方案 B），未消费结构化字段名。
