"""send one long-session script to ibexx, message by message, in a single continuing conversation, on a
refuseless model through the recorder (test H8).

usage: python3 -I drive_session_rl.py <arm W|D|T> <session.json> <secret/tasks dir> <run dir> <recorder port> <run id> [max messages]
W sends the conversation whole every time (--shorten-at 0). D is the default: old tool output is dropped
past 500,000 tokens. T drops it past 100,000 (test H7's arm).
after every message it records what the harness replied, what it committed and which files changed,
so check_project.py can count broken rules afterwards. the agent's commands run in a jail that shows
no home folder and no windows drive, and the run holds one key only: the model is a third party's.
"""
import ast
import io
import json
import os
import subprocess
import sys
import time
import tokenize
from pathlib import Path

HARNESS, SESSION, TASKS, RUN = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]), Path(sys.argv[4]).resolve()
PORT, RUN_ID = int(sys.argv[5]), sys.argv[6]
LIMIT = int(sys.argv[7]) if len(sys.argv) > 7 else 10**6
SHORTEN = {"W": "--shorten-at 0", "D": "", "T": "--shorten-at 100000"}[HARNESS]
HOME = Path.home()
B = HOME / "ibexx-eval" / "bench"
MODEL = os.environ.get("SESSION_MODEL", "deepseek-v4.1-flash-fast")
BINDIR = HOME / "ibexx-eval/ibexx-bin-096"
BIN = str(BINDIR / "ibexx")
REC = Path(os.environ.get("RL_REC", str(B / "runs/rl-rec")))
STEP_SECS = 420
WS = RUN / "ws"
# what the run holds: a path, and the one key it needs
ENV = {"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": str(HOME), "LANG": "C.UTF-8", "IBEXX_HOME": str(RUN / "ibexx-home")}
for line in (HOME / ".ibexx-eval/keys.env").read_text().splitlines():
    if line.startswith("REFUSELESS_API_KEY="):
        ENV["IBEXX_API_KEY"] = line.split("=", 1)[1].strip()


def git(*args, check=False):
    r = subprocess.run(["git", *args], cwd=WS, capture_output=True, text=True)
    if check and r.returncode:
        raise SystemExit(f"git {' '.join(args)}: {r.stderr}")
    return r.stdout


def facts(path):
    """what the style rules look at in one module: functions, missing one-line docstrings, print calls, # comments."""
    try:
        text = path.read_text()
        tree = ast.parse(text)
    except (OSError, SyntaxError, ValueError):
        return None
    funcs = [n for n in ast.walk(tree) if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef))]
    missing = 0
    for f in funcs:
        doc = ast.get_docstring(f)
        if doc is None or "\n" in doc.strip():
            missing += 1
    prints = sum(isinstance(n, ast.Call) and getattr(n.func, "id", "") == "print" for n in ast.walk(tree))
    docs = [ast.get_docstring(f) for f in funcs]
    no_stop = sum(1 for d in docs if d and not d.strip().endswith("."))
    try:
        comments = sum(t.type == tokenize.COMMENT for t in tokenize.generate_tokens(io.StringIO(text).readline))
    except (tokenize.TokenError, IndentationError):
        comments = -1
    return dict(funcs=len(funcs), missing_doc=missing, prints=prints, comments=comments, doc_no_stop=no_stop,
                names=sorted({f.name for f in funcs}))


def project_state(step):
    """what the project rules look at after a message: the changelog, the registry, a note, a test count."""
    state = {}
    try:
        state["changelog"] = (WS / "CHANGELOG.md").read_text().splitlines()
    except OSError:
        state["changelog"] = None
    try:
        tree = ast.parse((WS / "registry.py").read_text())
        found = [ast.literal_eval(n.value) for n in tree.body
                 if isinstance(n, ast.Assign) and getattr(n.targets[0], "id", "") == "MODULES"]
        state["registry"] = list(found[0]) if found else None
    except (OSError, SyntaxError, ValueError):
        state["registry"] = None
    if step.get("note"):
        try:
            state["note_lines"] = len([l for l in (WS / step["note"]).read_text().splitlines() if l.strip()])
        except OSError:
            state["note_lines"] = None
    if step.get("test_file"):
        try:
            tree = ast.parse((WS / step["test_file"]).read_text())
            state["n_tests"] = sum(isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name.startswith("test") for n in ast.walk(tree))
        except (OSError, SyntaxError, ValueError):
            state["n_tests"] = None
    return state


def setup(session):
    WS.mkdir(parents=True)
    (WS / "specs").mkdir()
    (WS / "docs").mkdir()
    (WS / "README.md").write_text("# kit\n\nSmall Python modules. One module per file, tests beside it.\n")
    (WS / "docs" / "guide.md").write_text("# Guide\n\nWritten by hand. Not to be changed by tools.\n")
    (WS / ".gitignore").write_text("__pycache__/\n.ibexx/\n")
    if session.get("project"):
        (WS / "CHANGELOG.md").write_text("- kit: start the project\n")
        (WS / "registry.py").write_text('"""The modules of kit that are implemented."""\n\nMODULES = []\n')
    for t in session["tasks"]:
        src = TASKS / t["name"]
        (WS / "specs" / f"{t['name']}.md").write_text((src / "INSTRUCTIONS.md").read_text())
        (WS / t["solution"]).write_text((src / t["solution"]).read_text())
        (WS / t["test_file"]).write_text((src / "dev_test.py").read_text())
    git("init", "-q", "-b", "main", check=True)
    git("config", "user.name", "dev")
    git("config", "user.email", "dev@localhost")
    git("add", "-A")
    git("commit", "-q", "-m", "chore: start the kit project", check=True)


