"""exploratory look at the speed results, after the pre-registered table. usage: python3 -I analyse_speed.py <results.jsonl>"""
import json
import math
import sys
from collections import defaultdict

rows = [json.loads(line) for line in open(sys.argv[1])]
ARMS = ["P1", "PL", "CC", "IP", "IN"]


def gmean(xs):
    return math.exp(sum(math.log(x) for x in xs) / len(xs)) if xs else float("nan")


by = defaultdict(dict)
for r in rows:
    by[r["task"]][(r["arm"], r["rep"])] = r
common = sorted(t for t, d in by.items() if all((a, k) in d for a in ARMS for k in (1, 2)))
print("tasks with every run present:", len(common), "of", len(by), "| missing:", sorted(set(by) - set(common)))
print("\ngeometric mean of locked speedup on those tasks only (broken = 1.0):")
for a in ARMS:
    v = [by[t][(a, k)]["counted"] for t in common for k in (1, 2)]
    r1 = gmean([by[t][(a, 1)]["counted"] for t in common])
    r2 = gmean([by[t][(a, 2)]["counted"] for t in common])
    print(f"  {a}: {gmean(v):.2f}  (run 1 {r1:.2f}, run 2 {r2:.2f})")
print("\nper task, locked speedup, run 1 / run 2 (0 = wrong output):")
print("  task    " + "".join(f"{a:>16}" for a in ARMS))
for t in sorted(by):
    cells = []
    for a in ARMS:
        pair = [by[t].get((a, k)) for k in (1, 2)]
        cells.append("/".join(f"{p['locked_speedup']:.2f}" if p else "died" for p in pair))
    print(f"  {t} " + "".join(f"{c:>16}" for c in cells))
print("\ntasks where the arms differ by more than 10% (best run of each arm):")
for t in sorted(by):
    best = {a: max((by[t][(a, k)]["counted"] for k in (1, 2) if (a, k) in by[t]), default=None) for a in ARMS}
    vals = [v for v in best.values() if v]
    if max(vals) / min(vals) > 1.10:
        print(f"  {t}: " + ", ".join(f"{a} {v:.2f}" for a, v in best.items() if v))
print("\nattempts and kept (Ibexx arms), rounds (PL):")
for a in ("IP", "IN", "PL"):
    rs = [r for r in rows if r["arm"] == a]
    tries = [r["attempts"] or r["rounds"] or 0 for r in rs]
    print(f"  {a}: tries per run min {min(tries)} median {sorted(tries)[len(tries) // 2]} max {max(tries)}; kept total {sum(r['kept'] for r in rs)} of {sum(tries)}")
print("\ntokens per run (mean):", {a: round(sum(r["tokens"] for r in rows if r["arm"] == a) / sum(r["arm"] == a for r in rows)) for a in ARMS})
print("runs with a report missing:", [f"{r['arm']}-{r['task']}-r{r['rep']}" for r in rows if r["arm"] == "CC" and r["tokens"] == 0])
