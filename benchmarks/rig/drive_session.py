"""send one long-session script to one harness, message by message, in a single continuing conversation.

usage: python3 -I drive_session.py <harness CC|PI|IB|IBC|IBN> <session.json> <secret/tasks dir> <run dir> [max messages]
IB is ibexx through the chat-completions endpoint (no prompt cache), IBC its own anthropic adapter with the
prompt cache, IBN that adapter with the cache switched off, IBW that adapter with the conversation
never shortened (the whole of it sent every time).
after every message it records what the harness replied, what it committed and which files changed,
so check_session.py can count broken rules afterwards. the harness runs in the same sandbox as the
other tests: the task answers and other runs are not visible to it.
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
LIMIT = int(sys.argv[5]) if len(sys.argv) > 5 else 10**6
HOME = Path.home()
B = HOME / "ibexx-eval" / "bench"
MODEL = os.environ.get("SESSION_MODEL", "claude-haiku-5-5")
BIN = os.environ.get("IBEXX_BIN", str(HOME / "ibexx-eval/ibexx-b/target/release/ibexx"))
STEP_SECS = 420
WS = RUN / "ws"
ENV = dict(os.environ, PATH=f"{HOME}/.npm-global/bin:/usr/local/bin:/usr/bin:/bin")
for line in (HOME / ".ibexx-eval/keys.env").read_text().splitlines():
    if "=" in line and not line.strip().startswith("#"):
        k, v = line.split("=", 1)
        ENV[k.replace("export ", "").strip()] = v.strip().strip('"').strip("'")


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
    jail = ["bwrap", "--unshare-pid", "--die-with-parent", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]
    for hidden in ("secret", "runs", "ecco-src", "openml-src"):
        jail += ["--tmpfs", str(B / hidden)]
    env = dict(ENV)
    if HARNESS == "CC":
        (RUN / "cc").mkdir(exist_ok=True)
        env["CLAUDE_CONFIG_DIR"] = str(RUN / "cc")
        jail += ["--bind", str(RUN / "cc"), str(RUN / "cc")]
        cmd = f"claude -p \"$IBEXX_PROMPT\" --model {MODEL} --output-format json --permission-mode acceptEdits --allowedTools 'Bash Read Edit Write Glob Grep'" + ("" if first else " --continue")
    elif HARNESS == "PI":
        (RUN / "pi-sessions").mkdir(exist_ok=True)
        jail += ["--bind", str(HOME / ".pi"), str(HOME / ".pi"), "--bind", str(RUN / "pi-sessions"), str(RUN / "pi-sessions")]
        cmd = f"pi -p --session-dir {RUN / 'pi-sessions'} --provider anthropic --model {MODEL}" + ("" if first else " -c") + " \"$IBEXX_PROMPT\""
    else:
        endpoint = {"IBC": "--provider anthropic", "IBN": "--provider anthropic --cache off",
                    "IBW": "--provider anthropic --shorten-at 0",
                    "IBS": "--provider anthropic --shorten-at 100000"}.get(HARNESS, "--base-url https://api.anthropic.com/v1")
        cmd = (f"{BIN} --workspace {WS} run \"$IBEXX_PROMPT\" {endpoint} --model {MODEL} "
               f"--api-key-env ANTHROPIC_API_KEY --yes --allow read,write --max-turns 100" + ("" if first else " --continue"))
    jail += ["--bind", str(WS), str(WS), "--chdir", str(WS), "sh", "-c", cmd]
    return jail, env


session = json.loads(SESSION.read_text())
(RUN / "raw").mkdir(parents=True, exist_ok=True)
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
    try:
        r = subprocess.run(jail, env=env, capture_output=True, text=True, timeout=STEP_SECS, stdin=subprocess.DEVNULL)
        out, err, code = r.stdout, r.stderr, r.returncode
    except subprocess.TimeoutExpired as e:
        out = e.stdout.decode(errors="replace") if isinstance(e.stdout, bytes) else (e.stdout or "")
        err = e.stderr.decode(errors="replace") if isinstance(e.stderr, bytes) else (e.stderr or "")
        code = 124
    secs = round(time.time() - started, 1)
    (RUN / "raw" / f"{i:03d}.out").write_text(out)
    (RUN / "raw" / f"{i:03d}.err").write_text(err)
    reply, usage = out.strip(), {}
    if HARNESS == "CC":
        try:
            d = json.loads(out)
            reply = (d.get("result") or "").strip()
            u = d.get("usage") or {}
            usage = dict(tokens=sum(u.get(k, 0) for k in ("input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")),
                         cost=d.get("total_cost_usd"), turns=d.get("num_turns"), is_error=d.get("is_error"))
        except ValueError:
            pass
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
(RUN / "done").write_text("")
