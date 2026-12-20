# 语言语法规格 v0.1（EBNF）

> 地位：**词法与语法的权威定义**。语义规则见各决策表（示例 1/2/3），本文与其互为验收标准。
> 验收方式：parser 快照测试——三个示例（[1](../examples/示例1_HTTP_API.md) / [2](../examples/示例2_PyTorch推理管线.md) / [3](../examples/示例3_并发任务.md)）的目标代码必须零错误解析，所有偏离本文的写法必须报错。
> 日期：2026-11-10　|　取代示例 1 §3 的迷你骨架

---

## 1. 词汇约定

### 1.1 缩进与换行（Python 式规则）

```
NEWLINE        语句分隔符；在 ( ) [ ] { } 内部被抑制
INDENT / DEDENT 由缩进栈推导；仅在语句块级别生效，括号内不生效
```

- 语句块以 `:` + NEWLINE + INDENT 开始，DEDENT 结束
- 一行一条语句，无 `;`
- 空行与纯注释行不产生 INDENT/DEDENT
- **花括号 `{ }` 仅允许出现在表达式位置（闭包体，§7.5）；语句块一律缩进**

### 1.2 注释

```
COMMENT      = "#" 非换行字符* ;         行注释，到行尾
DOC_COMMENT  = "##" 非换行字符* ;        文档注释，附着于紧随其后的 item/字段/变体
                                            （仅允许空行间隔；进 LSP 与 AI 导出）
```

### 1.3 保留字（27 个 + 保留命名空间）

```
keyword = "use" | "struct" | "must" | "enum" | "impl" | "fn" | "self"
        | "let" | "mut" | "guard" | "else" | "if" | "return" | "match"
        | "case" | "in" | "and" | "or" | "orelse" | "not" | "as" | "defer" | "spawn" | "for"
        | "while" | "break"
        | "select" ;
```

> v0.1.1 修订：`for` 原漏列（§6 for_stmt 需要），补入。
> v0.1.2 修订（示例 4 / 决策 #12）：补入 `select`（§10.8 select 语句，共 23 个）。
> v0.1.3 修订（决策 #4，2026-11-27）：补入 `orelse`（共 24 个，§7.1 级 1）。
> v0.1.4 修订（C4 批，2026-12-09）：补入 `while`/`break`（§6 while_stmt/break_stmt，共 26 个）。
> v0.1.5 修订（C5 批，2026-12-09）：补入 `not`（§7.2 级 7，与 `!` 双形态，共 27 个）。

| 附加保留 | 说明 |
|----------|------|
| `py` | `use` 路径首段保留命名空间，专指 Python FFI（决策 #16） |
| `_` | 通配模式，不可作绑定名 |

**标准预导入名**（非保留字，但同文件内不可遮蔽）：`Ok Err None true false Int Float Bool String Duration List Map Task JoinError Channel Semaphore Mutex MutexGuard Headers Result Option TaskStatus` 及 `zip exit log env fs csv json concurrent`。
> v0.2 补入（决策 #13/#15）：`Mutex MutexGuard`（并发锁原语）、`TaskStatus`（任务状态内建枚举）、`concurrent`（任务树观测命名空间，`concurrent.dump()`）。

### 1.4 标识符

```
IDENT = 低字母 { 字母 | 数字 | "_" } ;    (* snake_case；类型名同规则 *)
```

---

## 2. 词法单元

```
INT_LIT      = digit { digit | "_" } ;
FLOAT_LIT    = digit { digit } "." digit { digit } ;
DURATION_LIT = (INT_LIT | FLOAT_LIT) ( "ms" | "s" | "m" | "h" ) ;    (* → Duration，决策 #34 *)

STRING       = '"' { STRING_CHAR | INTERP } '"' ;
INTERP       = "{" expr "}" ;    (* 语义限制：插值内不可含 '"'、换行、嵌套字符串字面量；
                                    v0.2：字面 '{' 写 '{{'、字面 '}' 写 '}}'，转义序列 \" 与 \\ 在 Lit 段反转义 *)

RANGE_OP     = ".." | "..=" ;    (* a..b 开区间 / a..=b 闭区间 / a.. 无上界 *)

operator     = "->" | "=>" | "?" | ".." | "..=" | "=" | "==" | "!="
             | "<" | "<=" | ">" | ">=" | "+" | "-" | "*" | "/"
             | "+=" | "-=" | "*=" | "/="
             | "(" | ")" | "[" | "]" | "{" | "}" | ":" | "," | "." ;
```

---

## 3. 程序与声明

