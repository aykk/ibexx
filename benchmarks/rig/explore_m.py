"""test M, exploratory: where the cost difference between the arms comes from. no claim rests on this.
usage: python3 -I explore_m.py <runs/m dir>"""
import json
import sys
from collections import defaultdict
from pathlib import Path

rows = [json.loads(line) for line in (Path(sys.argv[1]) / "results.jsonl").read_text().splitlines()]
kinds = ("input", "output", "cache_read", "cache_write")
for arm in sorted({r["arm"] for r in rows}):
    a = [r for r in rows if r["arm"] == arm]
    total = {k: sum(r.get(k, 0) for r in a) for k in kinds}
    print(f"{arm}: runs {len(a)}, requests {sum(r['requests'] for r in a)}, tokens {total}, cost ${sum(r['cost'] for r in a):.2f}")
    print(f"    a run: requests {sum(r['requests'] for r in a) / len(a):.1f}, cache_write {total['cache_write'] / len(a):.0f}, cache_read {total['cache_read'] / len(a):.0f}, output {total['output'] / len(a):.0f}")
    tools = sorted({str(r.get("tools_offered")) for r in a})
    print(f"    tools offered in the first request: {tools}")

# the same task and pass, side by side
pair = defaultdict(dict)
for r in rows:
    pair[(r["task"], r["rep"])][r["arm"]] = r
more = []
for (task, rep), both in sorted(pair.items()):
    if len(both) == 2:
        off, on = both["IB"], both["IT"]
        more.append((on["cost"] - off["cost"], on["cache_write"] - off["cache_write"], on["cache_read"] - off["cache_read"], on["output"] - off["output"], on["requests"] - off["requests"]))
n = len(more)
print(f"ON minus OFF over {n} pairs, mean: cost ${sum(m[0] for m in more) / n:+.4f}, cache_write {sum(m[1] for m in more) / n:+.0f}, cache_read {sum(m[2] for m in more) / n:+.0f}, output {sum(m[3] for m in more) / n:+.0f}, requests {sum(m[4] for m in more) / n:+.2f}")
print(f"pairs where ON cost more: {sum(m[0] > 0 for m in more)} of {n}")
both_ways = defaultdict(lambda: defaultdict(int))
for r in rows:
    both_ways[r["arm"]][(r["resolved"])] += 1
print({arm: dict(v) for arm, v in both_ways.items()})
# task by task: resolved in both passes, one, none
for arm in sorted({r["arm"] for r in rows}):
    per = defaultdict(int)
    for r in rows:
        if r["arm"] == arm:
            per[r["task"]] += int(r["resolved"])
    print(f"{arm}: tasks resolved in both passes {sum(v == 2 for v in per.values())}, in one {sum(v == 1 for v in per.values())}, in none {sum(v == 0 for v in per.values())}")
