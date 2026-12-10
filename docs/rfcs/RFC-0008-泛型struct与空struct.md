# RFC-0008：泛型 struct / 空 struct

> 状态：已落地 Implemented（2026-12-10）

| 项 | 内容 |
|----|------|
| 提出 | 2026-12-10（T-DM1 编码实测：无泛型 struct、无空 struct） |
| 背景 | enum、fn、impl 均已有类型参数，唯独 struct 缺位；空 struct（unit struct）也无法声明，导致「无字段状态/标记类型」只能用占位字段或裸 Unit 凑 |
| 关联 | [语法规格 §3](../语法规格_EBNF_v0.1.md)、[待办清单 P1](../../待办清单.md)、[差距分析 v2](../Engram对Dyad差距分析_v2.md)、RFC-0007（命名载荷字段模型）、决策 #9（无界泛型定案） |

## 1. 动机与现状证据

### 1.1 泛型 struct 缺失

T-DM1 期间需要「带类型参数的结果箱 / 配置容器」，但只能退化为具体字段类型或 `Map[String, V]`（后者又会触发 json 的 V 统一变量限制）。现状：

1. `StructDef` 只有 `name` 与 `fields`，**没有** `type_params`（[ast.rs](../../crates/syntax/src/ast.rs#L88-L96)）。
2. `parse_struct` 解析完名字后直接期待 `:`（[parser.rs](../../crates/syntax/src/parser.rs#L362-L393)）；写 `struct Box[T]:` 实测报
   `D0006 1:11 此处应为 Colon，实际是 '['`（2026-12-10）。
3. 对照：enum 已有 `type_params`（[ast.rs](../../crates/syntax/src/ast.rs#L116-L125)、[parser.rs](../../crates/syntax/src/parser.rs#L412-L445)）；`impl Foo[T]:` 已能解析（`ImplTarget::Inherent { name, type_args }`，[ast.rs](../../crates/syntax/src/ast.rs#L148-L154)）；用户 fn 泛型已完全支持（决策 #9）。
4. 内建泛型 `Result[T,E]` / `List[T]` / `Map[K,V]` / `JoinError[E]` 已证明「名义类型 + 类型实参 + 运行时擦除」路线可行。

### 1.2 空 struct 缺失

需要「无字段状态类型」（如 `struct NoState`、标记类型、HTTP state 占位）时：

1. `struct Marker:` 后直接跟下一顶层项，实测报
   `D0006 3:1 此处应为 Indent，实际是 'fn'`（2026-12-10）。
2. 原因：`indented_block` 强制 `NEWLINE + INDENT`（[parser.rs](../../crates/syntax/src/parser.rs#L203-L218)），空块没有 INDENT 可吃。
3. 绕行：塞一个无用字段（如 `n: Int`），或直接用 `Unit`——前者污染类型语义，后者失去名义类型与 `impl` 挂载点。

## 2. 目标与非目标

**目标**

1. `struct Box[T]: value: T` 可声明、可构造、可在注解与 `impl Box[T]` 中使用。
2. 构造支持显式类型实参 `Box[Int](value: 1)`（复用 2026-12-10 已落地的 `Expr::Call.type_args`），并允许从字段实参推断 `Box(value: 1)`。
3. 空 struct 可声明（建议 `struct Marker`，无冒号），构造 `Marker()`，可作为 state / 标记 / `impl` 目标。
4. 序列化：空 struct → `{}`；泛型 struct 的 JSON 形态与同名字段 struct 一致（类型实参运行时擦除）。
5. 相等：名义类型同一性（`Box[Int]` 与 `Box[Float]` 不等），空 struct 所有实例相等。

**非目标**

- 泛型界（`where` / `T must Comparable`）：决策 #9 已定案无界泛型，界语法等 trait 系统 RFC。
- 字段默认值、变型（variance）、子类型。
- 泛型 struct 的运行时反射（类型实参不求可见）。
- 空 enum（无变体）——不在本篇范围。

## 3. 方案对比

### 3.1 泛型 struct 的三种路线

**方案 A：镜像 enum/fn 的类型参数（推荐）**

```
struct Box[T]:
    value: T

fn main():
    let a = Box[Int](value: 1)      # 显式
    let b = Box(value: "hi")        # 从字段实参推断 T=String
    let c: Box[Float] = Box(value: 1.5)
```

- 语法：`struct IDENT [ "[" IDENT { "," IDENT } "]" ] ":"`，与 enum 完全一致。
- checker：注册 `StructDef.params`；类型构造 `Ty::Struct(name, args)`；每个具体实参惰性实例化（同 `JoinError[E]` 的既有做法）；实参不变（invariant）。
- 构造：`Box[Int](...)` 直接可解析；省略实参时按命名实参的表达式类型推断，字段间冲突报 D0101。
- 空泛型 struct（如 `struct Tag[T]`）无法从字段推断 → 必须显式 `Tag[Int]()` 或有注解。

**方案 B：单态复制 / 宏展开**

- 编译期按使用点复制 struct 定义。行为可行，但诊断、fmt、doc、LSP 都会看到复制体，且与 Dyad「一份源码四后端一致」的模型冲突；否决。

**方案 C：类型擦除到 `Map[String, V]`**

- 让泛型 struct 退化为 Map，零实现成本，但失去名义类型、字段静态检查与 `impl` 挂载；与定位主张 #1（静态类型可验证）冲突；否决。

| 维度 | A 镜像类型参数 | B 单态复制 | C 擦除为 Map |
|------|---------------|-----------|-------------|
| 类型安全 | 高（字段静态检查） | 高 | 低 |
| 与 enum/fn 一致性 | 高 | 低 | 低 |
| 运行时表示 | 擦除（同现有 Struct） | 多份 | Map |
| 诊断/文档 | 直接 | 复制体噪声 | 丢失 |
| 实现成本 | 中 | 高 | 低 |

### 3.2 空 struct 的三种写法

**方案 A：无冒号 unit struct（推荐）**

```
struct Marker
struct NoState

fn main():
    let m = Marker()
```

- 语法：`struct IDENT` 后不跟 `:` 即字段为空；实现只在 `parse_struct` 加一个分支，不动 lexer。
- 与 Rust unit struct 心智一致，AI 生成稳定。
- `impl Marker:` 与普通 struct 一致；构造 `Marker()`（复用现有调用语法）。

**方案 B：`struct Marker:` + 空缩进块**

- 需要 lexer 为空块发出 INDENT，或 parser 做「下一 token 非 INDENT 则零字段」的特判。
- 缩进敏感语言里「冒号后什么都没有」是反直觉写法，fmt 也难表达；不推荐。

**方案 C：`type Marker = Unit`**

- 零实现，但失去名义类型：任何 `Unit` 都能赋给 `Marker`，`impl` 也无处挂载；否决。

## 4. 推荐方案与理由

**推荐：泛型用方案 A（镜像 enum/fn），空 struct 用方案 A（无冒号 unit struct）。**

理由：

1. **一致性**：类型参数在 enum/fn 已存在，struct 只是补齐同一套语法；AI 不需要学新规则。
2. **最小语法增量**：`struct Ident` 与 `struct Ident:` 两个产生式，lexer 零改动。
3. **运行时零成本**：`Value::Struct(name, fields)` 继续保持类型实参擦除，四后端行为不变；类型实参只活在 checker 与文档层。
4. **真实需求已被 T-DM1 背书**：配置/结果容器是业务代码高频形态，不是假想需求。

## 5. 影响面

| 层 | 改动点 |
|----|--------|
| parser/AST | `StructDef` 增加 `type_params: Vec<String>`；`parse_struct` 解析 `[T, ...]` 与无冒号空体；构造端复用 `Expr::Call.type_args` |
| checker | struct 注册表携带类型参数；类型构造 `Ty::Struct(name, args)` 与不变统一；构造推断/显式实参；`impl Box[T]` 方法实例化；`must` 约束在泛型字段上的处理规则；空 struct 类型与相等 |
| interp | 构造/字段访问不变（运行时擦除）；`Display` 是否显示 `Box[Int]` 需定案（建议不显示，保持 `Box(value: 1)`）；空 struct 构造与 `{}` 序列化 |
| vm/compiler | `MakeStruct` 不变（字段名表已足够）；泛型方法调用点的类型实参仅影响 checker，不产生新指令 |
| native/wasm | 共享 `Value` 表示；无新语义 |
| fmt | `struct Box[T]:` 与 `struct Marker` 的格式化与幂等 |
| 文档 | 语法规格 §3（struct_def 产生式）、语言教程「泛型与 From」专节（待办骨架项②）、`std.dyi` 无改动 |

## 6. 风险与反悔条件

- **运行时擦除导致错误信息丢类型实参**：`Box[Int]` 与 `Box[Float]` 在 Panic 里都显示 `Box(...)`。若诊断质量不达标，可在 `Value::Struct` 增加可选 `type_args` 字段（增内存），作为反悔路径；先按擦除实现。
- **HTTP body 装配**：`build_body_struct` 按类型末名识别 must struct（[interp.rs](../../crates/interp/src/interp.rs#L3150-L3157)）；泛型 struct 若作 body，需要 checker 先把类型实参固定为具体类型，再按末名装配。`Box[Int]` 作 state 时无此问题（值注入）。
- **构造推断歧义**：多字段互相约束（`Pair[T](a: T, b: T)` 传 `1` 与 `"x"`）必须报 D0101 而不是任选一个；空泛型 struct 无实参可推断 → 要求显式类型实参或注解。
- **递归泛型 struct**（`struct Node[T]: next: Node[T]?`）：值模型为引用语义 + Option，理论上可行，但需补环与递归实例化的终止测试。
- **反悔条件**：若泛型 struct 在真实代码中 90% 场景只需单实参且与 `Box` 等价，可考虑内建 `Box[T]` 替代用户泛型；若空 struct 被证明主要作 state，可只保留 `Unit` 并撤回 unit struct。

## 7. 开放问题

1. 构造推断是否需要「全字段参与」？建议是：所有出现 `T` 的字段实参必须统一，冲突即 D0101。
2. `struct Marker` 与 `struct Marker:` 是否都接受（后者零字段）？建议只接受无冒号形态，避免空块歧义。
3. `Display` 是否显示类型实参（`Box[Int](value: 1)` vs `Box(value: 1)`）？倾向不显示。
4. 泛型字段上的 `must` 约束：v1 禁止（类型未知无法静态校验），还是延迟到实例化时执行？
5. `impl Box[T]` 的方法是否允许在方法体内使用 `T` 的字段类型（如返回 `T`）？建议允许，按实例化检查。
6. 与 RFC-0007 的交互：泛型 enum 的命名字段如何共享同一套字段/类型参数解析？

## 8. 落地记录（2026-12-10）

按推荐方案（泛型 = 镜像 enum/fn；空 struct = 无冒号 unit struct）实现，开放问题定案如下：

| 问题 | 定案 | 实现 |
|------|------|------|
| 1 构造推断全字段参与 | 是；冲突报 D0101 | 每个类型参数一个推断变量，字段实参逐位统一 |
| 2 `struct Marker:` 空块 | 不接受，只接受无冒号形态 | `parse_struct` 无冒号分支；冒号后仍要求 INDENT |
| 3 Display 显示类型实参 | 否 | `Value::Struct` 运行时擦除，`Box(value: 1)` |
| 4 泛型字段 `must` | 照常允许 | `must` 在运行时按实际值执行，检查层不依赖字段静态类型 |
| 5 `impl Box[T]` 方法体用 `T` | 允许，按实例化检查 | impl 级 gen scope；`fn_scheme`/`check_fn` 注入，`conv_type` 由内向外查找 |
| 6 与 RFC-0007 共享 | 各自解析器分支，类型参数统一用 `parse_type_params` | — |

落地范围：

- **AST/parser**：`StructDef.type_params`；`struct Name[T, ...]`；无冒号 unit struct；构造复用 `Expr::Call.type_args`。
- **checker**：`structs` 改为 `StructInfo`（类型参数 + AST 字段类型），字段按类型实参惰性实例化；`Ty::Struct(name, args)` 不变量统一；`impl Box[T]` 隐式泛型作用域；空 struct 类型与相等。
- **interp/vm/native/wasm**：运行时完全擦除，`MakeStruct` 不变；空 struct 构造为 `Struct(name, {})`，JSON `{}`、Display `Marker()`。
- **fmt/doc**：`struct_head` 渲染 `[T, ...]`，空 struct 无冒号；`dyad doc` 同步。
- **测试**：check 正反例（显式/推断/冲突/impl 泛型/空 struct/泛型空 struct）、interp 运行、interp↔vm parity、fmt 幂等。

后续若诊断需要展示类型实参，可按 §6 反悔路径在 `Value::Struct` 增加可选 `type_args`。
