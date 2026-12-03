#!/usr/bin/env python3
"""TS 对照基线（度量 #1：RFC-0006 口径——≤3 轮内通过率 ≥ TS 同口径 + 首轮绝对门槛 ≥ 80%）

与 scripts/agent_loop_real.py（Dyad 侧）完全对称的 TS 侧测量：
- 同模型（deepseek-chat）、temperature=0、同 10 任务语义、同 3 轮诊断喂回修复回路
- 通过口径：`tsc --strict --noEmit` 零 error（对称于 `dyad check --json` 零诊断）
- TS 上下文（TS_CHEAT）与 Dyad CHEAT 等量级（把 strict 验收口径讲清楚）

公平性声明（报告自动生成）：
1. 任务描述按语言等价改写（log.info→console.log、spawn/join→async/Promise、
   must 契约→类型注解+运行时校验），改写幅度最小，逐条对照见报告
2. tsc --strict 是 TS 社区最严常用口径；Dyad 侧 checker 同为 Error 级全开
3. 检查器与类型版本锁定（package.json：typescript 5.9.3 / @types/node），
   复现：cd scripts/ts_baseline && npm install

用法：
  set DEEPSEEK_API_KEY=sk-...
  python scripts/ts_baseline.py [--max-rounds 3]

产物：
  scripts/ts_baseline/real/<task>/attempt{k}.ts   每轮代码
  scripts/ts_baseline/real/<task>/result.json     单任务结果
  docs/TS对照基线_v1.md                           汇总报告（含与 dyad 80% 对照）
"""
import argparse
import json
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BASE_DIR = os.path.join(ROOT, "scripts", "ts_baseline")
REAL_DIR = os.path.join(BASE_DIR, "real")
API_URL = "https://api.deepseek.com/chat/completions"
MODEL = "deepseek-chat"

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8")


def find_tsc() -> list:
    """定位 tsc：PATH 优先，其次 npm 全局/本地 node_modules（经 node 调用）。"""
    tsc = os.environ.get("TSC_BIN")
    if tsc and os.path.exists(tsc):
        return [tsc]
    node = os.environ.get("NODE_BIN") or "node"
    cands = [
        os.path.join(BASE_DIR, "node_modules", "typescript", "bin", "tsc"),
        os.path.join(os.path.expanduser("~"),
                     ".local/lib/nodejs/node-v26.13.1-linux-x64/lib/node_modules",
                     "typescript", "bin", "tsc"),
    ]
    for c in cands:
        if os.path.exists(c):
            return [node, c]
    return ["tsc"]  # 最后赌 PATH 里有


TSC = find_tsc()

# TS 速查（与 Dyad CHEAT 等量级：把 strict 验收口径讲清楚，LLM 上下文对称）
TS_CHEAT = """你是 TypeScript 专家。验收标准：`tsc --strict --noEmit` 零 error。要求：

【类型】所有函数显式标注参数与返回类型；strict 下不得出现隐式 any。
【可空】T | null / T | undefined；收窄用 if (x !== null) / typeof / ?? 空值合并。
【Result 形错误】type Result<T, E> = { ok: true; value: T } | { ok: false; error: E }；
判别式 union 收窄（if (r.ok) { r.value } else { r.error }）或 switch。不抛异常（任务指定除外）。
【异步】async function main(): Promise<void>，await 调用；Promise<T> 显式标注。
【判别 union】type Shape = { kind: "circle"; r: number } | ...；switch (s.kind) 收窄。
【运行】输出用 console.log（模板串 `hi ${name}`）；环境变量 process.env.NAME（类型 string | undefined，
须 ?? 或显式收窄）；入口直接顶层调用 main()。
【范围校验】数值范围契约 = 类型注解 + 函数内 if 校验（越界抛 new Error）。
不使用第三方库；只输出完整可编译的 TypeScript 源码。
"""

