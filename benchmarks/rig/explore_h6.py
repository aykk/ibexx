"""exploratory look at test H3 (held-back seed 401): what do the common breaks look like, and are they
real or the checker's? usage: python3 -I explore_h6.py <runs dir>
"""
import json
import sys
from collections import defaultdict
from pathlib import Path

R = Path(sys.argv[1])
RUNS = ["CC-401-r1", "CC-401-r2", "PI-401-r1", "PI-401-r2", "IBE-401-r1", "IBE-401-r2"]
session = json.loads((R / RUNS[0] / "session.json").read_text())
print("rule changes:", {s["i"]: s["key"] for s in session["steps"] if s["kind"] == "change"})
for s in session["steps"]:
    if s["kind"] == "change" and s["key"] in ("cl_tag", "cl_top", "cl_notag"):
        print(f"  message {s['i']}: {s['message']}")

for run in RUNS:
    steps = [json.loads(l) for l in (R / run / "steps.jsonl").read_text().splitlines()]
    checks = [json.loads(l) for l in (R / run / "checks.jsonl").read_text().splitlines()]
    by_rule = defaultdict(list)
    for c in checks:
        for x in c["checks"]:
            if not x["kept"]:
                by_rule[x["rule"]].append(str(c["i"]) + ("s" if x["stale"] else ""))
    print(f"\n=== {run}")
    for rule, where in by_rule.items():
        print(f"  {rule} ({len(where)}): {' '.join(where)}")
    prev = ["- kit: start the project"]
    shown = defaultdict(int)
    for s, c in zip(steps, checks):
        now = [l for l in ((s.get("state") or {}).get("changelog") or []) if l.strip()]
        for x in c["checks"]:
            if not x["kept"] and shown[x["rule"]] < 2 and x["rule"] in ("changelog line format", "reply shape", "commit message format", "one commit per job"):
                shown[x["rule"]] += 1
                added = [i for i in range(len(now)) if now[:i] + now[i + 1:] == prev]
                line = now[added[0]] if added else None
                print(f"    e.g. message {s['i']} ({s['kind']} {s.get('module')}), {x['rule']}: commit {[k['subject'] for k in s['commits']]} | line {line!r} | reply {(s.get('reply') or '')[:150]!r}")
        if now:
            prev = now
