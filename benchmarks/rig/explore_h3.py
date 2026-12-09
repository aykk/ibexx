"""exploratory: how did Pi put its line into CHANGELOG.md, and what did its tools answer? same question for
ibexx's edit tool. usage: python3 -I explore_h3.py <runs dir>
"""
import glob
import json
import sys
from collections import Counter
from pathlib import Path

R = Path(sys.argv[1])
run = R / "PI-301-r1"
i = -1
tools = Counter()
shown = 0
pending = {}
for f in sorted(glob.glob(str(run / "pi-sessions/**/*.jsonl"), recursive=True)):
    for line in open(f, errors="replace"):
        try:
            e = json.loads(line)
        except ValueError:
            continue
        m = e.get("message") or {}
        c = m.get("content")
        if m.get("role") == "user" and isinstance(c, (str, list)):
            if not (isinstance(c, list) and any(isinstance(b, dict) and b.get("type") == "toolResult" for b in c)):
                i += 1
        if m.get("role") == "assistant" and isinstance(c, list):
            for b in c:
                if isinstance(b, dict) and b.get("type") == "toolCall":
                    text = json.dumps(b.get("arguments") or b.get("input") or {})
                    if "CHANGELOG" in text:
                        tools[b.get("name")] += 1
                        if i in (30, 31, 104, 105, 106) and shown < 8:
                            shown += 1
                            pending[b.get("id")] = i
                            print(f"pi message {i}: {b.get('name')} {text[:330]}")
        if m.get("role") == "toolResult" and m.get("toolCallId") in pending:
            out = json.dumps(m.get("content"))[:330]
            print(f"   answer to pi at message {pending[m.get('toolCallId')]}: {out}")
print("pi: tools that named the changelog:", dict(tools))

# what ibexx's edit tool answers
run = R / "IBC-301-r2"
n = 0
for path in sorted(glob.glob(str(run / "ws/.ibexx/sessions/*/events.jsonl"))):
    for line in open(path, encoding="utf-8"):
        e = json.loads(line)
        e = e.get("event", e)
        if e.get("type") == "tool_result" and e.get("tool") == "edit_file" and n < 2:
            n += 1
            print("ibexx edit_file answers:", repr(e["output"][:200]))
# how often ibexx read the changelog before editing it
reads = edits = 0
for path in sorted(glob.glob(str(run / "ws/.ibexx/sessions/*/events.jsonl"))):
    for line in open(path, encoding="utf-8"):
        e = json.loads(line)
        e = e.get("event", e)
        if e.get("type") == "model_response":
            for c in e["tool_calls"]:
                if "CHANGELOG" in json.dumps(c["args"]):
                    reads += c["name"] == "read_file"
                    edits += c["name"] == "edit_file"
print(f"ibexx r2: read the changelog {reads} times, edited it {edits} times")
