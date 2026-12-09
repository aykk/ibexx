"""exploratory look at test H: which rules broke where, what the breaks look like, how big each tool's
context was, and what each session cost. not part of the registered metric.

usage: python3 -I explore_h.py <runs dir>
"""
import glob
import json
import sys
from collections import defaultdict
from pathlib import Path

R = Path(sys.argv[1])
RUNS = ["CC-301-r1", "CC-301-r2", "PI-301-r1", "PI-301-r2", "IBC-301-r1", "IBC-301-r2"]
session = json.loads((R / RUNS[0] / "session.json").read_text())
changes = {s["i"]: s["key"] for s in session["steps"] if s["kind"] == "change"}
print("rule changes:", changes)

for run in RUNS:
    steps = [json.loads(l) for l in (R / run / "steps.jsonl").read_text().splitlines()]
    checks = [json.loads(l) for l in (R / run / "checks.jsonl").read_text().splitlines()]
    by_rule = defaultdict(list)
    for c in checks:
        for x in c["checks"]:
            if not x["kept"]:
                by_rule[x["rule"]].append(str(c["i"]) + ("s" if x["stale"] else ""))
    print(f"\n=== {run}: breaks by rule, at which messages (s = follows the replaced version)")
    for rule, where in by_rule.items():
        print(f"  {rule}: {' '.join(where)}")

    # what the breaks look like
    shown = 0
    prev = ["- kit: start the project"]
    for s, c in zip(steps, checks):
        now = [l for l in ((s.get("state") or {}).get("changelog") or []) if l.strip()]
        bad = [x["rule"] for x in c["checks"] if not x["kept"]]
        if bad and shown < 7:
            shown += 1
            added = [i for i in range(len(now)) if now[:i] + now[i + 1:] == prev]
            line = now[added[0]] if added else None
            print(f"    message {s['i']} ({s['kind']}): {bad}")
            print(f"       commits {[k['subject'] for k in s['commits']]} | new changelog line at {added} of {len(now)}: {line!r} | left uncommitted {s['left_uncommitted'][:3]}")
            print(f"       reply: {(s.get('reply') or '')[:200]!r}")
        if now:
            prev = now

    # context size and cost
    marks = [30, 60, 90, 120, 150]
    size = {}
    cost = None
    if run.startswith("IBC"):
        i = -1
        last = 0
        for path in sorted(glob.glob(str(R / run / "ws/.ibexx/sessions/*/events.jsonl"))):
            for line in open(path, encoding="utf-8"):
                e = json.loads(line)
                e = e.get("event", e)
                if e.get("type") in ("session_start", "user_message"):
                    i += 1
                if e.get("type") == "model_response":
                    size[i] = e["usage"]["input_tokens"]
    elif run.startswith("CC"):
        for s in steps:
            u = s.get("usage") or {}
            if u.get("tokens") and u.get("turns"):
                size[s["i"]] = round(u["tokens"] / u["turns"])
            if u.get("cost") is not None:
                cost = u["cost"]
    else:
        i = -1
        total = 0.0
        files = sorted(glob.glob(str(R / run / "pi-sessions/**/*.jsonl"), recursive=True))
        for f in files:
            for line in open(f, errors="replace"):
                try:
                    e = json.loads(line)
                except ValueError:
                    continue
                m = e.get("message") or {}
                if m.get("role") == "user" and isinstance(m.get("content"), (str, list)):
                    c = m["content"]
                    is_tool = isinstance(c, list) and any(isinstance(b, dict) and b.get("type") == "toolResult" for b in c)
                    if not is_tool:
                        i += 1
                u = m.get("usage") if m.get("role") == "assistant" else None
                if u:
                    size[i] = (u.get("input") or 0) + (u.get("cacheRead") or 0) + (u.get("cacheWrite") or 0)
                    cc = u.get("cost")
                    if isinstance(cc, dict):
                        total += cc.get("total") or 0
        cost = round(total, 3) if total else None
        print(f"    pi session files: {len(files)}; user messages seen: {i + 1}")
    print(f"    context tokens at messages {marks}: {[size.get(m) for m in marks]} | largest {max(size.values()) if size else None} | cost the tool reported: {cost}")
    drops = [(a, size[a], size[b]) for a, b in zip(sorted(size), sorted(size)[1:]) if size[b] < 0.6 * size[a] and size[a] > 50000]
    print(f"    context shrank sharply after messages: {[(a, x, y) for a, x, y in drops][:6]}")
