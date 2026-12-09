"""test M, exploratory: the first request of each run, by arm: how much of the prompt was read from
the provider's cache (left there by an earlier run) and how much was written. no claim rests on this.
usage: python3 -I explore_m2.py"""
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cost_r  # noqa: E402

seen = defaultdict(list)
for rec in cost_r.records():
    run = rec.get("run", "")
    if run.startswith("m."):
        seen[run].append(rec)
print("keys of a record:", sorted(next(iter(seen.values()))[0].keys()))
first = defaultdict(list)
rest = defaultdict(list)
for run, recs in seen.items():
    arm = run.split(".")[1]
    usable = [r for r in recs if r.get("usage")]
    if not usable:
        continue
    first[arm].append(usable[0]["usage"])
    rest[arm].extend(r["usage"] for r in usable[1:])
print("a usage:", first["IB"][0])
for arm in sorted(first):
    f = first[arm]
    n = len(f)
    get = lambda u, k: u.get(k) or 0  # noqa: E731
    read = [get(u, "cache_read_input_tokens") for u in f]
    wrote = [get(u, "cache_creation_input_tokens") for u in f]
    print(f"{arm}: first requests {n}: read from cache mean {sum(read) / n:.0f} (zero in {sum(r == 0 for r in read)}), written mean {sum(wrote) / n:.0f}, min {min(wrote)}, max {max(wrote)}")
    r = rest[arm]
    if r:
        print(f"    later requests {len(r)}: read mean {sum(get(u, 'cache_read_input_tokens') for u in r) / len(r):.0f}, written mean {sum(get(u, 'cache_creation_input_tokens') for u in r) / len(r):.0f}")