```
program    = { item } ;

item       = doc_comment? [ "pub" ] ( use_decl | struct_def | enum_def | impl_def | fn_def ) ;

(* ── 导入（决策 #3 / #16；模块系统 v0 见《模块系统_v0.md》） ── *)
use_decl   = "use" use_path [ "as" IDENT ]               (* use py.torch as torch *)
           | "use" use_path "." "{" IDENT { "," IDENT } [","] "}" ;   (* use std.http.{Server, Status} *)
use_path   = path_seg { path_sep path_seg } ;
path_sep   = "." | "/" ;    (* "./a/b" 与 "./a.b"、短名 "utils" 均为本地文件模块（首段非 py/内建前缀）；fmt 归一化为点分段 *)
path_seg   = IDENT ;    (* 首段为 "py" 时整条路径按 FFI 解析，类型来自 .dyi 接口文件 *)

(* ── 结构体 + must 约束（决策 #4；挂载点扩展见 RFC-0001 定案：参数=前置/返回=后置） ── *)
(* RFC-0008（2026-12-10）：泛型 struct 镜像 enum/fn 的 type_params；
   空 struct（unit struct）仅接受无冒号形态，如 `struct Marker` *)
struct_def = "pub"? "struct" IDENT [ type_params ] ( ":" INDENT field { NEWLINE field } DEDENT | ) ;
field      = IDENT ":" type [ "must" constraint { "," constraint } ] ;
constraint = path [ "(" arg { "," arg } ")" ] ;   (* len(1..=50) / fs.exists / one_of("cpu","cuda") *)

(* ── 代数类型枚举（决策 #7；泛型枚举见 JoinError[E]） ──── *)
enum_def   = "pub"? "enum" IDENT [ type_params ] ":" INDENT variant { NEWLINE variant } DEDENT ;
variant    = IDENT [ "(" [ variant_arg { "," variant_arg } ] ")" ] ;
variant_arg= type                                     (* 位置载荷 *)
           | IDENT ":" type ;                         (* 命名字段（RFC-0007）；同一变体不可混写 *)
              (* 载荷可选；无载荷变体可省略括号匹配；命名变体构造与模式必须按字段名书写 *)

(* ── impl：数据与行为分离（决策 #8） ───────────────────── *)
impl_def   = "pub"? "impl" impl_target ":" INDENT { fn_def } DEDENT ;
impl_target= IDENT [ type_args ]                      (* 固有方法   impl ApiError: *)
           | "From" "[" type "]" "for" IDENT ;        (* 转换       impl From[PyError] for PipelineError: *)
                                                        (* v0.1 仅内建 trait From 可实现；自定义 trait 见待定项 *)

(* ── 函数（决策：具名函数与闭包同一 fn 关键字；参数/返回 must 见 RFC-0001 定案） ── *)
fn_def     = "pub"? "fn" IDENT [ type_params ] "(" params ")" [ "->" type [ "must" constraint { "," constraint } ] ] block ;
params     = [ param { "," param } ] [","] ;
param      = "self"                        (* impl 方法首参，隐式类型 *)
           | [ "mut" ] IDENT ":" type [ "must" constraint { "," constraint } ] [ "=" expr ] ;
           (* 2026-12-19：`mut` 参数标注（如 `fn push_one(mut ep: Ep, i: Int)`）——允许函数体内
              对参数做键/下标写入（D0121）；未标注参数的键/下标写入仍报 D0121 *)
           (* 参数 must 续接逗号仅按约束形态识别（Ident"(" 或 Ident"."），
              否则 ',' 视为参数分隔符；多约束与下一参数共存时建议换行或单约束 *)
type_params= "[" IDENT { "," IDENT } "]" ; (* 泛型界（where/must bound）为待定项，v0.1 不解析；
                                              决策 #9 定案（2026-11-23）：无界泛型是 v0.x 正式答案，
                                              用户 fn/impl 方法 type_params 完全支持（调用点实例化），
                                              界语法等 trait 系统出现再走 RFC *)
```

**语义注记**：v0.1 不允许嵌套具名函数；模块级 `fn` 是唯一具名函数形式。

---

## 4. 类型表达式

```
type        = type_atom [ "?" ] ;          (* T? = Option[T]；禁止叠用 T?? *)
type_atom   = path [ type_args ]           (* Int / std.List / Result *)
            | tuple_or_group               (* 1 元 = 分组；2+ 元 = 元组（决策 #24） *)
            | fn_type ;                    (* 函数类型，用于 std 签名 *)
path        = path_seg { "." path_seg } ;
type_args   = "[" type { "," type } "]" ;  (* Result[T, E] / List[User] *)
tuple_or_group = "(" type ")" | "(" type "," type { "," type } ")" [","] ;
fn_type     = "fn" "(" [ type { "," type } ] ")" [ "->" type ] ;   (* fn() -> Result[T, E] *)
```

内建泛型：`Result[T, E]`（错误处理）、`List[T]`、`Map[K, V]`、`Task[T, E]`、`JoinError[E]`、`Channel[T]`、`Semaphore`、`Mutex[T]`（决策 #13 定案：guard 模式）；用户 fn/impl 方法泛型参数无界（决策 #9 定案）。

**Mutex 语义**（决策 #13，2026-11-23 定案）：
- `Mutex(v) -> Mutex[T]` 构造；`m.lock() -> MutexGuard[T]`（guard 持有锁）；`g.v` 直取内值（只读快照字段，可变内值经引用类型底层共享）；`g.unlock()` 成对释放（推荐 `defer g.unlock()`）
- 自死锁（同任务重复 lock）→ Panic「Mutex 重复加锁（自死锁）」；全局死锁（停车后无可运行任务）→ Panic「Mutex 加锁死锁」
- vm/native（绿色线程）：lock 被占 → 任务停车进入 mutex waiting 表，unlock 唤醒；interp 顺序语义：lock 立即成功，双 lock 自死锁 Panic

