#!/usr/bin/env python3
"""真实 LLM（DeepSeek）× `dyad check --json` 的 Agent 修复回路 —— Phase 2 检查点验收。

流程：提示词 → LLM 生成 Dyad 源码 → dyad check --json → 失败则把诊断 JSON 喂回
LLM 修复 → 最多 max_rounds 轮 → 统计真实一次通过率。

用法：
  set DEEPSEEK_API_KEY=sk-...
  python scripts/agent_loop_real.py [--max-rounds 3]

产物：
  scripts/baseline/real/<task>/attempt{k}.dyad   每轮代码
  scripts/baseline/real/<task>/result.json       单任务结果
  docs/一次通过率基线_v1.md                       汇总报告

度量口径（与 v0 模拟基线一致）：一次通过 = 首轮 `dyad check` 零诊断。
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


def find_dyad() -> str:
    env = os.environ.get("DYAD_BIN")
    if env and os.path.exists(env):
        return env
    for cand in ("dyad", "dyad.exe"):
        p = os.path.join(ROOT, "target", "debug", cand)
        if os.path.exists(p):
            return p
    return "dyad"


DYAD = find_dyad()
REAL_DIR = os.path.join(ROOT, "scripts", "baseline", "real")
API_URL = "https://api.deepseek.com/chat/completions"
MODEL = "deepseek-chat"

# Dyad 语言速查（LLM 未见过的语言，给它公平的最小上下文）
CHEAT = """你是 Dyad 语言专家。Dyad 是 AI 原生静态类型语言，Python 式缩进语法（4 空格，禁止 Tab）。速查：

【结构】顶层只能是 use/struct/enum/impl/fn 声明；入口 fn main():；语句换行结束；# 行注释。
【类型】Int/Float/String/Bool/List[T]；可空 T? 即 Option[T]；Result[T,E]（构造 Ok(v)/Err(e)）。
Option 必须显式 Some(x)/None。HM 推断：let x = 1 即可，也可 let x: Int = 1；let mut 才可重绑。
【函数】
fn add(a: Int, b: Int) -> Int:
    return a + b
闭包：xs.map(fn(n) { n * 2 })（单表达式体，只能捕获不可变绑定）。
契约（RFC-0001）：fn f(n: Int must range(1..)) -> Int must range(0..=100):
  参数 must=前置（调用时校验），返回 must=后置（返回时校验）。
struct 字段约束：struct U:
    name: String must len(1..=50)
    email: String must format(Email)
  内建约束：len / range / min / max / one_of("a","b") / format(Email|Url) / fs.exists。
【控制流】if cond: / else: / elif 不存在，写 else: 后再嵌 if；
for n in range(1..=4): / for s in items:；
match expr: 取值臂必须单行 case X => 表达式（case X: 块形臂是 Unit，不能当值）；
guard let v = maybe else:
    return ...（解包 Option）；
e? 传播错误：函数返回类型必须是 Result[...]；Unit 函数不能 return 值；main 无返回值时不能用 ?，用 match；
defer stmt（LIFO）；exit(n)。
【struct/enum】
struct P:
    x: Int
    y: Int
构造（命名参数）：let p = P(x: 3, y: 4)；读 p.x；字段赋值 p.x = 5 始终允许。
enum E:
    Bad
    Bad2(Int)
构造 E.Bad / E.Bad2(3)；方法 impl E:
    fn f(self) -> Int:
【内建】log.info("x={x} {p.name}")（字符串插值）/ log.error(...)（到 stderr）；
env.get("K") 返回 String?，可用 orelse 给默认值：env.get("K") orelse "cpu"；env.required("K") 返回 String；
xs.len() / xs.push(v)；s.len()；
spawn job() 返回 Task；t.join() 返回 Result[T, JoinError[E]]——单层 match 直接拿到任务返回值：
match t.join():
    case Ok(n) => ...（n 就是 job 的返回值 T，不是 Result，不要再 match）
    case Err(je) => ...（je 是 JoinError）
