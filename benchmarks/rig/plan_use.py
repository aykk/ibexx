"""test P: how the plan tool was used in a session, what it cost by direct count, and what the status showed.

usage: IBEXX_BIN=<binary with the plan tool> python3 -I plan_use.py <run dir> [<run dir> ...]

the direct count has three parts:
  alone    replies whose only call is set_plan. each is a whole extra request, priced exactly (measured).
  beside   the output tokens of a plan sent beside other calls, taken as the plan's share of the characters
           of that reply's text and call arguments (estimate: reasoning tokens are spread the same way).
  reread   those calls read again in every later request at the cache-read price (estimate, from the same token guess).
the status after each message comes from the binary itself: the log cut at the end of that message, read by
`ibexx log --plan`, so there is one reducer and not a second one written here.
"""
import glob
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

PROMPT, READ, WRITE, OUTPUT = 0.10, 0.01, 0.125, 0.50
LONG = 100_000
BIN = os.environ["IBEXX_BIN"]


def price(u):
    p, r, w, o = u["input_tokens"], u.get("cache_read_tokens", 0), u.get("cache_write_tokens", 0), u["output_tokens"]
    rate = 5 if p > LONG else 1
    return rate * ((p - r - w) * PROMPT + r * READ + w * WRITE + o * OUTPUT) / 1e6, rate


def assumed(line):
    """a tick the agent never gave. the note's wording changed after the binary of the test was built."""
    return "taken as done" in line or line.endswith("(assumed)")


def status_after(lines, upto):
    """what `ibexx log --plan` says for the log's first `upto` lines."""
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp) / ".ibexx" / "sessions" / "s"
        d.mkdir(parents=True)
        (d / "events.jsonl").write_text("".join(lines[:upto]), encoding="utf-8")
        r = subprocess.run([BIN, "--workspace", tmp, "log", "--plan", "--session", "s"], capture_output=True, text=True)
        return r.stdout.splitlines()


def use(run):
    path = sorted(glob.glob(str(run / "ws/.ibexx/sessions/*/events.jsonl")))
    assert len(path) == 1, path
    lines = open(path[0], encoding="utf-8").readlines()
    events = [json.loads(l) for l in lines]
    events = [e.get("event", e) for e in events]
    checks = {}
    for l in open(run / "checks.jsonl", encoding="utf-8"):
        c = json.loads(l)
        checks[c["i"]] = c

    replies = [(n, e) for n, e in enumerate(events) if e.get("type") == "model_response"]
    total = sum(price(e["usage"])[0] for _, e in replies)
    rates = [price(e["usage"])[1] for _, e in replies]

    calls = alone = 0
    alone_dollars = beside_dollars = reread_dollars = 0.0
    plan_chars = 0
    for k, (n, e) in enumerate(replies):
        plans = [c for c in e.get("tool_calls", []) if c["name"] == "set_plan"]
        if not plans:
            continue
        calls += len(plans)
        others = [c for c in e["tool_calls"] if c["name"] != "set_plan"]
        mine = sum(len(json.dumps(c["args"])) for c in plans)
        plan_chars += mine
        everything = mine + sum(len(json.dumps(c["args"])) for c in others) + len(e.get("text") or "")
        dollars, rate = price(e["usage"])
        tokens = e["usage"]["output_tokens"] * mine / everything
        if not others:
            alone += 1
            alone_dollars += dollars
        else:
            beside_dollars += rate * tokens * OUTPUT / 1e6
        reread_dollars += tokens * READ / 1e6 * sum(rates[k + 1:])

    # the status at the end of every message
    messages, start, i = [], None, -1
    for n, e in enumerate(events):
        # the first message of a session is its task; the later ones are messages
        if e.get("type") in ("session_start", "user_message"):
            i += 1
            start = n
        if e.get("type") == "session_end" and start is not None:
            sent = any(c["name"] == "set_plan" for x in events[start:n] if x.get("type") == "model_response" for c in x.get("tool_calls", []))
            shown = status_after(lines, n + 1)
            none = not shown or shown[0].startswith("The agent set no plan")
            steps = [] if none else [l for l in shown[1:] if l[:1] == "["]
            messages.append(dict(
                i=i, kind=checks.get(i, {}).get("kind"), tests_pass=checks.get(i, {}).get("tests_pass"),
                plan_sent=sent, shown=not none,
                done=sum(l.startswith("[x]") and not assumed(l) for l in steps),
                taken_as_done=sum(l.startswith("[x]") and assumed(l) for l in steps),
                doubted=sum(l.startswith("[!]") for l in steps),
                in_hand=sum(l.startswith("[>]") for l in steps),
                left=sum(l.startswith("[ ]") for l in steps)))
            start = None

    jobs = [m for m in messages if m["tests_pass"] is not None]
    planned = [m for m in jobs if m["plan_sent"]]
    clean = [m for m in planned if m["shown"] and not (m["doubted"] or m["in_hand"] or m["left"])]
    ticked_but_failing = [m["i"] for m in clean if not m["tests_pass"]]
    leftover = [m["i"] for m in messages if m["shown"] and not m["plan_sent"]]
    direct = alone_dollars + beside_dollars + reread_dollars
    print(f"=== {run.name}: {len(replies)} replies, ${total:.3f}")
    print(f"  set_plan calls {calls} in {sum(m['plan_sent'] for m in messages)} of {len(messages)} messages ({len(planned)} of {len(jobs)} jobs), {plan_chars:,} characters of plan")
    print(f"  direct count: alone {alone} replies ${alone_dollars:.4f} (measured) + beside ${beside_dollars:.4f} + reread ${reread_dollars:.4f} (estimates) = ${direct:.4f}, {100 * direct / total:.1f} per 100 of the session")
    print(f"  status at the end of a job with a plan: {len(clean)} of {len(planned)} show every step done and none doubted; "
          f"doubted steps in {sum(bool(m['doubted']) for m in planned)}, steps left or in hand in {sum(bool(m['left'] or m['in_hand']) for m in planned)}")
    print(f"  a clean status on a job whose tests fail: {ticked_but_failing} | jobs whose tests fail: {[m['i'] for m in jobs if not m['tests_pass']]}")
    print(f"  a plan left over from an earlier message shown at the end of messages: {leftover}")
    return dict(run=run.name, replies=len(replies), dollars=round(total, 4), plan_calls=calls, jobs=len(jobs), jobs_with_plan=len(planned),
                alone=alone, alone_dollars=round(alone_dollars, 4), beside_dollars=round(beside_dollars, 4), reread_dollars=round(reread_dollars, 4),
                direct_share=round(100 * direct / total, 2), clean=len(clean), ticked_but_failing=ticked_but_failing, leftover=leftover, messages=messages)


rows = [use(Path(a)) for a in sys.argv[1:]]
print(json.dumps(rows))
