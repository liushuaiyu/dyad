#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""一次通过率基线测量（待办清单 Phase 2 检查点）

固定 N 个生成任务集（tasks/），对每个任务的「AI 首轮生成」attempt1.dyad 跑
`dyad check --json`，统计首轮通过率并产出基线报告 → docs/一次通过率基线_v0.md。

后续版本（新诊断/新 hint）重跑本脚本对照同一任务集，量化"验证回路"的改进。

说明：本轮 attempt1.dyad 为**模拟 AI 生成**（人工按典型 LLM 错误模式构造：
可空值误用 ?、比较链式、制表符缩进、match 漏臂、闭包捕获 mut、注解不符）。
接入真实 LLM 生成后，替换 attempt1.dyad 重跑即可得到真实基线。

运行：python scripts/baseline/measure_baseline.py
"""
import json
import os
import subprocess
import sys
from datetime import date

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
TASKS = os.path.join(ROOT, "scripts", "baseline", "tasks")
REPORT = os.path.join(ROOT, "docs", "一次通过率基线_v0.md")


def find_dyad() -> str:
    env = os.environ.get("DYAD_BIN")
    if env and os.path.exists(env):
        return env
    cand = os.path.join(ROOT, "target", "debug", "dyad.exe")
    if os.path.exists(cand):
        return cand
    return "dyad"


def task_desc(task_dir: str) -> str:
    """任务描述取 prompt.md 首个非标题行"""
    p = os.path.join(task_dir, "prompt.md")
    with open(p, "r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if line and not line.startswith("#"):
                return line
    return task_dir


def run_baseline(dyad: str):
    rows = []
    for name in sorted(os.listdir(TASKS)):
        tdir = os.path.join(TASKS, name)
        src = os.path.join(tdir, "attempt1.dyad")
        if not os.path.isfile(src):
            continue
        r = subprocess.run([dyad, "check", src, "--json"],
                           capture_output=True, text=True, encoding="utf-8")
        env = json.loads(r.stdout)
        rows.append({
            "task": name,
            "desc": task_desc(tdir),
            "ok": env["ok"],
            "codes": [d["code"] for d in env["diagnostics"]],
        })
    return rows


def write_report(dyad: str, rows):
    passed = sum(1 for r in rows if r["ok"])
    n = len(rows)
    lines = [
        "# 一次通过率基线 v0",
        "",
        f"> 测量日期：{date.today().isoformat()}　|　dyad：`{os.path.relpath(dyad, ROOT)}`　|　任务集：scripts/baseline/tasks（固定 N={n}）",
        "> 样本性质：**模拟 AI 首轮生成**（按典型 LLM 错误模式构造）。接入真实 LLM 后替换 attempt1.dyad 重跑即得真实基线。",
        "",
        f"## 结论：首轮通过率 **{passed}/{n} = {passed / n:.0%}**（后续版本对照此基线）",
        "",
        "| 任务 | 描述 | 首轮 check | 错误码 |",
        "|------|------|:----------:|--------|",
    ]
    for r in rows:
        mark = "✅" if r["ok"] else "❌"
        codes = ", ".join(r["codes"]) if r["codes"] else "—"
        lines.append(f"| {r['task']} | {r['desc']} | {mark} | {codes} |")
    lines += [
        "",
        "## 错误码分布（首轮失败原因）",
        "",
    ]
    dist: dict = {}
    for r in rows:
        for c in r["codes"]:
            dist[c] = dist.get(c, 0) + 1
    for c, k in sorted(dist.items()):
        lines.append(f"- `{c}` ×{k}")
    lines += [
        "",
        "## 测量口径",
        "",
        "- 「通过」= `dyad check --json` 信封 `ok:true`（解析 + 类型检查零诊断，不含运行验证）。",
        "- 同一任务集、同一 dyad 版本；重测时只允许 dyad 侧变化，任务集文件不改动。",
        "- 修复回路演示见 scripts/agent_loop_demo.py（D0003/D0101 两类错误的规则化闭环）。",
    ]
    with open(REPORT, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    return passed, n


def main() -> int:
    dyad = find_dyad()
    print(f"dyad = {dyad}")
    rows = run_baseline(dyad)
    passed, n = write_report(dyad, rows)
    for r in rows:
        mark = "✅" if r["ok"] else "❌"
        print(f"  {mark} {r['task']}  {r['codes'] or '—'}")
    print(f"\n首轮通过率：{passed}/{n} = {passed / n:.0%}")
    print(f"报告已写入：{REPORT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
