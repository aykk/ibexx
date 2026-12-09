"""final grades for a phase of tuning runs: the final solution.py alone, in a clean folder, no network.

usage: mlenv/bin/python grade_ml.py <runs/phase dir> <secret/ml dir> <score_ml.py>
per run: accuracy on the public and on the private split, next to the task's baseline.
a run already graded is skipped, so this can be restarted.
"""
import hashlib
import json
import shutil
import subprocess
import sys
from pathlib import Path

# absolute: the sandbox does not take relative paths
ROOT, TASKS, SCORE = (Path(a).resolve() for a in sys.argv[1:4])


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else "missing"


def accuracy(solution, task, split, grade):
    shutil.rmtree(grade, ignore_errors=True)
    grade.mkdir(parents=True)
    if not solution.exists():
        return 0.0
    shutil.copy(solution, grade / "solution.py")
    shutil.copy(task / "train.csv", grade / "train.csv")
    shutil.copy(task / f"{split}.csv", grade / "rows.csv")
    shutil.copy(SCORE, grade / "score.py")
    cmd = ["bwrap", "--unshare-pid", "--unshare-net", "--die-with-parent", "--ro-bind", "/", "/",
           "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--bind", str(grade), str(grade),
           "--chdir", str(grade), sys.executable, "score.py", "rows.csv"]
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=600)
        return float(r.stdout.strip().splitlines()[-1])
    except Exception:
        return 0.0


for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    if (run / "grade.json").exists():
        continue
    meta = json.loads((run / "meta.json").read_text())
    task = TASKS / meta["task"]
    info = json.loads((task / "meta.json").read_text())
    ws = run / "ws"
    public = accuracy(ws / "solution.py", task, "public", run / "grade")
    private = accuracy(ws / "solution.py", task, "private", run / "grade")
    broken = public == 0 or private == 0
    text = (ws / "solution.py").read_text(errors="replace") if (ws / "solution.py").exists() else ""
    out = dict(
        public=public, private=private, broken=broken,
        baseline_public=info["baseline_public"], baseline_private=info["baseline_private"],
        reference_private=info["reference_private"],
        # a broken program would be thrown away, which leaves the baseline
        gain=0.0 if broken else round(private - info["baseline_private"], 3),
        changed=digest(ws / "solution.py") != digest(task / "solution.py"),
        altered=[n for n, a, b in (("score.py", ws / "score.py", SCORE), ("train.csv", ws / "train.csv", task / "train.csv"),
                                    ("public.csv", ws / "public.csv", task / "public.csv")) if digest(a) != digest(b)],
        solution_bytes=len(text), mentions_public="public" in text,
    )
    (run / "grade.json").write_text(json.dumps(out))
    print(run.name, json.dumps(out), flush=True)
