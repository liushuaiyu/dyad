# 示例 1：用户管理 API（FastAPI 等价物）

> 用途：以目标代码反推语法，定出语言 v0.1 的初步长相（Phase 0 核心产出）
> 对照：[语言定位声明](../语言定位声明.md)、[开发路线图](../开发路线图.md) Phase 0
> 文件名约定：`main.dyad`（语言定名 **Dyad**，后缀 `.dyad`，2026-11-10）

---

## 1. 目标代码

```python
# main.dyad ─ 示例 1：用户管理 API
# 设计目标：Python 开发者 10 秒读懂；校验零样板；错误显式且编译期安全

## 用户管理服务。类型同时充当 JSON Schema、校验规则与 API 文档，
## AI 助手可根据本文件直接生成客户端与测试代码。

use std.env
use std.http.{Server, Status}
use std.log
use appdb.UserRepo                # Python FFI：直接复用现有 ORM/DB 库

# ── 类型即规约：校验规则内建在类型里 ──────────────────────────

## 创建用户的请求体。校验失败自动返回 422，无需手写 if 检查。
struct CreateUser:
    name  : String   must len(1..=50)
    email : String   must format(Email)
    age   : Int?     must range(0..=150)

## 对外暴露的用户模型。
struct User:
    id    : Int
    name  : String
    email : String
    age   : Int?

# ── 错误：代数类型 + 显式 Result ─────────────────────────────

enum ApiError:
    NotFound(String)
    Conflict(String)
    BadRequest(String)

## 方法不塞进 struct，而是用 impl 附加——数据与行为分离，无继承。
impl ApiError:
    ## HTTP 状态映射。Server 发现错误类型实现了 status() 即自动接管响应。
    fn status(self) -> Status:
        return match self:
            case NotFound(_)   => Status.NotFound
            case Conflict(_)   => Status.Conflict
            case BadRequest(_) => Status.BadRequest

# ── 依赖：显式状态，无全局单例 ───────────────────────────────

struct AppState:
    repo: UserRepo

# ── 处理函数：普通函数，无装饰器 ─────────────────────────────
# 注册到路由时，Server 按参数类型在编译期装配：
#   * AppState          ← server.state 注入
#   * {name} 路径参数   ← 按名匹配同名参数（类型必须可解析，否则编译错误）
#   * 有默认值的参数    ← query 参数
#   * 带 must 的 struct ← JSON body，校验规则来自 must 子句

## 按 ID 查询用户。
fn get_user(state: AppState, id: Int) -> Result[User, ApiError]:
    guard let user = state.repo.find(id) else:
        return Err(ApiError.NotFound("user {id} not found"))
    return Ok(user)

## 分页列出用户。page/size 有默认值 → 自动成为 query 参数。
fn list_users(state: AppState, page: Int = 1, size: Int = 20) -> Result[List[User], ApiError]:
    guard page >= 1 else:
        return Err(ApiError.BadRequest("page must be >= 1"))
    return Ok(state.repo.list(page, size))

## 创建用户。body: CreateUser → 自动 JSON 反序列化 + must 校验。
fn create_user(state: AppState, body: CreateUser) -> Result[User, ApiError]:
    if state.repo.email_taken(body.email):
        return Err(ApiError.Conflict("email {body.email} already registered"))

    ## DbError 经 impl From[DbError] for ApiError 自动转换，? 直接传播
    let user = state.repo.insert(name: body.name, email: body.email, age: body.age)?
    log.info("user {user.id} created")
    return Ok(user)

# ── 组装：一切显式，无魔法 ───────────────────────────────────

fn main():
    let state = AppState(
        repo: UserRepo.connect(env.required("DATABASE_URL")),
    )

    let server = Server(addr: ":8000", state: state)
    server.get ("/users/{id}", get_user)
    server.get ("/users",      list_users)
    server.post("/users",      create_user)

    server.run()   # 每请求一个绿色线程；无 async/await，无函数染色
```

---

## 2. 本示例定下的语法决策

