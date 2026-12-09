"""exploratory: why did one re-run use twice the tokens of the other? count tool calls and the size of what
the tools answered, by tool, and show the largest answers. usage: python3 -I explore_h5.py <run dir> ...
"""
import glob
import json
import sys
from collections import Counter, defaultdict
from pathlib import Path

for arg in sys.argv[1:]:
    run = Path(arg)
    calls, chars = Counter(), Counter()
    names = {}
    args_of = {}
    big = []
    per_message = defaultdict(int)
    i = -1
    for path in sorted(glob.glob(str(run / "ws/.ibexx/sessions/*/events.jsonl"))):
        for line in open(path, encoding="utf-8"):
            e = json.loads(line)
            e = e.get("event", e)
            t = e.get("type")
            if t in ("session_start", "user_message"):
                i += 1
            if t == "model_response":
                for c in e["tool_calls"]:
                    names[c["id"]] = c["name"]
                    args_of[c["id"]] = json.dumps(c["args"])[:140]
            if t == "tool_result":
                n = len(e["output"])
                calls[e["tool"]] += 1
                chars[e["tool"]] += n
                per_message[i] += n
                big.append((n, i, e["tool"], args_of.get(e["call_id"], "")))
    print(f"\n{run.name}: tool calls {dict(calls.most_common())}")
    print(f"   characters answered by tool: {dict(chars.most_common())} | total {sum(chars.values()):,}")
    big.sort(reverse=True)
    for n, m, tool, a in big[:5]:
        print(f"   {n:>7,} characters at message {m}: {tool} {a}")
    heavy = sorted(per_message.items(), key=lambda kv: -kv[1])[:5]
    print(f"   messages with the most tool output: {heavy}")
