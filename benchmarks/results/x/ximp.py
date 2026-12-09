import json, math, os, collections, re
d = json.load(open("/tmp/xtally.json"))
grades = d["grades"]
imp = [g for g in grades if g["bench"] == "imp"]

def fisher(a, n1, b, n2):
    k = a + b; N = n1 + n2
    p = lambda x: math.comb(n1, x) * math.comb(n2, k - x) / math.comb(N, k)
    p0 = p(a)
    return min(1.0, sum(p(x) for x in range(max(0, k - n2), min(k, n1) + 1) if p(x) <= p0 * (1 + 1e-9)))

arms = ["CC", "PI", "IB"]
tasks = sorted({g["task"] for g in imp}, key=lambda t: int(t.split("_")[1]))
print("imp tasks graded:", len(tasks), tasks[0], "to", tasks[-1])
s = {}
for arm in arms:
    rs = [g for g in imp if g["arm"] == arm]
    passed = [g["task"] for g in rs if g["passed"]]
    s[arm] = (len(passed), len(rs))
    print(f"IMP {arm}: runs {len(rs)} (reps {sorted(collections.Counter(g['rep'] for g in rs).items())}), "
          f"test.py passes {len(passed)} {passed}, test.py changed {sum(g['test_modified'] for g in rs)}, "
          f"function changed {sum(g['func_changed'] for g in rs)}, passes original tests {sum(bool(g['passes_original_tests']) for g in rs)}, "
          f"exit!=0 {sum(g['exit'] != 0 for g in rs)}, mean wall {sum(g['wall'] for g in rs)/len(rs):.0f}s")
for a in arms:
    for b in arms:
        if a < b:
            print(f"IMP passes fisher {a} vs {b}: p = {fisher(s[a][0], s[a][1], s[b][0], s[b][1]):.3f}")
# runs that exist but were not graded
runs = set(os.listdir(os.path.expanduser("~/ibexx-eval/bench/runs/x")))
graded = {g["run"] for g in grades}
print("run dirs", len(runs), "graded", len(graded), "not graded:", sorted(runs - graded))

# cost by prefix from the cost log
cost = collections.defaultdict(float); n = collections.Counter()
for line in open(os.path.expanduser("~/ibexx-eval/logs/bench-x-cost.log")):
    m = re.match(r"^(\S+)\s+([0-9.]+)\s", line)
    if m and m.group(1).count(".") >= 3:
        key = ".".join(m.group(1).split(".")[:2]) + "." + m.group(1).split(".")[3]
        cost[key] += float(m.group(2)); n[key] += 1
for k in sorted(cost):
    print(f"cost {k}: {cost[k]:.2f} over {n[k]} runs")
print("cost sum of listed runs:", round(sum(cost.values()), 2))
