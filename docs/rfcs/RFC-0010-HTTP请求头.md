# RFC-0010：HTTP handler 读取请求头

> 状态：已落地 Accepted（2026-12-10）

| 项 | 内容 |
|----|------|
| 提出 | 2026-12-10（T-DM1-11：访问令牌只能走 query `token`，无法使用 `Authorization`） |
| 背景 | `std.http` 的 handler 装配只覆盖路径参数 / query / body / state，没有请求头入口；HTTP 解析层目前只保留 `Content-Length` |
| 关联 | [标准库 §4.1 Server](../标准库_v1.md)、[待办清单 P1](../../待办清单.md)、[示例 1 HTTP API](../../examples/示例1_HTTP_API.md)、RFC-0011（路由参数后缀）、RFC-0012（错误体） |

## 1. 动机与现状证据

### 1.1 需求

标准 HTTP 鉴权约定把令牌放在 `Authorization: Bearer <token>`。Dyad v1 的 handler 无法读取该头，用户只能：

- 把令牌放 query `?token=...`（会进日志、浏览器历史、Referer，安全上不应作为唯一方案）；
- 或自建中间层/反向代理改写请求——超出语言标准库职责。

T-DM1-11 已经把 admin 令牌降级到 query 参数并记录为契约偏移（见[待办清单](../../待办清单.md)对应条目的实测记录）。

### 1.2 现状证据

