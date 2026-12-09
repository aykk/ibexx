"""gather every run of a bug-fix test with ibexx arms into one table, then the comparisons its
entry in PREREG.md fixes. written for tests M and D.
usage: python3 -I collect_x.py <runs/phase dir> <tasks.json> <seed>

resolved: the benchmark tool's own report for each run. cost and tokens: the recorder's log, which
holds the api's own usage numbers. tool calls: the run's own session record (tools.json, and
failed.json where the run script wrote one). the map in the prompt: the recorder's count of the
system prompt's characters in a run's first request.
"""
import json
import math
import random
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cost_r  # noqa: E402

ROOT = Path(sys.argv[1])
PHASE = ROOT.name
TASKS = json.loads(Path(sys.argv[2]).read_text())
SEED = int(sys.argv[3])
RESAMPLES = 10_000
tasks = {t["instance_id"]: t for t in TASKS}
recorded = cost_r.by_run()

# the first request of each run, for the size of its system prompt and its tools
first = {}
for rec in cost_r.records():
    run = rec.get("run", "")
    if run.startswith(PHASE + ".") and run not in first and rec.get("req"):
        first[run] = rec["req"]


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
    row["label"] = tasks.get(row["task"], {}).get("difficulty")
    row["graded"] = report.exists()
    row["resolved"] = bool(verdict.get("resolved"))
    row["empty"] = row["patch_bytes"] == 0
    row["hit_cap"] = row["exit"] == 124
    rec = recorded.get(row.get("rec_id"))
    if rec:
        row.update(cost=round(rec["dollars"], 4), requests=rec["requests"], replies=rec["ok"], input=rec["input"], output=rec["output"],
                   cache_read=rec["cache_read"], cache_write=rec["cache_write"], api_errors=rec["errors"], models=dict(rec["models"]))
    else:
        row.update(cost=None, requests=0, replies=0)
    row["calls"] = read(run / "tools.json", {})
    row["failed_calls"] = read(run / "failed.json", {})
    req = first.get(row.get("rec_id"), {})
    row["system_chars"] = req.get("system_chars")
    row["tools_offered"] = req.get("tools")
    rows.append(row)

