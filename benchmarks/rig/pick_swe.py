"""pick the bug-fix tasks: a seeded shuffle of SWE-bench Verified, no filter.

usage: sbenv/bin/python pick_swe.py <out dir> <how many, spare included>
writes tasks.json: one record per chosen task with what the agent is given
(problem statement, image, base commit) and nothing of the answer.
"""
import json
import random
import sys
from collections import Counter
from pathlib import Path

from datasets import load_dataset

SEED = 20261204
out, n = Path(sys.argv[1]), int(sys.argv[2])
rows = list(load_dataset("SWE-bench/SWE-bench_Verified", split="test"))
ids = sorted(r["instance_id"] for r in rows)
random.Random(SEED).shuffle(ids)
by = {r["instance_id"]: r for r in rows}
out.mkdir(parents=True, exist_ok=True)
chosen = []
for i in ids[:n]:
    r = by[i]
    chosen.append(dict(instance_id=i, repo=r["repo"], base_commit=r["base_commit"], image=r["image"],
                       difficulty=r["difficulty"], problem_statement=r["problem_statement"]))
(out / "tasks.json").write_text(json.dumps(chosen))
print("instances in the benchmark:", len(rows), "| fields:", sorted(rows[0].keys()))
print("difficulty over all 500:", dict(Counter(r["difficulty"] for r in rows)))
print("difficulty of the chosen:", dict(Counter(c["difficulty"] for c in chosen)))
print("repos of the chosen:", dict(Counter(c["repo"] for c in chosen)))
for k, c in enumerate(chosen, 1):
    print(f"{k:>2} {c['instance_id']:38} {c['difficulty']:16} {c['image']}  ({len(c['problem_statement'])} chars)")
