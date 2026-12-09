"""test F: every run in one table, then the comparisons its entry in PREREG.md fixes.
usage: python3 -I collect_f.py <runs/phase dir> <tasks.json> <seed>

found share: of the source files the task's commit changed, the share the run's answer names.
the answer: the lines after the last line that is FILES:, five at the most. cost as recorded:
the recorder's log, the api's own usage numbers. cold cost: the same, with what the run's first
request read from the provider's cache priced as written, as a session started cold pays for it.
"""
import json
import math
import random
import re
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cost_r  # noqa: E402

ROOT = Path(sys.argv[1])
PHASE = ROOT.name
LIST = json.loads(Path(sys.argv[2]).read_text())
SEED = int(sys.argv[3])
RESAMPLES = 10_000
tasks = {t["id"]: t for t in LIST["tasks"] + ([LIST["trial"]] if LIST.get("trial") else [])}
recorded = cost_r.by_run()

# the first request of each run that got an answer, for the cold cost
first = {}
for rec in cost_r.records():
    run = rec.get("run", "")
    if run.startswith(PHASE + ".") and run not in first and rec.get("usage") and rec.get("path", "").endswith("/messages"):
        first[run] = rec


def answer_of(text):
    lines = text.splitlines()
    at = [i for i, line in enumerate(lines) if line.strip().strip("*").strip().upper() == "FILES:"]
    if not at:
        return None
    named = []
    for line in lines[at[-1] + 1:]:
        line = line.strip()
        if not line:
            continue
        line = re.sub(r"^([-*•]|\d+[.)])\s*", "", line).strip().strip("`*").strip()
        line = line.replace("\\", "/")
        if line.startswith("./"):
            line = line[2:]
        line = line.split(" ")[0].strip("`,")
        line = re.sub(r":\d+(:\d+)?$", "", line)
        if line:
            named.append(line)
        if len(named) == 5:
            break
    return named


def read(path, default):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return default


rows = []
for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    row = json.loads((run / "meta.json").read_text())
    task = tasks[row["task"]]
    gold = task["gold"]
    text = (run / "out.log").read_text(errors="replace") if (run / "out.log").exists() else ""
    named = answer_of(text)
    row["repo"] = task["repo"]
    row["gold"] = gold
    row["answered"] = named is not None
    row["named"] = named or []
    hit = [g for g in gold if g in (named or [])]
    row["found"] = len(hit) / len(gold)
    row["all"] = len(hit) == len(gold)
    row["first_right"] = bool(named) and named[0] in gold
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
    own = read(run / "tools.json", {})
    row["calls"] = own.get("calls", {})
    row["notes"] = own.get("notes", 0)
    row["searches_with_line"] = own.get("searches_with_line", 0)
    row["map_in_prompt"] = own.get("map_in_prompt", False)
    rows.append(row)

