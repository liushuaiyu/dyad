# RFC-0019：trait 与泛型界（设计提案，未实现）

- 状态：**设计提案 Proposal（2026-12-19）——本文只做设计，不实现 trait 系统**
- 关联：差距分析 v1/v2 §7 清单 #13、Engram 接口契约 §4（`Arc<dyn Embedder>` → enum 派发）、
  规格暂缓清单（自定义 trait 定义/泛型函数）
- 现有能力：RFC-0008 已支持泛型 `struct` 与空 `struct`（如 `Box[T]`）；**不支持**
  自定义 trait、泛型函数/方法上的类型参数约束。

## 动机

Engram 需要注入 `Embedder`（默认 HashFNV / 远程）与 `Store` 实现。当前用
`enum Embedder { HashFNV(...), ... }` + 每个方法穷尽 `match` 模拟 trait：

- 优点：零语言改动、穷尽性由 checker 保证、无动态派发；
- 痛点（T-DM4-04 实测）：每新增一个变体要改全部派发点（embedder 五方法 +
  各模块 match），调用方无法约束「只依赖嵌入能力、不依赖具体变体」；
- 生态视角：库作者无法声明「参数须实现某组方法」，只能用文档约定或枚举联合。

本 RFC 给出 trait/泛型界的最小可行设计，供后续真实需求触发时落地；
**当前 Engram v1 仍推荐 enum 派发**（见「不实施理由」）。

## 设计草案

### 1. trait 声明

```dyad
trait Embedder:
    fn embed(self, text: String) -> Result[List[Float], String]
    fn dim(self) -> Int
    ## 带默认实现的方法（可选，v1 仅允许无默认值以简化语义）
```

- 方法签名使用现有类型语法；`self` 按值/引用语义与现有 `impl` 方法一致；
- trait 不含字段、不含关联类型/泛型方法（v1 范围外，避免高阶类型复杂度）；
- trait 名称进入类型命名空间，可与 struct/enum 同名冲突时报诊断（D0xxx）。

### 2. impl 实现

```dyad
impl Embedder for HashEmbedder:
    fn embed(self, text: String) -> Result[List[Float], String]:
        ...
    fn dim(self) -> Int:
        ...
```

- 沿用现有 `impl Type:` 块形状，新增 `for Type` 子句；
- checker 校验：方法名/参数个数/参数类型/返回类型与 trait 声明一致，
  缺失方法报错并列出缺失项；
- 一个类型可实现多个 trait；方法名冲突时须通过类型标注消解（或报歧义）。

### 3. 泛型界（静态派发）

```dyad
fn build_index[E: Embedder](e: E, docs: List[String]) -> Result[Index, String]:
    ...
```

- 语法：`[T: Trait1 + Trait2]` 约束列表（与现有 `struct Box[T]` 方括号风格一致）；
- 语义：**单态化**（monomorphization）——编译期为每个具体类型实参生成实例，
  vm/interp/native/wasm 均可沿用现有泛型 struct 的类型实参机制；
- checker 在函数体内把 `e.embed(...)` 解析到 trait 声明签名，并要求 `E` 的界
  覆盖所用方法；调用点检查实参类型实现了所需 trait；
- 不在本 RFC 范围：`dyn Trait` 动态对象、trait 对象容器、关联类型、默认方法体、
  blanket impl、trait 继承。后续若需动态注入，可增加 `dyn Trait`（fat pointer）
  作为独立 RFC。

### 4. 与现有特性交互

- **must 契约**：trait 方法参数/返回值的 `must` 约束照常生效；
- **enum 穷尽 match**：保持现有语义，trait 不替代 enum 的穷尽性；
- **模块系统**：trait 与 impl 遵循 `pub`/D0115 可见性规则；跨包导出 trait 需
  `pub trait`；
- **诊断**：新增诊断码（如 D0123 trait 方法签名不符、D0124 类型未实现 trait），
  遵循路线图铁律 #1（每个新特性带错误快照测试）。

## 分期落地建议（触发制）

1. **阶段 0（当前）**：enum 派发模拟，文档标注规避模式；不新增语言特性。
2. **阶段 1**：`trait` 声明 + `impl Trait for Type` + checker 校验（无泛型界，
   调用点用具体类型静态解析）——解决库 API 约束与文档化。
3. **阶段 2**：泛型函数 `[T: Trait]` + 单态化——解决通用算法复用。
4. **阶段 3（按需）**：`dyn Trait` 动态派发——仅在插件/运行时替换真实需求出现时评估。

## 不实施理由（诚实边界）

- Engram 当前只有两个嵌入器实现且编译期已知，enum 派发零运行时开销、穷尽性更强；
- 泛型函数单态化会放大编译产物与错误信息复杂度，需先验证真实复用需求；
- 语言定位强调「无借用/所有权心智负担」，trait 设计须避免引入生命周期/对象安全
  等 Rust 级复杂度。

## 反悔/触发条件

- 出现 ≥3 个独立库因「无法约束实现方法」而复制文档约定或巨型 enum；
- 出现需要运行时替换实现（插件/热更新）的真实需求；
- 届时从阶段 1 开始落地，并同步 EBNF、标准库文档、诊断码表与 parity 测试。
