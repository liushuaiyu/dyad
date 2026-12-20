# RFC-0015：Map 非字符串键字面量与空 Map 注解推断

- 状态：**已落地 Implemented（2026-12-19）**
- 关联：RFC-0009（Map 字面量与键赋值）、差距分析 v2 §1 #17、待办清单「Map 非字符串键字面量与空 Map 注解推断」、T-DM2-04

## 动机

RFC-0009 落地后仍有两个语义缺口（T-DM2-04 实测）：

1. **空 Map 注解不参与推断**：`let mut m: Map[Int, Bool] = {}` 报 D0122「空 Map 字面量缺少类型上下文」——注解已写明键/值类型，却只对空字面量建了单个自由变量且不与注解统一，泛型键 Map 被迫把键字符串化成 `"{ref}"`。
2. **字面量键仅字符串**：AST/parser 把键限制为字符串字面量，无法直接构造 `Map[Int, V]` / `Map[Bool, V]` / `Map[Float, V]`；运行时 `Value::Map` 也固定为 `BTreeMap<String, Value>`。

## 决策记录（2026-12-19 定案）

- **决定**：
  1. 运行时 `Value::Map` 改为 `BTreeMap<MapKey, Value>`；`MapKey` 支持 `String / Int / Bool / Float` 四类标量键，确定性升序（类型秩 String < Int < Bool < Float，同类型内按值；Float 归一化 `-0.0 → 0.0`、用 `total_cmp`）。
  2. Map 字面量键/值均为任意表达式：`{1: "a", true: 2, k + 1: v}`；按源序求值，重复键后写覆盖。
  3. 空 Map `{}` 分别建立键/值两个自由变量；`let` 注解、调用实参、返回值、字段类型等类型上下文均参与统一。收尾时任一仍未绑定 → D0122（提示 `let m: Map[K, V] = {}`）。
  4. Map 键类型限制为 `String / Int / Bool / Float`：注解 `Map[List[Int], V]` 等报 D0101「Map 键类型仅支持 String/Int/Bool/Float，得到 …」；字面量键/值异型同样报 D0101。
  5. 运行时键构造统一走 `MapKey::from_value`；非法键类型错误文案 `Map 键仅支持 String/Int/Bool/Float，得到 {value}`；缺键裸索引仍 `Map 无键 {k}`。
  6. `Map.get/insert/remove/keys/values/items/size` checker 泛型参数改为键/值两个（`K, V`）；运行时方法接受 `MapKey` 并在返回时还原为原标量值。
  7. `json.stringify` 对非字符串键按 `display_key()` 字符串化（Int/Bool/Float 键转为字符串键）；`json.parse`/`http headers`/`csv` 等仍以 String 键构造（headers 键非 String 报错）。
- **实现落点**：
  - `syntax`：`Expr::Map { entries: Vec<(Expr, Expr)>, span }`；`parse_map_literal` 解析键表达式 + `:` + 值表达式。
  - `check`：Map 字面量键/值分别推断并统一；空 Map 登记 `(span, k_var, v_var)`；`check_map_key_ty` 限制键类型；Map 方法泛型改为 2。
  - `compiler`：字面量按源序编译键/值后发 `Instr::CallBuiltin { path: "__map_new", argc: 2N }`（复用既有 CallBuiltin 四端通路，不新增指令）。
  - `vm/native/wasm`：`builtin_call` 增加 `__map_new` 分支（参数成对转 `MapKey`）；`IndexGet/IndexSet`、Map 方法动态键；native `h_index_get/h_index_set` 同步。
  - `interp`：字面量按源序求值并 `MapKey::from_value`；方法/索引/display/json/Map 深拷贝与相等适配 `MapKey`。
  - `fmt`：Map 字面量渲染 `{k: v, ...}`（键值表达式），保留作者键序，幂等。
  - `diagnostics`：D0122 描述更新为键/值类型无法推断及 `Map[K,V]` 提示。

## 验收测试

- checker：`map_empty_non_string_key_annotation_ok`、`map_non_string_key_literal_infer`、`map_hetero_keys_d0101`、`map_invalid_key_type_d0101`（`crates/check/tests/infer.rs`）。
- parity：`map_non_string_key_parity`（`crates/vm/tests/parity.rs`）——`Map[Int,String] = {}` 注解推断、insert/get/remove/索引读写、keys/items/size、Bool/Float 键字面量、计算键 `{1 + 1: "two"}`、缺键 Panic 文案双后端一致。
- fmt：`map_non_string_key_roundtrip`（`crates/fmt/tests/fmt.rs`）。

## 影响与边界

- 既有 String 键 Map 语义不变；`json.stringify` 的 String 键输出不变。
- Map 字面量键仅限标量键（不含 List/Map/struct/enum）；复杂键请改用字符串编码。
- 重复键仍后写覆盖；`m[k] += 1` 复合赋值仍不支持。
- 反悔条件：若未来需要自定义键相等/哈希语义，再独立 RFC 扩展 `MapKey` 或引入有序 Map 类型。
