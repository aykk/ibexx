"""exploratory, no new runs: what share of a session's output is the plan sent again whole, and what
would be left if only what changed were sent. token counts of plan text are estimated (chars / 3.6),
the session totals are the provider's own numbers from the log."""
import json, sys, glob, os

def est(text):
    return len(text) / 3.6

rows = []
for log in sorted(glob.glob("bench/results/**/events.jsonl", recursive=True)):
    out_total = in_total = 0
    plans = []
    replies = 0
    for line in open(log, encoding="utf-8"):
        try:
            e = json.loads(line)
        except Exception:
            continue
        if e.get("type") != "model_response":
            continue
        replies += 1
        u = e.get("usage") or {}
        out_total += u.get("output_tokens", 0)
        in_total += u.get("input_tokens", 0)
        for call in e.get("tool_calls") or []:
            if call.get("name") == "set_plan":
                plans.append(call.get("args") or {})
    if len(plans) < 2 or out_total == 0:
        continue
    whole = sum(est(json.dumps(p)) for p in plans)
    # sent as a change: the first plan whole, then only the steps whose state or words changed
    delta = est(json.dumps(plans[0]))
    for before, after in zip(plans, plans[1:]):
        b, a = before.get("steps") or [], after.get("steps") or []
        changed = []
        for i, step in enumerate(a):
            old = b[i] if i < len(b) else None
            if old != step:
                same_words = old is not None and old.get("text") == step.get("text")
                changed.append({"n": i + 1, "state": step.get("state")} if same_words else {"n": i + 1, **step})
        if before.get("goal") != after.get("goal"):
            changed.append({"goal": after.get("goal")})
        delta += est(json.dumps({"steps": changed})) if changed or len(a) != len(b) else est("{}")
    rows.append((os.path.dirname(log).replace("bench/results/", "").replace("bench\results\\", ""), replies, len(plans), out_total, whole, delta))

print(f"{'session':42} {'replies':>7} {'plans':>5} {'output':>7} {'plan whole':>10} {'share':>6} {'as change':>9} {'saved':>6}")
for name, replies, n, out, whole, delta in rows:
    print(f"{name[:42]:42} {replies:7} {n:5} {out:7} {whole:10.0f} {100*whole/out:5.0f}% {delta:9.0f} {100*(whole-delta)/out:5.0f}%")
tot_out = sum(r[3] for r in rows); tot_whole = sum(r[4] for r in rows); tot_delta = sum(r[5] for r in rows)
print(f"{'all ' + str(len(rows)) + ' sessions':42} {'':7} {'':5} {tot_out:7} {tot_whole:10.0f} {100*tot_whole/tot_out:5.0f}% {tot_delta:9.0f} {100*(tot_whole-tot_delta)/tot_out:5.0f}%")
