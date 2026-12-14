"""what each run's planning turn put on its plan. usage: python3 -I collect.py <runs/asm>"""
import json
import statistics
import subprocess
import sys
from pathlib import Path

root = Path(sys.argv[1])
arms = {}
for run in sorted(p for p in root.iterdir() if p.is_dir()):
    arm, prompt, rep = run.name.split("-")
    plans, replies = [], 0
    for path in run.glob("home/projects/*/store/sessions/*/events.jsonl"):
        for line in path.read_text(errors="replace").splitlines():
            try:
                e = json.loads(line)
            except ValueError:
                continue
            if e.get("type") == "model_response":
                replies += 1
                for c in e.get("tool_calls") or []:
                    if c.get("name") == "set_plan":
                        plans.append(c.get("args") or {})
    last = plans[-1] if plans else {}
    decided = [s.get("decided") for s in last.get("steps") or [] if s.get("decided")]
    changed = subprocess.run(["diff", "-rq", str(run / "before"), str(run / "ws")], capture_output=True, text=True).stdout
    changed = [l for l in changed.splitlines() if ".ibexx" not in l]
    arms.setdefault(arm, []).append((prompt, rep, replies, len(plans), decided, changed))
for arm, rows in sorted(arms.items()):
    with_one = sum(1 for r in rows if r[4])
    print(f"{arm}: runs {len(rows)} | with a decided entry {with_one} | entries {sum(len(r[4]) for r in rows)} | replies median {statistics.median(r[2] for r in rows)} | runs that changed a file {sum(1 for r in rows if r[5])}")
    for prompt, rep, replies, nplans, decided, changed in rows:
        print(f"  {prompt} {rep}: replies {replies}, plans {nplans}, decided {len(decided)}{', CHANGED ' + str(changed) if changed else ''}")
        for d in decided:
            print(f"      - {d}")
