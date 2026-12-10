# RFC-0012：HTTP 错误体序列化（enum 字段的稳定映射）

> 状态：已落地 Accepted（2026-12-10）

| 项 | 内容 |
|----|------|
| 提出 | 2026-12-10（T-DM1-11：含 enum 字段的 struct 错误回落成 `{"error": "<display>"}`，结构信息与字段名丢失） |
| 背景 | handler 返回 `Result[R, E]`；E 的 JSON 形态目前依赖 `json.stringify` 的 JsonValue 契约，enum 不在契约内 → 整棵错误体回退成 Display 字符串 |
| 关联 | [标准库 §4.2 错误映射](../标准库_v1.md)、[待办清单 P1](../../待办清单.md)、RFC-0007（enum 命名字段与 Display）、RFC-0010（鉴权错误）、RFC-0011（动作端点） |

## 1. 动机与现状证据

### 1.1 需求

HTTP API 的错误体应当机器可读且稳定：客户端需要按 `code/field/message` 分支处理，而不是解析一段人类可读字符串。当前：

- `E` 是不含 enum 的 struct → `http_json_response` 走 `struct_to_json_map` + `json_stringify`，可得到对象；
- `E` 含 enum 字段（如 `code: ErrorCode`）→ `struct_to_json_map` 递归后得到含 `EnumVariant` 的 Map，`json_stringify` 对非 Option 的 enum **直接报错**，于是整个 handler 返回值回落为 `{"error": "<display of whole E>"}`——**所有其它字段一起丢失**。

### 1.2 现状证据

