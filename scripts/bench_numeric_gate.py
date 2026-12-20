#!/usr/bin/env python3
"""数值性能门禁（RFC-0018，2026-12-19）

独立于 Engram §8.1 的数值原语基准：点积 / FNV-1a / 排序。
- 每个基准在 vm 与 interp 双后端运行 RUNS 次取最小值（墙钟含进程启动 ~20ms）
- 校验输出 checksum 与预期一致（防止跳过计算/双后端漂移）
- 绝对上限 = 本机健康值 × ~8（CI 慢 runner 仍可过；灾难回退兜底）
- 必须用 release 构建：cargo build --release --bin dyad

基线校准（2026-12-19，release，本机 min-of-3）：
  numeric_dot   vm 0.10s  interp 0.12s   checksum 764250000
  numeric_fnv   vm 0.16s  interp 0.24s   checksum -4086874932660445092
  numeric_sort  vm 0.16s  interp 0.21s   checksum 257685658162
"""

import subprocess
import sys
import time
from pathlib import Path

RUNS = 3
BENCH_DIR = Path(__file__).parent / "bench"

# (基准, 预期 checksum 行, vm 上限秒, interp 上限秒)
BENCHES = [
    ("numeric_dot", "dot checksum 764250000", 2.0, 2.5),
    ("numeric_fnv", "fnv checksum -4086874932660445092", 2.0, 2.5),
    ("numeric_sort", "sort checksum 257685658162", 2.0, 2.5),
]


def run_once(binary: str, bench: str, backend: str, expect: str) -> float:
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
    if expect not in (r.stdout + r.stderr):
        print(f"  FAIL {bench} [{backend}] checksum 不符：期望 {expect!r}\n{r.stdout}{r.stderr}")
        sys.exit(1)
    return wall


def main() -> None:
    binary = str(Path(__file__).parent.parent / "target" / "release" / "dyad")
    if not Path(binary).exists():
        print("缺少 release 构建：cargo build --release --bin dyad")
        sys.exit(1)

    print(f"数值性能门禁（release，min-of-{RUNS} 墙钟）\n{'-' * 62}")
    ok = True
    for bench, expect, vm_ceiling, interp_ceiling in BENCHES:
        vm_t = min(run_once(binary, bench, "vm", expect) for _ in range(RUNS))
        it_t = min(run_once(binary, bench, "interp", expect) for _ in range(RUNS))
        vm_ok = vm_t <= vm_ceiling
        it_ok = it_t <= interp_ceiling
        ok = ok and vm_ok and it_ok
        print(
            f"  {bench:12s} vm {vm_t:6.3f}s/{vm_ceiling}s "
            f"{'PASS' if vm_ok else 'FAIL'}   "
            f"interp {it_t:6.3f}s/{interp_ceiling}s "
            f"{'PASS' if it_ok else 'FAIL'}"
        )
    print("-" * 62)
    if not ok:
        print("数值性能门禁失败")
        sys.exit(1)
    print("数值性能门禁通过")


if __name__ == "__main__":
    main()