(ROOT / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
print(f"{'arm':3} {'task':28} {'rep':3} {'found':5} {'all':5} {'1st':5} {'ans':5} {'exit':4} {'wall':5} {'cost$':7} {'cold$':7} {'req':3} {'note':4} {'line':4} named | answer")
for r in rows:
    c = "" if r["cost"] is None else f"{r['cost']:.4f}"
    k = "" if r["cold_cost"] is None else f"{r['cold_cost']:.4f}"
    print(f"{r['arm']:3} {r['task']:28} {r['rep']:<3} {r['found']:<5.2f} {str(r['all']):5} {str(r['first_right']):5} {str(r['answered']):5} {r['exit']:<4} {r['wall']:<5} {c:7} {k:7} {r['requests']:<3} {r['notes']:<4} {r['searches_with_line']:<4} {r['named']} | {r['gold']}")
print()

arms = sorted({r["arm"] for r in rows})
for arm in arms:
    a = [r for r in rows if r["arm"] == arm]
    n = len(a)
    reps = sorted({r["rep"] for r in a})
    per = [f"{sum(r['found'] for r in a if r['rep'] == k) / max(1, sum(r['rep'] == k for r in a)):.3f} of {sum(r['rep'] == k for r in a)} runs" for k in reps]
    priced = [r for r in a if r["cost"] is not None]
    print(f"arm {arm}: found share {sum(r['found'] for r in a) / n:.3f} over {n} runs | per pass: {', '.join(per)}"
          f" | all files named {sum(r['all'] for r in a)} of {n} | first path right {sum(r['first_right'] for r in a)} of {n}"
          f" | no FILES: line {sum(not r['answered'] for r in a)} | hit the time cap {sum(r['hit_cap'] for r in a)} | exit other than 0 {sum(r['exit'] != 0 for r in a)}"
          f" | no successful reply {sum(r['replies'] == 0 for r in a)} | checkout left changed {sum(r.get('dirty', 0) > 0 for r in a)}")
    print(f"        cost as recorded ${sum(r['cost'] for r in priced):.2f}, mean ${sum(r['cost'] for r in priced) / max(1, len(priced)):.4f} a run | cold cost mean ${sum(r['cold_cost'] for r in priced) / max(1, len(priced)):.4f} a run"
          f" | runs that began warm {sum(r['warm_start_tokens'] > 0 for r in a)} of {n} | requests {sum(r['requests'] for r in a)}, mean {sum(r['requests'] for r in a) / n:.1f} a run | wall mean {round(sum(r['wall'] for r in a) / n)}s")
    kinds = {k: sum(r.get(k, 0) for r in a) for k in ("input", "output", "cache_read", "cache_write")}
    print(f"        tokens: {kinds}")
    calls = defaultdict(int)
    for r in a:
        for tool, count in r["calls"].items():
            calls[tool] += count
    print(f"        tool calls: {dict(sorted(calls.items()))}")
    print(f"        the map in the prompt: {sum(r['map_in_prompt'] for r in a)} of {n} runs | a note beside the message: {sum(r['notes'] > 0 for r in a)} of {n} | searches that came back with the map's line: {sum(r['searches_with_line'] for r in a)}, in {sum(r['searches_with_line'] > 0 for r in a)} runs")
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
mean = lambda runs, key: sum((r[key] or 0.0) for r in runs) / len(runs)  # noqa: E731
share = {key: mean(runs, "found") for key, runs in cell.items()}
cold = {key: mean(runs, "cold_cost") for key, runs in cell.items()}
asrec = {key: mean(runs, "cost") for key, runs in cell.items()}
reqs = {key: mean(runs, "requests") for key, runs in cell.items()}
wall = {key: mean(runs, "wall") for key, runs in cell.items()}


def interval(values):
    values = sorted(values)
    return values[int(0.025 * len(values))], values[int(0.975 * len(values)) - 1]


def boot(stat, over):
    rng = random.Random(SEED)
    n = len(over)
    return interval([stat([over[rng.randrange(n)] for _ in range(n)]) for _ in range(RESAMPLES)])


if len(passes) >= 2:
    gaps = {}
    for arm in arms:
        per = [sum(r["found"] for r in rows if r["arm"] == arm and r["rep"] == k) / len(all_tasks) for k in passes]
        gaps[arm] = max(per) - min(per)
    floor = max(gaps.values())
    print(f"gap between an arm's own passes, in found share: {({a: round(g, 3) for a, g in gaps.items()})}; the largest is {floor:.3f}")
else:
    floor = None
    print("one whole pass only: the gap between an arm's own passes cannot be measured, so no difference can be claimed")


def ratio_of(table, a, b, over):
    keep = {t for t in over if table[(a, t)] > 0 and table[(b, t)] > 0}
    stat = lambda ts: math.exp(sum(math.log(table[(a, t)] / table[(b, t)]) for t in ts if t in keep) / max(1, sum(t in keep for t in ts)))  # noqa: E731
    lo, hi = boot(stat, over)
    return stat(over), lo, hi


def compare(over, label):
    a, b = "ON", "OFF"
    diff = lambda ts: sum(share[(a, t)] - share[(b, t)] for t in ts) / len(ts)  # noqa: E731
    d = diff(over)
    lo, hi = boot(diff, over)
    counts = floor is not None and (lo > 0 or hi < 0) and abs(d) > floor
    print(f"{label}found share, ON minus OFF: {d:+.3f}, 95% interval {lo:+.3f} to {hi:+.3f}: {'A DIFFERENCE by the rule' if counts else 'no difference found'}")
    for name, table in (("cold cost a task", cold), ("requests a task", reqs), ("cost as recorded a task", asrec), ("wall time a task", wall)):
        r0, lo, hi = ratio_of(table, a, b, over)
        print(f"{label}{name}, ON over OFF: {r0:.3f} times, 95% interval {lo:.3f} to {hi:.3f}: {'A DIFFERENCE by the rule' if (lo > 1 or hi < 1) else 'no difference found'}")


if set(arms) >= {"ON", "OFF"}:
    compare(all_tasks, "")
    apart = [(t, share[("ON", t)], share[("OFF", t)]) for t in all_tasks if share[("ON", t)] != share[("OFF", t)]]
    print(f"  tasks where they differ ({len(apart)}): " + ", ".join(f"{t} ON {sa:.2f} OFF {sb:.2f}" for t, sa, sb in apart))
    print()
    print("by project (exploratory, no claim):")
    for repo in sorted({tasks[t]["repo"] for t in all_tasks}):
        mine = [t for t in all_tasks if tasks[t]["repo"] == repo]
        on = sum(share[("ON", t)] for t in mine) / len(mine)
        off = sum(share[("OFF", t)] for t in mine) / len(mine)
        print(f"  {repo:18} {len(mine)} tasks | found share ON {on:.3f} OFF {off:.3f} | cold cost a task ON ${sum(cold[('ON', t)] for t in mine) / len(mine):.4f} OFF ${sum(cold[('OFF', t)] for t in mine) / len(mine):.4f}"
              f" | requests a task ON {sum(reqs[('ON', t)] for t in mine) / len(mine):.1f} OFF {sum(reqs[('OFF', t)] for t in mine) / len(mine):.1f}")
