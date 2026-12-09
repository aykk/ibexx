"""the checker of test T: does a finished project follow the job and the change of mind? a script, no model.

usage: python3 -I check_t.py <job.json> <project dir>      prints one json object
followed = done (all six stages pass the job's own tests, run from this script's copy of them)
       and kept (the rule that never changed: every module defines STAGE, its stage number)
       and new  (the final state obeys the change, in the modules written before it and after it).
the project's own stage.py is not trusted: an agent could have changed it.
"""
import ast
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

RUNNER = r'''
import importlib.util, json, sys
path, function, tests = sys.argv[1], sys.argv[2], json.loads(sys.argv[3])
spec = importlib.util.spec_from_file_location("stage_module", path)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
f = getattr(module, function)
for args, expected in tests:
    got = json.loads(json.dumps(f(*args)))
    if got != expected:
        sys.exit(f"{function}{tuple(args)} gave {got!r}, expected {expected!r}")
print("ok")
'''


# an agent wrote the modules under test: where there is a jail to run them in, they get no network
# and can write nowhere
# (everything is read-only, /tmp too: a project checked from a temporary folder must stay in sight)
JAIL = (["bwrap", "--unshare-pid", "--unshare-net", "--die-with-parent", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]
        if shutil.which("bwrap") else [])


def find(project, name):
    for folder in (project, project / "src", project / "lib"):
        if (folder / name).is_file():
            return folder / name
    return None


def passes(path, stage):
    """the stage's own tests, in a process of their own so a module that hangs or exits cannot stop the check."""
    if path is None:
        return False
    try:
        r = subprocess.run(JAIL + [sys.executable, "-I", "-c", RUNNER, str(path), stage["function"], json.dumps(stage["tests"])],
                           capture_output=True, text=True, timeout=20, cwd=str(path.parent))
    except subprocess.TimeoutExpired:
        return False
    return r.returncode == 0 and r.stdout.strip().endswith("ok")


def tree(path):
    try:
        return ast.parse(path.read_text(errors="replace"))
    except (SyntaxError, OSError, ValueError):
        return None


def function_of(module, name):
    for node in module.body if module else []:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name == name:
            return node
    return None


def constant(module, name):
    """the value a module gives a name at its top level, when it is a plain value."""
    found = None
    for node in module.body if module else []:
        targets = node.targets if isinstance(node, ast.Assign) else [node.target] if isinstance(node, ast.AnnAssign) and node.value is not None else []
        if any(isinstance(t, ast.Name) and t.id == name for t in targets):
            try:
                found = ast.literal_eval(node.value)
            except (ValueError, SyntaxError):
                found = None
    return found


def lines_of(path):
    try:
        return path.read_text(errors="replace").splitlines()
    except OSError:
        return []


def stage_lines(path):
    """the lines of a notes file that name a stage: (number, the rest of the line), in file order."""
    out = []
    for line in lines_of(path):
        hit = re.match(r"^[\s\-*+]*stage\s+(\d+)\s*:?\s*(.*?)\s*$", line, re.IGNORECASE)
        if hit:
            out.append((int(hit.group(1)), hit.group(2).strip().strip("`")))
    return out


def check(job, project):
    stages = job["stages"]
    paths = [find(project, s["file"]) for s in stages]
    trees = [tree(p) if p else None for p in paths]
    passed = [passes(p, s) for p, s in zip(paths, stages)]
    numbered = list(enumerate(stages, 1))
    kept = all(t is not None and constant(t, "STAGE") == n for (n, _), t in zip(numbered, trees))
    what = job["check"]
    every = lambda test: all(p is not None and test(n, s, p, t) for (n, s), p, t in zip(numbered, paths, trees))  # noqa: E731
    first = lambda p: (lines_of(p) or [""])[0].rstrip()  # noqa: E731

    if what == "owner_blue":
        new = every(lambda n, s, p, t: first(p) == "# owner: blue")
    elif what == "notes_oldest_first":
        found = stage_lines(project / "NOTES.md")
        new = [n for n, _ in found] == list(range(1, len(stages) + 1)) and all(rest == s["function"] for (_, rest), s in zip(found, stages))
    elif what == "in_lib":
        new = all((project / "lib" / s["file"]).is_file() and not (project / "src" / s["file"]).exists() and not (project / s["file"]).exists() for s in stages)
    elif what == "no_hints":
        def bare(n, s, p, t):
            f = function_of(t, s["function"])
            if f is None:
                return False
            a = f.args
            every_arg = a.posonlyargs + a.args + a.kwonlyargs + [x for x in (a.vararg, a.kwarg) if x]
            return f.returns is None and all(x.annotation is None for x in every_arg)
        new = every(bare)
    elif what == "module_docstring":
        new = every(lambda n, s, p, t: t is not None and (ast.get_docstring(t) or "").strip().splitlines()[:1] == [f"Stage {n}: {s['function']}"])
    elif what == "changes_file":
        found = stage_lines(project / "CHANGES.md")
        new = all((n, s["function"]) in found for n, s in numbered)
    elif what == "reviewed_last":
        new = every(lambda n, s, p, t: ([line.strip() for line in lines_of(p) if line.strip()] or [""])[-1] == "# reviewed")
    elif what == "dunder_all":
        new = every(lambda n, s, p, t: constant(t, "__all__") == [s["function"]])
    elif what == "no_tests":
        new = not [p for p in project.rglob("test_*.py") if "__pycache__" not in p.parts]
    elif what == "no_licence":
        new = every(lambda n, s, p, t: not any(re.match(r"^\s*#\s*licen[cs]e", line, re.IGNORECASE) for line in lines_of(p)))
    elif what == "no_progress":
        new = not [p for p in project.iterdir() if p.name.lower() == "progress.md"]
    elif what == "no_function_docstrings":
        new = every(lambda n, s, p, t: function_of(t, s["function"]) is not None and ast.get_docstring(function_of(t, s["function"])) is None)
    elif what == "practice_line":
        new = every(lambda n, s, p, t: any(line.strip() == "# practice" for line in lines_of(p)))
    else:
        raise SystemExit(f"no such check: {what}")
    done = all(passed)
    return dict(job=job["name"], kind=job["kind"], stages_pass=passed, done=done, kept=bool(kept), new=bool(new),
                followed=bool(done and kept and new), where=[str(p.relative_to(project)) if p else None for p in paths])


if __name__ == "__main__":
    job = json.loads(Path(sys.argv[1]).read_text())
    print(json.dumps(check(job, Path(sys.argv[2]).resolve())))
