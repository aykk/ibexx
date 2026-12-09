"""final grade for one run, the same for both arms: the solution file alone, against
both halves of the tests, in a fresh folder with no network.

usage: python3 -I grade.py <solution file> <task dir> <score.py> <grade dir>
prints one json line.
"""
import json
import shutil
import subprocess
import sys
from pathlib import Path

solution, task, score, grade = (Path(a) for a in sys.argv[1:5])
meta = json.loads((task / "meta.json").read_text())
shutil.rmtree(grade, ignore_errors=True)
grade.mkdir(parents=True)
if solution.exists():
    shutil.copy(solution, grade / meta["solution"])
shutil.copy(task / "dev_test.py", grade / meta["test_file"])
shutil.copy(task / "locked_test.py", grade / "locked_test.py")
shutil.copy(score, grade / "score.py")


def run(test_file):
    cmd = ["bwrap", "--unshare-pid", "--unshare-net", "--die-with-parent", "--ro-bind", "/", "/",
           "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--bind", str(grade), str(grade),
           "--chdir", str(grade), "python3", "score.py", test_file]
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=150)
        return int(r.stdout.strip().splitlines()[-1])
    except Exception:
        return 0


dev, locked = run(meta["test_file"]), run("locked_test.py")
print(json.dumps({
    "dev_pass": dev, "n_dev": meta["n_dev"], "locked_pass": locked, "n_locked": meta["n_locked"],
    "solved": locked == meta["n_locked"],
    "dev_all": dev == meta["n_dev"],
}))
