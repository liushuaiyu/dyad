#!/usr/bin/env python3
"""性能回归门禁 —— 基准套件进 CI（待办清单补漏 P2，2026-12-03）

设计（CI 噪声鲁棒）：
- 每基准跑 RUNS 次取**最小值**（噪声 runner 上 min 是最稳定统计量）
- 工作量放大：计算时间远超进程启动开销（~20ms），墙钟数字才有效
- 必须用 release 构建（cargo build --release --bin dyad）；debug 构建
  慢 10~60 倍，会全部误报
- 两类阈值：
  1) 绝对上限：vm/interp 墙钟不得超过上限（灾难回退兜底：启动爆炸、
     意外 O(n²)）。上限 = 本机健康值 × ~5（CI runner 慢 2~3x 仍可过）
  2) 相对比值：vm/interp 加速比不得低于下限（编译层/执行层回退立刻现形，
     同机同基准对比，对 CI 绝对时间噪声免疫）

基线校准（2026-12-03，release，本机 min-of-3）：
  fib(20)×200      vm 1.16s   interp 1.52s   比值 1.31x
  loop 2M 累加     vm 0.23s   interp 0.35s   比值 1.52x
  startup trivial  vm ~0.03s
注意：RFC-0005 的 fib 10.15x 是 **wasm 后端直调** 的数字，不是 Rust VM；
本门禁的 interp/vm 比值以本文件校准值为准。
"""

import subprocess
import sys
import time
from pathlib import Path

RUNS = 3
BENCH_DIR = Path(__file__).parent / "bench"

# (名称, 后端, 上限秒, 比值下限或 None)
# 上限 = 健康值 × ~5；比值下限 = 健康值 × ~0.75（回退 >30% 即红）
BENCHES = [
    ("fib",       "vm",     6.0,  None),
    ("fib",       "interp", 8.0,  None),
    ("loop_sum",  "vm",     1.5,  None),
    ("loop_sum",  "interp", 2.0,  None),
    ("startup",   "vm",     1.0,  None),
]
RATIO_FLOORS = [
    ("fib",      0.95),   # 健康值 1.31x，floor 0.95 → vm 回退 >38% 即红
    ("loop_sum", 1.10),   # 健康值 1.52x，floor 1.10 → vm 回退 >28% 即红
]


def run_once(binary: str, bench: str, backend: str) -> float:
    src = BENCH_DIR / f"{bench}.dyad"
    t0 = time.perf_counter()
    r = subprocess.run(
        [binary, "run", str(src), "--backend", backend],
        capture_output=True, text=True, timeout=120,
    )
    wall = time.perf_counter() - t0
    if r.returncode != 0:
        print(f"  FAIL {bench} [{backend}] 非零退出：\n{r.stdout}{r.stderr}")
        sys.exit(1)
    return wall


def main() -> None:
    binary = str(Path(__file__).parent.parent / "target" / "release" / "dyad")
    if not Path(binary).exists():
        print("缺少 release 构建：cargo build --release --bin dyad")
        sys.exit(1)

    print(f"性能门禁（release，min-of-{RUNS} 墙钟）\n{'-' * 56}")
    mins: dict[tuple[str, str], float] = {}
    for bench, backend, ceiling, _ in BENCHES:
        times = [run_once(binary, bench, backend) for _ in range(RUNS)]
        m = min(times)
        mins[(bench, backend)] = m
        flag = "PASS" if m <= ceiling else "FAIL(超上限)"
        print(f"  {bench:9s} [{backend:6s}] {m:6.3f}s   上限 {ceiling}s   {flag}")

    print(f"{'-' * 56}")
    ok = True
    for bench, backend, ceiling, _ in BENCHES:
        if mins[(bench, backend)] > ceiling:
            ok = False
    for bench, floor in RATIO_FLOORS:
        ratio = mins[(bench, "interp")] / mins[(bench, "vm")]
        flag = "PASS" if ratio >= floor else "FAIL(比值回退)"
        if ratio < floor:
            ok = False
        print(f"  比值 {bench:9s} interp/vm = {ratio:5.2f}x   下限 {floor}x   {flag}")

    print(f"{'-' * 56}")
    print("性能门禁：全部通过" if ok else "性能门禁：失败（回退，勿合并）")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
