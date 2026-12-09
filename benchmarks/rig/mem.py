"""peak memory of a whole process tree. usage: python3 -I mem.py <root pid> <out file>

every 0.5 s: sum the resident memory of the root and all its descendants, keep the largest.
shared pages are counted once per process, so this overstates a little.
"""
import os
import sys
import time

root, out = int(sys.argv[1]), sys.argv[2]
page = os.sysconf("SC_PAGE_SIZE")
peak = 0
while os.path.exists(f"/proc/{root}"):
    kids, rss = {}, {}
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            stat = open(f"/proc/{pid}/stat").read()
            fields = stat[stat.rindex(")") + 2:].split()
            kids.setdefault(int(fields[1]), []).append(int(pid))
            rss[int(pid)] = int(fields[21]) * page
        except (OSError, ValueError, IndexError):
            pass
    total, todo, seen = 0, [root], set()
    while todo:
        p = todo.pop()
        if p in seen:
            continue
        seen.add(p)
        total += rss.get(p, 0)
        todo.extend(kids.get(p, []))
    peak = max(peak, total)
    with open(out, "w") as f:
        f.write(str(peak))
    time.sleep(0.5)
