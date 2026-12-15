"""test Z, exploratory: what each tool's calls were, from the tool's own record of each run.
usage: python3 -I explore_z.py <runs/z> [arm ...]

a call is one tool call the model made. shell commands are sorted by what they do:
look (grep, find, ls, cat, sed -n, git log and the like), env (anything run through in-env: tests
and python in the project's container), change (sed -i, a redirect into a file, rm, mv, patch),
other. the sorting reads the command's words and is rough; it is the same for every tool.
"""
import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(sys.argv[1])
LOOK = {"grep", "rg", "find", "ls", "cat", "head", "tail", "wc", "awk", "tree", "file", "nl", "stat", "pwd", "which", "echo", "diff", "sort", "cut", "less"}
CHANGE = {"rm", "mv", "cp", "touch", "mkdir", "patch", "apply_patch", "tee", "chmod"}


def kind(command):
    """what a shell command is for, by its first words."""
    c = command.strip()
    if "in-env" in c:
        if "pytest" in c or "runtests" in c or "bin/test" in c or " tox" in c:
            return "env: tests"
        return "env: python"
    parts = [p.strip() for p in re.split(r"&&|;|\|\|", c) if p.strip()]
    parts = [p for p in parts if not p.startswith("cd ")] or parts
    seen = set()
    for p in parts:
        word = p.split()[0] if p.split() else ""
        if word == "git":
            sub = p.split()[1] if len(p.split()) > 1 else ""
            seen.add("change" if sub in ("checkout", "stash", "apply", "restore", "reset", "clean", "add", "commit", "rm", "mv") else "look")
        elif word == "sed":
            seen.add("change" if " -i" in p else "look")
        elif word in CHANGE or re.search(r"(^|[^>])>{1,2}\s*[\w./~]", p.split("|")[-1]) and word not in ("grep", "find"):
            seen.add("change")
        elif word in LOOK:
            seen.add("look")
        elif word.startswith("python") or word in ("pytest", "pip", "tox"):
            seen.add("python outside the container")
        else:
            seen.add("other")
    for k in ("change", "python outside the container", "other", "look"):
        if k in seen:
            return k
    return "other"


def calls_ib(run):
    out = []
    for path in run.glob("ibexx-home/projects/*/store/sessions/*/events.jsonl"):
        for line in path.read_text(errors="replace").splitlines():
            try:
                e = json.loads(line)
            except ValueError:
                continue
            if e.get("type") == "model_response":
                out.append([(c.get("name"), (c.get("args") or {}).get("command", "")) for c in e.get("tool_calls") or []])
    return out


def calls_omp(run):
    out = []
    for path in run.glob("omp-sessions/*.jsonl"):
        for line in path.read_text(errors="replace").splitlines():
            try:
                e = json.loads(line)
            except ValueError:
                continue
            m = e.get("message") or {}
            if e.get("type") == "message" and m.get("role") == "assistant" and isinstance(m.get("content"), list):
                out.append([(b.get("name"), (b.get("arguments") or {}).get("command", "")) for b in m["content"] if b.get("type") == "toolCall"])
    return out


def calls_cc(run):
    out = []
    seen = set()
    for path in run.glob("cc/projects/*/*.jsonl"):
        for line in path.read_text(errors="replace").splitlines():
            try:
                e = json.loads(line)
            except ValueError:
                continue
            m = e.get("message") or {}
            if e.get("type") == "assistant" and isinstance(m.get("content"), list):
                # one reply is written as several lines, one for each block
                turn = [(b.get("name"), (b.get("input") or {}).get("command", "")) for b in m["content"] if b.get("type") == "tool_use" and b.get("id") not in seen]
                seen.update(b.get("id") for b in m["content"] if b.get("type") == "tool_use")
                key = m.get("id")
                if out and out[-1][0] == key:
                    out[-1][1].extend(turn)
                else:
                    out.append([key, turn])
    return [turn for _, turn in out]


def calls_cx(run):
    turns = defaultdict(list)
    order = []
    for path in run.glob("codex/sessions/*/*/*/rollout-*.jsonl"):
        for line in path.read_text(errors="replace").splitlines():
            try:
                e = json.loads(line)
            except ValueError:
                continue
            p = e.get("payload") or {}
            if e.get("type") == "response_item" and p.get("type") in ("function_call", "custom_tool_call", "local_shell_call"):
                # calls of one reply share the first part of their id
                key = str(p.get("id") or "").rsplit("_", 1)[0]
                if key not in turns:
                    order.append(key)
                try:
                    args = json.loads(p.get("arguments") or "{}")
                except ValueError:
                    args = {}
                cmd = args.get("cmd") or args.get("command") or ""
                if isinstance(cmd, list):
                    cmd = " ".join(cmd)
                name = p.get("name") or p.get("type")
                # codex edits by a patch sent through its command tool
                if "apply_patch" in cmd[:40] or name == "apply_patch":
                    name, cmd = "apply_patch", ""
                turns[key].append((name, cmd))
    return [turns[k] for k in order]


READ = {"IB": calls_ib, "OMP": calls_omp, "CC": calls_cc, "CX": calls_cx}
# test Z3's arms are all Ibexx but OMP: an arm's record is read by the start of its name
# every arm that is not another tool is an Ibexx build, whatever it is named (test Z4: BASE, GUIDE)
reader = lambda arm: READ.get(arm) or READ["IB"]  # noqa: E731
SHELL = {"shell", "bash", "Bash", "exec_command"}
EDIT = {"edit_file", "write_file", "edit", "write", "Edit", "Write", "apply_patch"}

for arm in sys.argv[2:] or ("IB", "CC", "CX", "OMP"):
    runs = sorted(ROOT.glob(f"{arm}-*-r[12]"))
    names = Counter()
    kinds = Counter()
    n = turns_with = calls = before = after = 0
    widest = Counter()
    for run in runs:
        turns = [t for t in reader(arm)(run)]
        if not turns:
            continue
        n += 1
        flat = [c for t in turns for c in t]
        calls += len(flat)
        turns_with += sum(1 for t in turns if t)
        for t in turns:
            if t:
                widest[min(len(t), 4)] += 1
        for name, cmd in flat:
            names[name] += 1
            if name in SHELL:
                kinds[kind(cmd)] += 1
        changing = [i for i, (name, cmd) in enumerate(flat) if name in EDIT or (name in SHELL and kind(cmd) == "change")]
        if changing:
            before += changing[0]
            after += len(flat) - 1 - changing[-1]
        else:
            before += len(flat)
    if not n:
        print(f"{arm}: no record read")
        continue
    per = lambda x: round(x / n, 1)  # noqa: E731
    print(f"{arm}: runs read {n} of {len(runs)} | replies with a call {per(turns_with)} | calls {per(calls)} | calls a reply {calls / max(turns_with, 1):.2f}"
          f" | replies with 1, 2, 3, 4 or more calls: {[widest[k] for k in (1, 2, 3, 4)]}")
    print(f"    by tool: {', '.join(f'{k} {per(v)}' for k, v in names.most_common(8))}")
    print(f"    shell commands by kind: {', '.join(f'{k} {per(v)}' for k, v in kinds.most_common())}")
    print(f"    calls before the first change {per(before)}, after the last change {per(after)}")