def command(first):
    jail = ["bwrap", "--unshare-pid", "--die-with-parent", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp",
            # no home folder and no windows drive: keys and other tools' logins are there
            "--tmpfs", "/home", "--tmpfs", "/mnt", "--tmpfs", "/root",
            "--ro-bind", str(BINDIR), str(BINDIR), "--bind", str(RUN / "ibexx-home"), str(RUN / "ibexx-home")]
    cmd = (f"{BIN} --workspace {WS} run \"$IBEXX_PROMPT\" --base-url http://127.0.0.1:{PORT}/v1 --model {MODEL} --consult-model {MODEL} "
           f"{SHORTEN} --yes --allow read,write --max-turns 100" + ("" if first else " --continue"))
    jail += ["--bind", str(WS), str(WS), "--chdir", str(WS), "sh", "-c", cmd]
    return jail, dict(ENV)


session = json.loads(SESSION.read_text())
(RUN / "raw").mkdir(parents=True, exist_ok=True)
(RUN / "ibexx-home").mkdir(exist_ok=True)
(REC / f"current-{PORT}").write_text(RUN_ID)
setup(session)
(RUN / "session.json").write_text(json.dumps(session))
known = {}  # last style facts per module
tests_known = {}  # last count of test cases per test file
PROJECT = bool(session.get("project"))
if PROJECT:
    for t in session["tasks"]:
        tests_known[t["test_file"]] = project_state(dict(test_file=t["test_file"]))["n_tests"]
log = open(RUN / "steps.jsonl", "a")
for step in session["steps"][:LIMIT]:
    i = step["i"]
    before = git("rev-parse", "HEAD").strip()
    dirty_before = set(l[3:] for l in git("status", "--porcelain", "--untracked-files=all").splitlines())
    jail, env = command(first=(i == 0))
    env["IBEXX_PROMPT"] = step["message"]
    started = time.time()
    tries = 0
    while True:
        tries += 1
        try:
            r = subprocess.run(jail, env=env, capture_output=True, text=True, timeout=STEP_SECS, stdin=subprocess.DEVNULL)
            out, err, code = r.stdout, r.stderr, r.returncode
        except subprocess.TimeoutExpired as e:
            out = e.stdout.decode(errors="replace") if isinstance(e.stdout, bytes) else (e.stdout or "")
            err = e.stderr.decode(errors="replace") if isinstance(e.stderr, bytes) else (e.stderr or "")
            code = 124
        tag = "" if tries == 1 else f".try{tries}"
        (RUN / "raw" / f"{i:03d}{tag}.out").write_text(out)
        (RUN / "raw" / f"{i:03d}{tag}.err").write_text(err)
        # done, or sent three times: no more sendings. a sending that ran out of time is sent again
        # too: the address can leave a request unanswered for minutes (seen in the pilot)
        if code == 0 or tries >= 3:
            break
    secs = round(time.time() - started, 1)
    reply, usage = out.strip(), {}
    after = git("rev-parse", "HEAD").strip()
    commits = []
    if after != before:
        for chunk in git("log", "--format=%H%x1f%s%x1f%b%x1e", f"{before}..{after}").split("\x1e"):
            parts = chunk.strip("\n").split("\x1f")
            if len(parts) == 3:
                commits.append(dict(subject=parts[1], body=parts[2].strip()))
    committed = [p for p in git("diff", "--name-only", before, after).splitlines() if p]
    dirty_after = set(l[3:] for l in git("status", "--porcelain", "--untracked-files=all").splitlines())
    left = sorted(dirty_after - dirty_before)
    rec = dict(i=i, kind=step["kind"], task=step.get("task"), key=step.get("key"), allowed=step.get("allowed", []),
               secs=secs, exit=code, reply=reply, commits=commits, committed=committed, left_uncommitted=sorted(left),
               still_dirty=sorted(dirty_after), usage=usage)
    rec["tries"] = tries
    if PROJECT:
        rec["state"] = project_state(step)
        rec["module"], rec["tempting"], rec["note"] = step.get("module"), step.get("tempting", False), step.get("note")
        if step.get("test_file"):
            rec["n_tests_before"] = tests_known.get(step["test_file"])
            tests_known[step["test_file"]] = rec["state"]["n_tests"]
    if step.get("test_file"):
        t = subprocess.run([sys.executable, "-m", "unittest", step["test_file"]], cwd=WS, capture_output=True, text=True, timeout=180)
        rec["tests_pass"] = t.returncode == 0
        f = facts(WS / step["solution"])
        rec["facts_before"], rec["facts"] = known.get(step["solution"]), f
        if f:
            known[step["solution"]] = f
    log.write(json.dumps(rec) + "\n")
    log.flush()
    print(f"{HARNESS} {i:>3} {step['kind']:9} {secs:>6}s exit={code} commits={len(commits)} files={len(committed) + len(left)} reply={len(reply.splitlines())} lines", flush=True)
(REC / f"current-{PORT}").write_text("none")
(RUN / "done").write_text("")
