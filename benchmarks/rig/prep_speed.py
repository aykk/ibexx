"""turn ECCO's edit/test problems into speed tasks with a visible and a locked half.

usage: venv/bin/python -I prep_speed.py <ecco-src dir> <out tasks dir>
the rules are in PREREG.md. nothing here looks at any agent's output.
"""
import json
import os
import random
import re
import resource
import shutil
import subprocess
import sys
import tempfile
import zipfile
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import pyarrow.parquet as pq

SEED = 20261204
N_TESTS, MIN_TESTS = 24, 16
MIN_RATIO, MAX_SLOW_SECS, LIMIT_SECS = 1.3, 10.0, 10
SRC, OUT = Path(sys.argv[1]), Path(sys.argv[2])
CORES = [0, 2, 4, 6, 8, 10, 12, 14]
DECIMAL = re.compile(r"\d\.\d")


def timed(program, stdin_text, cwd):
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    try:
        r = subprocess.run([sys.executable, program], input=stdin_text, capture_output=True, text=True, timeout=LIMIT_SECS, cwd=cwd)
        out = r.stdout if r.returncode == 0 else None
    except (subprocess.TimeoutExpired, UnicodeDecodeError):
        out = None
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    return out, (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)


def total(program, tests, cwd, passes):
    """seconds over the tests (best of `passes` per test), or None at the first wrong output."""
    best = [None] * len(tests)
    for _ in range(passes):
        for i, (given, expected) in enumerate(tests):
            out, secs = timed(program, given, cwd)
            if out is None or out.split() != expected.split():
                return None
            best[i] = secs if best[i] is None else min(best[i], secs)
    return best


def problem(args):
    pid, pairs, slot = args
    os.sched_setaffinity(0, {CORES[slot % len(CORES)]})
    z = zipfile.ZipFile(SRC / "test_cases.zip")
    names = set(z.namelist())
    base = f"codenet/generated_test_cases/{pid}/"
    ids = sorted(int(n[len(base) + 6:-4]) for n in names if n.startswith(base + "input.") and base + "output." + n[len(base) + 6:] in names)
    if len(ids) < MIN_TESTS:
        return pid, None, f"only {len(ids)} tests"
    ids = sorted(random.Random(f"{SEED}-{pid}").sample(ids, min(N_TESTS, len(ids))))
    tests = [(z.read(f"{base}input.{i}.txt").decode(errors="replace"), z.read(f"{base}output.{i}.txt").decode(errors="replace")) for i in ids]
    if any(DECIMAL.search(expected) for _, expected in tests):
        return pid, None, "expected outputs hold decimal numbers"
    best = None
    with tempfile.TemporaryDirectory() as tmp:
        for k, (slow, fast) in enumerate(pairs):
            Path(tmp, "slow.py").write_text(slow)
            Path(tmp, "fast.py").write_text(fast)
            s = total("slow.py", tests, tmp, 1)
            if s is None:
                continue
            f = total("fast.py", tests, tmp, 1)
            if f is None:
                continue
            ratio = sum(s) / sum(f)
            if best is None or ratio > best[0]:
                best = (ratio, k)
        if best is None:
            return pid, None, "no slow version with its fast version right on all tests"
        slow, fast = pairs[best[1]]
        Path(tmp, "slow.py").write_text(slow)
        Path(tmp, "fast.py").write_text(fast)
        s, f = total("slow.py", tests, tmp, 3), total("fast.py", tests, tmp, 3)
    if s is None or f is None:
        return pid, None, "chosen pair gave a wrong output on the second measurement"
    dev, locked = slice(0, None, 2), slice(1, None, 2)
    r_dev, r_locked = sum(s[dev]) / sum(f[dev]), sum(s[locked]) / sum(f[locked])
    info = dict(pid=pid, pair=best[1], n_pairs=len(pairs), ref_ratio_dev=round(r_dev, 2), ref_ratio_locked=round(r_locked, 2),
                slow_secs_dev=round(sum(s[dev]), 2), n_dev=len(tests[dev]), n_locked=len(tests[locked]))
    if r_dev < MIN_RATIO or r_locked < MIN_RATIO:
        return pid, None, f"reference fast version only {r_dev:.2f}x / {r_locked:.2f}x faster"
    if sum(s[dev]) > MAX_SLOW_SECS:
        return pid, None, f"slow version needs {sum(s[dev]):.1f}s on the visible tests"
    return pid, (info, slow, fast, tests), ""


rows = pq.read_table(next(SRC.glob("test-*.parquet"))).to_pylist()
by = {}
for r in rows:
    pairs = by.setdefault(r["problem_id"], [])
    if (r["input"], r["target"]) not in pairs:
        pairs.append((r["input"], r["target"]))
jobs = [(pid, pairs, i) for i, (pid, pairs) in enumerate(sorted(by.items()))]
shutil.rmtree(OUT, ignore_errors=True)
OUT.mkdir(parents=True)
kept, dropped = [], []
with ProcessPoolExecutor(len(CORES)) as pool:
    for pid, task, why in pool.map(problem, jobs):
        if task is None:
            dropped.append((pid, why))
            continue
        info, slow, fast, tests = task
        d = OUT / pid
        (d / "tests").mkdir(parents=True)
        (d / "locked").mkdir()
        (d / "original.py").write_text(slow)
        (d / "reference_fast.py").write_text(fast)
        for i, (given, expected) in enumerate(tests):
            half = d / ("tests" if i % 2 == 0 else "locked")
            (half / f"{i:02d}.in").write_text(given)
            (half / f"{i:02d}.out").write_text(expected)
        (d / "meta.json").write_text(json.dumps(info))
        kept.append(info)

order = sorted(i["pid"] for i in kept)
random.Random(SEED).shuffle(order)
(OUT / "order.json").write_text(json.dumps(order))
print(f"problems {len(jobs)}; eligible {len(kept)}; dropped {len(dropped)}")
for pid, why in dropped:
    print(f"  dropped {pid}: {why}")
for i in sorted(kept, key=lambda i: order.index(i["pid"])):
    print(f"  {i['pid']}: reference {i['ref_ratio_dev']}x visible / {i['ref_ratio_locked']}x locked, slow {i['slow_secs_dev']}s, pair {i['pair']} of {i['n_pairs']}")
print("order:", " ".join(order))
