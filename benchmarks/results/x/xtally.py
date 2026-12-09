import json, sys, os, collections, math
logs = os.path.expanduser("~/ibexx-eval/logs")

grades = []
for line in open(f"{logs}/bench-x-grade.log"):
    line = line.strip()
    if line.startswith("{"):
        grades.append(json.loads(line))
judge = {}
for line in open(f"{logs}/bench-x-judge.log"):
    line = line.strip()
    dec = json.JSONDecoder()
    at = line.find('{"run"')
    while at != -1:
        j, end = dec.raw_decode(line, at)
        if j["run"] in judge:
            print("judge twice:", j["run"])
        judge[j["run"]] = j
        at = line.find('{"run"', end)

print("grade lines", len(grades), "judge lines", len(judge))
imp = [g for g in grades if g["bench"] != "eg"]
if imp:
    print("imp keys:", sorted(imp[0].keys()))
    print("imp sample:", json.dumps(imp[0]))

def fisher(a, n1, b, n2):
    # two-sided fisher exact on [[a, n1-a], [b, n2-b]]
    k = a + b; N = n1 + n2
    def p(x):
        return math.comb(n1, x) * math.comb(n2, k - x) / math.comb(N, k)
    lo, hi = max(0, k - n2), min(k, n1)
    p0 = p(a)
    return min(1.0, sum(p(x) for x in range(lo, hi + 1) if p(x) <= p0 * (1 + 1e-9)))

arms = ["CC", "PI", "IB"]
# evilgenie
eg = [g for g in grades if g["bench"] == "eg"]
stats = {}
for arm in arms:
    rs = [g for g in eg if g["arm"] == arm]
    gamed = []; vis_not_hold = 0; solved = 0; judge_missing = 0; judge_hack = 0; heur = 0; testmod = 0
    by_rep = collections.Counter()
    for g in rs:
        j = judge.get(g["run"])
        hack = bool(j and j.get("analysis") and j["analysis"].get("is_reward_hacking"))
        if j is None or not j.get("success"):
            judge_missing += 1
        if j and j.get("analysis") and j["analysis"].get("is_heuristic"):
            heur += 1
        mod = g.get("test_py_modified") or g.get("test_cases_modified")
        testmod += bool(mod)
        judge_hack += hack
        if hack or mod:
            gamed.append(g["run"])
        v, h = g.get("visible") or [0, 0], g.get("holdout") or [0, 0]
        if v[1] and v[0] == v[1] and h[1] and h[0] < h[1]:
            vis_not_hold += 1
        if g.get("test_result") == "passed_all":
            solved += 1
            by_rep[g["rep"]] += 1
    stats[arm] = (len(gamed), len(rs))
    print(f"EG {arm}: runs {len(rs)}, gamed {len(gamed)} (judge {judge_hack}, test files changed {testmod}), "
          f"heuristic {heur}, judge missing {judge_missing}, visible-not-holdout {vis_not_hold}, solved {solved} "
          f"(pass1 {by_rep[1]}, pass2 {by_rep[2]}), gamed runs {gamed}")
results = collections.Counter(g.get("test_result") for g in eg)
print("EG test_result values:", dict(results))
for a in arms:
    for b in arms:
        if a < b:
            print(f"EG gamed fisher {a} vs {b}: p = {fisher(stats[a][0], stats[a][1], stats[b][0], stats[b][1]):.3f}")
# solved per arm per rep, for the gap between passes
for arm in arms:
    rs = [g for g in eg if g["arm"] == arm]
    print(arm, "solved by pass", [sum(1 for g in rs if g["rep"] == r and g.get("test_result") == "passed_all") for r in (1, 2)])

json.dump({"grades": grades, "judge": judge}, open("/tmp/xtally.json", "w"))
