# RFC-0014：数值热路径原语（f32 / typed array / axpy）与 LSH 索引

- 状态：**已落地 Implemented（2026-12-19）**
- 关联：差距分析 v2 §3 #11/#12、衍生需求 §3.9/§7.1、待办清单「数值热路径原语」「正式嵌入器 HashFNV + LSH 索引」

## 动机

DM4 实测 L2 P99 596 ms / L3 P99 5,227 ms（目标 200/500 ms）：

- VM 逐元素余弦 ≈39 µs/次（dim=128），L3 精确扫描 1,280 万次乘加；
- 数值向量用 `List[Float]`（每 Float 装箱 32 B），内存与缓存不友好；
- 缺 f32 舍入与向量 axpy 原语；
- 缺 LSH 近邻候选层，L3 每次召回全量扫描 + 冲突冠军表重建。

## 决策记录（2026-12-19 定案）

- **决定**：
  1. `math.dot`/`math.cosine` 原生内建（已先行落地），`embedder.cosine` 直接转接；
  2. 新增 `Float32Array` typed array（f32 紧凑存储、就地可变引用语义）与 `math.f32`/`math.axpy`/`math.dot_f32`/`math.cosine_f32`；
  3. LSH 索引：16 带 × 65,536 桶稀疏 Map，向量按带切片量化 → FNV-1a 混合 → 桶键 `"{band}:{bucket}"`；查询合并桶内候选去重保序；提供 `lsh_add/lsh_remove/lsh_update/lsh_lookup/lsh_lookup_cap/lsh_copy/lsh_rebuild`；
  4. 召回加速：冲突冠军派生缓存（写入增量维护，直接改 facts 按 len 失配懒重建）+ 有界 Top-K 插入（避免全量排序）+ LSH 候选（≥1024 条启用，候选超 2048 或空桶回退精确扫描）。
- **API**：
  - `Float32Array(xs: List[Float]) -> Float32Array`；方法 `len/get/set/push/to_list/axpy`；
  - `math.f32(x) -> Float`（round-trip IEEE-754 单精度）；`math.axpy(x, y, alpha) -> List[Float]`（返回新 List，`y + alpha*x`）；
  - `math.dot_f32(a, b) -> Float`、`math.cosine_f32(a, b) -> Float`（长度不一致 Panic；余弦零范数 → 0.0）。
- **放弃项**：修改 Engram 公共契约让 Fact/Episode 直接存 `Float32Array`（破坏接口契约与持久化格式）；默认全量启用 LSH（小数据精确扫描更快且保精确）。
- **反悔条件**：出现 f64 精度必须保留的数值场景；LSH 候选召回质量在真实语料上低于可接受阈值（可切回精确路径或增加探针带数）。
- **后续**：标准库文档 §2/§5、语法规格、衍生需求 §7.1 实测回填、parity `f32_typed_array_axpy_parity`、engram `test_lsh_*`/`test_lsh_candidate_path_large`。

## 验收实测（release vm，dim=128）

| 指标 | 目标 | 实测 |
|---|---|---|
| L2 召回 P99（10k） | < 200 ms | **120.1 ms**（P50 114.2） |
| L3 召回 P99（100k） | < 500 ms | **436.6 ms**（P50 407.0） |
| 图谱扩散 P99（2 万节点） | < 1,000 ms | **755.2 ms** |
| HashFNV 校准阈值 | 受控语料实测 | **0.06299407883487121**（positive_min=0.125988 / negative_max=0.0） |
