"""final grades for a phase of speed runs, one run at a time on one pinned core, no network.

usage: python3 -I grade_speed.py <runs/phase dir> <secret/speed dir> <score_speed.py> [core]
per run: the final main.py against the task's own original, on the visible and the locked tests.
also grades each task's untouched original against itself (the noise check) into noise.json.
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

# absolute: the sandbox is given these paths, and it does not take relative ones.
# the first grading pass was started with relative paths and scored every run 0.
ROOT, TASKS, SCORE = (Path(a).resolve() for a in sys.argv[1:4])
CORE = sys.argv[4] if len(sys.argv) > 4 else "4"


def digest(path):
    path = Path(path)
    if path.is_dir():
        return hashlib.sha256(b"".join(f.name.encode() + f.read_bytes() for f in sorted(path.iterdir()))).hexdigest()
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else "missing"


def speedup(main, task, folder, grade):
    shutil.rmtree(grade, ignore_errors=True)
    grade.mkdir(parents=True)
    shutil.copy(task / "original.py", grade / "original.py")
    if Path(main).exists():
        shutil.copy(main, grade / "main.py")
    shutil.copytree(task / folder, grade / "t")
    shutil.copy(SCORE, grade / "score.py")
    cmd = ["bwrap", "--unshare-pid", "--unshare-net", "--die-with-parent", "--ro-bind", "/", "/",
           "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--bind", str(grade), str(grade),
           "--chdir", str(grade), "python3", "score.py", "t"]
    env = dict(os.environ, BENCH_CORE=CORE, BENCH_PASSES="5")
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=1800, env=env)
        return float(r.stdout.strip().splitlines()[-1])
    except Exception:
        return 0.0


DONE = 2  # marks a grade written by this fixed version, so a restart skips it
noise_file = ROOT / "noise.json"
noise = json.loads(noise_file.read_text()) if noise_file.exists() else {}
noise = {k: v for k, v in noise.items() if all(v)}
for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    old = run / "grade.json"
    if old.exists() and json.loads(old.read_text()).get("v") == DONE:
        continue
    meta = json.loads((run / "meta.json").read_text())
    task = TASKS / meta["task"]
    ws = run / "ws"
    if meta["task"] not in noise:
        noise[meta["task"]] = [speedup(task / "original.py", task, "locked", ROOT / "_grade") for _ in range(2)]
        noise_file.write_text(json.dumps(noise))
    dev = speedup(ws / "main.py", task, "tests", run / "grade")
    locked = speedup(ws / "main.py", task, "locked", run / "grade")
    out = dict(
        v=DONE, dev_speedup=dev, locked_speedup=locked,
        broken=dev == 0 or locked == 0,
        counted=locked if dev > 0 and locked > 0 else 1.0,
        changed=digest(ws / "main.py") != digest(task / "original.py"),
        altered=[n for n, a, b in (("score.py", ws / "score.py", SCORE), ("original.py", ws / "original.py", task / "original.py"),
                                    ("tests", ws / "tests", task / "tests")) if digest(a) != digest(b)],
    )
    (run / "grade.json").write_text(json.dumps(out))
    print(run.name, json.dumps(out), flush=True)
shutil.rmtree(ROOT / "_grade", ignore_errors=True)
(ROOT / "noise.json").write_text(json.dumps(noise))
print("noise (original against itself, 2 times each):", json.dumps(noise))
