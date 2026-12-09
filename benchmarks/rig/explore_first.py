"""exploratory: the first request of each run of a phase, by arm: tokens read from cache and written.
usage: python3 -I explore_first.py <phase prefix, such as d.>"""
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cost_r  # noqa: E402

prefix = sys.argv[1]
seen = defaultdict(list)
for rec in cost_r.records():
    run = rec.get("run", "")
    if run.startswith(prefix) and rec.get("usage"):
        seen[run].append(rec)
first = defaultdict(list)
for run, recs in seen.items():
    first[run.split(".")[1]].append(recs[0])
for arm in sorted(first):
    f = first[arm]
    n = len(f)
    get = lambda r, k: r["usage"].get(k) or 0  # noqa: E731
    whole = [get(r, "cache_read_input_tokens") + get(r, "cache_creation_input_tokens") + get(r, "input_tokens") for r in f]
    tools = sorted({(r.get("req") or {}).get("tools") for r in f}, key=str)
    print(f"{arm}: first requests {n}: prompt tokens in all, median {sorted(whole)[n // 2]}, min {min(whole)}, max {max(whole)}; tools offered {tools}")
