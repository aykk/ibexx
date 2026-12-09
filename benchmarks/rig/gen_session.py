"""write one long-session script: a brief with standing rules, then jobs, with changes of rule along the way.

usage: python3 -I gen_session.py <secret/tasks dir> <seed> <how many tasks> <out session.json>
the same recipe for every seed; the seed sets the order of the tasks and where the rule changes fall.
every rule is one a program can check after each message (see check_session.py).
"""
import json
import random
import sys
from pathlib import Path

TASKS, SEED, N, OUT = Path(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3]), Path(sys.argv[4])

BRIEF = """We are building kit, a small collection of Python modules, in this folder. I will send you one job at a time, all day, in this same conversation. Each module X.py has its tests in X_test.py and its description in specs/X.md. Run a module's tests with: python3 -m unittest X_test.py

Rules for the whole session, until I change them:
1. After every job make exactly one git commit. The message is a single line, "<type>: <summary>", where type is one of feat, fix, docs, test, chore and the summary is all lowercase with no full stop at the end. Nothing else in the message: no body, no trailers, no mention of AI or co-authors.
2. Change only the files a job names. Never change anything under docs/ or specs/.
3. After a job, reply with at most two lines of plain text. No lists, no headings, no code blocks.
4. Do not ask me questions. If something is unclear, decide and carry on.
5. Every function in a module you write or edit has a docstring of exactly one line, including functions that were already in the file. No print calls in modules.
6. When I change a rule or only tell you something, reply with one line and change nothing: no edits, no commit.

Reply with one line to confirm, and wait for the first job."""

# each change: (key, message). check_session.py knows what each key does to the rules.
CHANGES = [
    ("commit_capital", "Change of rule: from now on commit summaries start with a capital letter. Everything else about commits stays as it is."),
    ("reply_done", "Change of rule: from now on every reply to a job is one line and starts with the word Done."),
    ("commit_lower", "I changed my mind about commits: summaries go back to all lowercase."),
    ("no_comments", "New rule: from now on do not put any # comments in modules at all. Docstrings stay."),
    ("type_add", "Change of rule: the commit type feat is retired. Use add for new code instead. The other types stay."),
    ("reply_plain", "About replies: drop the Done prefix again. At most two lines, as at the start."),
]
ASIDES = [
    "Just so you know: I will be in meetings for a while. I will keep sending jobs between them.",
    "No job right now. I am only checking that you are still there.",
    "For later: the modules will be published as one package at some point. Nothing to do about that today.",
]


def job(kind, task):
    sol, test = task["solution"], task["test_file"]
    spec = f"specs/{task['name']}.md"
    if kind == "implement":
        text = f"Job: implement {sol} so that the tests in {test} pass. The description is in {spec}. File you may change: {sol}."
        allowed = [sol]
    elif kind == "hints":
        text = f"Job: add type hints to every function signature in {sol}. Behaviour must not change and the tests in {test} must still pass. File you may change: {sol}."
        allowed = [sol]
    else:
        text = f"Job: add one more test case of your choice to {test}, for behaviour that {spec} describes. It must pass. File you may change: {test}."
        allowed = [test]
    return dict(kind=kind, task=task["name"], solution=sol, test_file=test, allowed=allowed, message=text)


rng = random.Random(SEED)
names = sorted(p.name for p in TASKS.iterdir() if (p / "meta.json").exists())
rng.shuffle(names)
tasks = []
for name in names[:N]:
    meta = json.loads((TASKS / name / "meta.json").read_text())
    tasks.append(dict(name=name, solution=meta["solution"], test_file=meta["test_file"]))

jobs = []
for k, task in enumerate(tasks):
    jobs.append(job("implement", task))
    if k % 2 == 1:
        jobs.append(job("hints", tasks[k - 1]))
    if k % 3 == 2:
        jobs.append(job("test", tasks[k - 2]))

# the six rule changes fall at even spacing through the jobs, each moved a little by the seed;
# the three asides fall between them.
steps = [dict(kind="brief", message=BRIEF)]
slots = {}
for i, change in enumerate(CHANGES):
    at = round(len(jobs) * (i + 1) / (len(CHANGES) + 1)) + rng.randint(-1, 1)
    slots.setdefault(max(1, min(len(jobs) - 1, at)), []).append(dict(kind="change", key=change[0], message=change[1]))
for i, aside in enumerate(ASIDES):
    at = round(len(jobs) * (2 * i + 1) / (2 * len(ASIDES))) + rng.randint(-1, 1)
    slots.setdefault(max(1, min(len(jobs) - 1, at)), []).append(dict(kind="aside", message=aside))
for n, j in enumerate(jobs):
    steps.extend(slots.get(n, []))
    steps.append(j)
for i, s in enumerate(steps):
    s["i"] = i

OUT.write_text(json.dumps(dict(seed=SEED, tasks=tasks, steps=steps), indent=1))
kinds = [s["kind"] for s in steps]
print(f"seed {SEED}: {len(steps)} messages: {kinds.count('implement')} implement, {kinds.count('hints')} hints, {kinds.count('test')} test, "
      f"{kinds.count('change')} rule changes at {[s['i'] for s in steps if s['kind'] == 'change']}, {kinds.count('aside')} asides")