1. **HTTP 解析层丢弃请求头**：`read_http_request` 逐行读取请求头，但只有 `Content-Length` 被解析，其余全部丢弃（[interp.rs](../../crates/interp/src/interp.rs#L3230-L3257)）；`HttpRequest` 只有 `method/path/query/body` 四个字段（[interp.rs](../../crates/interp/src/interp.rs#L3223-L3228)）。
2. **装配层没有 header 分支**：handler 形参依次判定路径参数 → 有默认值（query）→ must struct（body）→ 剩余唯一形参（state）（[interp.rs](../../crates/interp/src/interp.rs#L3116-L3170)）。
3. **checker 同样只认四类**：非路径、无默认值、非 must struct 的形参一律归为 state，且至多一个（[checker.rs](../../crates/check/src/checker.rs#L2975-L2995)）。
4. 实测（2026-12-10）：handler 写 `fn h(headers: Map[String, String], st: St)`，check 报
   `D0112 handler h 有多个无法装配的形参（headers, st）` 与
   `D0101 handler state 形参类型与 Server state：期望 St，实际 Map[String, String]`。
5. `std.dyi` 的 `Server.get/post/put/delete` 的 handler 以不透明 `Py` 占位，装配规则写在 checker/文档中，无 `Headers`/`Request` 类型。

## 2. 目标与非目标

**目标**

1. handler 可按名读取任意请求头，至少覆盖 `Authorization`、自定义头、`Content-Type`。
2. 头名大小写不敏感（HTTP 规范），重复头有明确策略。
3. 不改变现有路径参数 / query / body / state 的装配语义；新入口是可选的。
4. 不新增关键字；类型检查仍能发现「多个 state」「未知装配」等错误。

**非目标**

- 完整 `Request` 对象（method/path/headers/query/body 一次性暴露）——留作后续 RFC；本篇只解决「读头」。
- 响应头自定义（`Response` 构造/返回头）——独立需求。
- Cookie 解析、multipart、chunked 等传输层能力。
- 中间件/过滤器链。

## 3. 方案对比

### 方案 A：引入不透明 `Headers` 类型形参（推荐）

```
fn get_memory(headers: Headers, id: String, st: AppState) -> Result[Memory, ApiError]:
    guard let auth = headers.get("Authorization") else:
        return Err(ApiError.Unauthorized)
    guard let token = auth.strip_prefix("Bearer ") else:
        return Err(ApiError.Unauthorized)
    ...
```

- `std.dyi` 增加 `std class Headers:`：
  - `fn get(self, name: String) -> Option[String]`（大小写不敏感；重复头策略见 §7）
  - `fn has(self, name: String) -> Bool`
  - `fn all(self, name: String) -> List[String]`（v1 可选，建议一并给出）
  - `fn names(self) -> List[String]`（可选，便于日志/调试）
- checker：形参类型为 `Headers` 时归为「头参数」，至多一个；与路径参数同名冲突报 D0112；不参与 state 唯一性计数。
- 装配：`http_call_handler` 在路径参数之后、query 之前注入 `Value::Headers`。
- 运行时：`HttpRequest` 增加 `headers: Vec<(String, String)>`（保序、保留重复）；`Headers.get` 大小写不敏感查找。

### 方案 B：`Request` 全量对象

```
fn h(req: Request, st: AppState) -> ...:
    guard let auth = req.headers.get("Authorization") else: ...
```

- 表达力最强，未来 method/path/body 都可从 `req` 取；但会与现有隐式装配（must struct → body、默认值 → query）形成两套写法，且 `req.body` 与 must struct 校验无法自动衔接（must 校验在装配层，不在 handler 内）。
- 实现面大：新类型 + 新方法族 + checker 装配分支 + 文档迁移；与 v1「最小面」风格不符。建议作为 v2 方向，不在本篇定案。

### 方案 C：魔法 `Map[String, String]` 形参

```
fn h(headers: Map[String, String], st: AppState) -> ...:
    headers["Authorization"]      # 大小写敏感、重复头丢失
```

- 零新类型、实现最省；但：
  - HTTP 头名大小写不敏感，Map 键做不到（除非规定全部小写化，用户会踩 `Authorization` vs `authorization`）；
  - 重复头（如多个 `Cookie`/`Set-Cookie`）只能保留一个；
  - `Map[String, String]` 也可能被误认为 body/state，装配规则更隐晦。
- 否决。

### 方案 D：服务器级中间件拿到头，再塞进 state

- 需要新增 `server.use(...)`/`before(...)` 与可撤销状态注入，机制远超「读头」本身；且并发下 state 共享可变会引入数据竞争语义。否决（v1）。

| 维度 | A `Headers` 形参 | B `Request` 对象 | C Map 形参 | D 中间件 |
|------|------------------|------------------|------------|----------|
| 大小写不敏感 | 是 | 是 | 否（需约定） | 是 |
| 重复头 | 可表达 | 可表达 | 丢失 | 可表达 |
| 与现有装配兼容 | 高（新增一类） | 中（两套写法） | 中 | 低 |
| 实现面 | 小 | 大 | 很小 | 中高 |
| 文档/学习成本 | 低 | 中 | 低但易错 | 高 |

## 4. 推荐方案与理由

**推荐方案 A（`Headers` 不透明类型形参）。**

理由：

1. **最小面**：只新增一个类型与三个方法，装配规则在现有四类之外加一类，不动 body/query/state 语义。
2. **语义正确**：大小写不敏感与重复头由类型本身承载，而不是靠文档约定。
3. **为 `Request` 留路**：未来 `Request` 的 `headers` 字段可直接返回同一个 `Headers` 值，方案 A 是方案 B 的子集，不会返工。
4. **安全动机直达**：`Authorization` 可按规范读取，query 令牌降级不再是唯一选择。

## 5. 影响面

| 层 | 改动点 |
|----|--------|
| parser/AST | 无源码语法改动；`Headers` 是普通类型名（需加入标准预导入名，避免用户自定义冲突，参照 `Task`/`Channel` 先例） |
| checker | `Headers` 形参分类（至多一个）；与路径参数同名冲突 D0112；state 唯一性计数排除；`std.dyi` 契约登记 |
| interp | `HttpRequest` 增加 headers 字段；`read_http_request` 收集全部头（保序、保留重复）；装配注入 `Value::Headers`；`Headers.get/has/all/names` 内建 |
| vm | http server v1 仅 interp 后端（[value.rs](../../crates/interp/src/value.rs#L55-L56)）；vm/wasm/native 不涉及，若未来落地 server 需同步 |
| std.dyi | 新增 `std class Headers`；`Server` 方法签名不变（handler 仍为 `Py` 不透明占位，装配规则由 checker 校验） |
| 文档 | 标准库 §4.1 装配表新增「`Headers` 形参 → 请求头」行；§4.2 错误体示例补鉴权；语言教程 HTTP 节；示例 1 可新增 Authorization 变体 |
| 预导入 | `Headers` 加入标准预导入名清单（[语法规格 §3](../语法规格_EBNF_v0.1.md#L52)） |

## 6. 风险与反悔条件

- **重复头策略**：`get` 返回首个/逗号合并/最后值必须定案（§7）；不同选择会影响鉴权与 `Set-Cookie` 类头，必须写进契约。
- **敏感头泄漏**：`names()`/日志若把 `Authorization` 打进日志，需要文档提醒；标准库不主动打印头。
- **请求大小/头数量**：当前解析无上限；收集全部头后建议加合理上限（如 100 个 / 64 KiB），超限 → 431/400，防止内存放大（v1 可先记录为开放问题）。
- **预导入名冲突**：`Headers` 成为标准预导入名后，用户同名 struct 需报 D0119 类诊断（与内建前缀冲突的既有机制对齐）。
- **反悔条件**：若真实需求很快升级为「handler 需要 method/path/原始 body」，则本方案被 RFC-00xx（`Request` 对象）替代，`Headers` 作为其字段保留。

## 7. 开放问题

1. 重复头 `get` 的返回值：首个（推荐，简单）／逗号合并（多数头符合 RFC 7230）／最后一个？
2. `Headers` 是否提供 `all(name) -> List[String]` 与 `names() -> List[String]`？建议 v1 至少给 `get`/`has`，其余按需。
3. 头值是否做 `trim` 与百分号解码？建议按 HTTP 原文取值，不做 URL 解码（头不是 URL）。
4. 是否允许 handler 同时有 `Headers` 与 must struct body？建议允许（两者正交）。
5. 预导入名 `Headers` 的大小写与命名空间（是否改成 `http.Headers` 避免污染全局）？
6. 请求头数量/大小的上限与超限状态码。

## 8. 落地记录（2026-12-10，方案 A）

开放问题定案：

1. **重复头 `get` 返回首个匹配**（大小写不敏感）；`all(name)` 保序返回全部同名值。
2. v1 提供 `get/has/all/names` 四个方法。
3. 值按 HTTP 原文：仅 trim 首尾空白，不做 URL 解码。
4. **允许** `Headers` 与 must struct body 并存（两者正交）。
5. `Headers` 作为**全局标准预导入名**（非 `http.Headers`），与 `Server`/`Response` 先例一致。
6. 头数量/大小上限 v1 不强制，记录为开放问题（后续可在 `read_http_request` 增加 100 个 / 64 KiB 限制）。

实现落点：

- `Value::Headers(Rc<Vec<(String, String)>>)`（tag 24），`display` 为 `<headers>`（不展开头值，避免敏感头进日志）。
- `HttpRequest.headers` 收集全部头（保序、保留重复、名字保留原始大小写）；`http_call_handler` 在路径参数之后、query 之前注入。
- checker：预导入名 / 合法类型 / `is_fully_known` 三处加 `Headers`；注册四方法签名；`check_http_assembly` 将 `Headers` 形参单独分类，多个 → D0112，且不计入 state 唯一性。
- `std.dyi` 新增 `std class Headers`；文档同步标准库 §4.1/§4.2、语言教程 §6、语法规格 §3。
- 测试：`crates/interp/tests/http.rs` 覆盖大小写不敏感、重复头、`has/all/names`；`crates/check/tests/infer.rs` 覆盖装配正例与多 `Headers` 形参 D0112。
