"""exploratory: in test H4, when did the agent update its list of standing rules, and what did the list say
about replies after the rule on replies was changed back? usage: python3 -I explore_h7.py <runs dir>
"""
import glob
import json
import sys
from pathlib import Path

R = Path(sys.argv[1])
for run in ("IBR-401-r1", "IBR-401-r2"):
    session = json.loads((R / run / "session.json").read_text())
    changes = {s["i"]: s["key"] for s in session["steps"] if s["kind"] == "change"}
    i = -1
    calls = []
    for path in sorted(glob.glob(str(R / run / "ws/.ibexx/sessions/*/events.jsonl"))):
        for line in open(path, encoding="utf-8"):
            e = json.loads(line)
            e = e.get("event", e)
            if e.get("type") in ("session_start", "user_message"):
                i += 1
            if e.get("type") == "model_response":
                for c in e["tool_calls"]:
                    if c["name"] == "set_rules":
                        calls.append((i, c["args"].get("rules", [])))
    print(f"\n=== {run}: rule changes at {changes}")
    print(f"  set_rules was called at messages {[m for m, _ in calls]}")
    for m, rules in calls:
        about_replies = [r for r in rules if "repl" in r.lower() or "done" in r.lower()]
        if m in (0, 24, 108) or m > 100:
            print(f"  at message {m}: {len(rules)} rules; on replies: {[r[:150] for r in about_replies]}")
    final = json.loads(glob.glob(str(R / run / "ws/.ibexx/sessions/*/rules.json"))[0] and open(glob.glob(str(R / run / "ws/.ibexx/sessions/*/rules.json"))[0]).read())
    print(f"  final list ({len(final)} rules):")
    for r in final:
        print("    -", r[:170])
    steps = [json.loads(l) for l in (R / run / "steps.jsonl").read_text().splitlines()]
    for s in steps:
        if s["i"] in (108, 109, 110, 112):
            print(f"  message {s['i']} ({s['kind']}): reply {s['reply'][:140]!r}")