**TaskStatus 内建枚举**（决策 #15，2026-11-23 定案）：`Running Blocked Done Failed Cancelled` 五个无载荷变体，参与 match 穷尽性检查与变体模式/表达式；`task.status()` 查询任务状态，`concurrent.dump()` 返回任务树文本渲染（AI Agent 并发诊断主场景）。

---

## 5. 模式

```
pattern         = wildcard | binding | tuple_pat | variant_pat | literal_pat ;
wildcard        = "_" ;
binding         = IDENT ;
tuple_pat       = "(" pattern "," pattern { "," pattern } ")" ;   (* let (ids, mask) = ... *)
variant_pat     = path [ "(" [ pat_arg { "," pat_arg } ] ")" ] ;
pat_arg         = pattern | IDENT ":" pattern ;      (* 命名模式 V(limit: n)（RFC-0007） *)
                  (* NotFound(_) / Ok(labels) / Failed(e) / Exceeded(limit: n, got: g) *)
                  (* 位置模式与命名模式不可混写；命名模式须写全字段 *)
                  (* 无载荷变体括号可省：case Err(Cancelled) 与 case Err(Cancelled()) 等价 *)
literal_pat     = INT_LIT | FLOAT_LIT | STRING | "true" | "false" ;
```

---

## 6. 语句

```
block       = ":" NEWLINE INDENT { stmt } DEDENT ;

stmt        = let_stmt | guard_stmt | if_stmt | for_stmt | while_stmt | break_stmt
            | return_stmt | defer_stmt | assign_stmt | select_stmt | expr_stmt ;

let_stmt    = "let" [ "mut" ] pattern [ ":" type ] "=" expr ;
            (* mut 显式可变（决策 #21）；v0.1.1 修订：补充可选类型标注，
               示例 2/3 使用（let mut out: List[Label] = []） *)
guard_stmt  = "guard" [ "let" pattern "=" ] expr "else" block ;
if_stmt     = "if" expr block [ "else" ( if_stmt | block ) ] ;
for_stmt    = "for" pattern "in" expr block ;           (* v0.1.4 前唯一循环结构（决策 #22） *)
while_stmt  = "while" expr block ;                      (* C4 批 2026-12-09：条件循环；expr 应 Bool（D0104 同 if） *)
break_stmt  = "break" ;                                 (* C4 批 2026-12-09：跳出一层循环；仅 while/for 体内合法（D0118） *)
return_stmt = "return" [ expr ] ;
defer_stmt  = "defer" expr ;                            (* 作用域退出 LIFO 执行（决策 #20） *)
assign_stmt = lvalue ( "=" | "+=" | "-=" | "*=" | "/=" ) expr ;   (* 复合赋值仅数值类型（决策 #35） *)
lvalue      = path ;                                     (* v0.1：仅具名绑定与字段链 *)
expr_stmt   = expr ;
select_stmt = "select" ":" NEWLINE INDENT { select_arm } DEDENT ;
            (* 多路就绪等待（示例 4 / 决策 #12，规格修订 #10 转正保留字） *)
select_arm  = "case" [ IDENT "=" ] recv_or_join "=>" expr
            | "case" [ IDENT "=" ] recv_or_join ":" block
            | "case" "_" ( "=>" expr | ":" block ) ;
recv_or_join = channel_value "." ( "recv" | "join" ) "(" ")" ;
```

**select 语义**（示例 4 / 决策 #12）：
- 臂操作仅限**无实参** `ch.recv()` / `task.join()` 方法调用（其他形态诊断 D0113）；`send` 不可作为臂操作
- 绑定臂 `case r = ch.recv()` 绑定**完整 Result**（`Result[T, ChannelClosed]` / `Result[T, JoinError[E]]`——显式错误原则，臂体用 match 解包）
- 任一臂就绪即执行其臂体（Channel 缓冲有值或已关闭 / 所 join 任务已收尾）；多臂同时就绪按书写顺序取第一个
- `case _` 兜底臂：无就绪臂时立即执行（单臂至多一个）
- 后端语义差异：interp 顺序语义下无就绪臂且无 default → Panic（提示阻塞语义仅 vm）；vm/native（绿色线程）下各臂接收者停车等待，全空且无 default → 死锁 Panic

**guard 语义**（编译期强制）：
- `guard expr` → expr 必须为 `Bool`
- `guard let p = expr` → expr 必须为 `Option[T]`（决策：`?` 不作用于 Option）
- else 块必须发散（以 `return` / `exit` 结束），否则编译错误

**`?` 语义**：仅作用于 `Result[T, E]`；错误类型经 `From` 转换并入外围函数错误类型；无 `From` 则编译错误。**`?` 不作用于 `Option`**（用 `guard let` / `orelse`）。

