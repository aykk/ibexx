"""test L2, looked at after the result: was the lookup tool among the tools the model was sent?

usage: offered_l2.py <recorder folder> <phase prefix, as l2>
the recorder keeps the names of the tools in every request. for each run: was `lookup` named in
all of its requests, in some, or in none. the arm with --lookup should say all, the other none.
a run in which the tool was sent and never called is the model's choice, not a tool that was missing.
"""
import json, sys
from collections import defaultdict
from pathlib import Path

rec, phase = Path(sys.argv[1]), sys.argv[2]
with_tool = defaultdict(int)
total = defaultdict(int)
for line in open(rec / "requests.jsonl"):
    try:
        r = json.loads(line)
    except ValueError:
        continue
    run = r.get("run", "")
    if not run.startswith(phase + "."):
        continue
    names = (r.get("req") or {}).get("tool_names")
    if names is None:
        continue
    total[run] += 1
    if "lookup" in names:
        with_tool[run] += 1
if not total:
    sys.exit("no requests of that phase")

for arm in sorted({run.split(".")[1] for run in total}):
    runs = [run for run in total if run.split(".")[1] == arm]
    every = sum(1 for run in runs if with_tool[run] == total[run])
    none = sum(1 for run in runs if with_tool[run] == 0)
    print(f"{arm}: {len(runs)} runs, {sum(total[run] for run in runs)} requests | lookup among the tools in every request: {every} runs"
          f" | in none: {none} | in some: {len(runs) - every - none}")
