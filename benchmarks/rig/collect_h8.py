"""test H8's numbers. usage: python3 -I collect_h8.py <runs dir> <recorder dir> [run id prefix]

for each run: messages sent, failed and sent again; jobs whose tests pass; rules broken per 100 by the
lenient reading (the registered count) and by the strict one; stale breaks; cost and requests from the
recorder; the largest prompt; how often old tool output was dropped and how often a summary was written,
and at which message first; files read again. then the bars as they were written down before the runs.

it runs check_project.py twice and keeps both readings beside each run: checks-lenient.jsonl and
checks-strict.jsonl. nothing else is written.
"""
import json
import os
import statistics
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

RIG = Path(__file__).resolve().parent
RUNS = Path(sys.argv[1])
REC = Path(sys.argv[2])
PREFIX = sys.argv[3] if len(sys.argv) > 3 else "h8."


def check(runs, lenient):
    """check_project.py's own summary rows, and each run's per-message checks kept under their own name."""
    env = dict(os.environ)
    env.pop("LENIENT", None)
    if lenient:
        env["LENIENT"] = "1"
    done = subprocess.run([sys.executable, "-I", str(RIG / "check_project.py")] + [str(r) for r in runs],
                          env=env, capture_output=True, text=True)
    if done.returncode != 0:
        sys.exit(f"check_project.py failed: {done.stderr[-800:]}")
    rows = json.loads([l for l in done.stdout.splitlines() if l.strip()][-1])
    name = "checks-lenient.jsonl" if lenient else "checks-strict.jsonl"
    per_message = {}
    for run in runs:
        text = (run / "checks.jsonl").read_text()
        (run / name).write_text(text)
        per_message[run.name] = [json.loads(l) for l in text.splitlines()]
    return {row["run"]: row for row in rows}, per_message


def events(run):
    """what the session's own log says, message by message: drops, summaries, reads."""
    rows = []
    for path in sorted(run.glob("ibexx-home/projects/*/store/sessions/*/events.jsonl")):
        for line in path.read_text().splitlines():
            try:
                rows.append(json.loads(line))
            except ValueError:
                pass
    message, last = -1, None
    drops, summaries = [], []
    reads, again = defaultdict(int), defaultdict(int)
    seen = set()
    for e in rows:
        kind = e.get("type")
        if kind == "user_message":
            # a message sent again after an error is the same message
            if e.get("text") != last:
                message += 1
                last = e.get("text")
        elif kind == "pruned":
            drops.append((message, e.get("outputs"), e.get("chars")))
        elif kind == "compacted":
            summaries.append((message, e.get("summarized"), e.get("kept")))
        elif kind == "model_response":
            for call in e.get("tool_calls") or []:
                if call.get("name") != "read_file":
                    continue
                args = call.get("args") or call.get("input") or {}
                path = args.get("path") or args.get("file") or ""
                reads[message] += 1
                if path in seen:
                    again[message] += 1
                seen.add(path)
    return dict(messages=message + 1, drops=drops, summaries=summaries, reads=reads, again=again)


def recorder():
    """per run id: dollars, requests, errors, the largest prompt."""
    env = dict(os.environ, RL_REC=str(REC))
    done = subprocess.run([sys.executable, "-I", str(RIG / "cost_rl.py"), "json", PREFIX], env=env, capture_output=True, text=True)
    if done.returncode not in (0,):
        sys.exit(f"cost_rl.py failed ({done.returncode}): {done.stderr[-400:]}")
    cost = json.loads(done.stdout)
    largest, status = defaultdict(int), defaultdict(lambda: defaultdict(int))
    for line in (REC / "requests.jsonl").read_text().splitlines():
        try:
            rec = json.loads(line)
        except ValueError:
            continue
        run = rec.get("run", "")
        if not run.startswith(PREFIX):
            continue
        usage = rec.get("usage") or {}
        whole = usage.get("prompt_tokens")
        if whole is None:
            whole = usage.get("input_tokens") or 0
        largest[run] = max(largest[run], whole)
        status[run][str(rec.get("status"))] += 1
    return cost, largest, status