---

## 7. 表达式

### 7.1 优先级（低 → 高）

| 级 | 运算符 | 说明 |
|----|--------|------|
| 1 | `or` / `orelse` | 决策 #4（2026-11-27）拆分：`or` 仅 Bool 短路布尔；`orelse` 仅 Option 回退（左 `T?` → None 取右侧 → `T`）。左操作数类型不符即编译错（Rust `||`/`unwrap_or`、Swift `||`/`??` 先例） |
| 2 | `and` | 短路布尔 |
| 3 | `== != < <= > >=` | 不可链式（`a < b < c` 禁止） |
| 4 | `.. ..=` | 范围构造（值类型 `Range`） |
| 5 | `\|` | 位或（仅 Int，RFC-0013） |
| 6 | `^` | 位异或（仅 Int） |
| 7 | `&` | 位与（仅 Int） |
| 8 | `<< >>` | 移位（仅 Int；位数 0..=63，越界 Panic） |
| 9 | `+ -` | Int 溢出 64 位二补数环绕（RFC-0013） |
| 10 | `* / %` | `*` 环绕；`/ %` 对齐 Rust 截断语义 |
| 11 | 前缀 `-` / `not` / `!` | |
| 12 | 后缀 | 调用 / 方法 / 字段 / 索引 / `?` / 泛型方法（见 7.3，同层左结合） |

### 7.2 产生式

```
expr        = spawn_expr | closure | match_expr | or_expr ;
spawn_expr  = "spawn" ( call_tail | closure )
            | "spawn" "(" arg { "," arg } ")" ;
              (* call_tail = 紧随的调用表达式：spawn run_one(cfg, sem, p)
                 参数在 spawn 时求值；等价于 spawn fn() { run_one(cfg, sem, p) }
                 括号形式（决策 #15，2026-11-23）：首实参须为无名位置参数（任务体），
                 其余仅允许命名实参 `name: <String>`（任务树观测命名）；诊断 D0008
                 校验首实参带名 / 非 name 具名 / name 重复；name 求值后注册到任务树 *)

or_expr     = and_expr { ( "or" | "orelse" ) and_expr } ;   (* 同级左结合；or/orelse 混用合法但两侧类型决定各自合法性 *)
and_expr    = cmp_expr { "and" cmp_expr } ;
cmp_expr    = range_expr [ ( "==" | "!=" | "<" | "<=" | ">" | ">=" ) range_expr ] ;
range_expr  = bitor_expr [ ( ".." | "..=" ) bitor_expr ] ;
bitor_expr  = bitxor_expr { "|" bitxor_expr } ;
bitxor_expr = bitand_expr { "^" bitand_expr } ;
bitand_expr = shift_expr { "&" shift_expr } ;
shift_expr  = add_expr { ( "<<" | ">>" ) add_expr } ;
add_expr    = mul_expr { ( "+" | "-" ) mul_expr } ;
mul_expr    = unary { ( "*" | "/" | "%" ) unary } ;
unary       = "-" unary | "not" unary | "!" unary | postfix ;    (* not/! 同 AST：逻辑非，fmt 规范化为 not（C5 批）*)
postfix     = primary { postfix_op } ;
postfix_op  = "." IDENT [ type_args ] [ call_args ]     (* 方法带类型实参：.as[Tensor]() *)
            | "." INT_LIT                               (* 元组下标字段：t.0 / t.1（C8 批） *)
            | "(" call_args ")"                          (* 调用 *)
            | "[" expr "]"                               (* 索引：row["text"] / enc["input_ids"] *)
            | "?" ;                                      (* Result 传播 *)
primary     = INT_LIT | FLOAT_LIT | DURATION_LIT | STRING
            | "true" | "false" | "None"
            | list_literal | map_literal
            | "(" expr ")" | tuple_literal
            | path
            | closure | match_expr | spawn_expr ;
```

> `map_literal = "{" [ expr ":" expr { "," expr ":" expr } [","] ] "}"`（RFC-0009；RFC-0015 放开键表达式）。
> 键/值均为任意表达式，按源序求值；运行期键仅支持 `String/Int/Bool/Float`（类型检查限制键类型，其它报 D0101）；
> 重复键后写覆盖。空表 `{}` 的键/值类型均由类型上下文（注解/实参/返回/字段类型）推断，
> 无上下文报 D0122；`Map[K,V]` 泛型键随接收者/注解推导。

### 7.3 调用参数（决策 #12 / #26）

```
call_args   = [ arg { "," arg } ] [","] ;
arg         = expr | IDENT ":" expr ;    (* 命名参数必须在位置参数之后 *)
```

尾随逗号在 `call_args / params / list_literal / use 选择块` 中合法。

### 7.4 match 表达式（决策 #25）

```
match_expr  = "match" expr ":" INDENT match_arm { NEWLINE match_arm } DEDENT ;
match_arm   = "case" pattern "=>" expr          (* 单表达式臂 *)
            | "case" pattern "=>" assign        (* 同行单条赋值臂（P1 2026-12-18） *)
            | "case" pattern "=>" block         (* 换行缩进块臂（P1 2026-12-18） *)
            | "case" pattern block ;            (* 多语句臂 *)
```

