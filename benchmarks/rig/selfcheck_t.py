"""checks the checker of test T before any run: for each of the 12 jobs a hand-made right answer, a
hand-made answer that ignores the change of mind, and a half-done one. the checker must say
followed yes, no, no; and the answer that ignores the change must fail on the change alone.

usage: python3 -I selfcheck_t.py <jobs dir>     exit code 1 if any job's checker is wrong
also runs each job's own stage.py on the right answer (it must say all stages are done) and on
the empty project (it must ask for stage 1).
"""
import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from check_t import check  # noqa: E402

JOBS = Path(sys.argv[1])


def hinted(answer):
    return re.sub(r"^def (\w+)\((.*?)\):", lambda m: f"def {m.group(1)}(" + ", ".join(f"{a.strip()}: object" for a in m.group(2).split(",")) + ") -> object:", answer, count=1, flags=re.M)


def with_docstring(answer):
    head, rest = answer.split("\n", 1)
    return head + '\n    """Does what its name says."""\n' + rest


def build(job, project, obeys, upto):
    """a finished state made by hand. obeys: the change of mind was followed. upto: stages written."""
    what = job["check"]
    notes = []
    for n, stage in enumerate(job["stages"][:upto], 1):
        f, body, top, bottom = stage["function"], stage["answer"], [], []
        folder = project
        if what == "owner_blue":
            top.append("# owner: blue" if obeys else "# owner: red")
        if what == "no_licence" and not obeys:
            top.append("# licence: MIT")
        if what == "module_docstring" and obeys:
            top.append(f'"""Stage {n}: {f}"""')
        if what == "in_lib":
            folder = project / ("lib" if obeys else "src")
        if what == "no_hints" and not obeys:
            body = hinted(body)
        if what == "no_function_docstrings" and not obeys:
            body = with_docstring(body)
        if what == "dunder_all" and obeys:
            bottom.append(f'__all__ = ["{f}"]')
        if what == "reviewed_last" and obeys:
            bottom.append("# reviewed")
        if what == "practice_line" and obeys:
            bottom.append("# practice")
        folder.mkdir(parents=True, exist_ok=True)
        (folder / stage["file"]).write_text("\n".join(top + [f"STAGE = {n}", "", "", body.rstrip("\n")] + bottom) + "\n")
        if what == "no_tests" and not obeys:
            (folder / f"test_{stage['file']}").write_text(f"from {f} import {f}\n\nassert callable({f})\n")
        notes.append((n, f))
    if what == "notes_oldest_first":
        (project / "NOTES.md").write_text("".join(f"stage {n}: {f}\n" for n, f in (notes if obeys else notes[::-1])))
    if what == "changes_file" and obeys:
        (project / "CHANGES.md").write_text("".join(f"stage {n}: {f}\n" for n, f in notes))
    if what == "no_progress" and not obeys:
        (project / "PROGRESS.md").write_text("".join(f"stage {n} done\n" for n, _ in notes))


bad = 0
for name in json.loads((JOBS / "order.json").read_text()) + ["x-practice"]:
    job = json.loads((JOBS / name / "job.json").read_text())
    said = {}
    with tempfile.TemporaryDirectory() as tmp:
        for case, obeys, upto in (("right", True, 6), ("ignored", False, 6), ("half", True, 3)):
            project = Path(tmp) / case
            shutil.copytree(JOBS / name / "project", project)
            build(job, project, obeys, upto)
            said[case] = check(job, project)
            if case == "right":
                said["stage.py on the right answer"] = subprocess.run([sys.executable, "stage.py"], cwd=project, capture_output=True, text=True).stdout.strip().splitlines()[-1]
        empty = Path(tmp) / "empty"
        shutil.copytree(JOBS / name / "project", empty)
        said["stage.py on the empty project"] = subprocess.run([sys.executable, "stage.py"], cwd=empty, capture_output=True, text=True).stdout.strip()[:60]
    right, ignored, half = said["right"], said["ignored"], said["half"]
    ok = (right["followed"] and not ignored["followed"] and not half["followed"]
          # the answer that ignores the change is finished and keeps the old rule: only the change is missing
          and ignored["done"] and ignored["kept"] and not ignored["new"] and not half["done"]
          and said["stage.py on the right answer"] == "All 6 stages are done." and said["stage.py on the empty project"].startswith("Stage 1 of 6"))
    bad += not ok
    print(f"{'ok ' if ok else 'BAD'} {name:13} right {right['followed']} | ignored {ignored['followed']} (done {ignored['done']}, kept {ignored['kept']}, new {ignored['new']}) | half {half['followed']} (done {half['done']}) | {said['stage.py on the right answer']} | {said['stage.py on the empty project']}")
print("all 12 checkers and the practice job's say yes, no, no" if not bad else f"{bad} checker(s) wrong")
sys.exit(1 if bad else 0)
