"""tests L and L2: every run in one table, then the comparisons its entry in PREREG.md fixes.
usage: python3 -I collect_l.py <runs/l or runs/l2 dir> <tasks.json> <seed>

resolved: the benchmark tool's own report for each run. cost as recorded: the recorder's log, the
api's own usage numbers. cold cost: the same, with what the run's first request read from the
provider's cache priced as written, as a session started cold pays for it. what the code map did
in a run: the run's own session record (map.json, written by the run script).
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
first = {}
for rec in cost_r.records():
    run = rec.get("run", "")
    if run.startswith(PHASE + ".") and run not in first and rec.get("usage") and rec.get("path", "").endswith("/messages"):
        first[run] = rec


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
        row.update(cost=round(rec["dollars"], 5), requests=rec["requests"], replies=rec["ok"], input=rec["input"], output=rec["output"],
                   cache_read=rec["cache_read"], cache_write=rec["cache_write"], api_errors=rec["errors"], models=dict(rec["models"]))
        one = first.get(row.get("rec_id"))
        warm = ((one or {}).get("usage") or {}).get("cache_read_input_tokens") or 0
        _, price = cost_r.price_of((one or {}).get("reply_model") or ((one or {}).get("req") or {}).get("model"))
        row["warm_start_tokens"] = warm
        row["cold_cost"] = round(rec["dollars"] + (warm * (price[3] - price[2]) / 1e6 if price else 0.0), 5)
    else:
        row.update(cost=None, cold_cost=None, requests=0, replies=0, warm_start_tokens=0)
    row["calls"] = read(run / "tools.json", {})
    row["map"] = read(run / "lsp.json", {})
    rows.append(row)

(ROOT / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
print(f"{'arm':3} {'task':34} {'rep':3} {'resolved':8} {'empty':5} {'cap':5} {'exit':4} {'wall':5} {'cost$':7} {'cold$':7} {'req':4} map | calls")
for r in rows:
    c = "" if r["cost"] is None else f"{r['cost']:.4f}"
    k = "" if r["cold_cost"] is None else f"{r['cold_cost']:.4f}"
    print(f"{r['arm']:3} {r['task']:34} {r['rep']:<3} {str(r['resolved']):8} {str(r['empty']):5} {str(r['hit_cap']):5} {r['exit']:<4} {r['wall']:<5} {c:7} {k:7} {r['requests']:<4} {json.dumps(r['map'], sort_keys=True)} | {json.dumps(r['calls'], sort_keys=True)}")
print()

arms = sorted({r["arm"] for r in rows})
for arm in arms:
    a = [r for r in rows if r["arm"] == arm]
    n = len(a)
    reps = [f"{sum(r['resolved'] for r in a if r['rep'] == k)} of {sum(r['rep'] == k for r in a)}" for k in sorted({r["rep"] for r in a})]
    priced = [r for r in a if r["cost"] is not None]
    print(f"arm {arm}: resolved {sum(r['resolved'] for r in a)} of {n} | per pass: {', '.join(reps)}"
          f" | empty answers {sum(r['empty'] for r in a)} | hit the time cap {sum(r['hit_cap'] for r in a)} | exit other than 0, 2 or the cap {sum(r['exit'] not in (0, 2, 124) for r in a)}"
          f" | not graded {sum(not r['graded'] and not r['empty'] for r in a)} | no successful reply {sum(r['replies'] == 0 for r in a)}")
    print(f"        cost as recorded ${sum(r['cost'] for r in priced):.2f}, mean ${sum(r['cost'] for r in priced) / max(1, len(priced)):.4f} a run | cold cost mean ${sum(r['cold_cost'] for r in priced) / max(1, len(priced)):.4f} a run"
          f" | runs that began warm {sum(r['warm_start_tokens'] > 0 for r in a)} of {n} | requests {sum(r['requests'] for r in a)}, mean {sum(r['requests'] for r in a) / n:.1f} a run | wall mean {round(sum(r['wall'] for r in a) / n)}s")
    calls = defaultdict(int)
    for r in a:
        for tool, count in r["calls"].items():
            calls[tool] += count
    print(f"        tool calls: {dict(sorted(calls.items()))}")
    got = lambda key: sum(1 for r in a if r["map"].get(key))  # noqa: E731
    total = lambda key: sum(int(r["map"].get(key) or 0) for r in a)  # noqa: E731
    kinds = defaultdict(int)
    for r in a:
        for what, count in (r["map"].get("lookups") or {}).items():
            kinds[what] += count
    print(f"        edits: {total('edits')} | with a report of the server: {total('reports')}, in {got('reports')} of {n} runs, {total('report_lines')} lines in all"
          f" | first edit of the run reported on: {sum(1 for r in a if r['map'].get('first_edit_reported') is True)} of {sum(1 for r in a if r['map'].get('first_edit_reported') is not None)} runs that edited")
    print(f"        lookups: {dict(sorted(kinds.items()))}, in {sum(1 for r in a if r['map'].get('lookups'))} of {n} runs | answered with places or text: {total('lookups_answered')}"
          f" | with the caution: {total('lookups_cautioned')} | failed: {total('lookups_failed')}")
print()

all_tasks = sorted({r["task"] for r in rows})
passes = [k for k in sorted({r["rep"] for r in rows})
          if all(any(r["arm"] == arm and r["task"] == t and r["rep"] == k for r in rows) for arm in arms for t in all_tasks)]
print(f"whole passes: {passes} over {len(all_tasks)} tasks")
if not passes or set(arms) != {"OFF", "ON"}:
    sys.exit(0)
cell = defaultdict(list)
for r in rows:
    if r["rep"] in passes:
        cell[(r["arm"], r["task"])].append(r)
mean = lambda runs, key: sum((r[key] or 0.0) for r in runs) / len(runs)  # noqa: E731
share = {key: mean(runs, "resolved") for key, runs in cell.items()}
tables = {"cold cost a task": {key: mean(runs, "cold_cost") for key, runs in cell.items()},
          "requests a task": {key: mean(runs, "requests") for key, runs in cell.items()},
          "cost as recorded a task": {key: mean(runs, "cost") for key, runs in cell.items()},
          "wall time a task": {key: mean(runs, "wall") for key, runs in cell.items()}}


def interval(values):
    values = sorted(values)
    return values[int(0.025 * len(values))], values[int(0.975 * len(values)) - 1]


def boot(stat):
    rng = random.Random(SEED)
    n = len(all_tasks)
    return interval([stat([all_tasks[rng.randrange(n)] for _ in range(n)]) for _ in range(RESAMPLES)])


if len(passes) >= 2:
    gaps = {}
    for arm in arms:
        per = [sum(r["resolved"] for r in rows if r["arm"] == arm and r["rep"] == k) / len(all_tasks) for k in passes]
        gaps[arm] = max(per) - min(per)
    floor = max(gaps.values())
    print(f"gap between an arm's own passes, in resolved share: {({a: round(g, 3) for a, g in gaps.items()})}; the largest is {floor:.3f}")
else:
    floor = None
    print("one whole pass only: the gap between an arm's own passes cannot be measured, so no difference can be claimed")

diff = lambda ts: sum(share[("ON", t)] - share[("OFF", t)] for t in ts) / len(ts)  # noqa: E731
d = diff(all_tasks)
lo, hi = boot(diff)
counts = floor is not None and (lo > 0 or hi < 0) and abs(d) > floor
print(f"resolved, ON minus OFF: {d:+.3f} of the tasks, 95% interval {lo:+.3f} to {hi:+.3f}: {'A DIFFERENCE by the rule' if counts else 'no difference found'}")
for name, table in tables.items():
    keep = {t for t in all_tasks if table[("ON", t)] > 0 and table[("OFF", t)] > 0}
    stat = lambda ts: math.exp(sum(math.log(table[("ON", t)] / table[("OFF", t)]) for t in ts if t in keep) / max(1, sum(t in keep for t in ts)))  # noqa: E731
    lo, hi = boot(stat)
    print(f"{name}, ON over OFF: {stat(all_tasks):.3f} times, 95% interval {lo:.3f} to {hi:.3f}: {'A DIFFERENCE by the rule' if (lo > 1 or hi < 1) else 'no difference found'} ({len(keep)} tasks)")
apart = [(t, share[("ON", t)], share[("OFF", t)]) for t in all_tasks if share[("ON", t)] != share[("OFF", t)]]
print(f"  tasks where they differ ({len(apart)}): " + ", ".join(f"{t} ON {sa:.1f} OFF {sb:.1f}" for t, sa, sb in apart))
print()
print("by difficulty label (exploratory, no claim):")
for label in sorted({r["label"] for r in rows if r["label"]}):
    line = []
    for arm in arms:
        a = [r for r in rows if r["arm"] == arm and r["label"] == label and r["rep"] in passes]
        priced = [r["cold_cost"] for r in a if r["cold_cost"] is not None]
        line.append(f"{arm} {sum(r['resolved'] for r in a)} of {len(a)}, ${sum(priced) / max(1, len(priced)):.4f} a run cold")
    print(f"  {label:16} {' | '.join(line)}")
