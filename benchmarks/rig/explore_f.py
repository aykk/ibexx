"""test F, exploratory: where a note of the map was put beside the message, and where it was not,
how ON and OFF compare on the same tasks. no claim rests on this.
usage: python3 -I explore_f.py <runs/f dir>"""
import json
import sys
from collections import defaultdict
from pathlib import Path

rows = [json.loads(line) for line in (Path(sys.argv[1]) / "results.jsonl").read_text().splitlines()]
by = defaultdict(lambda: defaultdict(list))
for r in rows:
    by[r["task"]][r["arm"]].append(r)
mean = lambda runs, key: sum(r[key] for r in runs) / len(runs)  # noqa: E731
print(f"{'task':28} {'gold':4} {'notes':5} {'found ON/OFF':13} {'req ON/OFF':11} {'cold$ ON/OFF':15} {'out tok ON/OFF'}")
groups = defaultdict(list)
for task, arms in sorted(by.items()):
    on, off = arms["ON"], arms["OFF"]
    noted = sum(r["notes"] > 0 for r in on)
    line = (task, len(on[0]["gold"]), noted, mean(on, "found"), mean(off, "found"), mean(on, "requests"), mean(off, "requests"),
            mean(on, "cold_cost"), mean(off, "cold_cost"), mean(on, "output"), mean(off, "output"))
    groups["note" if noted else "no note"].append(line)
    print(f"{line[0]:28} {line[1]:<4} {line[2]}/2   {line[3]:.2f} / {line[4]:.2f}   {line[5]:4.1f} / {line[6]:4.1f}  {line[7]:.4f} / {line[8]:.4f}  {line[9]:.0f} / {line[10]:.0f}")
for name, lines in groups.items():
    n = len(lines)
    print(f"{name}: {n} tasks | found ON {sum(l[3] for l in lines) / n:.3f} OFF {sum(l[4] for l in lines) / n:.3f} | requests ON {sum(l[5] for l in lines) / n:.2f} OFF {sum(l[6] for l in lines) / n:.2f}"
          f" | cold cost ON {sum(l[7] for l in lines) / n:.4f} OFF {sum(l[8] for l in lines) / n:.4f}")
miss = [(r["arm"], r["task"], r["rep"], r["named"], r["gold"]) for r in rows if r["found"] < 1]
print(f"runs that missed a file: {len(miss)}")
for m in miss:
    print("  ", m[0], m[1], f"r{m[2]}", "named", m[3], "| answer", m[4])
