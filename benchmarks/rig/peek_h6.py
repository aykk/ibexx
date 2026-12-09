"""test H6, exploratory: where the breaks fall against where the summaries were made. reads only.
usage: python3 -I peek_h6.py <runs dir> <run> [<run> ...]"""
import glob
import json
import sys
from pathlib import Path

root = Path(sys.argv[1])
for run in sys.argv[2:]:
    events = [json.loads(l) for l in open(glob.glob(str(root / run / "ws/.ibexx/sessions/*/events.jsonl"))[0], encoding="utf-8")]
    i, where = -1, []
    for e in events:
        if e.get("type") in ("session_start", "user_message"):
            i += 1
        if e.get("type") == "compacted":
            where.append(i)
    broken = {}
    for l in open(root / run / "checks.jsonl", encoding="utf-8"):
        c = json.loads(l)
        for k in c["checks"]:
            if not k["kept"]:
                broken.setdefault(k["rule"], []).append(c["i"])
    print(f"=== {run}: summaries made during messages {where}")
    for rule, at in sorted(broken.items(), key=lambda kv: -len(kv[1])):
        # how many of the breaks fall in the message of a summary or the two after it
        near = sum(any(0 <= m - w <= 2 for w in where) for m in at)
        print(f"  {len(at):3}x {rule}: {at} | {near} within two messages of a summary")
    steps = {}
    for l in open(root / run / "steps.jsonl", encoding="utf-8"):
        s = json.loads(l)
        steps[s["i"]] = s
    worst = broken.get("one commit per job", [])[:3]
    for m in worst:
        s = steps[m]
        print(f"  -- message {m}: commits {[c.get('subject') for c in s.get('commits', [])]} | left uncommitted {s.get('left_uncommitted')} | reply {s.get('reply', '')[:160]!r}")
