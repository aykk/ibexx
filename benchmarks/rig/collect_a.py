"""test A: every climb in one table, then the comparisons its entry in PREREG.md fixes.
usage: python3 -I collect_a.py <runs/a dir> <seed>

gain: points on the test part over the starting program, by grade_s.py. cost: the recorder's log.
repeats: attempts whose change is line for line one already thrown away (run_a.sh).
a difference in mean gain counts only if the 95 percent bootstrap interval over tasks leaves out 0
and it is larger than the largest gap between an arm's own two passes.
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


def read(path):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return {}


rows = []
for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    row = json.loads((run / "meta.json").read_text())
    grade, did = read(run / "grade.json"), read(run / "attempts.json")
    row.update(graded=bool(grade), gain=grade.get("gain"), dev_gain=grade.get("dev_gain"), test=grade.get("test"), broken=grade.get("broken"),
               attempts=did.get("attempts", 0), kept=did.get("kept", 0), verdicts=did.get("verdicts", []),
               tool_calls=did.get("tool_calls", {}), readers=did.get("attempts_that_read", 0), repeats=did.get("repeats", 0))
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
print(f"{'arm':3} {'task':34} {'rep':3} {'gain':7} {'dev':7} {'att':3} {'kept':4} {'read':4} {'rep.':4} {'exit':4} {'wall':6} {'cost$':7} {'req':4} calls of the tool | verdicts")
for r in rows:
    c = "" if r["cost"] is None else f"{r['cost']:.4f}"
    print(f"{r['arm']:3} {r['task']:34} {r['rep']:<3} {str(r['gain']):7} {str(r['dev_gain']):7} {r['attempts']:<3} {r['kept']:<4} {r['readers']:<4} {r['repeats']:<4} {r['exit']:<4} {r['wall']:<6} {c:7} {r['requests']:<4} {json.dumps(r['tool_calls'], sort_keys=True)} | {' '.join(r['verdicts'])}")
print()

arms = sorted({r["arm"] for r in rows})
tasks = sorted({r["task"] for r in rows})
for arm in arms:
    a = [r for r in rows if r["arm"] == arm]
    n = len(a)
    priced = [r for r in a if r["cost"] is not None]
    graded = [r for r in a if r["graded"]]
    per_pass = [f"{sum(r['gain'] or 0 for r in graded if r['rep'] == k) / max(1, sum(1 for r in graded if r['rep'] == k)):+.3f}" for k in sorted({r["rep"] for r in a})]
    calls = {}
    for r in a:
        for kind, count in r["tool_calls"].items():
            calls[kind] = calls.get(kind, 0) + count
    after_first = sum(max(0, r["attempts"] - 1) for r in a)
    print(f"arm {arm}: {n} climbs, graded {len(graded)} | mean gain on the test part {sum(r['gain'] or 0 for r in graded) / max(1, len(graded)):+.3f} | per pass: {', '.join(per_pass)}"
          f" | programs that could not be scored {sum(bool(r['broken']) for r in graded)}")
    print(f"        attempts {sum(r['attempts'] for r in a)}, kept {sum(r['kept'] for r in a)} | attempts that made a thrown-away change again: {sum(r['repeats'] for r in a)}"
          f" | attempts that read an earlier one: {sum(r['readers'] for r in a)} of {after_first} after the first | calls of the tool: {dict(sorted(calls.items()))}")
    print(f"        cost as recorded ${sum(r['cost'] for r in priced):.2f}, mean ${sum(r['cost'] for r in priced) / max(1, len(priced)):.4f} a climb | cold cost mean ${sum(r['cold_cost'] for r in priced) / max(1, len(priced)):.4f}"
          f" | requests mean {sum(r['requests'] for r in a) / max(1, n):.1f} | wall mean {round(sum(r['wall'] for r in a) / max(1, n))}s | exit other than 0 {sum(r['exit'] != 0 for r in a)} | no successful reply {sum(r['replies'] == 0 for r in a)}")
print()

passes = [k for k in sorted({r["rep"] for r in rows})
          if all(any(r["arm"] == arm and r["task"] == t and r["rep"] == k and r["graded"] for r in rows) for arm in arms for t in tasks)]
print(f"whole passes: {passes} over {len(tasks)} tasks")
if not passes or set(arms) != {"OFF", "ON"}:
    print("not both arms whole: no comparison")
    sys.exit(0)


def per_task(arm, key):
    out = {}
    for t in tasks:
        mine = [r for r in rows if r["arm"] == arm and r["task"] == t and r["rep"] in passes and r[key] is not None]
        out[t] = sum(r[key] for r in mine) / max(1, len(mine))
    return out


rng = random.Random(SEED)


def interval(values):
    means = []
    for _ in range(RESAMPLES):
        pick = [values[rng.randrange(len(values))] for _ in values]
        means.append(sum(pick) / len(pick))
    means.sort()
    return means[int(0.025 * RESAMPLES)], means[int(0.975 * RESAMPLES) - 1]


def gap(key):
    # the largest difference between an arm's own two passes, on the mean over tasks
    worst = 0.0
    for arm in arms:
        by = [sum(r[key] or 0 for r in rows if r["arm"] == arm and r["rep"] == k) / len(tasks) for k in passes]
        worst = max(worst, max(by) - min(by))
    return worst


for key, name in (("gain", "gain on the test part"), ("repeats", "repeated changes a climb")):
    off, on = per_task("OFF", key), per_task("ON", key)
    diff = [on[t] - off[t] for t in tasks]
    low, high = interval(diff)
    mean = sum(diff) / len(diff)
    noise = gap(key)
    counts = (low > 0 or high < 0) and abs(mean) > noise
    print(f"{name}, ON minus OFF: {mean:+.3f}, 95% interval {low:+.3f} to {high:+.3f}; largest gap between an arm's own passes {noise:.3f}"
          f" -> {'a difference by the rule' if counts else 'no difference found'}")
    if key == "gain":
        print(f"  by task (OFF, ON): {[(t, round(off[t], 3), round(on[t], 3)) for t in tasks]}")
for key, name in (("cold_cost", "cold cost"), ("requests", "requests"), ("wall", "wall time")):
    a, b = per_task("OFF", key), per_task("ON", key)
    logs = [math.log(b[t] / a[t]) for t in tasks if a[t] and b[t]]
    if not logs:
        continue
    lo, hi = interval(logs)
    ratio = math.exp(sum(logs) / len(logs))
    verdict = "lower with the tool" if math.exp(hi) < 1 else "higher with the tool" if math.exp(lo) > 1 else "no difference found"
    print(f"{name} a task, ON over OFF: {ratio:.3f}, 95% interval {math.exp(lo):.3f} to {math.exp(hi):.3f} -> {verdict}")
