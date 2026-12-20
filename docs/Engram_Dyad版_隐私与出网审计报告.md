# 隐私与出网审计报告 — Dyad 版（T-DM4-03 / TC-25）

> 审计日期：2026-12-19；审计对象：`engram/` 源码包（`engram/*.dyad`，24 个模块 + 入口）；自动化用例：`engram/engram.dyad::test_tc25_p123`；复跑命令：`dyad test engram/engram.dyad --backend vm|interp`。
> 依据：衍生需求 v1.1 §7.4；架构设计 Dyad 版 §6；测试计划 §2 TC-25。

## 1. 结论摘要

| 项 | 验收标准 | 结果 | 证据 |
|---|---|---|---|
| P1 向量不可反演（API 面签名审计） | 公共 API 无向量反演接口；交互轨迹仅存 `args_digest` | **通过** | 全包源码反演命名扫描 0 命中；`api.dyad` 轨迹步骤仅 `args_digest: String`，无 `args_raw`/`tool_args` 字段 |
| P2 敏感明文扫描（JSONL 行扫描） | 身份证 / 银行卡 / API Key 模式命中 == 0 | **通过** | 全 `data_dir` 递归扫描全部 `.jsonl` 行：命中 0 |
| P3 删除可验证（clear_user 复扫） | 按完整 `user_id` 复扫残留 == 0 | **通过** | `clear_user("alice")` 后 `p3_scan_user` 10 条路径残留 0；非审计段物理无 `alice`；`bob` 数据完整 |
| 出网禁令（代码审计） | 内核无任何 HTTP client / socket 出网调用路径 | **通过** | 全包 client 调用扫描 0 命中；内核模块（engine/embedder/storage 等）无 `http.` 引用；仅 `httpd.dyad` 本机监听且 `http_bind_ok` 拒绝非回环 |

P0 缺陷：**0**（无数据泄露、无跨用户残留、无进程崩溃）。

## 2. P1 — API 面无向量反演接口（签名审计）

- 嵌入器 `embedder.dyad` 的 `embed` 为单向映射：placeholder-v1（中英 token 码点求和 → 模 dim → 计数 + L2 归一化），输出向量不可逆推出原文。
- 公共类型 `RetrievalHit.embedding` 仅回传已存向量副本（契约 INV-3 必填），不构成反演接口。
- 源码扫描（全部 `engram/*.dyad`，排除入口/测试文件自身禁词清单字面量）：禁用命名
  `unembed`、`deembed`、`invert_embed`、`embedding_to_text`、`detokenize`、`reverse_embed`、`embed_to_text`、`reconstruct_text` 命中数均为 **0**。
- 交互轨迹结构审计（`engram/api.dyad`）：`TraceStep` 字段为 `step_id / op / args_digest / is_key`；`TaskTrace` 仅携带步骤列表与摘要；源码无 `args_raw` / `tool_args` 字段。P2 用例另验证经验段落盘仅含 `args_digest`（如 `sha256:tool-digest-1`）而无工具参数原文。

## 3. P2 — JSONL 行扫描

- 扫描范围：受控夹具（`alice` 3 轮对话 + Fact 提交 + 经验蒸馏 3 轨迹 + `consolidate` + `decay` 一轮）产生的 `data_dir` 下全部 `.jsonl`（`segments/` 与 `cold/` 递归，含 ns/audit/rcpt/vec/experience 等段）。
- 扫描模式：
  - 身份证：18 位连续数字（末位可 X/x）或 17 位数字 + X/x；
  - 银行卡：16~19 位连续数字；
  - API Key：`sk-`、`AKIA`、`ghp_`、`xoxb-`、`AIza` 前缀形态。
  - 数值模式排除小数点相邻（浮点嵌入 CSV 的 16~17 位小数不误报）。
- 结果：命中数 **0**（`assert_eq(hits, 0)` 通过，vm + interp 双后端）。

## 4. P3 — clear_user 后按完整 user_id 复扫

- 夹具：`alice`（3 轮 + Fact + 经验）与 `bob`（3 轮）；`clear_user(ms, "alice")` 同步驱动清除状态机（墓碑 → compaction → 复扫 → 审计）。
- 复扫路径 10 条：`segments/episodes-0001.jsonl`、`cold/episodes-cold-0001.jsonl`、`segments/vec-0001.jsonl`、`segments/facts-0001.jsonl`、`segments/graph-0001.jsonl`、`segments/rcpt-0001.jsonl`、`cold/rcpt-cold-0001.jsonl`、`segments/experience-0001.jsonl`、`ns-0001.jsonl`、`segments/audit-0001.jsonl`。
- 结果：`p3_scan_user(paths, "alice", 0)` 返回 **0**（审计段 `kind=clear_user` 清除凭证记录按契约保留，不计入残留）。
- 物理残留：非审计段（episodes 主/冷段、facts、ns、experience）`contains("alice") == false`。
- 他用户完整性：`bob` 的 Episodic 召回仍命中（`hits.len() >= 1`）。

## 5. 出网禁令（内核无 client 调用路径）

- 全包源码扫描禁用调用：`http.get`、`http.post`、`http.put`、`http.delete`、`http.request`、`http.send`、`http.connect`、`HttpClient`、`socket`、`TcpStream`、`curl `、`wget ` —— 命中数均为 **0**。
- 内核模块（`engine.dyad` / `embedder.dyad` / `storage.dyad`）源码中 `http.` 出现次数为 **0**。
- 形态边界：`httpd.dyad` 使用 Dyad 内建 `Server` 仅做本机 HTTP 监听，绑定前经 `http_bind_ok` 校验拒绝非回环地址（DM1 TC-16 已验）；`mcp.dyad` 仅使用 `io.stdin_line` 与 `println`（stdio 本机管道）；`Embedder.Remote` 仅作为迁移测试形态承载状态（`is_local=false`，内核 `embed` 不调用，INV-8）。
- 结论：内核与三形态均无主动出网路径。

## 6. 复现

```bash
# 双后端跑隐私验收用例（含 P1/P2/P3/出网扫描）
./target/release/dyad test engram/engram.dyad --backend vm
./target/release/dyad test engram/engram.dyad --backend interp
# 用例名：test_tc25_p123（PASS）
```