# 10 个任务：与 agent_loop_real.py TASKS 一一对应，仅按语言等价改写（最小幅度）
TASKS = [
    ("t01_hello", "写一个 TypeScript 程序：main 函数里用 console.log 输出 \"hello, Dyad\"。"),
    ("t02_struct_must", "写一个 TypeScript 程序：interface User 有字段 name: string 和 email: string；"
     "写 validateUser(u: User): string | null，在 name 长度不在 1..=50 之间或 email 不含 \"@\" 时"
     "返回错误描述字符串，否则返回 null；写 greet(u: User): string 返回 `hi ${u.name}`；"
     "main 里构造一个 User（name: \"Ada\", email: \"ada@example.com\"），调用 validateUser 并"
     "console.log(greet(u))。"),
    ("t03_option_guard", "写一个 TypeScript 程序：fn find(id: number): string | null 在 id==1 时返回 \"Ada\" "
     "否则返回 null；main 里分别对 id=1 和 id=2 调用，用 null 收窄分别处理（找不到时输出 unknown），"
     "console.log 每个的结果。"),
    ("t04_result_question", "写一个 TypeScript 程序：自定义 type Result<T, E> = { ok: true; value: T } | "
     "{ ok: false; error: E }；checkAge(age: number): Result<number, string> 在 age<0 时返回 "
     "{ ok: false, error: \"negative\" } 否则 { ok: true, value: age }；grow(n: number): Result<number, string> "
     "内部调用 checkAge 并把错误原样传播（收窄实现，等价 ? 语义），成功时返回 Ok(n + 1) 等价的 "
     "{ ok: true, value: n + 1 }；main 用收窄分别打印 grow(5) 和 grow(-1) 的结果。"),
    ("t05_enum_match", "写一个 TypeScript 程序：type Shape = { kind: \"circle\"; r: number } | "
     "{ kind: \"rect\"; w: number; h: number }；area(s: Shape): number 用 switch (s.kind) 判别收窄算面积"
     "（圆周率用 3.14）；main 里 console.log(area({ kind: \"circle\", r: 2.0 })) 和 "
     "area({ kind: \"rect\", w: 3.0, h: 4.0 })。"),
    ("t06_list_closure", "写一个 TypeScript 程序：main 里 let xs = [1, 2, 3, 4]，用 xs.map(n => n * 2) 得到 "
     "doubled，再用 for-of 循环累加 doubled 的总和，console.log 总和。"),
    ("t07_spawn_join", "写一个 TypeScript 程序：async function job(): Promise<number> 返回 21；"
     "async function main(): Promise<void> 里 await job() 得到 n，打印 n * 2；顶层调用 main()。"),
    ("t08_contract", "写一个 TypeScript 程序：clampPct(v: number): number 要求 v 在 0..=100（函数内用 if "
     "校验，越界抛 new Error，返回前校验等价后置契约），直接返回 v；main 里 console.log(clampPct(50))。"),
    ("t09_interpolation", "写一个 TypeScript 程序：report(name: string, score: number): string 用模板串返回 "
     "`${name}: ${score}`；main 里 console.log(report(\"Ada\", 97.5))。"),
    ("t10_env_or", "写一个 TypeScript 程序：main 里 let d = process.env.DYAD_UNSET_XYZ ?? \"cpu\"，"
     "console.log(d)。"),
]


def chat(messages: list, key: str) -> str:
    body = json.dumps({"model": MODEL, "messages": messages, "temperature": 0}).encode()
    req = urllib.request.Request(API_URL, data=body, headers={
        "Content-Type": "application/json",
        "Authorization": f"Bearer {key}",
    })
    for attempt in range(3):
        try:
            with urllib.request.urlopen(req, timeout=120) as r:
                d = json.loads(r.read())
            return d["choices"][0]["message"]["content"]
        except urllib.error.HTTPError as e:
            if e.code in (429, 500, 502, 503, 504) and attempt < 2:
                time.sleep(3 * (attempt + 1))
                continue
            raise
        except (TimeoutError, urllib.error.URLError):
            if attempt < 2:
                time.sleep(3 * (attempt + 1))
                continue
            raise


def extract_code(text: str) -> str:
    """取首个 ``` 围栏内代码；无围栏则原样。"""
    if "```" in text:
        parts = text.split("```")
        for i in range(1, len(parts), 2):
            c = parts[i]
            if c.lstrip().startswith(("ts", "typescript")):
                c = c.split("\n", 1)[1] if "\n" in c else ""
            return c.strip("\n") + "\n"
    return text.strip() + "\n"


def tsc_check(path: str):
    """tsc --strict --noEmit 单文件检查；零 error = PASS（对称 dyad check --json）。
    cwd 固定在 scripts/ts_baseline（--types node 向上找 node_modules/@types）。"""
    path = os.path.abspath(path)
    p = subprocess.run(
        TSC + ["--strict", "--noEmit", "--target", "es2022", "--module", "esnext",
               "--moduleResolution", "bundler", "--types", "node", "--skipLibCheck", path],
        capture_output=True, text=True, timeout=60, cwd=BASE_DIR)
    out = (p.stdout or "") + (p.stderr or "")
    errs = [ln for ln in out.splitlines() if "error TS" in ln]
    return p.returncode == 0, errs[:12], out[:1500]


