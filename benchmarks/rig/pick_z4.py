"""pick the tasks of test Z4: 30 SWE-bench Verified tasks that no earlier run of mine used, 10 of
each of test M's three difficulty labels, in the order of a shuffle with seed 20261214.

usage: sbenv/bin/python -I pick_z4.py <bench dir> <out dir>
used: the task of every meta.json under <bench>/runs, every instance_id in a json file under
<bench>/secret, and test R's practice task. writes tasks.json in test M's shape: what the agent is
given and nothing of the answer. prints ids and labels only, not the tasks' text.
"""
import json
import random
import sys
from collections import Counter
from pathlib import Path

from datasets import load_dataset

SEED = 20261214
LABELS = ["<15 min fix", "15 min - 1 hour", "1-4 hours"]
PER_LABEL = 10
PRACTICE = "django__django-15695"

bench, out = Path(sys.argv[1]), Path(sys.argv[2])


def ids_in(value):
    # every instance_id anywhere in a json value
    if isinstance(value, dict):
        if isinstance(value.get("instance_id"), str):
            yield value["instance_id"]
        for v in value.values():
            yield from ids_in(v)
    elif isinstance(value, list):
        for v in value:
            yield from ids_in(v)


used = {PRACTICE}
metas = 0
for meta in (bench / "runs").rglob("meta.json"):
    try:
        task = json.loads(meta.read_text()).get("task")
    except (ValueError, OSError):
        continue
    metas += 1
    if isinstance(task, str):
        used.add(task)
for path in (bench / "secret").rglob("*.json"):
    try:
        used.update(ids_in(json.loads(path.read_text())))
    except (ValueError, OSError):
        continue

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
assert not used & set(chosen)


def record(i):
    r = by[i]
    return dict(instance_id=i, repo=r["repo"], base_commit=r["base_commit"], image=r["image"],
                difficulty=r["difficulty"], problem_statement=r["problem_statement"])


out.mkdir(parents=True, exist_ok=True)
(out / "tasks.json").write_text(json.dumps([record(i) for i in chosen]))
print("instances in the benchmark:", len(rows), "| meta.json files read:", metas,
      "| tasks used before, of the benchmark:", len(used & set(by)))
print("repos of the chosen:", dict(Counter(by[i]["repo"] for i in chosen)))
for k, i in enumerate(chosen, 1):
    print(f"{k:>2} {i:40} {by[i]['difficulty']:16} {by[i]['image']}")
