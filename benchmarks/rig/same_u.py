"""test U, looked at after the result: were the two arms sent the same first request?

usage: same_u.py <recorder folder> <phase prefix, as u>
for each task and pass, the first recorded request of the ONCE run and of the LOOP run: the tokens
the api counted as the prompt (fresh + read from cache + written to cache). the same count in both
arms means the loop put no words of its own in front of the model before its first reply.
"""
import json, sys
from collections import defaultdict
from pathlib import Path

rec, phase = Path(sys.argv[1]), sys.argv[2]
first = {}
count = defaultdict(int)
for line in open(rec / "requests.jsonl"):
    try:
        r = json.loads(line)
    except ValueError:
        continue
    run = r.get("run", "")
    if not run.startswith(phase + "."):
        continue
    count[run] += 1
    if run not in first:
        first[run] = r
if not first:
    sys.exit("no requests of that phase")
print("fields of a record:", sorted(next(iter(first.values())).keys()))


def prompt_tokens(r):
    u = r.get("usage") or r
    return sum(int(u.get(k) or 0) for k in ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"))


same = differ = 0
for run in sorted(first):
    parts = run.split(".")
    if parts[1] != "ONCE":
        continue
    other = ".".join([parts[0], "LOOP"] + parts[2:])
    if other not in first:
        continue
    a, b = prompt_tokens(first[run]), prompt_tokens(first[other])
    if a == b:
        same += 1
    else:
        differ += 1
        print("differ:", run, a, other, b)
print(f"first request's prompt tokens the same in both arms: {same} pairs; not the same: {differ}")
once = sum(n for run, n in count.items() if run.split(".")[1] == "ONCE")
loop = sum(n for run, n in count.items() if run.split(".")[1] == "LOOP")
print(f"requests recorded: ONCE {once}, LOOP {loop}")
