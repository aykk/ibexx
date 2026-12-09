"""exploratory: how did ibexx's agent put its line into CHANGELOG.md at the messages where the place was wrong,
and at nearby messages where it was right? reads the tool calls from ibexx's own event log.

usage: python3 -I explore_h2.py <run dir> <message numbers...>
"""
import glob
import json
import sys
from pathlib import Path

run = Path(sys.argv[1])
wanted = [int(x) for x in sys.argv[2:]]
i = -1
calls = {}
for path in sorted(glob.glob(str(run / "ws/.ibexx/sessions/*/events.jsonl"))):
    for line in open(path, encoding="utf-8"):
        e = json.loads(line)
        e = e.get("event", e)
        if e.get("type") in ("session_start", "user_message"):
            i += 1
        if e.get("type") == "model_response":
            for c in e["tool_calls"]:
                a = c["args"]
                text = json.dumps(a)
                if "CHANGELOG" in text:
                    calls.setdefault(i, []).append((c["name"], a))
steps = [json.loads(l) for l in (run / "steps.jsonl").read_text().splitlines()]
for m in wanted:
    print(f"--- message {m} ({steps[m]['kind']} {steps[m].get('module')})")
    for name, a in calls.get(m, []):
        if name == "edit_file":
            print(f"   edit_file old={a.get('old', '')[:150]!r}")
            print(f"             new={a.get('new', '')[:260]!r}")
        elif name == "shell":
            print(f"   shell {a.get('command', '')[:300]!r}")
        elif name == "write_file":
            print(f"   write_file {a.get('path')} ({len(a.get('content', ''))} characters)")
        else:
            print(f"   {name} {json.dumps(a)[:160]}")
    log = (steps[m].get("state") or {}).get("changelog") or []
    print(f"   file now: {len(log)} lines; first two {log[:2]}; last two {log[-2:]}")
# which tools touched the changelog over the session
kinds = {}
for m, cs in calls.items():
    for name, a in cs:
        if name != "read_file" and name != "search":
            kinds.setdefault(name, []).append(m)
print("tools that wrote or ran something naming the changelog, by count:", {k: len(v) for k, v in kinds.items()})
