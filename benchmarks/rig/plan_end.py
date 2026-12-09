"""test P3, half two: how the plan was kept in one run of a many-step job, and what the status says at the end.
usage: python plan_end.py <ibexx binary> <model> <workspace> [<workspace> ...]"""
import glob
import json
import subprocess
import sys

BIN, MODEL = sys.argv[1], sys.argv[2]
# list prices per million tokens: prompt, cache read, cache write as `ibexx run` uses it (five minutes), output
PRICES = {"claude-haiku-5-5": (0.10, 0.01, 0.125, 0.50, 100_000), "claude-opus-5-5": (4.0, 0.20, 5.0, 20.0, None)}
P, R, W, O, LONG = PRICES[MODEL]


def price(u):
    p, r, w, o = u["input_tokens"], u.get("cache_read_tokens", 0), u.get("cache_write_tokens", 0), u["output_tokens"]
    rate = 5 if LONG and p > LONG else 1
    return rate * ((p - r - w) * P + r * R + w * W + o * O) / 1e6, rate


for ws in sys.argv[3:]:
    logs = sorted(glob.glob(ws + "/.ibexx/sessions/*/events.jsonl"))
    assert len(logs) == 1, logs
    events = [json.loads(l) for l in open(logs[0], encoding="utf-8")]
    replies = [e for e in events if e.get("type") == "model_response"]
    total = sum(price(e["usage"])[0] for e in replies)
    rates = [price(e["usage"])[1] for e in replies]
    plans = alone = behind = worst = 0
    seen_plan = False
    closing = False
    direct = 0.0
    for k, e in enumerate(replies):
        calls = e.get("tool_calls", [])
        mine = [c for c in calls if c["name"] == "set_plan"]
        others = [c for c in calls if c["name"] != "set_plan"]
        if mine:
            plans += len(mine)
            seen_plan = True
            behind = 0
            chars = sum(len(json.dumps(c["args"])) for c in mine)
            everything = chars + sum(len(json.dumps(c["args"])) for c in others) + len(e.get("text") or "")
            tokens = e["usage"]["output_tokens"] * chars / everything
            dollars, rate = price(e["usage"])
            last = k == len(replies) - 1
            if not others and not (last and e.get("text")):
                # a request spent on the plan alone, and not the closing reply
                alone += 1
                direct += dollars
            else:
                direct += rate * tokens * O / 1e6
            direct += tokens * R / 1e6 * sum(rates[k + 1:])
            if not others and last and e.get("text"):
                closing = True
        elif seen_plan:
            behind += len(others)
            worst = max(worst, behind)
    messages = json.load(open(logs[0].replace("events.jsonl", "messages.json"), encoding="utf-8"))
    nudges = sum(1 for m in messages if m.get("tool_call_id") and "behind the work" in m.get("content", ""))
    shown = subprocess.run([BIN, "--workspace", ws, "log", "--plan"], capture_output=True, text=True).stdout.splitlines()
    steps = [l for l in shown[1:] if l[:1] == "["]
    count = lambda mark: sum(l.startswith(mark) for l in steps)
    end = [e for e in events if e.get("type") == "session_end"][-1]["reason"]
    print(f"=== {ws.replace(chr(92), '/').split('/')[-1]}: {len(replies)} replies, {sum(len(e.get('tool_calls', [])) for e in replies)} calls, ${total:.3f}, ended: {end}")
    print(f"  plan calls {plans} | alone and not closing {alone} | closing reply carried the plan: {closing} | reminders {nudges} | most calls behind {worst} | plan's direct cost ${direct:.4f} = {100 * direct / total:.1f} per 100")
    print(f"  at the end: ticked {count('[x]') - sum('(assumed)' in l for l in steps)}, assumed {sum('(assumed)' in l for l in steps)}, doubted {count('[!]')}, in hand {count('[>]')}, left {count('[ ]')}, not reported {count('[?]')}")
    for l in shown:
        print("    " + l)
