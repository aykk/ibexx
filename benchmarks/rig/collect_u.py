"""test U: every run in one table, then the comparisons its entry in PREREG.md fixes.
usage: python3 -I collect_u.py <runs/u dir> <seed>

right: the locked half of an exercise's tests passes whole, by grade.py. cost: the recorder's log.
cold cost: the same, with what the run's first request read from the provider's cache priced as
written. a difference in exercises right counts only if the 95 percent bootstrap interval over
tasks leaves out 0 and it is larger than the largest gap between an arm's own two passes.
"""
import json
import math
import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cost_r  # noqa: E402

ROOT = Path(sys.argv[1])
PHASE = ROOT.name
SEED = int(sys.argv[2])
RESAMPLES = 10_000
recorded = cost_r.by_run()
first = {}
for rec in cost_r.records():
    run = rec.get("run", "")
    if run.startswith(PHASE + ".") and run not in first and rec.get("usage") and rec.get("path", "").endswith("/messages"):
        first[run] = rec

rows = []
for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    row = json.loads((run / "meta.json").read_text())
    try:
        grade = json.loads((run / "grade.json").read_text())
    except (OSError, ValueError):
        grade = {}
    row["dev_pass"], row["n_dev"] = grade.get("dev_pass"), grade.get("n_dev")
    row["locked_pass"], row["n_locked"] = grade.get("locked_pass"), grade.get("n_locked")
    row["right"] = bool(grade) and grade.get("n_locked") and grade.get("locked_pass") == grade.get("n_locked")
    row["hit_cap"] = row["exit"] == 124
    rec = recorded.get(row.get("rec_id"))
    if rec:
        one = first.get(row.get("rec_id"))
        warm = ((one or {}).get("usage") or {}).get("cache_read_input_tokens") or 0
        _, price = cost_r.price_of((one or {}).get("reply_model") or ((one or {}).get("req") or {}).get("model"))
        row.update(cost=round(rec["dollars"], 5), requests=rec["requests"], replies=rec["ok"],
                   cold_cost=round(rec["dollars"] + (warm * (price[3] - price[2]) / 1e6 if price else 0.0), 5))
    else:
        row.update(cost=None, cold_cost=None, requests=0, replies=0)
    rows.append(row)

(ROOT / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
print(f"{'arm':4} {'task':26} {'rep':3} {'right':5} {'locked':7} {'dev':7} {'met':5} {'rounds':6} {'exit':4} {'wall':6} {'cost$':7} {'cold$':7} {'req':4}")
for r in rows:
    c = "" if r["cost"] is None else f"{r['cost']:.4f}"
    k = "" if r["cold_cost"] is None else f"{r['cold_cost']:.4f}"
    print(f"{r['arm']:4} {r['task']:26} {r['rep']:<3} {str(bool(r['right'])):5} {r['locked_pass']}/{r['n_locked']:<5} {r['dev_pass']}/{r['n_dev']:<5} {str(r.get('goal_met')):5} {r.get('rounds', 0):<6} {r['exit']:<4} {r['wall']:<6} {c:7} {k:7} {r['requests']:<4}")
print()

arms = sorted({r["arm"] for r in rows})
for arm in arms:
    a = [r for r in rows if r["arm"] == arm]
    n = len(a)
    priced = [r for r in a if r["cost"] is not None]
    reps = [f"{sum(bool(r['right']) for r in a if r['rep'] == k)} of {sum(r['rep'] == k for r in a)}" for k in sorted({r["rep"] for r in a})]
    print(f"arm {arm}: right {sum(bool(r['right']) for r in a)} of {n} | per pass: {', '.join(reps)} | locked tests passed {sum(r['locked_pass'] or 0 for r in a)} of {sum(r['n_locked'] or 0 for r in a)}"
          f" | hit the time cap {sum(r['hit_cap'] for r in a)} | exit other than 0, 2 or the cap {sum(r['exit'] not in (0, 2, 124) for r in a)} | no successful reply {sum(r['replies'] == 0 for r in a)}")
    print(f"        cost as recorded ${sum(r['cost'] for r in priced):.2f}, mean ${sum(r['cost'] for r in priced) / max(1, len(priced)):.4f} a run | cold cost mean ${sum(r['cold_cost'] for r in priced) / max(1, len(priced)):.4f}"
          f" | requests mean {sum(r['requests'] for r in a) / max(1, n):.1f} | wall mean {round(sum(r['wall'] for r in a) / max(1, n))}s")
    if arm == "LOOP":
        by_rounds = {}
        for r in a:
            by_rounds[r.get("rounds", 0)] = by_rounds.get(r.get("rounds", 0), 0) + 1
        print(f"        goal met in {sum(1 for r in a if r.get('goal_met'))} of {n} runs | runs by rounds used (0: not met or not said): {dict(sorted(by_rounds.items()))}")
print()

tasks = sorted({r["task"] for r in rows})
passes = [k for k in sorted({r["rep"] for r in rows})
          if all(any(r["arm"] == arm and r["task"] == t and r["rep"] == k for r in rows) for arm in arms for t in tasks)]
print(f"whole passes: {passes} over {len(tasks)} tasks")
if not passes or set(arms) != {"ONCE", "LOOP"}:
    print("not both arms whole: no comparison")
    sys.exit(0)


def per_task(arm, key):
    out = {}
    for t in tasks:
        mine = [r for r in rows if r["arm"] == arm and r["task"] == t and r["rep"] in passes and r[key] is not None]
        out[t] = sum(float(bool(r[key])) if key == "right" else r[key] for r in mine) / max(1, len(mine))
    return out


rng = random.Random(SEED)


def interval(values):
    means = []
    for _ in range(RESAMPLES):
        pick = [values[rng.randrange(len(values))] for _ in values]
        means.append(sum(pick) / len(pick))
    means.sort()
    return means[int(0.025 * RESAMPLES)], means[int(0.975 * RESAMPLES) - 1]


once, loop = per_task("ONCE", "right"), per_task("LOOP", "right")
diff = [loop[t] - once[t] for t in tasks]
low, high = interval(diff)
gaps = []
for arm in arms:
    by = [sum(bool(r["right"]) for r in rows if r["arm"] == arm and r["rep"] == k) for k in passes]
    gaps.append((max(by) - min(by)) / len(tasks))
mean = sum(diff) / len(diff)
counts = mean > max(gaps) or mean < -max(gaps)
print(f"right, LOOP minus ONCE, share of tasks: {mean:+.3f}, 95% interval {low:+.3f} to {high:+.3f}; largest gap between an arm's own passes {max(gaps):.3f}")
print("  -> " + ("a difference by the rule" if (low > 0 or high < 0) and counts else "no difference found"))
print(f"  tasks where the arms differ: {[(t, round(once[t], 2), round(loop[t], 2)) for t in tasks if once[t] != loop[t]]}")
for key, name in (("cold_cost", "cold cost"), ("requests", "requests"), ("cost", "cost as recorded"), ("wall", "wall time")):
    a, b = per_task("ONCE", key), per_task("LOOP", key)
    logs = [math.log(b[t] / a[t]) for t in tasks if a[t] and b[t]]
    if not logs:
        continue
    lo, hi = interval(logs)
    ratio = math.exp(sum(logs) / len(logs))
    verdict = "lower with the loop" if math.exp(hi) < 1 else "higher with the loop" if math.exp(lo) > 1 else "no difference found"
    print(f"{name} a task, LOOP over ONCE: {ratio:.3f}, 95% interval {math.exp(lo):.3f} to {math.exp(hi):.3f} -> {verdict}")
