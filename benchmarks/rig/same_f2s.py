"""test F2s: the same arm against itself on test F2's tasks, beside F2's own ratios.

usage: same_f2s.py <runs/f2s/results.jsonl> <runs/f2/results.jsonl> <seed>
the rows are made by collect_f.py. arms A and B are both F2's ON arm. the four passes (A1, A2,
B1, B2) are split into two halves of two in the three ways there are, and each split is measured
as F2 measured ON against OFF: requests a task and cold cost a task as a ratio (geometric mean
over tasks, each task the mean of its 2 runs), with a 95 percent bootstrap interval over tasks;
found share as a difference. the verdict is the one fixed in PREREG.md before the runs.
"""
import json, math, random, sys

SEED = int(sys.argv[3])
RESAMPLES = 10_000


def load(path):
    return {(r["arm"], r["task"], r["rep"]): r for r in (json.loads(line) for line in open(path))}


def interval(values):
    values = sorted(values)
    return values[int(0.025 * len(values))], values[int(0.975 * len(values)) - 1]


def boot(stat, over):
    rng = random.Random(SEED)
    n = len(over)
    return interval([stat([over[rng.randrange(n)] for _ in range(n)]) for _ in range(RESAMPLES)])


def half(rows, passes, task, key):
    return sum((rows[(arm, task, rep)][key] or 0.0) for arm, rep in passes) / len(passes)


def ratio(rows_x, x, rows_y, y, tasks, key):
    pair = {t: (half(rows_x, x, t, key), half(rows_y, y, t, key)) for t in tasks}
    keep = [t for t in tasks if pair[t][0] > 0 and pair[t][1] > 0]
    stat = lambda ts: math.exp(sum(math.log(pair[t][0] / pair[t][1]) for t in ts) / len(ts))  # noqa: E731
    lo, hi = boot(stat, keep)
    return stat(keep), lo, hi


def difference(rows_x, x, rows_y, y, tasks, key):
    stat = lambda ts: sum(half(rows_x, x, t, key) - half(rows_y, y, t, key) for t in ts) / len(ts)  # noqa: E731
    lo, hi = boot(stat, tasks)
    return stat(tasks), lo, hi


new, old = load(sys.argv[1]), load(sys.argv[2])
tasks = sorted({t for _, t, _ in old})
four = [("A", 1), ("A", 2), ("B", 1), ("B", 2)]
missing = [(arm, t, rep) for arm, rep in four for t in tasks if (arm, t, rep) not in new]
print(f"tasks {len(tasks)} | rows of the same-against-same run {len(new)} | missing {len(missing)}")
for arm, rep in four:
    mine = [new[(arm, t, rep)] for t in tasks if (arm, t, rep) in new]
    print(f"  {arm}{rep}: {len(mine)} runs | exit other than 0: {sum(r['exit'] != 0 for r in mine)} | no answer the rule reads: {sum(not r['answered'] for r in mine)}"
          f" | the map in the prompt: {sum(bool(r.get('map_in_prompt')) for r in mine)} | requests {sum(r['requests'] for r in mine)} | found share {sum(r['found'] for r in mine) / max(1, len(mine)):.3f}")
if missing:
    print("the four passes are not whole: no verdict")
    sys.exit(0)

MEASURES = (("requests a task", "requests"), ("cold cost a task", "cold_cost"))
print()
print("test F2 itself, from its rows (ON over OFF):")
f2 = {}
for name, key in MEASURES:
    r0, lo, hi = ratio(old, [("ON", 1), ("ON", 2)], old, [("OFF", 1), ("OFF", 2)], tasks, key)
    f2[key] = r0
    print(f"  {name}: {r0:.3f}, 95% interval {lo:.3f} to {hi:.3f}")

splits = (("A1 A2 over B1 B2 (the arms as run)", [("A", 1), ("A", 2)], [("B", 1), ("B", 2)]),
          ("A1 B1 over A2 B2", [("A", 1), ("B", 1)], [("A", 2), ("B", 2)]),
          ("A1 B2 over A2 B1", [("A", 1), ("B", 2)], [("A", 2), ("B", 1)]))
print()
print("the same arm against itself:")
far = {key: 0.0 for _, key in MEASURES}
alarms = 0
for label, x, y in splits:
    print(f"  {label}")
    for name, key in MEASURES:
        r0, lo, hi = ratio(new, x, new, y, tasks, key)
        far[key] = max(far[key], abs(math.log(r0)))
        out = lo > 1 or hi < 1
        alarms += out
        print(f"    {name}: {r0:.3f}, 95% interval {lo:.3f} to {hi:.3f}: {'A DIFFERENCE by the earlier rule' if out else 'no difference found'}")
    d, lo, hi = difference(new, x, new, y, tasks, "found")
    print(f"    found share, difference: {d:+.3f}, 95% interval {lo:+.3f} to {hi:+.3f}")
print(f"looks in which the earlier rule calls a difference between the same arm and itself: {alarms} of 6")

print()
holds = True
for name, key in MEASURES:
    mine, same = abs(math.log(f2[key])), far[key]
    ok = mine > same
    holds = holds and ok
    print(f"{name}: F2's ratio {f2[key]:.3f} (log size {mine:.3f}) against the farthest same-against-same ratio {math.exp(same):.3f} or {math.exp(-same):.3f} (log size {same:.3f}): {'farther' if ok else 'NOT farther'}")
print("verdict by the entry: " + ("F2's saving holds against same-against-same" if holds else "F2's saving is not shown"))

print()
print("with no claim, a day apart: F2's ON passes of 12-09 over today's passes of the same arm")
for label, y in (("A1 A2", [("A", 1), ("A", 2)]), ("B1 B2", [("B", 1), ("B", 2)])):
    for name, key in MEASURES:
        r0, lo, hi = ratio(old, [("ON", 1), ("ON", 2)], new, y, tasks, key)
        print(f"  over {label}, {name}: {r0:.3f}, 95% interval {lo:.3f} to {hi:.3f}")
