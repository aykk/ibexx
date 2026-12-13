"""tests J and Z: every run in one table, then the comparisons their entries in PREREG.md fix.
usage: python3 -I collect_rl.py <runs/j or runs/z dir> <tasks.json> <seed>

resolved: the benchmark tool's own report for each run. cost and requests: the refuseless recorder's
log, the usage numbers each reply carried, at the prices the address named that day (cost_rl.py).
arms are whatever the runs are named after: ONE and JUDGE in test J, the four tools in test Z.
"""
import itertools
import json
import math
import random
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(sys.argv[1])
PHASE = ROOT.name
TASKS = json.loads(Path(sys.argv[2]).read_text())
SEED = int(sys.argv[3])
RESAMPLES = 10_000
RIG = Path(__file__).resolve().parent
order = [t["instance_id"] for t in TASKS]
recorded = json.loads(subprocess.run([sys.executable, "-I", str(RIG / "cost_rl.py"), "json", PHASE + "."], capture_output=True, text=True).stdout or "{}")


def read(path, default):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return default


rows = []
for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    row = json.loads((run / "meta.json").read_text())
    name = f"{row['arm']}-r{row['rep']}"
    report = ROOT / "_eval" / "logs" / "run_evaluation" / f"{PHASE}-{name}" / name / row["task"] / "report.json"
    verdict = json.loads(report.read_text()).get(row["task"], {}) if report.exists() else {}
    row["graded"] = report.exists()
    row["resolved"] = bool(verdict.get("resolved"))
    row["empty"] = row["patch_bytes"] == 0
    row["hit_cap"] = row["exit"] == 124
    # the program ended with an error of its own: not done, not out of time
    row["ended_in_error"] = row["exit"] not in (0, 124)
    rec = recorded.get(row.get("rec_id"))
    if rec:
        row.update(cost=round(rec["dollars"], 5), requests=rec["requests"], api_errors=rec["errors"], fresh=rec["fresh"], cached=rec["cached"], out=rec["out"])
    else:
        row.update(cost=None, requests=0, api_errors=0)
    attempts = read(run / "attempts.json", [])
    row["attempts"] = len(attempts)
    row["kept"] = [a.get("attempt") for a in attempts if a.get("verdict") == "kept"]
    rows.append(row)

