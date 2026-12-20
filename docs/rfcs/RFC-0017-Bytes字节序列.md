# RFC-0017：Bytes 字节序列与二进制原语（CRC32 / 变长整数 / 位域）

- 状态：**已落地 Implemented（2026-12-19）**
- 关联：差距分析 v1/v2 §7 清单 #8、规格暂缓清单升级、待办清单「规格级 RFC（P1）Bytes」
- 前置：RFC-0013（位运算与 Int 64 位环绕语义）

## 动机

Engram 自研二进制段格式（长度前缀 + 类型标签 + 变长整数 + CRC32 + 位域 MemoryId）
与 LSH 索引需要字节载体，但语言此前只有 `String`（UTF-8 文本）与
`List[Int]`（每元素 32 B 装箱），无法经济地表达二进制缓冲：

- C3 原样实现缺 `Bytes` 类型，CRC32/varint/位域算法无法落地；
- 位运算已由 RFC-0013 补齐（`& | ^ << >>` + Int 64 位二补数环绕），
  剩余缺口集中在字节容器与编码原语。

## 决策记录（2026-12-19 定案）

- **决定**：新增内建类型 `Bytes`（`Rc<RefCell<Vec<u8>>>` 引用语义，就地可变）
  与最小可用原语集，覆盖 CRC32 / 变长整数 / 位域三类共同背书需求；
  interp/vm 共享 `crates/interp/src/bytes.rs` 实现，文案与结果逐字一致。
- **API**（`crates/syntax/std.dyi` 契约）：
  - 构造：`Bytes(xs: List[Int]) -> Bytes`（元素须在 `0..=255`，否则 Panic；
    非 Int 元素/非 List → Panic）
  - 方法：`len() -> Int`、`get(i: Int) -> Int`、`set(i: Int, v: Int) -> Unit`、
    `push(v: Int) -> Unit`、`to_list() -> List[Int]`、
    `slice(start: Int, end: Int) -> Bytes`（半开区间；负数/逆序/越界 → Panic）
  - `bytes` 模块：
    - `bytes.crc32(data: Bytes) -> Int`：IEEE 802.3 CRC-32（多项式 `0xEDB88320`，
      初值/异或 `0xFFFFFFFF`），返回无符号 32 位值（`0..=4294967295`）
    - `bytes.varint_encode(n: Int) -> Bytes`：无符号 LEB128（7 bit/字节，最高位续位；
      负数 → Panic）
    - `bytes.varint_decode(data: Bytes, offset: Int) -> Result[(Int, Int), String]`：
      返回 `(值, 新偏移)`；截断/溢出/偏移越界 → `Err(String)`（不 Panic）
    - `bytes.get_bits(data: Bytes, bit_offset: Int, width: Int) -> Int`：
      LSB-first 小端连续位编号（bit 0 = byte 0 最低位）；`width` 0..=63；
      越界/非法宽度 → Panic
    - `bytes.set_bits(data: Bytes, bit_offset: Int, width: Int, value: Int) -> Unit`：
      就地写入 `width` 位（取 `value` 低 `width` 位），其余位不变
- **语义约定**：
  - `Bytes` 为引用语义（与 `List`/`Map`/`Float32Array` 一致）：赋值/传参共享底层缓冲；
    `deep_clone` 递归复制内容；
  - 值相等 `==` 按内容比较（与 `Float32Array` 一致）；
  - 下标/元素错误统一 Panic 文案，interp/vm parity 锁定。
- **注册与 parity**：
  - `std.dyi` 声明 `Bytes`/`bytes.*`/`Bytes` 方法；
  - checker 内建类型白名单 + 签名注册；
  - `dyad_syntax::std_registry` 单源表加入 `Bytes` 与 `bytes.*`；
  - interp/vm 双后端分派；`crates/vm/tests/std_registry_parity.rs` 自动覆盖。
- **放弃项**：
  - 完整 `u128` 类型（MemoryId 位域可用两个 `Int` 或 `Bytes` 承载；待真实需求再评估）；
  - `Bytes` 与 `String` 隐式互转（保持显式，避免编码歧义）；
  - `fs.read_bytes`/`fs.write_bytes` 等 IO 扩展（后续按需挂账，当前由 `List[Int]` 桥接）；
  - 非 LEB128 的定长整数/浮点编解码（可由 `get_bits`/`set_bits` 组合）。
- **反悔条件**：出现需要大端位序/批量零拷贝切片/`u128` 的真实二进制协议需求；
  届时扩展原语并保留现有 LSB-first/LEB128 语义为默认。
- **验收**：
  - parity `bytes_primitives_parity`（构造/方法/切片/CRC32/varint/位域/截断 Err）
    与 `bytes_error_parity`（越界/非法值/位域越界双后端一致）；
  - `std_registry_parity` 三测试绿（含 `Bytes` 方法探测）；
  - 已知向量：ASCII `"123456789"` 的 CRC-32 = `3421780262`（`0xCBF43926`）；
    `varint_encode(300)` = `[172, 2]`，解码回 `(300, 2)`。

## 实测/限制

- 当前 `Bytes` 为 `Vec<u8>` 连续存储，`slice` 返回副本；尚无零拷贝视图；
- `bytes.set_bits` 要求目标位域已落在现有长度内（不自动扩容）；
- `bytes.varint_decode` 最多 64 位；超长编码/溢出返回 `Err`；
- 标准库文档 §2 与语法规格已同步（见待办清单销项记录）。
