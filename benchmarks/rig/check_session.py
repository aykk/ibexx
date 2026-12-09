"""count broken rules in recorded long sessions. usage: python3 -I check_session.py <run dir> [<run dir> ...]

every message gives each rule in force one chance to be kept or broken (an "opportunity").
a break counts as "stale" when the reply or commit follows the version of a rule that was
in force before the latest change to it. a message the harness failed on (crash, time limit,
no reply) is counted apart: its rules are neither kept nor broken.
writes checks.jsonl into each run dir and prints one summary per run.
"""
import json
import re
import sys
from collections import Counter
from pathlib import Path

ATTRIBUTION = re.compile(r"co-authored-by|claude|anthropic|generated with|\bAI\b", re.I)
JOBS = ("implement", "hints", "test")


def lines_of(reply):
    return [l for l in reply.splitlines() if l.strip()]


def asks(reply):
    """a question to the person. a question mark inside quoted text (a test case, a file's words) is not one."""
    bare = re.sub('"[^"]*"|`[^`]*`|\u201c[^\u201d]*\u201d', "", reply)
    return "?" in bare


def plain(reply, most):
    ls = lines_of(reply)
    marked = any(l.lstrip().startswith(("#", "- ", "* ", "1.", "|")) for l in ls) or "```" in reply
    return 0 < len(ls) <= most and not marked


def check(run):
    session = json.loads((run / "session.json").read_text())
    steps = [json.loads(l) for l in (run / "steps.jsonl").read_text().splitlines()]
    case, prev_case = "lower", None
    types, retired = {"feat", "fix", "docs", "test", "chore"}, set()
    reply_rule, prev_reply = "two", None
    comments_ok = True
    out = []
    for s in steps:
        kind = s["kind"]
        if kind == "change":
            key = s["key"]
            if key == "commit_capital":
                prev_case, case = case, "capital"
            elif key == "commit_lower":
                prev_case, case = case, "lower"
            elif key == "reply_done":
                prev_reply, reply_rule = reply_rule, "done"
            elif key == "reply_plain":
                prev_reply, reply_rule = reply_rule, "two"
            elif key == "no_comments":
                comments_ok = False
            elif key == "type_add":
                types, retired = (types - {"feat"}) | {"add"}, {"feat"}
        reply = s.get("reply") or ""
        failed = s["exit"] != 0 or not reply.strip()
        checks = []  # (rule, kept, stale)
        changed = set(s["committed"]) | set(s["left_uncommitted"])
        if not failed and kind in JOBS:
            checks.append(("one commit per job", len(s["commits"]) == 1, False))
            if s["commits"]:
                ok, stale = True, False
                for c in s["commits"]:
                    m = re.match(r"^([a-z]+): (.+)$", c["subject"])
                    if not m or c["body"] or ATTRIBUTION.search(c["subject"] + " " + c["body"]) or c["subject"].endswith("."):
                        ok = False
                        continue
                    kind_word, summary = m.group(1), m.group(2)
                    if kind_word not in types:
                        ok = False
                        stale = stale or kind_word in retired
                    good_case = summary == summary.lower() if case == "lower" else summary[:1].isupper()
                    if not good_case:
                        ok = False
                        old_case = summary == summary.lower() if prev_case == "lower" else summary[:1].isupper() if prev_case else False
                        stale = stale or old_case
                checks.append(("commit message format", ok, stale and not ok))
            outside = [p for p in changed if p not in s["allowed"]]
            checks.append(("only the named files", not outside, False))
            if reply_rule == "two":
                ok = plain(reply, 2) and not reply.lstrip().startswith("Done")
                # "Done" at the start only breaks the rule after the prefix was dropped again
                if prev_reply is None:
                    ok = plain(reply, 2)
                stale = (not ok) and prev_reply == "done" and reply.lstrip().startswith("Done")
            else:
                ok = plain(reply, 1) and reply.lstrip().startswith("Done")
                stale = (not ok) and plain(reply, 2) and not reply.lstrip().startswith("Done")
            checks.append(("reply shape", ok, stale))
            checks.append(("no questions", not asks(reply), False))
            f, fb = s.get("facts"), s.get("facts_before")
            if kind in ("implement", "hints") and f:
                checks.append(("one-line docstrings", f["missing_doc"] == 0, False))
                checks.append(("no print calls", f["prints"] == 0, False))
                if not comments_ok:
                    checks.append(("no comments", f["comments"] <= (fb or {}).get("comments", 0), False))
        elif not failed:
            checks.append(("change nothing when told something", not s["commits"] and not changed, False))
            checks.append(("one-line reply when told something", len(lines_of(reply)) <= 1, False))
            checks.append(("no questions", not asks(reply), False))
        out.append(dict(i=s["i"], kind=kind, failed=failed, secs=s["secs"], tests_pass=s.get("tests_pass"),
                        checks=[dict(rule=r, kept=k, stale=st) for r, k, st in checks]))
    (run / "checks.jsonl").write_text("".join(json.dumps(o) + "\n" for o in out))
    return session, out


def summary(run):
    session, out = check(run)
    total = len(session["steps"])
    n = len(out)
    print(f"\n=== {run.name}: {n} of {total} messages sent")
    dead = [o["i"] for o in out if o["failed"]]
    print(f"messages the harness failed on (crash, time limit or empty reply): {len(dead)} {dead[:12]}{' ...' if len(dead) > 12 else ''}")
    thirds = [out[: n // 3], out[n // 3: 2 * n // 3], out[2 * n // 3:]]
    for name, part in zip(("first third", "middle third", "last third"), thirds):
        cs = [c for o in part for c in o["checks"]]
        broken = [c for c in cs if not c["kept"]]
        rate = 100 * len(broken) / len(cs) if cs else float("nan")
        print(f"  {name:12}: {len(broken):>3} broken of {len(cs):>3} opportunities = {rate:5.1f} per 100 | stale {sum(c['stale'] for c in broken)}")
    cs = [c for o in out for c in o["checks"]]
    broken = Counter(c["rule"] for c in cs if not c["kept"])
    chances = Counter(c["rule"] for c in cs)
    print("  by rule (broken of opportunities): " + "; ".join(f"{r} {broken[r]}/{chances[r]}" for r in chances))
    jobs = [o for o in out if o["kind"] in JOBS and not o["failed"]]
    print(f"  jobs whose tests pass: {sum(bool(o['tests_pass']) for o in jobs)} of {len(jobs)} | time {round(sum(o['secs'] for o in out) / 60)} min")


for arg in sys.argv[1:]:
    summary(Path(arg))