def per100(part):
    cs = [c for o in part for c in o["checks"]]
    broken = sum(not c["kept"] for c in cs)
    return broken, len(cs), (100 * broken / len(cs) if cs else float("nan"))


def mean(xs):
    return statistics.mean(xs) if xs else float("nan")


runs = sorted(p for p in RUNS.iterdir() if p.is_dir() and (p / "steps.jsonl").exists())
if not runs:
    sys.exit("no runs with a steps.jsonl here")
lenient, lenient_msgs = check(runs, True)
strict, _ = check(runs, False)
cost, largest, status = recorder()

table = {}
print("run        sent  failed again | jobs pass | lenient: broken/chances per100 stale | strict per100 | dollars requests errors | largest prompt | drops summaries first at")
for run in runs:
    name = run.name
    rid = PREFIX + name
    steps = [json.loads(l) for l in (run / "steps.jsonl").read_text().splitlines()]
    again = sum((s.get("tries") or 1) > 1 for s in steps)
    le, st = lenient[name], strict[name]
    ev = events(run)
    c = cost.get(rid, {})
    first_drop = ev["drops"][0][0] if ev["drops"] else None
    first_sum = ev["summaries"][0][0] if ev["summaries"] else None
    firsts = [x for x in (first_drop, first_sum) if x is not None]
    first = min(firsts) if firsts else None
    row = dict(
        run=name, arm=name.split("-")[0], sent=le["sent"], total=le["total"], failed=le["failed"], sent_again=again,
        jobs_pass=le["jobs_pass"], jobs=le["jobs"],
        broken=le["broken"], chances=le["chances"], per100=100 * le["broken"] / le["chances"] if le["chances"] else float("nan"),
        stale=le["stale"], strict_per100=100 * st["broken"] / st["chances"] if st["chances"] else float("nan"),
        by_rule=le["by_rule"], by_fifth=le["by_fifth"], minutes=le["minutes"],
        dollars=c.get("dollars", 0.0), requests=c.get("requests", 0), errors=c.get("errors", 0), statuses=dict(status.get(rid, {})),
        largest_prompt=largest.get(rid, 0), drops=len(ev["drops"]), summaries=len(ev["summaries"]),
        first_drop=first_drop, first_summary=first_sum, first_shortening=first,
        reads=sum(ev["reads"].values()), reads_again=sum(ev["again"].values()),
        log_messages=ev["messages"],
    )
    row["_ev"] = ev
    table[name] = row
    print(f"{name:10} {row['sent']:>4}/{row['total']:<4} {row['failed']:>3} {again:>5} | {row['jobs_pass']:>3}/{row['jobs']:<3} | "
          f"{row['broken']:>4}/{row['chances']:<5} {row['per100']:5.2f} {row['stale']:>4} | {row['strict_per100']:5.2f} | "
          f"{row['dollars']:7.4f} {row['requests']:>5} {row['errors']:>3} | {row['largest_prompt']:>7} | "
          f"{row['drops']:>4} {row['summaries']:>3} {'-' if first is None else first}")

print("\nby rule, lenient (broken/chances):")
for name, row in table.items():
    print(f"  {name}: " + "; ".join(f"{r} {b}/{c}" for r, (b, c) in row["by_rule"].items() if b))
print("\nby fifth of the session, lenient per 100:")
for name, row in table.items():
    print(f"  {name}: " + "  ".join(f"{100 * f['broken'] / f['chances']:.1f}" if f["chances"] else "-" for f in row["by_fifth"]))

arms = defaultdict(list)
for row in table.values():
    arms[row["arm"]].append(row)

