"""test F: pick the tasks, by rule, from the history of each project. nothing is run.
usage: python -I pick_f.py <dev folder> <out tasks.json> <per repo> [show]

a task is a real commit: the agent is given what the commit's message says was done, at the
commit's parent, and has to name the source files the change is in. the answer is the source
files the commit changed.

the rule, the newest commit first, along the first parents of the project's main branch:
- not a merge; its subject does not begin with merge, revert, bump, wip, release or version
- it changes at most 12 files, and 1 to 3 of them are source files of a language the code map
  reads, not tests, each one there before the commit (changed, not added, moved or removed)
- its message, without sign-off lines and a trailing "(#123)", is 40 characters or more
- its message does not hold the name, with its ending, of a file it is the answer for, nor its path
the first <per repo> such commits of a project are its tasks; the next one of the first project
listed is the trial task, which is not counted.
"""
import json
import re
import subprocess
import sys
from pathlib import Path

DEV = Path(sys.argv[1])
OUT = Path(sys.argv[2])
PER = int(sys.argv[3])
SHOW = len(sys.argv) > 4

# project, the branch read, and a branch whose commits are someone else's (the public kit a
# project was started from): those are left out
PROJECTS = [
    ("ibexx", "origin/main", None),
    ("project-b", "origin/main", None),
    ("project-c", "origin/main", None),
    # its main branch holds the public kit alone; the team works on this one
    ("project-d", "origin/work", "the-public-kit"),
]
SOURCE = {"rs", "py", "js", "jsx", "ts", "tsx", "go", "java", "c", "h", "cc", "cpp", "hpp", "cs", "rb", "php"}
TEST = re.compile(r"(^|/)(tests?|__tests__|spec|specs|e2e|fixtures)(/|$)|(^|/)test_[^/]*$|_test\.[a-z]+$|\.test\.[a-z]+$|\.spec\.[a-z]+$", re.I)
SKIP = re.compile(r"^(merge|revert|bump|wip|release|version)\b", re.I)


def git(repo, *args):
    out = subprocess.run(["git", "-C", str(repo), *args], capture_output=True)
    if out.returncode != 0:
        raise SystemExit(f"git {' '.join(args)} in {repo}: {out.stderr.decode(errors='replace')[:300]}")
    return out.stdout.decode("utf-8", errors="replace")


def message_of(raw):
    lines = [line for line in raw.splitlines() if not re.match(r"^(co-authored-by|signed-off-by|claude-session):", line.strip(), re.I)]
    text = "\n".join(lines).strip()
    first, _, rest = text.partition("\n")
    first = re.sub(r"\s*\(#\d+\)\s*$", "", first)
    text = (first + ("\n" + rest if rest.strip() else "")).strip()
    return text[:1500]


tasks = []
trial = None
for name, ref, others in PROJECTS:
    repo = DEV / name
    span = [ref] if others is None else [ref, "--not", others]
    try:
        shas = git(repo, "rev-list", "--first-parent", "--no-merges", *span).split()
    except SystemExit:
        if others is None:
            raise
        # the other branch is not here: every commit of the branch is read
        shas = git(repo, "rev-list", "--first-parent", "--no-merges", ref).split()
    head = git(repo, "rev-parse", ref).strip()
    picked = 0
    looked = 0
    for sha in shas:
        looked += 1
        raw = git(repo, "show", "-s", "--format=%B", sha)
        text = message_of(raw)
        subject = text.partition("\n")[0]
        if SKIP.match(subject) or len(text) < 40:
            continue
        changed = [line.split("\t") for line in git(repo, "show", "--name-status", "--format=", "--no-renames", sha).splitlines() if line.strip()]
        if not changed or len(changed) > 12:
            continue
        gold, ok = [], True
        for status, path in ((c[0], c[-1]) for c in changed):
            ending = path.rsplit(".", 1)[-1].lower() if "." in path.rsplit("/", 1)[-1] else ""
            if ending in SOURCE and not TEST.search(path):
                if status != "M":
                    ok = False
                    break
                gold.append(path)
        if not ok or not 1 <= len(gold) <= 3:
            continue
        lower = text.lower()
        if any(path.lower() in lower or path.rsplit("/", 1)[-1].lower() in lower for path in gold):
            continue
        parent = git(repo, "rev-parse", sha + "^").strip()
        task = {"id": f"{name}-{sha[:10]}", "repo": name, "ref": ref, "ref_sha": head, "commit": sha, "parent": parent, "gold": sorted(gold),
                "files_changed": len(changed), "message": text}
        if picked < PER:
            tasks.append(task)
            picked += 1
        elif trial is None and name == PROJECTS[0][0]:
            trial = task
            break
        else:
            break
    print(f"{name}: {picked} tasks from {looked} commits looked at, of {len(shas)} on {ref}" + (f" not on {others}" if others else ""))

OUT.parent.mkdir(parents=True, exist_ok=True)
OUT.write_text(json.dumps({"tasks": tasks, "trial": trial}, indent=1), encoding="utf-8")
print(f"{len(tasks)} tasks, trial: {trial['id'] if trial else None}")
if SHOW:
    for t in tasks + ([trial] if trial else []):
        print(f"- {t['id']} gold {t['gold']} | {t['message'].partition(chr(10))[0][:110]}")