(ROOT / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
print(f"{'arm':3} {'task':34} {'label':15} {'rep':3} {'resolved':8} {'empty':5} {'cap':5} {'exit':4} {'wall_s':6} {'cost$':7} {'req':4} {'sys':6} calls")
for r in rows:
    c = "" if r["cost"] is None else f"{r['cost']:.3f}"
    print(f"{r['arm']:3} {r['task']:34} {str(r['label']):15} {r['rep']:<3} {str(r['resolved']):8} {str(r['empty']):5} {str(r['hit_cap']):5} {r['exit']:<4} {r['wall']:<6} {c:7} {r['requests']:<4} {str(r['system_chars']):6} {json.dumps(r['calls'], sort_keys=True)}")
print()

arms = sorted({r["arm"] for r in rows})
for arm in arms:
    a = [r for r in rows if r["arm"] == arm]
    reps = [f"{sum(r['resolved'] for r in a if r['rep'] == k)} of {sum(r['rep'] == k for r in a)}" for k in sorted({r["rep"] for r in a})]
    priced = [r for r in a if r["cost"] is not None]
    print(f"arm {arm}: resolved {sum(r['resolved'] for r in a)} of {len(a)} | per pass: {', '.join(reps)}"
          f" | empty answers {sum(r['empty'] for r in a)} | hit the time cap {sum(r['hit_cap'] for r in a)} | exit other than 0, 2 or the cap {sum(r['exit'] not in (0, 2, 124) for r in a)}"
          f" | not graded {sum(not r['graded'] and not r['empty'] for r in a)} | no successful reply {sum(r['replies'] == 0 for r in a)}"
          f" | cost ${sum(r['cost'] for r in priced):.2f}, mean ${sum(r['cost'] for r in priced) / max(1, len(priced)):.4f} a run"
          f" | requests {sum(r['requests'] for r in a)} | wall mean {round(sum(r['wall'] for r in a) / max(1, len(a)))}s")
    calls = defaultdict(int)
    used = defaultdict(int)
    failed = defaultdict(int)
    for r in a:
        for tool, n in r["calls"].items():
            calls[tool] += n
            used[tool] += 1
        for tool, n in r["failed_calls"].items():
            failed[tool] += n
    print(f"        tool calls: {dict(sorted(calls.items()))}")
    of_note = [t for t in calls if t.startswith("topo") or t in ("delegate", "script", "consult")]
    for tool in sorted(of_note):
        print(f"        {tool}: called in {used[tool]} of {len(a)} runs, {calls[tool]} calls, {failed.get(tool, 0)} came back failed")
    any_topo = sum(any(t.startswith("topo") for t in r["calls"]) for r in a)
    print(f"        runs with any topo call: {any_topo} of {len(a)}")
    sizes = [r["system_chars"] for r in a if r["system_chars"] is not None]
    if sizes:
        print(f"        system prompt characters in the first request: min {min(sizes)}, median {sorted(sizes)[len(sizes) // 2]}, max {max(sizes)}")
print()

all_tasks = sorted({r["task"] for r in rows})
passes = [k for k in sorted({r["rep"] for r in rows})
          if all(any(r["arm"] == arm and r["task"] == t and r["rep"] == k for r in rows) for arm in arms for t in all_tasks)]
print(f"whole passes: {passes} over {len(all_tasks)} tasks")
if not passes or len(arms) < 2:
    sys.exit(0)
cell = defaultdict(list)
for r in rows:
    if r["rep"] in passes:
        cell[(r["arm"], r["task"])].append(r)
share = {key: sum(r["resolved"] for r in runs) / len(runs) for key, runs in cell.items()}
price = {key: sum(r["cost"] or 0.0 for r in runs) / len(runs) for key, runs in cell.items()}
wall = {key: sum(r["wall"] for r in runs) / len(runs) for key, runs in cell.items()}


def interval(values):
    values = sorted(values)
    return values[int(0.025 * len(values))], values[int(0.975 * len(values)) - 1]


def boot(stat):
    rng = random.Random(SEED)
    n = len(all_tasks)
    return interval([stat([all_tasks[rng.randrange(n)] for _ in range(n)]) for _ in range(RESAMPLES)])


gaps = {}
if len(passes) >= 2:
    for arm in arms:
        per = [sum(r["resolved"] for r in rows if r["arm"] == arm and r["rep"] == k) / len(all_tasks) for k in passes]
        gaps[arm] = max(per) - min(per)
    floor = max(gaps.values())
    print(f"gap between an arm's own passes, in resolved share: {({a: round(g, 3) for a, g in gaps.items()})}; the largest is {floor:.3f}")
else:
    floor = None
    print("one whole pass only: the gap between an arm's own passes cannot be measured, so no difference can be claimed")


def ratio_of(table, a, b):
    both = [t for t in all_tasks if table[(a, t)] > 0 and table[(b, t)] > 0]
    keep = set(both)
    stat = lambda ts: math.exp(sum(math.log(table[(a, t)] / table[(b, t)]) for t in ts if t in keep) / max(1, sum(t in keep for t in ts)))  # noqa: E731
    lo, hi = boot(stat)
    return stat(both), lo, hi, len(both)


for i, a in enumerate(arms):
    for b in arms[i + 1:]:
        diff = lambda ts: sum(share[(a, t)] - share[(b, t)] for t in ts) / len(ts)  # noqa: E731
        d = diff(all_tasks)
        lo, hi = boot(diff)
        counts = floor is not None and (lo > 0 or hi < 0) and abs(d) > floor
        print(f"resolved, {a} minus {b}: {d:+.3f} of the tasks, 95% interval {lo:+.3f} to {hi:+.3f}: {'A DIFFERENCE by the rule' if counts else 'no difference found'}")
        r0, lo, hi, n = ratio_of(price, a, b)
        print(f"cost a task, {a} over {b}: {r0:.3f} times, 95% interval {lo:.3f} to {hi:.3f}: {'A DIFFERENCE by the rule' if (lo > 1 or hi < 1) else 'no difference found'} ({n} tasks priced in both)")
        r0, lo, hi, n = ratio_of(wall, a, b)
        print(f"wall time a task, {a} over {b}: {r0:.3f} times, 95% interval {lo:.3f} to {hi:.3f}: {'A DIFFERENCE by the rule' if (lo > 1 or hi < 1) else 'no difference found'}")
        # where the two disagree, task by task
        apart = [(t, share[(a, t)], share[(b, t)]) for t in all_tasks if share[(a, t)] != share[(b, t)]]
        print(f"  tasks where they differ ({len(apart)}): " + ", ".join(f"{t} {a} {sa:.1f} {b} {sb:.1f}" for t, sa, sb in apart))
print()
print("by difficulty label (exploratory, no claim):")
for label in sorted({r["label"] for r in rows if r["label"]}):
    line = []
    for arm in arms:
        a = [r for r in rows if r["arm"] == arm and r["label"] == label and r["rep"] in passes]
        priced = [r["cost"] for r in a if r["cost"] is not None]
        line.append(f"{arm} {sum(r['resolved'] for r in a)} of {len(a)}, ${sum(priced) / max(1, len(priced)):.4f} a run")
    print(f"  {label:16} {' | '.join(line)}")
