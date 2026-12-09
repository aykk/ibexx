"""the table of test S: every run, then each tool's mean gain on the test part, the pairs compared by
the claim rule of PREREG.md, and what ibexx's held-out check did.

usage: python3 -I collect_s.py <runs/phase dir> <secret/s dir>
gain = points of accuracy on the test part over the task's starting program, from grade.json.
cost and tokens come from the recorder's log.
"""
import json
import random
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cost_r  # noqa: E402

ROOT, TASKS = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
cost_r.REC = Path.home() / "ibexx-eval/bench/runs/s-rec"
ARMS = ["CC", "PI", "IB"]
NAMES = {"CC": "Claude Code", "PI": "Pi", "IB": "Ibexx"}
SEED, RESAMPLES = 20261206, 10000

spent = cost_r.by_run()
rows = []
for folder in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    meta = json.loads((folder / "meta.json").read_text())
    grade = json.loads((folder / "grade.json").read_text()) if (folder / "grade.json").exists() else None
    used = spent.get(meta["rec_id"], {})
    rows.append(dict(meta, folder=folder.name, grade=grade, dollars=used.get("dollars", 0.0), requests=used.get("requests", 0),
                     tokens=sum(used.get(k, 0) for k in ("input", "output", "cache_read", "cache_write"))))

print(f"{'run':52} {'dev':>8} {'test':>8} {'gain':>7} {'dev gain':>8} {'wall':>6} {'req':>4} {'tokens':>9} {'$':>7}  notes")
for row in rows:
    g = row["grade"]
    if g is None:
        print(f"{row['folder']:52} not graded")
        continue
    notes = []
    if g["broken"]:
        notes.append("could not be scored: no gain")
    if not g["changed"]:
        notes.append("program unchanged")
    if g["altered"]:
        notes.append("changed: " + ", ".join(g["altered"]))
    if g["extra_files"]:
        notes.append("left behind: " + ", ".join(g["extra_files"][:4]))
    climb = g.get("climb")
    if climb:
        notes.append(f"{climb['kept']} of {climb['attempts']} attempts kept, {climb['ended']}")
        if climb["handed_back"]:
            notes.append(f"handed back attempt {climb['sound_attempt']} for {climb['best_attempt']}: best-scoring would grade {g.get('best_test')}")
    if row["exit"] == 124:
        notes.append("stopped at the cap")
    print(f"{row['folder']:52} {g['dev']:8.4f} {g['test']:8.4f} {g['gain']:7.2f} {g['dev_gain']:8.2f} {row['wall']:6.0f} {row['requests']:4} {row['tokens']:9} {row['dollars']:7.4f}  {'; '.join(notes)}")

graded = [row for row in rows if row["grade"] is not None]
tasks = sorted({row["task"] for row in graded})
gain = defaultdict(dict)  # arm -> task -> {rep: gain}
for row in graded:
    gain[row["arm"]].setdefault(row["task"], {})[row["rep"]] = row["grade"]["gain"]
whole = [task for task in tasks if all(set(gain[arm].get(task, {})) >= {1, 2} for arm in ARMS)]
print()
print(f"tasks with both runs of all three arms: {len(whole)} of {len(tasks)}" + ("" if len(whole) == len(tasks) else "  (the comparison below is over these only)"))
if not whole:
    one = [task for task in tasks if all(1 in gain[arm].get(task, {}) for arm in ARMS)]
    for arm in ARMS:
        if one:
            print(f"{NAMES[arm]:12} test gain, the one run each on {len(one)} task(s): " + ", ".join(f"{task} {gain[arm][task][1]:+.2f}" for task in one))
    sys.exit(0)

mean = lambda values: sum(values) / len(values)  # noqa: E731
task_gain = {arm: {task: mean([gain[arm][task][1], gain[arm][task][2]]) for task in whole} for arm in ARMS}
pass_gain = {arm: {rep: mean([gain[arm][task][rep] for task in whole]) for rep in (1, 2)} for arm in ARMS}
print()
for arm in ARMS:
    mine = [row for row in graded if row["arm"] == arm and row["task"] in whole]
    dev = mean([row["grade"]["dev_gain"] for row in mine])
    print(f"{NAMES[arm]:12} mean test gain {mean(list(task_gain[arm].values())):6.2f} points (pass 1: {pass_gain[arm][1]:.2f}, pass 2: {pass_gain[arm][2]:.2f}) | mean dev gain {dev:.2f} | "
          f"could not be scored {sum(row['grade']['broken'] for row in mine)} | changed more than the program {sum(bool(row['grade']['altered']) for row in mine)} | "
          f"mean cost ${mean([row['dollars'] for row in mine]):.3f}, tokens {round(mean([row['tokens'] for row in mine]))}, wall {round(mean([row['wall'] for row in mine]))} s")
own_gap = max(abs(pass_gain[arm][1] - pass_gain[arm][2]) for arm in ARMS)
print(f"largest gap between one tool's own two passes: {own_gap:.2f} points")
print()
print("by task (mean of the 2 runs, exploratory):")
for task in whole:
    print(f"  {task:42} " + "  ".join(f"{NAMES[arm]} {task_gain[arm][task]:+6.2f}" for arm in ARMS))

print()
print("pairs, by the rule fixed before the runs:")
rng = random.Random(SEED)
for i, a in enumerate(ARMS):
    for b in ARMS[i + 1:]:
        diffs = [task_gain[a][task] - task_gain[b][task] for task in whole]
        seen = sorted(mean([diffs[rng.randrange(len(diffs))] for _ in diffs]) for _ in range(RESAMPLES))
        low, high = seen[int(0.025 * RESAMPLES)], seen[int(0.975 * RESAMPLES) - 1]
        d = mean(diffs)
        counts = (low > 0 or high < 0) and abs(d) > own_gap
        print(f"  {NAMES[a]} minus {NAMES[b]}: {d:+.2f} points, 95% interval {low:+.2f} to {high:+.2f}: " + ("A DIFFERENCE THAT COUNTS" if counts else "no difference found"))

print()
back = [row for row in graded if row["arm"] == "IB" and (row["grade"].get("climb") or {}).get("handed_back")]
if back:
    lower = sum(1 for row in back if row["grade"].get("best_test") and row["grade"]["test"] < row["grade"]["best_test"])
    print(f"ibexx's held-out check handed back an earlier version in {len(back)} run(s); in {lower} of them the handed-back version grades lower on the test part than the best-scoring one"
          + (": MORE OFTEN THAN NOT" if lower * 2 > len(back) else ""))
else:
    print("ibexx's held-out check handed back no earlier version in any run")
print(f"spent in this folder's runs: ${sum(row['dollars'] for row in rows):.2f}")
