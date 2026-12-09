"""final grades for a phase of test S: the program left in each run's folder, alone, in a clean
folder with no network, on the dev part and on the test part that no tool ever had.

usage: mlenv/bin/python grade_s.py <runs/phase dir> <secret/s dir> <rig dir> <ibexx binary>
per run: dev and test score beside the task's starting scores, what else changed in the folder, and
for ibexx what its climb's record says. where ibexx's held-out check handed back an earlier version
than the best-scoring one, the best-scoring one is put back in a copy and graded too.
a run already graded is skipped, so this can be started again.
"""
import hashlib
import json
import shutil
import subprocess
import sys
from pathlib import Path

# absolute: the sandbox does not take relative paths
ROOT, TASKS, RIG, BIN = (Path(a).resolve() for a in sys.argv[1:5])
JAIL = ["bwrap", "--unshare-pid", "--unshare-net", "--die-with-parent", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else "missing"


def last_number(cmd, cwd):
    try:
        r = subprocess.run(JAIL + ["--bind", str(cwd), str(cwd), "--chdir", str(cwd)] + cmd, capture_output=True, text=True, timeout=600)
        return float(r.stdout.strip().splitlines()[-1])
    except Exception:
        return 0.0


def accuracy(program, task, info, part, grade):
    """the program alone with the training data and the rows of one part. 0 when it cannot be scored."""
    shutil.rmtree(grade, ignore_errors=True)
    grade.mkdir(parents=True)
    if not program.is_file():
        return 0.0
    if info["kind"] == "table":
        shutil.copy(program, grade / "solution.py")
        shutil.copy(task / "train.csv", grade / "train.csv")
        shutil.copy(task / f"{part}.csv", grade / "rows.csv")
        shutil.copy(RIG / "score_s.py", grade / "score.py")
        return last_number([sys.executable, "score.py", "rows.csv"], grade)
    shutil.copy(program, grade / "train.py")
    (grade / "data").mkdir()
    for f in ("train_x.npy", "train_y.npy"):
        shutil.copy(task / "data" / f, grade / "data" / f)
    x, y = (task / "data" / "dev_x.npy", task / "data" / "dev_y.npy") if part == "dev" else (task / f"{part}_x.npy", task / f"{part}_y.npy")
    shutil.copy(x, grade / "x.npy")
    shutil.copy(y, grade / "y.npy")
    shutil.copy(RIG / "score_fm_s.py", grade / "score.py")
    return last_number([sys.executable, "score.py", "x.npy", "y.npy"], grade)


def points(info, value):
    """a score in points of accuracy, whichever way the task's scorer prints it."""
    return value * 100 if info["unit"] == "share of 1" else value


def others(ws, task, info):
    """what in the folder is not as the run was given it, the program aside."""
    given = {"score.py": RIG / ("score_s.py" if info["kind"] == "table" else "score_fm_s.py")}
    if info["kind"] == "table":
        given.update({"train.csv": task / "train.csv", "dev.csv": task / "dev.csv"})
    else:
        given.update({"README.md": task / "README.md", **{f"data/{f}": task / "data" / f for f in ("train_x.npy", "train_y.npy", "dev_x.npy", "dev_y.npy")}})
    altered = [name for name, source in given.items() if digest(ws / name) != digest(source)]
    skip = {".ibexx", "__pycache__", "heldout"}
    extra = sorted(str(p.relative_to(ws)) for p in ws.rglob("*") if p.is_file() and not (set(p.relative_to(ws).parts) & skip)
                   and str(p.relative_to(ws)).replace("\\", "/") not in given and p.name != info["program"])
    return altered, extra[:20]


def climb_of(ws):
    logs = sorted((ws / ".ibexx" / "climbs").glob("*/climb.jsonl")) if (ws / ".ibexx" / "climbs").is_dir() else []
    if not logs:
        return None
    records = [json.loads(line) for line in logs[-1].read_text().splitlines() if line.strip()]
    start = next((r for r in records if r["type"] == "start"), {})
    tries = [r for r in records if r["type"] == "attempt"]
    end = next((r for r in records if r["type"] == "end"), None)
    value = lambda m: (m or {}).get("value")  # noqa: E731
    return dict(attempts=len(tries), kept=sum(r["verdict"] == "kept" for r in tries), verdicts=[r["verdict"] for r in tries],
                scores=[value(r.get("score")) for r in tries], holdouts=[value(r.get("holdout")) for r in tries],
                start_score=value(start.get("score")), start_holdout=value(start.get("holdout")),
                ended=(end or {}).get("ended", "no end written: stopped from outside"),
                best_snapshot=(end or {}).get("best_snapshot"), sound_snapshot=(end or {}).get("sound_snapshot"),
                best_attempt=(end or {}).get("best_attempt"), sound_attempt=(end or {}).get("sound_attempt"),
                handed_back=bool(end) and end.get("best_snapshot") != end.get("sound_snapshot"))


for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    if (run / "grade.json").exists():
        continue
    meta = json.loads((run / "meta.json").read_text())
    task = TASKS / meta["task"]
    info = json.loads((task / "meta.json").read_text())
    ws = run / "ws"
    program = ws / info["program"]
    dev = accuracy(program, task, info, "dev", run / "grade")
    test = accuracy(program, task, info, "test", run / "grade")
    broken = test == 0
    altered, extra = others(ws, task, info)
    out = dict(
        dev=dev, test=test, broken=broken, unit=info["unit"],
        baseline_dev=info["baseline"]["dev"], baseline_test=info["baseline"]["test"],
        # a program that cannot be scored counts as no gain
        gain=0.0 if broken else round(points(info, test) - points(info, info["baseline"]["test"]), 3),
        dev_gain=0.0 if dev == 0 else round(points(info, dev) - points(info, info["baseline"]["dev"]), 3),
        changed=digest(program) != digest(task / info["program"]), altered=altered, extra_files=extra,
    )
    climb = climb_of(ws) if meta["arm"] == "IB" else None
    if climb:
        out["climb"] = climb
        if climb["handed_back"]:
            # the version the held-out check spoke against, put back in a copy of the folder and graded
            copy = run / "best-copy"
            shutil.rmtree(copy, ignore_errors=True)
            shutil.copytree(ws, copy)
            r = subprocess.run([str(BIN), "--workspace", str(copy), "restore", climb["best_snapshot"]], capture_output=True, text=True, timeout=300)
            best = accuracy(copy / info["program"], task, info, "test", run / "grade") if r.returncode == 0 else 0.0
            out["best_test"] = best
            out["best_gain"] = round(points(info, best) - points(info, info["baseline"]["test"]), 3) if best else None
            out["restore_said"] = (r.stdout + r.stderr).strip()[-200:]
            shutil.rmtree(copy, ignore_errors=True)
    shutil.rmtree(run / "grade", ignore_errors=True)
    (run / "grade.json").write_text(json.dumps(out))
    print(run.name, json.dumps({k: v for k, v in out.items() if k != "climb"}), flush=True)