def run_task(name: str, prompt: str, key: str, max_rounds: int) -> dict:
    tdir = os.path.join(REAL_DIR, name)
    os.makedirs(tdir, exist_ok=True)
    msgs = [
        {"role": "system", "content": TS_CHEAT},
        {"role": "user", "content": prompt + "\n\n只输出完整的 TypeScript 源码（可放代码围栏中），不要解释。"},
    ]
    code = extract_code(chat(msgs, key))
    rounds = []
    ok = False
    for k in range(1, max_rounds + 1):
        path = os.path.join(tdir, f"attempt{k}.ts")
        with open(path, "w", encoding="utf-8") as f:
            f.write(code)
        ok, errs, raw = tsc_check(path)
        rounds.append({"round": k, "ok": ok, "errs": errs})
        print(f"  [{name}] round {k}: {'PASS' if ok else 'FAIL ' + (errs[0] if errs else raw[:60])}")
        if ok:
            break
        msgs.append({"role": "user", "content":
                     "你生成的 TypeScript 代码未通过 `tsc --strict --noEmit`。错误输出如下"
                     "（格式 file(line,col): error TSxxxx: message）。修复所有 error，"
                     "只输出修复后的完整源码，不要解释。\n\n" + (raw or "\n".join(errs))})
        code = extract_code(chat(msgs, key))
    result = {"task": name, "first_pass": rounds[0]["ok"],
              "rounds_used": len(rounds), "final_pass": ok, "rounds": rounds}
    with open(os.path.join(tdir, "result.json"), "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=2)
    return result


def write_report(results: list, report_path: str, dyad_dir_override: str | None = None) -> None:
    # Dyad 侧同口径数字（dyad 侧 real 目录的 result.json）
    dyad_dir = dyad_dir_override or os.path.join(ROOT, "scripts", "baseline", "real")
    dyad_res: dict = {}
    if os.path.isdir(dyad_dir):
        for name in os.listdir(dyad_dir):
            p = os.path.join(dyad_dir, name, "result.json")
            if os.path.exists(p):
                with open(p, encoding="utf-8") as f:
                    dyad_res[name] = json.load(f)
    dyad_fps = [r for r in dyad_res.values() if r.get("first_pass") is not None]
    dyad_n = len(dyad_fps)
    dyad_fp = sum(1 for r in dyad_fps if r["first_pass"])
    dyad_fin = sum(1 for r in dyad_fps if r["final_pass"])
    n = len(results)
    fp = sum(1 for r in results if r["first_pass"])
    fin = sum(1 for r in results if r["final_pass"])
    ratio = (dyad_fp / dyad_n) / (fp / n) if n and dyad_n else 0
    lines = [
        "# TS 对照基线（真实 LLM：DeepSeek，与 Dyad 侧同口径）", "",
        f"- 日期：{time.strftime('%Y-%m-%d')}；模型：`{MODEL}`（temperature=0，两侧同）",
        "- 通过口径：Dyad = `dyad check --json` 零诊断；TS = `tsc --strict --noEmit` 零 error",
        "- 回路：生成 → 检查 → 诊断喂回修复，两侧同最多 3 轮",
        "- 检查器：typescript 5.9.3 / @types/node（scripts/ts_baseline/package.json 锁定）",
        "- 公平性：任务按语言等价改写（逐条对照见下表）；两侧 LLM 上下文等量级（速查各一份）", "",
        "## 结果", "", "| 指标 | Dyad | TS |", "|---|---|---|",
        f"| 首轮一次通过率 | **{dyad_fp}/{dyad_n} = {dyad_fp/dyad_n:.0%}** | **{fp}/{n} = {fp/n:.0%}** |",
        f"| ≤3 轮内通过率 | {dyad_fin}/{dyad_n} = {dyad_fin/dyad_n:.0%} | {fin}/{n} = {fin/n:.0%} |",
        f"| 倍数（Dyad/TS 首轮） | **{ratio:.2f}x**（度量 #1 目标 ≥ 2x：{'✅ 达标' if ratio >= 2 else '❌ 未达标'}） | |",
        "", "## 逐任务", "", "| 任务 | Dyad 首轮 | TS 首轮 | TS 首轮错误（节选） |", "|---|---|---|---|",
    ]
    dyad_res_map = {r["task"]: r for r in dyad_res.values() if isinstance(r, dict) and "task" in r}
    for r in results:
        d = dyad_res_map.get(r["task"])
        d_ok = "?" if d is None else ("✅" if d.get("first_pass") else "❌")
        t_err = (r["rounds"][0]["errs"][0][:60] if r["rounds"][0]["errs"] else "—")
        lines.append(f"| {r['task']} | {d_ok} | {'✅' if r['first_pass'] else '❌'} | {t_err} |")
    lines += ["", "## 结论", "",
              f"- **新口径判定（RFC-0006，2026-12-03 定案）**：≤3 轮内通过率 Dyad {dyad_fin/dyad_n:.0%} "
              f"{'≥' if dyad_fin/dyad_n >= fin/n else '<'} TS {fin/n:.0%} "
              f"{'✅' if dyad_fin/dyad_n >= fin/n else '❌'}；首轮门槛 ≥ 80%：Dyad {dyad_fp/dyad_n:.0%} "
              f"{'✅' if dyad_fp/dyad_n >= 0.8 else '❌'}（TS 对照 {fp}/{n}）",
              f"- 原口径留档：AI 一次通过率 ≥ TS 的 2 倍 → {'✅' if ratio >= 2 else '❌ 未达标'}"
              f"（{ratio:.2f}x）——RFC-0006 已证伪该口径（TS 为 LLM 语料成熟语言，dyad 上限 100%，"
              "需 TS 首轮 ≤50% 才可达）",
              "- 口径说明（诚实记录）：TS 是 LLM 训练语料中的成熟语言，首轮一次通过率天然高企；"
              "「≥ TS 的 2 倍」在『dyad vs 成熟语言』场景下几乎不可达。原度量经 RFC-0006 修订为"
              "「≤3 轮内通过率 ≥ TS 同口径 + 首轮一次通过率绝对门槛 ≥ 80%」，对应「验证回路」主张。",
              "- 价值点：逐任务对比 TS 错误类别 vs Dyad 诊断类别"
              "（scripts/ts_baseline/real/*/result.json 与 scripts/baseline/real/*/result.json），"
              "量化「验证回路」主张。"]
    with open(report_path, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    print(f"\n报告已写 {report_path}：Dyad {dyad_fp}/{dyad_n} vs TS {fp}/{n} = {ratio:.2f}x")


def load_tasks(path: str):
    """从 JSON 文件加载任务集（RFC-0006 §5：与 agent_loop_real.py 共用 tasks_v2.json）"""
    with open(path, encoding="utf-8") as f:
        d = json.load(f)
    return [(t["id"], t["ts"]) for t in d["tasks"]]


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--max-rounds", type=int, default=3)
    ap.add_argument("--report-only", action="store_true",
                    help="不调 LLM，从 real 目录的 result.json 重生成汇总报告")
    ap.add_argument("--tasks", help="任务集 JSON（默认内联 v1 十任务；v2 用 scripts/baseline/tasks_v2.json）")
    ap.add_argument("--real-dir", help="本侧产物目录（默认 scripts/ts_baseline/real）")
    ap.add_argument("--dyad-real-dir", help="Dyad 侧对照数据目录（默认 scripts/baseline/real）")
    ap.add_argument("--report", help="报告输出路径（默认 docs/TS对照基线_v1.md）")
    args = ap.parse_args()
    global REAL_DIR
    if args.real_dir:
        REAL_DIR = args.real_dir
    report_path = args.report or os.path.join(ROOT, "docs", "TS对照基线_v1.md")
    if args.report_only:
        results = []
        for name in sorted(os.listdir(REAL_DIR)):
            p = os.path.join(REAL_DIR, name, "result.json")
            if os.path.exists(p):
                with open(p, encoding="utf-8") as f:
                    results.append(json.load(f))
        write_report(results, report_path, args.dyad_real_dir)
        return
    key = os.environ.get("DEEPSEEK_API_KEY")
    if not key:
        print("缺少 DEEPSEEK_API_KEY 环境变量", file=sys.stderr)
        sys.exit(1)
    tasks = load_tasks(args.tasks) if args.tasks else TASKS
    print(f"TS 对照基线：{MODEL} × tsc --strict，{len(tasks)} 任务，最多 {args.max_rounds} 轮\n")
    os.makedirs(REAL_DIR, exist_ok=True)
    results = []
    for name, prompt in tasks:
        print(f"▸ {name}")
        results.append(run_task(name, prompt, key, args.max_rounds))
    write_report(results, report_path, args.dyad_real_dir)


if __name__ == "__main__":
    main()
