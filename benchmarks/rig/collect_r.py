"""gather every run of test R into one table, then the comparisons fixed in PREREG.md.
usage: python3 -I collect_r.py <runs/phase dir>

resolved: the benchmark tool's own report for each run. cost and tokens: the recorder's log, which
holds the api's own usage numbers. each tool's own report is listed beside it as a check only.
"""
import json
import math
import random
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cost_r  # noqa: E402
import own_r  # noqa: E402

ROOT = Path(sys.argv[1])
PHASE = ROOT.name
SEED = 20261206
RESAMPLES = 10_000
tasks = {t["instance_id"]: t for t in json.loads((Path.home() / "ibexx-eval/bench/secret/r/tasks.json").read_text())}
recorded = cost_r.by_run()

rows = []
for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    row = json.loads((run / "meta.json").read_text())
    name = f"{row['arm']}-r{row['rep']}"
    report = ROOT / "_eval" / "logs" / "run_evaluation" / f"{PHASE}-{name}" / name / row["task"] / "report.json"
    verdict = json.loads(report.read_text()).get(row["task"], {}) if report.exists() else {}
    row["label"] = tasks.get(row["task"], {}).get("difficulty")
    row["graded"] = report.exists()
    row["resolved"] = bool(verdict.get("resolved"))
    row["applied"] = verdict.get("patch_successfully_applied")
    row["empty"] = row["patch_bytes"] == 0
    row["hit_cap"] = row["exit"] == 124
    rec = recorded.get(row.get("rec_id"))
    if rec:
        row.update(cost=round(rec["dollars"], 4), requests=rec["requests"], replies=rec["ok"], input=rec["input"], output=rec["output"],
                   cache_read=rec["cache_read"], cache_write=rec["cache_write"], cache_write_1h=rec["cache_write_1h"],
                   cut=rec["cut"], api_errors=rec["errors"], models=dict(rec["models"]), problems=sorted(rec["problems"]))
    else:
        row.update(cost=None, requests=0, replies=0)
    own = own_r.own(run)
    row.update(own_prompt=own["prompt_tokens"], own_output=own["output"], own_cost=own["own_cost"], turns=own["turns"], net_calls=own["net_calls"],
               end=own.get("ibexx_end") or own.get("cc_subtype"))
    rows.append(row)

(ROOT / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
print(f"{'arm':3} {'task':34} {'label':15} {'rep':3} {'resolved':8} {'empty':5} {'cap':5} {'wall_s':6} {'cost$':7} {'req':4} {'input':7} {'output':7} {'c.read':8} {'c.write':8} {'turns':5} {'net':3} {'own prompt':10}")
for r in rows:
    c = "" if r["cost"] is None else f"{r['cost']:.3f}"
    print(f"{r['arm']:3} {r['task']:34} {str(r['label']):15} {r['rep']:<3} {str(r['resolved']):8} {str(r['empty']):5} {str(r['hit_cap']):5} {r['wall']:<6} {c:7} {r['requests']:<4} "
          f"{r.get('input', 0):<7} {r.get('output', 0):<7} {r.get('cache_read', 0):<8} {r.get('cache_write', 0):<8} {r['turns']:<5} {r['net_calls']:<3} {r['own_prompt']:<10}")
print()

arms = sorted({r["arm"] for r in rows})
for arm in arms:
    a = [r for r in rows if r["arm"] == arm]
    reps = [f"{sum(r['resolved'] for r in a if r['rep'] == k)} of {sum(r['rep'] == k for r in a)}" for k in sorted({r["rep"] for r in a})]
    priced = [r for r in a if r["cost"] is not None]
    print(f"arm {arm}: resolved {sum(r['resolved'] for r in a)} of {len(a)} | per pass: {', '.join(reps)}"
          f" | empty answers {sum(r['empty'] for r in a)} | hit the time cap {sum(r['hit_cap'] for r in a)} | not graded {sum(not r['graded'] and not r['empty'] for r in a)}"
          f" | no successful reply {sum(r['replies'] == 0 for r in a)}"
          f" | cost ${sum(r['cost'] for r in priced):.2f}, mean ${sum(r['cost'] for r in priced) / max(1, len(priced)):.3f} a run"
          f" | requests {sum(r['requests'] for r in a)} | wall mean {round(sum(r['wall'] for r in a) / max(1, len(a)))}s"
          f" | network-looking tool calls {sum(r['net_calls'] for r in a)}"
          + (f" | runs past 50 turns {sum(r['turns'] > 50 for r in a)}" if arm == "IB" else ""))
    kinds = {k: sum(r.get(k, 0) for r in a) for k in ("input", "output", "cache_read", "cache_write", "cache_write_1h")}
    print(f"        tokens: {kinds}")
    odd = sorted({p for r in a for p in r.get("problems", [])})
    if odd:
        print(f"        not priced: {odd}")
print()

# the comparisons of PREREG.md are made over whole passes only: a pass counts when every task has a
# run in every arm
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
    print(f"gap between a tool's own passes, in resolved share: {({a: round(g, 3) for a, g in gaps.items()})}; the largest is {floor:.3f}")
else:
    floor = None
    print("one whole pass only: the gap between a tool's own passes cannot be measured, so no difference can be claimed")

for i, a in enumerate(arms):
    for b in arms[i + 1:]:
        diff = lambda ts: sum(share[(a, t)] - share[(b, t)] for t in ts) / len(ts)  # noqa: E731
        d = diff(all_tasks)
        lo, hi = boot(diff)
        counts = floor is not None and (lo > 0 or hi < 0) and abs(d) > floor
        print(f"resolved, {a} minus {b}: {d:+.3f} of the tasks, 95% interval {lo:+.3f} to {hi:+.3f}: {'A DIFFERENCE by the rule' if counts else 'no difference found'}")
        both = [t for t in all_tasks if price[(a, t)] > 0 and price[(b, t)] > 0]
        if both:
            ratio = lambda ts: math.exp(sum(math.log(price[(a, t)] / price[(b, t)]) for t in ts if t in set(both)) / max(1, sum(t in set(both) for t in ts)))  # noqa: E731
            r0 = ratio(both)
            lo, hi = boot(ratio)
            print(f"cost a task, {a} over {b}: {r0:.2f} times, 95% interval {lo:.2f} to {hi:.2f}: {'A DIFFERENCE by the rule' if (lo > 1 or hi < 1) else 'no difference found'} ({len(both)} tasks priced in both)")
print()
print("by difficulty label (exploratory, no claim):")
for label in sorted({r["label"] for r in rows if r["label"]}):
    line = []
    for arm in arms:
        a = [r for r in rows if r["arm"] == arm and r["label"] == label and r["rep"] in passes]
        priced = [r["cost"] for r in a if r["cost"] is not None]
        line.append(f"{arm} {sum(r['resolved'] for r in a)} of {len(a)}, ${sum(priced) / max(1, len(priced)):.3f} a run")
    print(f"  {label:16} {' | '.join(line)}")