【易错】match 取值臂用 =>；Ok/Some 要显式包裹；Unit 函数 return 值会报 D0103；字符串里 {{ }} 会被当插值。
"""

# 10 个任务：覆盖核心特性，难度递进（与 v0 基线的 6 类典型错误面互补）
TASKS = [
    ("t01_hello", "写一个 Dyad 程序：fn main() 里用 log.info 输出 \"hello, Dyad\"。"),
    ("t02_struct_must", "写一个 Dyad 程序：struct User 有字段 name: String must len(1..=50) 和 email: String must format(Email)；fn greet(u: User) -> String 返回 \"hi {u.name}\"；main 里构造一个 User（name: \"Ada\", email: \"ada@example.com\"）并 log.info(greet(u))。"),
    ("t03_option_guard", "写一个 Dyad 程序：fn find(id: Int) -> String? 在 id==1 时返回 Some(\"Ada\") 否则返回 None；fn main() 里用 guard let 分别处理 id=1 和 id=2，log.info 每个的结果（找不到时输出 unknown）。"),
    ("t04_result_question", "写一个 Dyad 程序：fn check_age(age: Int) -> Result[Int, String] 在 age<0 时返回 Err(\"negative\") 否则 Ok(age)；fn grow(n: Int) -> Result[Int, String] 内部用 ? 调 check_age 并返回 Ok(n + 1)；fn main() 用 match 分别打印 grow(5) 和 grow(-1) 的结果。"),
    ("t05_enum_match", "写一个 Dyad 程序：enum Shape 有 Circle(Float) 和 Rect(Float, Float) 两个变体；fn area(s: Shape) -> Float 用 match 单行臂算面积（圆周率用 3.14）；main 里 log.info(area(Shape.Circle(2.0))) 和 area(Shape.Rect(3.0, 4.0))。"),
    ("t06_list_closure", "写一个 Dyad 程序：fn main() 里 let xs = [1, 2, 3, 4]，用 xs.map(fn(n) { n * 2 }) 得到 doubled，再用 for 循环累加 doubled 的总和，log.info 总和。"),
    ("t07_spawn_join", "写一个 Dyad 程序：fn job() -> Result[Int, String] 返回 Ok(21)；fn main() 里 let t = spawn job()，用 match t.join() 打印结果（成功时输出 n * 2）。"),
    ("t08_contract", "写一个 Dyad 程序：fn clamp_pct(v: Int must range(0..=100)) -> Int must range(0..=100) 直接返回 v；fn main() 里 log.info(clamp_pct(50))。"),
    ("t09_interpolation", "写一个 Dyad 程序：fn report(name: String, score: Float) -> String 用字符串插值返回 \"{name}: {score}\"；fn main() 里 log.info(report(\"Ada\", 97.5))。"),
    ("t10_env_or", "写一个 Dyad 程序：fn main() 里 let d = env.get(\"DYAD_UNSET_XYZ\") or \"cpu\"，log.info(d)。"),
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
            if c.lstrip().startswith(("dyad", "rust", "python")):
                c = c.split("\n", 1)[1] if "\n" in c else ""
            return c.strip("\n") + "\n"
    return text.strip() + "\n"


def dyad_check(path: str):
    p = subprocess.run([DYAD, "check", path, "--json"],
                       capture_output=True, text=True, cwd=ROOT, timeout=60)
    try:
        env = json.loads(p.stdout)
    except json.JSONDecodeError:
        env = {"ok": False, "diagnostics": [], "raw": (p.stdout or p.stderr)[:1500]}
    return bool(env.get("ok")), env


def run_task(name: str, prompt: str, key: str, max_rounds: int) -> dict:
    tdir = os.path.join(REAL_DIR, name)
    os.makedirs(tdir, exist_ok=True)
    msgs = [
        {"role": "system", "content": CHEAT},
        {"role": "user", "content": prompt + "\n\n只输出完整的 Dyad 源码（可放代码围栏中），不要解释。"},
    ]
    code = extract_code(chat(msgs, key))
    rounds = []
    ok = False
    for k in range(1, max_rounds + 1):
        path = os.path.join(tdir, f"attempt{k}.dyad")
        with open(path, "w", encoding="utf-8") as f:
            f.write(code)
        ok, env = dyad_check(path)
        diags = env.get("diagnostics", [])
        rounds.append({"round": k, "ok": ok,
                       "codes": [d.get("code") for d in diags],
                       "msgs": [d.get("message", "")[:80] for d in diags]})
        print(f"  [{name}] round {k}: {'PASS' if ok else 'FAIL ' + ','.join(rounds[-1]['codes'])}")
        if ok:
            break
        msgs.append({"role": "user", "content":
                     "你生成的 Dyad 代码未通过 `dyad check --json`。诊断 JSON 如下"
                     "（code/line/col/msg/hint/notes，行列 1 起始）。修复所有问题，"
                     "只输出修复后的完整源码，不要解释。\n\n"
                     + json.dumps(env, ensure_ascii=False, indent=1)})
        code = extract_code(chat(msgs, key))
    result = {"task": name, "first_pass": rounds[0]["ok"],
              "rounds_used": len(rounds), "final_pass": ok, "rounds": rounds}
    with open(os.path.join(tdir, "result.json"), "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=2)
    return result


def write_report(results: list, report_path: str) -> str:
    # 版本号从报告文件名推导（一次通过率基线_vN.md → vN），避免标题错写
    ver = os.path.basename(report_path).replace("一次通过率基线_", "").replace(".md", "")
    n = len(results)
    fp = sum(1 for r in results if r["first_pass"])
    fin = sum(1 for r in results if r["final_pass"])
    fixes = [r["rounds_used"] for r in results if r["final_pass"] and not r["first_pass"]]
    codes = {}
    for r in results:
        for rd in r["rounds"]:
            for c in rd["codes"]:
                codes[c] = codes.get(c, 0) + 1
    lines = [
        f"# 一次通过率基线 {ver}（真实 LLM：DeepSeek）", "",
        f"- 日期：{time.strftime('%Y-%m-%d')}；模型：`{MODEL}`（temperature=0）",
        "- 度量口径：`dyad check --json` 零诊断 = 通过（与 v0 模拟基线一致）",
        f"- 回路：生成 → check → 诊断 JSON 喂回修复，最多 3 轮", "",
        "## 结果", "",
        f"| 指标 | 值 |", f"|---|---|",
        f"| 首轮一次通过率 | **{fp}/{n} = {fp/n:.0%}** |",
        f"| 3 轮内最终通过率 | {fin}/{n} = {fin/n:.0%} |",
        f"| 修复后平均轮数（未首轮通过者） | {sum(fixes)/len(fixes):.1f} 轮 |" if fixes else "| 修复轮数 | — |",
        "", "## 逐任务明细", "",
        "| 任务 | 首轮 | 轮数 | 各轮诊断码 |", "|---|---|---|---|",
    ]
    for r in results:
        marks = " → ".join(("PASS" if rd["ok"] else ",".join(rd["codes"]) or "?") for rd in r["rounds"])
        lines.append(f"| {r['task']} | {'✅' if r['first_pass'] else '❌'} | {r['rounds_used']} | {marks} |")
    lines += ["", "## 诊断码出现频次（首轮+修复轮）", ""]
    for c, k in sorted(codes.items(), key=lambda x: -x[1]):
        lines.append(f"- `{c}` × {k}")
    if ver == "v1":
        lines += ["", "## 对比 v0（模拟基线）", "",
                  f"- v0（模拟首轮生成）：4/10 = 40%，样本为手工构造的 6 类典型错误",
                  f"- v1（DeepSeek 真实生成）：{fp}/{n} = {fp/n:.0%}；首次接入真实 Agent 回路，"
                  "验证了 `check --json` 诊断信封（code/line/col/msg/hint/notes）可被外部 LLM 直接消费", ""]
    else:
        lines += ["", f"## 对比 v1（同口径十任务，2026-12-03 实测）", "",
                  "- v1：首轮 8/10 = 80%，3 轮内 10/10 = 100%（失败 2 项均 D0101 类型不符，1 轮修复即过）",
                  f"- {ver}（任务集扩充至 20，RFC-0006 §6）：首轮 {fp}/{n} = {fp/n:.0%}，"
                  f"3 轮内 {fin}/{n} = {fin/n:.0%}", ""]
    out = report_path
    with open(out, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    return out


def load_tasks(path: str):
    """从 JSON 文件加载任务集（RFC-0006 §5：v2 公开扩充集，scripts/baseline/tasks_v2.json）"""
    with open(path, encoding="utf-8") as f:
        d = json.load(f)
    return [(t["id"], t["dyad"]) for t in d["tasks"]]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--max-rounds", type=int, default=3)
    ap.add_argument("--only", help="只跑指定任务（如 t07_spawn_join）")
    ap.add_argument("--tasks", help="任务集 JSON 文件（默认内联 v1 十任务；v2 用 scripts/baseline/tasks_v2.json）")
    ap.add_argument("--real-dir", help="产物目录（默认 scripts/baseline/real）")
    ap.add_argument("--report", help="报告输出路径（默认 docs/一次通过率基线_v1.md）")
    args = ap.parse_args()
    key = os.environ.get("DEEPSEEK_API_KEY")
    if not key:
        sys.exit("缺少 DEEPSEEK_API_KEY 环境变量")
    if not os.path.exists(DYAD):
        sys.exit(f"未找到 {DYAD}，请先 cargo build")
    global REAL_DIR
    if args.real_dir:
        REAL_DIR = args.real_dir
    report = args.report or os.path.join(ROOT, "docs", "一次通过率基线_v1.md")
    tasks = load_tasks(args.tasks) if args.tasks else TASKS
    os.makedirs(REAL_DIR, exist_ok=True)
    results = []
    for name, prompt in tasks:
        if args.only and name != args.only:
            continue
        print(f"== {name}")
        results.append(run_task(name, prompt, key, args.max_rounds))
    if args.only:
        # 单任务调试：不覆盖全量报告
        fp = sum(1 for r in results if r["first_pass"])
        print(f"\n[单任务模式，不写报告] 一次通过 {fp}/{len(results)}")
        return
    out = write_report(results, report)
    fp = sum(1 for r in results if r["first_pass"])
    print(f"\n一次通过率 {fp}/{len(results)}；报告 → {out}")


if __name__ == "__main__":
    main()