1. `http_json_response`：先尝试 `struct_to_json_map(v).and_then(json_stringify)`，任一失败就 `json_error_body(&display(v))`（[interp.rs](../../crates/interp/src/interp.rs#L3070-L3080)）。
2. `json_stringify` 明确拒绝非 Option enum：
   `json.stringify 不支持 enum {enum_name}（契约仅收 JsonValue）`（[interp.rs](../../crates/interp/src/interp.rs#L3974-L3984)）。
3. `struct_to_json_map` 只把 struct/List/Option 递归转换，enum 原样保留（[interp.rs](../../crates/interp/src/interp.rs#L4019-L4048)），因此含 enum 字段的 struct 必定在 stringify 阶段失败。
4. Display 的 struct 形态为 `Name(k: v, ...)`（[value.rs](../../crates/interp/src/value.rs#L333-L345)），但 struct 字段存储在 **HashMap**（[value.rs](../../crates/interp/src/value.rs#L36)），多字段时 Display 顺序不确定；enum 为位置拼接 `V(10, 12)`（[value.rs](../../crates/interp/src/value.rs#L347-L356)）。
5. 结果：`{"error":"ValidationError(code: Unauthorized, field: token)"}` 这类字符串无法稳定按字段解析，且字段顺序可能抖动（对照 §1.4）。
6. `json.stringify` 的用户契约（[std.dyi](../../crates/syntax/std.dyi#L111-L120)、[标准库 §2](../标准库_v1.md)）只收 JsonValue，本 RFC **不修改**这一契约。

## 2. 目标与非目标

**目标**

1. HTTP 边界对错误值（以及 Ok 返回值）给出**稳定、可文档化**的 JSON 映射。
2. 含 enum 字段的 struct 不再整棵回落：保留其它字段，enum 字段有确定表示。
3. 映射与字段声明序无关地稳定（对象键序不影响语义，但同值多次响应应逐字一致）。
4. 不改变用户可见的 `json.stringify` 契约与 `std.dyi` 签名。
5. 状态码语义不变：`E` 实现 `status()` 用其返回值，否则 500。

**非目标**

- 用户自定义任意类型的 JSON 编码（trait/派生宏）——等 trait 系统 RFC。
- 响应头/内容协商。
- JSON 数字精度、大整数等通用序列化问题（独立议题）。
- 把 enum 变成「可被 `json.stringify` 接受」的 JsonValue（那会扩大 std.dyi 契约，属于另一决策）。

## 3. 方案对比

设错误类型：

```
enum ErrorCode:
    Unauthorized
    NotFound(id: String)

struct ApiError:
    code: ErrorCode
    message: String
```

### 方案 A：enum → 结构化对象

```
{"error": {"variant": "Unauthorized"}}
{"error": {"code": {"variant": "NotFound", "data": {"id": "m1"}}, "message": "..."}}
```

- 机器可读最强；但 `error` 字段类型不稳定（字符串 ↔ 对象），既有客户端（当前拿到字符串）全部受影响。
- 需要定义位置载荷（数组）与命名载荷（对象）两套 `data` 形态，与 RFC-0007 强耦合。
- 否决为默认，可作为将来的 opt-in。

### 方案 B：enum → 稳定 Display 字符串，逐字段降级（推荐）

```
{"error": {"code": "Unauthorized", "message": "missing token"}}
{"error": {"code": "NotFound(id: \"m1\")", "message": "..."}}
```

- 在 HTTP 边界做专用递归转换 `error_to_json`：
  - struct → 对象（字段按**声明序**或稳定排序；推荐 BTreeMap 键序，现状 `struct_to_json_map` 已是 BTreeMap）
  - List → 数组
  - Map → 对象
  - Option → `null` / 值（与 `json.stringify` 一致）
  - 用户 enum → 其 Display 字符串
  - 基本类型 → 原值
  - 其它不可表达值（Task/闭包等）→ Display 字符串（与 enum 同策略，避免再次整棵回落）
- 同步修复 Display 的确定性：
  - struct 字段顺序改为声明序（运行时保存字段序，或按字段名排序）；当前 HashMap 迭代序不确定，必须消除；
  - enum Display 采用 `V(field: value)`（RFC-0007 命名载荷后），无载荷为 `V`。
- `{"error": <converted>}` 外层保持不变；字符串 enum 时与现状 `{"error":"Unauthorized"}` 完全一致，**大多数现有客户端不受影响**。

### 方案 C：用户提供 `to_json` / `impl JsonEncodable`

```
impl ApiError:
    fn to_json(self) -> Map[String, V]:
        ...
```

- 最灵活，但 v1 无 trait/派生机制；方法名与调用方式需新约定；且错误路径要在装配层反射调用，复杂且易漏。
- 可作为 v2 的 opt-in 覆盖机制；否决为默认。

### 方案 D：维持现状（整棵回落）

- 实现成本 0，但错误体不可解析、字段顺序不稳定、信息丢失；与「HTTP API 验证回路」定位冲突；否决。

| 维度 | A 结构化 enum | B Display 字符串 | C 用户 to_json | D 现状 |
|------|---------------|------------------|----------------|--------|
| 机器可读 | 高 | 中（按字段拆开后高） | 高 | 低 |
| 兼容现有客户端 | 低 | 高 | 高 | — |
| 实现面 | 中 | 小（HTTP 专用转换 + Display 稳定） | 大 | 0 |
| 与 RFC-0007 耦合 | 强 | 中（Display 格式） | 弱 | — |
| 信息保留 | 高 | 中高（保留其它字段） | 高 | 低 |

## 4. 推荐方案与理由

**推荐方案 B（逐字段降级 + 稳定 Display），并把方案 A/C 留作后续 opt-in。**

理由：

1. **最小破坏**：`{"error": "<string>"}` 的既有形态对裸 enum 保持不变；只有「struct 含 enum 字段」这一原先整棵回落的场景改善为保留字段。
2. **信息不再丢失**：`message`、`field` 等非 enum 字段全部保留，客户端可按字段解析，enum 字段退化为稳定字符串。
3. **不动 `json.stringify` 契约**：转换只在 HTTP 边界发生，用户代码里 `json.stringify` 的行为与错误信息不变。
4. **落地成本低**：一个递归转换函数 + 修 Display 顺序；无需新类型、新 trait、新语法。
5. **可演进**：将来若需要 `{"variant": ...}` 结构化 enum，可在 `error_to_json` 内按配置/版本切换，或在方案 C 的 `to_json` 覆盖点接入。

## 5. 影响面

| 层 | 改动点 |
|----|--------|
| interp | 新增 `error_to_json`（HTTP 边界专用）；`http_json_response` 改用它；enum 字段 → Display；其它不可表达值同策略 |
| 显示层 | `Value::Struct` 字段顺序确定化（声明序或排序），保证 Display 稳定；enum Display 支持 RFC-0007 的字段名 |
| checker | 无源码语义改动；若 `E` 含不支持类型的字段，v1 不再需要静态诊断（运行期有稳定降级） |
| vm/compiler | HTTP server 仅 interp；若未来 vm 落地 server，复用同一转换函数（放共享 crate） |
| std.dyi | 不变（`json.stringify` 契约不收 enum） |
| 文档 | 标准库 §4.2 错误映射：新增「enum 字段 → Display 字符串、struct 字段保留」规则与示例；语言教程 HTTP 错误节；RFC-0007 的 Display 规格交叉引用 |
| 测试 | 双后端无关（HTTP 仅 interp）；新增单测：裸 enum、含 enum 字段的 struct、List[enum]、嵌套 struct、Option 字段、字段顺序稳定、错误值含不可序列化值 |

## 6. 风险与反悔条件

- **Display 稳定性是硬前提**：若字段顺序仍依赖 HashMap，同一错误两次响应可能不同 → 必须在本 RFC 落地时一并修复（否则方案 B 不成立）。
- **敏感信息**：错误 Display 可能包含令牌/路径等；建议文档提醒 `E` 的 Display 不应包含秘密，标准库不额外脱敏。
- **响应体形状变化**：含 enum 字段的 struct 错误从「整棵字符串」变为「对象 + 字符串 enum」，属于 v0.x 可接受的修正，但需在变更记录写明；客户端若依赖旧的整棵字符串需迁移。
- **enum 结构化需求上升**：若客户端普遍要求按变体名/载荷分支，则升级到方案 A（或 C 的 opt-in），本 RFC 被 Superseded。
- **反悔条件**：若真实项目 90% 的错误类型是「单 enum」，方案 B 与现状无差别，可简化为只修 Display；若大量 struct 错误需要结构化 enum，则直接切换方案 A。

## 7. 开放问题

1. 外层是否保留 `{"error": ...}`？还是把 struct 直接作为响应体（`{"code": ..., "message": ...}`，FastAPI 风格）？推荐保留外层，兼容现状。
2. enum Display 的最终格式：`Unauthorized` / `NotFound("m1")` / `NotFound(id: "m1")`？需与 RFC-0007 的命名载荷格式统一。
3. 字段顺序：按声明序（需运行时保存字段序）还是按字段名排序（实现简单、确定）？推荐排序或声明序二选一写死。
4. `Option[enum]`：`None → null`，`Some(e) → e` 的 Display 字符串，是否可接受？
5. 是否给客户端一个「结构化 enum」开关（如 `Server(..., error_format: "structured")`）？v1 建议不做。
6. 与 RFC-0010 的 `Headers`/鉴权错误示例联动：401 的 `WWW-Authenticate` 响应头是否也进入本 RFC 范围？（建议独立。）

## 8. 落地记录（2026-12-10，方案 B）

开放问题定案：

1. **保留外层 `{"error": <converted>}`**（错误路径）；Ok 返回值仍直接作为响应体（struct → 对象），不额外包 `error`。
2. enum Display 与 RFC-0007 统一：无载荷 `Unauthorized`，命名载荷 `NotFound(id: m1)`（字段按声明序，值为 Display 原文），位置载荷 `V(a, b)`。
3. 字段顺序统一按**字段名排序**（JSON 与 Display 一致），不引入运行时声明序元数据。
4. `Option[enum]`：`None → null`，`Some(e) → e 的 Display 字符串`（递归后就是字符串）。
5. v1 不提供「结构化 enum」开关（留作方案 A/C 的后续 opt-in）。
6. `WWW-Authenticate` 等响应头不在本篇范围。

实现落点：

- interp 新增 `error_to_json(v)`（pub，HTTP 边界专用）：struct/Map → 名称序对象、List → 数组、Option 保留、基本类型原样；用户 enum 与其它不可表达值 → Display 字符串。
- `http_json_response`（Ok 路径）改用 `error_to_json`，不再整棵回落；新增 `http_error_response`（Err 路径）输出 `{"error": <converted>}`。
- 显示层：`Value::Struct` 的 Display 字段按名称排序（消除 HashMap 迭代序），保证同值多次响应逐字一致；enum Display 沿用 RFC-0007。
- 变更记录：含 enum 字段的 struct 错误从「整棵 `{"error": "<display>"}`」变为「对象 + enum 字符串字段」；裸 enum 错误形态不变；`json.stringify` 用户契约不变。
- 测试：`crates/interp/tests/http.rs` 覆盖 struct 含 enum 字段（401）、裸 enum、`List[enum]`、嵌套 struct + `Option` None、struct Display 字段序；文档同步标准库 §4.2、语言教程 §6.3/§6.4、RFC-0007 交叉引用。
