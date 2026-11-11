#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""诊断 JSON → AI Agent 端到端回路演示（待办清单 Phase 2 检查点，定位主张 #1 的验证）

回路：生成（带错源码）→ `dyad check --json` → 按稳定错误码路由修复 → 重查 → 直到通过。

本脚本用规则表模拟 Agent 的修复动作（真实 Agent 由 LLM 按 hint/notes 生成补丁，
本演示证明诊断 JSON 携带的信息足够驱动闭环，无需人工介入）：
- D0003（制表符缩进）→ 调 `dyad fmt` 自动修复
- D0101（注解与初值不符）→ 删除错误注解（演示规则：消息含 "期望" 时修源码行）

运行：python scripts/agent_loop_demo.py
（自动定位 target/debug/dyad.exe，或用环境变量 DYAD_BIN 指定）
"""
import json
import os
import re
import subprocess
import sys
import tempfile

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")


def find_dyad() -> str:
    env = os.environ.get("DYAD_BIN")
    if env and os.path.exists(env):
        return env
    here = os.path.dirname(os.path.abspath(__file__))
    cand = os.path.join(here, "..", "target", "debug", "dyad.exe")
    if os.path.exists(cand):
        return os.path.abspath(cand)
    return "dyad"  # 退回 PATH


def check(dyad: str, path: str):
    """跑 dyad check --json，返回解析后的信封 dict"""
    r = subprocess.run([dyad, "check", path, "--json"],
                       capture_output=True, text=True, encoding="utf-8")
    return json.loads(r.stdout)


# ── Agent 修复规则（按稳定错误码路由）────────────────────────

def fix_d0003(dyad: str, path: str, diag) -> str:
    """制表符缩进 → 直接替换（fmt 依赖解析成功，带制表符的文件进不了 fmt）"""
    with open(path, "r", encoding="utf-8") as f:
        src = f.read()
    with open(path, "w", encoding="utf-8", newline="") as f:
        f.write(src.replace("\t", "    "))
    return "制表符 → 4 空格"


def fix_d0101_annotation(dyad: str, path: str, diag) -> str:
    """注解与初值不符（演示规则）：删除该行的类型注解"""
    with open(path, "r", encoding="utf-8") as f:
        lines = f.readlines()
    i = diag["line"] - 1
    if 0 <= i < len(lines):
        # let x: T = v  →  let x = v（推断类型即初值类型，注解必然错误）
        lines[i] = re.sub(r"let (\w+)\s*:\s*\w+\s*=", r"let \1 =", lines[i])
    with open(path, "w", encoding="utf-8") as f:
        f.writelines(lines)
    return f"删除第 {diag['line']} 行错误注解"


FIX_TABLE = {
    "D0003": fix_d0003,
    "D0101": fix_d0101_annotation,
}

DEMO_SRC = (
    "## 回路演示：首轮生成带两类典型错误\n"
    "fn main():\n"
    "\tlet t: String = to_f(36.5)\n"       # D0003 制表符 + D0101 注解 String 实际 Float
    '    log.info("t={t}")\n'
    "\n"
    "fn to_f(c: Float) -> Float:\n"
    "    return c * 1.8 + 32.0\n"
)


def main() -> int:
    dyad = find_dyad()
    print(f"dyad = {dyad}\n")

    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "agent_demo.dyad")
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(DEMO_SRC)

        for round_no in range(1, 5):
            env = check(dyad, path)
            codes = [d["code"] for d in env["diagnostics"]]
            print(f"── 第 {round_no} 轮 check → ok={env['ok']}"
                  + (f" codes={codes}" if codes else ""))
            for d in env["diagnostics"]:
                loc = f"{d['line']}:{d['col']}"
                print(f"    {d['code']} [{d['severity']}] {loc} {d['message']}")
                print(f"      → {d['hint']}")
            if env["ok"]:
                print("\n✓ 修复回路闭环：首轮生成 → 诊断 → 修复 → 通过")
                return 0
            acted = False
            for d in env["diagnostics"]:
                fix = FIX_TABLE.get(d["code"])
                if fix:
                    action = fix(dyad, path, d)
                    print(f"  [Agent] {d['code']} → {action}")
                    acted = True
            if not acted:
                print("  [Agent] 无可用修复规则，回路终止（演示覆盖范围外）")
                return 1

    print("✗ 超过轮数上限仍未通过")
    return 1


if __name__ == "__main__":
    sys.exit(main())