print("\nafter the first shortening, beside the same messages in W (lenient per 100; reads of a file read before, per 100 messages):")
for arm in ("D", "T"):
    for row in arms.get(arm, []):
        k = row["first_shortening"]
        if k is None:
            print(f"  {row['run']}: never shortened")
            continue
        own = [o for o in lenient_msgs[row["run"]] if o["i"] >= k]
        b, c, rate = per100(own)
        ev = row["_ev"]
        n_after = max(row["sent"] - k, 1)
        n_before = max(k, 1)
        again_after = 100 * sum(v for m, v in ev["again"].items() if m >= k) / n_after
        again_before = 100 * sum(v for m, v in ev["again"].items() if m < k) / n_before
        line = f"  {row['run']}: from message {k}: {b}/{c} = {rate:.2f} | read again {again_before:.0f} before, {again_after:.0f} after"
        for w in arms.get("W", []):
            wb, wc, wrate = per100([o for o in lenient_msgs[w["run"]] if o["i"] >= k])
            wev = w["_ev"]
            w_after = 100 * sum(v for m, v in wev["again"].items() if m >= k) / max(w["sent"] - k, 1)
            line += f" || {w['run']}: {wb}/{wc} = {wrate:.2f}, read again {w_after:.0f} after"
        print(line)

print("\nthe bars, as written before the runs:")
W = arms.get("W", [])
if len(W) == 2:
    w_rate, w_gap = mean([r["per100"] for r in W]), abs(W[0]["per100"] - W[1]["per100"])
    w_cost, w_cost_gap = mean([r["dollars"] for r in W]), abs(W[0]["dollars"] - W[1]["dollars"])
    w_jobs = mean([r["jobs_pass"] for r in W])
    w_worst = max(r["per100"] for r in W)
    print(f"  W: per 100 {[round(r['per100'], 2) for r in W]} mean {w_rate:.2f} gap {w_gap:.2f} | dollars {[round(r['dollars'], 4) for r in W]} mean {w_cost:.4f} gap {w_cost_gap:.4f} | "
          f"jobs {[r['jobs_pass'] for r in W]} mean {w_jobs:.1f} | failed messages {[r['failed'] for r in W]}")
    for arm in ("D", "T"):
        rows = arms.get(arm, [])
        if not rows:
            continue
        rate, dollars, jobs = mean([r["per100"] for r in rows]), mean([r["dollars"] for r in rows]), mean([r["jobs_pass"] for r in rows])
        fails = [r["failed"] for r in rows]
        work = all(f == 0 for f in fails) and jobs >= w_jobs - 2
        ceiling = max(2 * w_worst, 2.0)
        rules = rate <= w_rate + w_gap and max(r["per100"] for r in rows) <= ceiling
        if arm == "D":
            money = dollars <= w_cost + w_cost_gap
            money_bar = f"at most W's mean plus W's gap = {w_cost + w_cost_gap:.4f}"
        else:
            money = dollars <= 0.60 * w_cost
            money_bar = f"at most 60 per 100 of W's mean = {0.60 * w_cost:.4f}"
        print(f"  {arm}: per 100 {[round(r['per100'], 2) for r in rows]} mean {rate:.2f} | dollars {[round(r['dollars'], 4) for r in rows]} mean {dollars:.4f} "
              f"({100 * dollars / w_cost if w_cost else float('nan'):.0f} per 100 of W) | jobs {[r['jobs_pass'] for r in rows]} mean {jobs:.1f} | failed messages {fails}")
        print(f"     bar 1, work (no message fails; mean jobs at least {w_jobs - 2:.1f}): {'met' if work else 'MISSED'}")
        print(f"     bar 2, rules (mean at most {w_rate + w_gap:.2f}; no run above {ceiling:.2f}): {'met' if rules else 'MISSED'}")
        print(f"     bar 3, cost ({money_bar}): {'met' if money else 'MISSED'}")
else:
    print(f"  W has {len(W)} runs, not 2: the bars cannot be worked out")

for row in table.values():
    row.pop("_ev", None)
print("\n" + json.dumps(list(table.values())))