(ROOT / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
print(f"{'arm':5} {'task':34} {'rep':3} {'resolved':8} {'empty':5} {'cap':5} {'exit':4} {'wall':6} {'cost$':7} {'req':4} {'api err':7} kept attempts")
for r in rows:
    c = "" if r["cost"] is None else f"{r['cost']:.4f}"
    kept = f"{r['kept']} of {r['attempts']}" if r["attempts"] else ""
    print(f"{r['arm']:5} {r['task']:34} {r['rep']:<3} {str(r['resolved']):8} {str(r['empty']):5} {str(r['hit_cap']):5} {r['exit']:<4} {r['wall']:<6} {c:7} {r['requests']:<4} {r['api_errors']:<7} {kept}")
print()

arms = sorted({r["arm"] for r in rows})
by = defaultdict(dict)  # arm -> task -> {rep: row}
for r in rows:
    by[r["arm"]].setdefault(r["task"], {})[r["rep"]] = r
complete = [t for t in order if all(set(by[a].get(t, {})) >= {1, 2} for a in arms)]
print(f"runs: {len(rows)}. tasks with both passes of every arm: {len(complete)} of {len(order)}")
if len(complete) < len(order):
    print("  not complete: " + ", ".join(t for t in order if t not in complete))
print()

gaps = {}
print("per arm, over the tasks with both passes of every arm:")
for arm in arms:
    mine = [by[arm][t][rep] for t in complete for rep in (1, 2)]
    p1 = sum(by[arm][t][1]["resolved"] for t in complete)
    p2 = sum(by[arm][t][2]["resolved"] for t in complete)
    gaps[arm] = abs(p1 - p2)
    costs = [r["cost"] for r in mine if r["cost"] is not None]
    print(f"  {arm:5} resolved {p1 + p2} of {len(mine)} (pass 1: {p1}, pass 2: {p2}, own gap {gaps[arm]})"
          f" | empty {sum(r['empty'] for r in mine)} | hit the cap {sum(r['hit_cap'] for r in mine)} | ended in an error {sum(r['ended_in_error'] for r in mine)}"
          f" | not graded {sum(not r['graded'] and not r['empty'] for r in mine)}"
          f" | cost: total {sum(costs):.3f}, mean {sum(costs) / max(len(costs), 1):.4f} | requests mean {sum(r['requests'] for r in mine) / max(len(mine), 1):.0f}"
          f" | wall mean {sum(r['wall'] for r in mine) / max(len(mine), 1):.0f} s")
print(f"largest gap between one arm's own two passes: {max(gaps.values()) if gaps else 0}")
print()


def interval(values):
    values = sorted(values)
    return values[int(0.025 * len(values))], values[int(0.975 * len(values)) - 1]


rng = random.Random(SEED)
print(f"pair by pair (bootstrap over tasks, {RESAMPLES} resamples, seed {SEED}):")
for a, b in itertools.combinations(arms, 2):
    # a task's part of the difference: resolved runs of a minus resolved runs of b, of 2 each
    diff = [sum(by[a][t][rep]["resolved"] for rep in (1, 2)) - sum(by[b][t][rep]["resolved"] for rep in (1, 2)) for t in complete]
    total = sum(diff)
    boots = []
    for _ in range(RESAMPLES):
        boots.append(sum(diff[rng.randrange(len(diff))] for _ in diff))
    low, high = interval(boots)
    leaves_out_zero = low > 0 or high < 0
    larger_than_gap = abs(total) > max(gaps.values())
    verdict = "a difference by the rule" if leaves_out_zero and larger_than_gap else "no difference found"
    differ = sum(1 for d in diff if d != 0)
    print(f"  {a} minus {b}: {total:+d} resolved runs of {2 * len(complete)}; 95% interval {low:+d} to {high:+d}; tasks where the two differ: {differ}"
          f" ({sum(1 for d in diff if d > 0)} for {a}, {sum(1 for d in diff if d < 0)} for {b}) -> {verdict}")
    # cost: ratio of a to b, geometric mean over tasks, each task the mean of its two runs
    ratios = []
    for t in complete:
        ca = [by[a][t][rep]["cost"] for rep in (1, 2) if by[a][t][rep]["cost"]]
        cb = [by[b][t][rep]["cost"] for rep in (1, 2) if by[b][t][rep]["cost"]]
        if ca and cb:
            ratios.append(math.log((sum(ca) / len(ca)) / (sum(cb) / len(cb))))
    if ratios:
        point = math.exp(sum(ratios) / len(ratios))
        boots = []
        for _ in range(RESAMPLES):
            boots.append(math.exp(sum(ratios[rng.randrange(len(ratios))] for _ in ratios) / len(ratios)))
        low, high = interval(boots)
        word = "higher" if low > 1 else "lower" if high < 1 else "no difference found"
        print(f"      cost of {a} over {b}: {point:.2f} times (95% interval {low:.2f} to {high:.2f}) -> {word}")
print()

climbs = [r for r in rows if r["attempts"]]
if climbs:
    first_kept = sum(1 in r["kept"] for r in climbs)
    later = [r for r in climbs if any(k and k > 1 for k in r["kept"])]
    later_made = sum(max(r["attempts"] - 1, 0) for r in climbs)
    later_kept = sum(sum(1 for k in r["kept"] if k and k > 1) for r in climbs)
    print(f"climbs: {len(climbs)}. attempts made: {sum(r['attempts'] for r in climbs)} (mean {sum(r['attempts'] for r in climbs) / len(climbs):.1f}).")
    print(f"  the first attempt was kept in {first_kept} of {len(climbs)}; a later attempt was kept {later_kept} times of {later_made} made, in {len(later)} climbs:")
    for r in later:
        print(f"    {r['task']} r{r['rep']}: kept {r['kept']}, resolved {r['resolved']}")