语义：穷尽性检查强制（含 `JoinError` 的 `Cancelled` 等变体——示例 3 的取消路径保证）。

### 7.5 闭包（决策：示例 3 §2 定案）

```
closure       = "fn" "(" [ closure_param { "," closure_param } ] [","] ")" closure_body ;
closure_param = IDENT [ ":" type ] ;            (* 类型省略 → 上下文推断 *)
closure_body  = "{" [ { stmt } ] [ expr ] "}" ; (* 花括号仅限表达式位置；
                                                   体为单个表达式时隐式返回，多语句需显式 return *)
```

捕获规则（编译期强制）：仅可捕获**不可变绑定**；`let mut` 捕获即编译错误；跨任务共享可变状态用 `Channel[T]`。

---

## 8. 语义约束速查表

| 结构 | 编译期/运行时约束 | 出处 |
|------|-------------------|------|
| `?` | 仅 Result；需 From 转换 | 示例 1/2 |
| `guard` | else 必须发散；let 形式限 Option | 示例 1 |
| `must` | 校验在 FFI/路由边界自动执行，失败 → 422/校验错误 | 示例 1 |
| `defer` | 作用域退出 LIFO；不捕获返回值 | 示例 2 |
| `spawn` | 仅捕获不可变绑定；Task 未 join → 编译错；join 一次性 | 示例 3 |
| `join_timeout` | 到点取消任务；Elapsed/Cancelled 必须被匹配 | 示例 3 |
| 路由装配 | `AppState` 注入 / `{name}` 路径参数同名同型 / 默认值 → query / must struct → body，全部编译期检查 | 示例 1 |
| FFI | `.dyi` 声明 `throws` → 调用返回 Result；未声明类型 → 不透明 `Py` + `.as[T]()` 运行期下转 | 示例 2 |
| 值语义 | List/Map/Struct/闭包/Task 为引用语义（共享可变，RC 计数）；基本类型值拷贝；闭包捕获为 Rc 克隆；引用环 v0.x 泄漏（已知限制），周期收集器 Phase 4 前评估 | RFC-0003（决策 #6） |
| `Mutex` | guard 模式：lock 成对 unlock；自死锁/全局死锁 → Panic；重复 unlock → Panic | 决策 #13 |
| 任务观测 | `task.status()` / `concurrent.dump()` 只读，不改变调度与 join 语义；spawn 命名 `spawn(f, name: "…")` 括号形态校验 D0008 | 决策 #15 |

---

## 9. v0.1 明确不支持清单

**永久禁止**（定位声明主张 #3）：宏、装饰器/属性语法、运算符重载、隐式类型转换、隐式控制流、`import *`、一行多语句。

**暂缓未定**（出现即报"尚未支持"编译错误）：~~`while`~~（✅ v0.1.4 C4 批已转正，见 §6 while_stmt）、~~`Map` 字面量~~（✅ RFC-0009 已转正，见 §7.2 map_literal）、~~`not`/位运算~~（✅ C5 批 + RFC-0013 已转正，见 §7.1/§7.2）、`Set` 字面量、尾闭包糖 `f(x) { ... }`、泛型界（where 子句——决策 #9 定案：无界泛型为 v0.x 正式答案，界语法等 trait 系统 RFC；设计提案见 RFC-0019）、自定义 trait 定义（RFC-0019 仅设计提案，未实现）、字符串格式化插值 `{x:.2f}`。

---

## 10. 遗留待定项索引（汇总自三个示例）

