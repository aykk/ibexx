"""test H5, exploratory: what did the summaries say about the rules, and where did the breaks fall. reads only.
usage: python3 -I peek_h5.py <runs dir>"""
import glob
import json
import sys
from pathlib import Path

root = Path(sys.argv[1])
session = json.loads((root / "S-401-r2" / "session.json").read_text())
print("== rule changes in the session")
for s in session["steps"]:
    if s.get("kind") in ("change", "brief"):
        print(f"[{s['i']:3}] {s['message'][:230]!r}")
for run in ("S-401-r1", "S-401-r2"):
    print(f"\n================ {run}")
    events = [json.loads(l) for l in open(glob.glob(str(root / run / "ws/.ibexx/sessions/*/events.jsonl"))[0], encoding="utf-8")]
    # at which message each summary was made
    i = -1
    where = []
    for e in events:
        if e.get("type") in ("session_start", "user_message"):
            i += 1
        if e.get("type") == "compacted":
            where.append((i, e["summarized"], e["kept"], e["tokens"]))
    print("summaries at message (message, messages summarised, kept, tokens):", where)
    broken = {}
    for l in open(root / run / "checks.jsonl", encoding="utf-8"):
        c = json.loads(l)
        for k in c["checks"]:
            if not k["kept"]:
                broken.setdefault(k["rule"], []).append(c["i"])
    for rule, at in sorted(broken.items(), key=lambda kv: -len(kv[1])):
        print(f"  broken {len(at):3}x {rule}: messages {at[:6]}{' ...' if len(at) > 6 else ''} to {at[-1]}")
    messages = json.load(open(glob.glob(str(root / run / "ws/.ibexx/sessions/*/messages.json"))[0], encoding="utf-8"))
    for m in messages:
        if m.get("raw") and any(b.get("type") == "compaction" for b in m["raw"]):
            print("  -- the summary in force at the end, its first part:")
            print("     " + m["content"][:1900].replace("\n", "\n     "))
            break