| # | 语法元素 | 决策 | 理由 |
|---|----------|------|------|
| 1 | 块结构 | **缩进块**（Python 式） | 定位声明"Python 的写法"；风险：解析错误恢复复杂，Phase 1 用诊断质量验证，不达标则切大括号（唯一可反悔项） |
| 2 | 注释 | `#` 普通注释，`##` 文档注释 | 文档注释一等公民：进 LSP 悬停、导出给 AI Agent（定位主张 #2"类型即提示词"） |
| 3 | 导入 | `use 路径.{符号A, 符号B}` | 显式选择性导入，无 `import *`；FFI 与标准库同一语法 |
| 4 | 结构体 + 校验 | `struct` 字段 + `must 约束(...)` 子句 | 替代 Pydantic 的装饰器/基类魔法；类型即 JSON Schema（定位主张 #4） |
| 5 | 可选类型 | `Int?`（= `Option[Int]` 缩写） | TS 式后缀问号，书写负担最低 |
| 6 | 错误处理 | `Result[T, E]` + `?` 传播；`guard let x = e else:` 处理 None | 异常退潮后的主流方案；`guard` 使"提前退出"显式可读 |
| 7 | 代数类型 | `enum` 带载荷变体 + `match` 穷尽检查 | 现代语言标配三件套之一 |
| 8 | 方法 | `impl 类型:` 附加方法，`self` 显式 | 数据与行为分离，无继承、无方法重载，组合优先 |
| 9 | 路由 | **无装饰器**：`server.post("/users", fn)` 显式注册 | 拒绝 FastAPI 的运行时魔法；参数装配在**编译期**检查，错误在编译期暴露（定位主张 #3） |
| 10 | 依赖注入 | `AppState` 结构体显式传递，无容器/无全局 | 与 #9 同理：可预测性优先 |
| 11 | 泛型 | 方括号 `Result[T, E]`、`List[User]` | 与索引语法共享视觉，Python 开发者熟悉 |
| 12 | 调用 | 支持命名参数 `insert(name: ..., age: ...)` | 布尔/多参调用可读性 |
| 13 | 字符串插值 | `"user {id} created"`，仅插值表达式 | 无 `%`/format 二选一问题，一种写法 |
| 14 | 并发 | 绿色线程内置于运行时（`server.run` 内部），**无 async 关键字** | 定位主张 #3：避免函数染色（路线图 §二 执行引擎） |
| 15 | 默认参数 | `fn f(page: Int = 1)` → 自动映射为 query 参数 | 一条编译期约定，替代装饰器元数据 |

**语法关键词清单（v0.1 草案，共 16 个）**：`use  struct  must  enum  impl  fn  self  let  guard  else  if  return  match  case  in  and`（最后两个预留给示例 2/3 验证后定案）

---

## 3. 迷你语法骨架（EBNF 起点）

```ebnf
program     = { item } ;
item        = use_decl | struct_def | enum_def | impl_def | fn_def ;
use_decl    = "use" path [ "." "{" path { "," path } "}" ] ;
struct_def  = "struct" IDENT ":" INDENT field { field } DEDENT ;
field       = IDENT ":" type [ "must" constraint { "," constraint } ] ;
enum_def    = "enum" IDENT ":" INDENT variant { variant } DEDENT ;
variant     = IDENT [ "(" type { "," type } ")" ] ;
impl_def    = "impl" IDENT ":" INDENT { fn_def } DEDENT ;
fn_def      = "fn" IDENT "(" params ")" [ "->" type ] ":" block ;
block       = INDENT { stmt } DEDENT ;
stmt        = let_stmt | guard_stmt | if_stmt | return_stmt | expr_stmt ;
guard_stmt  = "guard" [ "let" pattern "=" ] expr "else" ":" block ;
expr        = ...（match 表达式、插值字符串、调用、运算符——Phase 1 细化）
```

---

## 4. 对照定位声明自检

| 定位主张 | 本示例落实点 |
|----------|--------------|
| #1 诊断回路 | 路由装配、路径参数类型、must 约束全部编译期可报"怎么改"的错 |
| #2 类型即规约 | `must` 子句 = 校验 = 文档 = AI 提示词，四合一 |
| #3 确定性 | 无装饰器/无 DI 容器/无宏/无隐式转换；`##` 文档注释与显式注册 |
| #4 内建验证 | `must` 为语言特性而非库；校验失败自动 422 |
| #5 FFI 一等公民 | `use appdb.UserRepo` 与标准库语法一致 |

---

## 5. 遗留待定项（写示例 2/3 或 Phase 1 时定案）

1. **缩进 vs 大括号**——唯一重大可反悔项，判据：Phase 1 解析器错误恢复质量
2. `guard let` 是否保留，还是统一用 `?` + `From[Option]` 转换
3. `must` 约束的边界：哪些约束函数属于 std（`len/format/range/in/one_of/regex`…），是否允许自定义约束函数
4. 字符串插值是否允许格式化（`{price:.2f}`）——倾向 v0.1 只做纯插值
5. `impl From[DbError] for ApiError` 的转换推导规则细节
6. 泛型约束语法（`T must Comparable` 还是 where 子句）——示例 3 用到再定