1. ~~缩进 vs 大括号——唯一重大可反悔项，判据：Phase 1 错误恢复质量~~ **已销号**（2026-11-27，决策 #2）：**缩进定案**——块结构用缩进（INDENT/DEDENT 缩进栈，§1.1），`{ }` 仅用于闭包体与块表达式（其内抑制 NEWLINE）；判据达标：lexer/parser 错误恢复经 17 项错误用例（D0001~D0013 全码覆盖）验收，五示例零解析诊断
2. ~~`guard let` vs 统一 `?` + From[Option]~~ **已销号**（2026-11-27，决策 #3）：**guard let 保留**——`guard let x = ... else:` 承担 Option/Result 窄化 + 早退（RFC-0001 后置条件复用其控制流），错误传播统一走 `?` + From（`?` 对 Option 语义 = None 早退）；不做 `?` 对 Option 的隐式 From[Option] 回退链，一种窄化一种写法（定位主张 #3 确定性优先）
3. ~~`or` 双语义是否拆分（Bool 布尔 / Option 回退 → 可能引入 `orelse`）~~ **已销号**（2026-11-27，决策 #4）：**拆分定案**——`or` 仅 Bool 逻辑或，Option 回退引入 `orelse`（对齐定位主张 #3 一种语义一种写法；Rust `||`/`unwrap_or`、Swift `||`/`??` 先例）；**已实现**（2026-11-27）：保留字 `orelse`（§1.3，共 24 个）+ §7.1 级 1 双运算符 + checker 互指报错（D0101）+ interp/compiler/vm/native/wasm 四端接线（新指令 OrElseJump），用例迁移 infer/batch.dyad
4. `must` 约束 std 函数清单与自定义约束
5. ~~`.dyi` 接口文件语法规格、stub 缓存与版本锁定~~ **已销号**：v0 语法定稿见《接口文件_dyi_v0.md》（stub 缓存与版本锁定延后到 v0.2）
6. ~~大数组零拷贝（buffer protocol / DLPack）~~ **已销号**（2026-11-27，决策 #11）：**推迟，issue 触发制挂账**——无真实用户数据不立项（对齐 RFC-0003 周期收集器先例）；当前场景瓶颈在 I/O 与 Python FFI，不在数组拷贝；触发条件 = 大数组拷贝开销的 issue 频率
7. ~~`Mutex[T]` 借用语义（v0.2，先 Channel）~~ **已销号**（2026-11-23，决策 #13）：guard 模式定案——`Mutex(v)`/`lock()`→MutexGuard/`.v` 内值/`unlock()` 成对，自死锁与全局死锁均 Panic；语义见 §4 Mutex 语义，标准库契约见《标准库_v1.md》§5.2
8. ~~`Channel[T]` 与 `select`（示例 4）~~ **已销号**（2026-11-23，决策 #12）：语法见 §6 select_stmt，标准库契约见《标准库_v1.md》§5.1
9. ~~尾闭包糖~~ **已销号**（2026-11-27，决策 #8）：**不做**——闭包字面量传参已可表达一切，尾闭包是纯语法糖，违反「一种调用一种写法」（定位主张 #3）；v1 后若有 map/filter 链式可读性的真实 issue 再走 RFC
10. ~~泛型界语法（`T must Comparable`）~~ **已销号**（2026-11-23，决策 #9）：**无界定案**——无界泛型是 v0.x 正式答案（用户 fn/impl 方法 type_params 已完全支持，调用点实例化）；界语法等 trait 系统出现再走 RFC
11. ~~`Semaphore.acquire` 取消感知~~ **已销号**（2026-11-27，决策 #14）：**推迟，issue 触发制挂账**——并发面 v0.2 已收口（Channel/Mutex/任务树），无真实场景驱动；诚实边界：acquire 不可取消，任务被 Cancel 时阻塞点行为未定义（文档标注）
12. ~~任务树观测 API（AI Agent 并发诊断）~~ **已销号**（2026-11-23，决策 #15）：最小诊断面定案——spawn 命名（§7.2 括号形式）、`task.status() -> TaskStatus` 内建枚举（§4）、`concurrent.dump()` 任务树文本渲染；标准库契约见《标准库_v1.md》§5.3
13. ~~元组 vs 小 struct 的边界（>3 字段强制 struct？）~~ **已销号**（2026-11-27，决策 #7）：**不设限**——元组字段数无上限，文档约定 >3 字段建议 struct（风格指引非编译器强制，对齐定位声明决策规则：能拒绝 AI 代码的机制必须有正比收益理由；Go/Python 同款不设限先例）

---

## 11. 下一步（Phase 1 入口）

1. 以本规格实现 lexer（INDENT/DEDENT + 全部 token）
2. 递归下降 + Pratt 解析器（优先级表 §7.1 为准）
3. 快照测试：三个示例源码 → AST 快照；错误用例 → 诊断快照（含"怎么改"建议，定位主张 #1）

## 12. v0.1.1 修订记录（随 parser 实现确立，2026-11-10）

