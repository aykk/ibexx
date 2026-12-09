"""pick the bug-fix tasks of test R: a new seeded shuffle of SWE-bench Verified, the tasks of test E
left out, the first 10 of each of three difficulty labels, kept in shuffle order.

usage: sbenv/bin/python pick_r.py <tasks of test E (json)> <out dir>
writes tasks.json: positions 1-30 are the test, position 31 is the practice task. each record holds
what the agent is given (problem statement, image, base commit) and nothing of the answer.
"""
import json
import random
import sys
from collections import Counter
from pathlib import Path

from datasets import load_dataset

SEED = 20261206
LABELS = ["<15 min fix", "15 min - 1 hour", "1-4 hours"]
PER_LABEL = 10
PRACTICE = "django__django-15695"

used = {t["instance_id"] for t in json.loads(Path(sys.argv[1]).read_text())} | {PRACTICE}
out = Path(sys.argv[2])
rows = list(load_dataset("SWE-bench/SWE-bench_Verified", split="test"))
by = {r["instance_id"]: r for r in rows}
ids = sorted(by)
random.Random(SEED).shuffle(ids)

taken = Counter()
chosen = []
for i in ids:
    label = by[i]["difficulty"]
    if i in used or label not in LABELS or taken[label] >= PER_LABEL:
        continue
    taken[label] += 1
    chosen.append(i)
assert len(chosen) == PER_LABEL * len(LABELS), taken


def record(i):
    r = by[i]
    return dict(instance_id=i, repo=r["repo"], base_commit=r["base_commit"], image=r["image"],
                difficulty=r["difficulty"], problem_statement=r["problem_statement"])


out.mkdir(parents=True, exist_ok=True)
(out / "tasks.json").write_text(json.dumps([record(i) for i in chosen] + [record(PRACTICE)]))
print("instances in the benchmark:", len(rows), "| left out:", len(used))
print("repos of the chosen:", dict(Counter(by[i]["repo"] for i in chosen)))
for k, i in enumerate(chosen, 1):
    print(f"{k:>2} {i:40} {by[i]['difficulty']:16} {by[i]['image']}")
print(f"31 {PRACTICE:40} practice")