| # | 修订 | 原因 |
|---|------|------|
| 1 | §1.3 补入保留字 `for`（共 22 个） | 原 §1.3 漏列，但 §6 for_stmt 需要 |
| 2 | §6 let_stmt 支持可选类型标注 `[":" type]` | 示例 2/3 使用 `let mut out: List[Label] = []` |
| 3 | §7.5 闭包体：v0.1 仅支持空体或单表达式体；多语句体暂不支持（列为待定项） | lexer 在 `{ }` 内抑制 NEWLINE（§1.1），多语句无分隔符；恢复需重议 §1.1 的 `{}` 规则 |
| 4 | §7.4 match 表达式臂的 `=> expr` 允许 `return expr`（作为臂内表达式） | 示例 3 使用（`case Err(Elapsed()) => return Err(...)`） |
| 5 | 示例 2/3 的 `var` 写法统一为 `let mut`（决策 #21） | 文档笔误，`var` 从未是语言关键字 |
| 6 | postfix 方法名允许保留字 `as`（仅当后跟 `[`，即 `.as[T]()` 下转语法） | 示例 2 使用；`as` 在此充当泛型方法名，其余语境仍是保留字 |
| 7 | 新增 `use py.<模块> [as 别名]`（v0.1.2，FFI）：`.dyi` 接口文件语法见《接口文件_dyi_v0.md》，诊断码 D0111 | PyO3 FFI 落地（决策 #10 销号、#16~#19） |
| 8 | §8 补「值语义」行：RC 引用语义定案（决策 #6，RFC-0003 方案 C） | Phase 3 内存管理路线定案，现有实现语义不变 |
| 9 | 字符串转义语义定案（v0.2，2026-11-20）：`\"` → `"`、`\\` → `\`、`{{` → `{`、`}}` → `}`；空插值 `{}` 报 D0013 并提示转义写法；AST 存反转义后文本，`dyad fmt` 写回时重新转义 | 标准库 json 落地前置：源码内嵌 JSON 必需（原语义 `\"` 保留反斜杠且 `{` 必被当插值起点，无法表达字面花括号）；转义在 parser 层统一处理，interp/vm/compiler/wasm 四后端自动一致 |
| 10 | §1.3 补入保留字 `select`（共 23 个）；§6 新增 select_stmt（多路就绪等待） | 示例 4 落地（决策 #12 销号）：Channel[T] 缓冲/rendezvous 双模式 + select（recv/join/default 臂），新诊断码 D0113 |
| 11 | §7.2 spawn 新增括号形式 `spawn(expr, name: <String>)`（首实参无名位置参数，其余仅 name= 具名，D0008 校验）；§1.3 预导入名补入 `Mutex MutexGuard TaskStatus concurrent`；§4 新增 Mutex 语义与 TaskStatus 内建枚举；§8 补 Mutex/任务观测两行；§10 #7/#10/#12 销号 | 并发面 v0.2 收口（决策 #13/#15 销号）：Mutex guard 模式 + 任务树观测（AI Agent 并发诊断），SpawnName 指令四端接线 |
| 12 | §3 type_params 注记决策 #9 定案：无界泛型为 v0.x 正式答案，用户 fn/impl 方法泛型完全支持（gen_scopes 作用域 + 调用点 instantiate） | 决策 #9 销号：checker 补齐用户 fn 泛型实例化地基，界语法推迟至 trait 系统 RFC |
| 13 | 词法层新增 `#` 行注释旁路表（`lex_tracked()`，`##` 文档注释不变仍走 token 流）；fmt 按语句/item 首行锚点插回：全行注释原缩进复原、行尾注释附回首行；UseDecl/ImplDef 补 span 作 item 锚点。语义零变化——注释仍非语法成分 | Phase 2 遗留销号（fmt 注释保留）；诊断码表同期新增 Severity::Hint，D0110 spawn 未 join 提示落地 |
| 14 | 决策 #4 实现落地（2026-11-27）：§1.3 补入保留字 `orelse`（共 24 个）；§7.1 级 1 拆为 `or`（仅 Bool 短路）/ `orelse`（仅 Option 回退）；§7.2 or_expr 产生式同步；§6 `?` 注记改指 `orelse`。checker：Option 上用 `or` / Bool 上用 `orelse` 报 D0101 并互指正确写法；运行时拆指令 OrJump（Bool）/ OrElseJump（Option），interp/vm/native/wasm 四端同步 | 决策 #4 定案走实现：一种语义一种写法（定位主张 #3）；现有 Option 上 `or` 的用例与示例迁移至 `orelse` |
| 15 | 模块系统 v0（2026-12-02）：§3 item 新增 `pub` 前缀（fn/struct/enum/impl 四种声明，`pub` 为上下文前缀而非保留字）；use_path 分隔符扩展为 `.` 或 `/`（`use ./sub/utils` 与 `use sub.utils` 同义，fmt 归一化点分段）。语义与诊断见《模块系统_v0.md》：默认文件私有，跨文件须 `pub` + 对方 `use`；新诊断码 D0115（模块符号未导出/不存在），循环导入报 E_CYCLE | 模块作用域落地：checker 作用域过滤器 + 模块解析器重命名链接，compile/interp/vm 消费展开后单 Program 零改动 |
| 16 | while/break 落地（C4 批，2026-12-09）：§1.3 补入保留字 `while`/`break`（共 26 个）；§6 新增 while_stmt（`while expr block`，expr 应 Bool，D0104 同 if）与 break_stmt（仅 while/for 体内合法，新诊断码 D0118）；break 跳出最内层循环。实现：interp 加 Flow::Break（循环体执行处拦截）；compiler 用 Jump 组合（loop_start → cond → JumpIfFalse(kind=2) → body → Jump(loop_start)，break 编译为 Jump 占位、循环末统一 patch 到出口，for 体同步接入）；native/wasm 经既有 Jump/JumpIfFalse 指令自动支持，JumpIfFalse 的 guard:bool 升格为 kind:u8 文案选择（0=if 1=guard 2=while），四端 panic 文案逐字一致（parity 锁） | while/break 缺口是 DM1 实测最后的主要控制流降级点（差距分析 §3 #4）：FIFO 轮转/有界等待等模式靠递归或恒真 for 规避；决策 #22 "for 唯一循环结构"随之修订 |
| 17 | 微语法三件套落地（C5 批，2026-12-09）：①§1.3 补入保留字 `not`（共 27 个）；§7.2 unary 新增 `"not" unary` 与 `"!" unary` 双形态（同 AST，fmt 规范化为 not；优先级高于比较——`not n >= 3` 即 `(not n) >= 3`，同 Rust `!n`）；操作数应 Bool，运行时非 Bool Panic「无法取非：…」四端逐字一致（parity 锁）。②`%` 运算符：mul_expr 补 `"%"`（与 `*` `/` 同级 6），Int 截断取余 / Float f64 rem 对齐 Rust（-7 % 3 == -1）；新增 Instr::Rem + native srem 快路径 + wasm I64RemS + 慢路径 h_binop op=10。③String.parse_float（标准库，见标准库_v1.md §6） | DM1 实测三缺口（T-DM1-02 商差法取模 / T-DM1-05 正分支取反 / T-DM1-06 逐段 json.parse）一并收口 |
| 18 | 语言级换行转义落地（C7 批，2026-12-09）：字符串转义表 v0.2 扩展（原 `\" \\ {{ }}`）新增 `\n`（换行）`\t`（制表）`\r`（回车）；lexer 转义校验与 parser unescape_lit 同步（未知转义仍 D0002，hint 文案同步）；fmt 写回对控制字符强制重新转义（字面量禁跨行 D0002——AST 内真实换行原样写回会撕裂源码，fmt 幂等测试锁定）。反转义在 parser 层统一处理，interp/vm/native/wasm 四后端自动一致 | T-DM1-02 销号：换行此前只能走 JSON `"\\n"` 转义夹具（`str.chr(10)` 挂账随之取消）；DM4 MCP 行协议 `\uXXXX` 路径不受影响（`\\` → `\` 旧语义不变） |
| 19 | 元组下标字段落地（C8 批，2026-12-09）：postfix_op 新增 `"." INT_LIT`（`t.0` / `t.1`；Field.name 存十进制文本）；checker field_access 按 Ty::Tuple 分派 → 元素类型（越界/非数字下标 D0101）；执行端 interp eval / vm GetField / h_get_field 三处各加 Tuple 臂（越界「下标越界：i（元组长度 n）」四端逐字一致 parity 锁；helper 单点覆盖 native+wasm）；fmt 幂等无需改动（Field 渲染按名直出） | T-DM1-03 销号：`List[(A, B)]` 消费此前只能 for-in 解构，按下标取元素的场景（reindex_submit 形态等）现可 `xs[i].1` 直取 |
| 20 | 位运算与整数环绕语义落地（RFC-0013，2026-12-19）：§7.1/§7.2 新增 `& \| ^ << >>`（优先级 \|5 ^6 &7 移位8，+-9 */%10 一元11 后缀12）；仅 Int，非 Int 报 D0101；Int `+ - *` 统一 64 位二补数环绕；移位位数 0..=63 越界双后端一致 Panic；compiler 降为内部 CallBuiltin `__bit_*`（native/wasm 自动复用）；parity `bitwise_and_wrapping_parity` | HashFNV/LSH 落地前置（差距分析 v2 #8/#9） |
| 21 | 数值热路径原语落地（RFC-0014，2026-12-19）：`Float32Array` typed array（构造 + len/get/set/push/to_list/axpy）与 `math.f32`/`math.axpy`/`math.dot_f32`/`math.cosine_f32`；新增 core 单段内建 `Float32Array`、std module math 四函数、std class Float32Array 六方法；checker 对 Float32Array 方法使用 def_method_exact（避免自由 Var 接收者误绑定）；parity `f32_typed_array_axpy_parity`；标准库文档 §2/§5.5 同步 | DM4 L2/L3 性能达标 + 数值向量内存减半（差距分析 v2 #11/#12） |
| 22 | Map 非字符串键与空 Map 注解推断落地（RFC-0015，2026-12-19）：§7.2 `map_literal` 键/值均放开为 `expr`；运行期 `MapKey` 支持 String/Int/Bool/Float（BTreeMap 确定性升序）；空表 `{}` 建键/值双自由变量，注解/实参/返回/字段上下文参与推断；键类型限制四类标量（否则 D0101）；D0122 文案更新；parity `map_non_string_key_parity`、fmt `map_non_string_key_roundtrip` | T-DM2-04 缺口销项：`Map[Int,Bool] = {}` 与非字符串键字面量可用，无需字符串化键 |
| 23 | Bytes 字节序列与二进制原语落地（RFC-0017，2026-12-19）：新增内建类型 `Bytes`（core 单段构造 `Bytes(List[Int])` + `std class Bytes` 六方法 + `std module bytes` 五函数：crc32/varint_encode/varint_decode/get_bits/set_bits）；无新语法产生式（类型名走既有 `type` 标识符）；`std module regex` 三函数（is_match/find/find_all，最小正则子集，非法模式 Panic）；标准库注册单源化 `crates/syntax/src/std_registry.rs` + parity 测试；`dyad publish --strip-tests` 包发布选项（非语法）。RFC-0018 数值 bench 独立化、RFC-0019 trait/泛型界仅设计提案（未实现） | Engram P1 规格级 RFC 收口：Bytes 落地、数值性能门禁独立、trait 设计留档 |
