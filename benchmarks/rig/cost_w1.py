"""test W1: what each lookup cost at list price, from its own log. reads only.
usage: python -I cost_w1.py <w1 dir> <pass>=<model>[+<web model>] ...
every request of the run is counted: the conversation's on its model, the side requests of the web
tools on the web model, and 1 cent a search on top (Anthropic's price page, taken from them)."""
import glob
import json
import sys
from pathlib import Path

# dollars per million tokens: prompt, cache read, cache write (5 minutes), output. list prices.
PRICES = {
    "claude-haiku-5-5": (0.10, 0.01, 0.125, 0.50),
    "claude-opus-5-5": (4.00, 0.20, 5.00, 20.00),
}
LONG = {"claude-haiku-5-5": 100_000}  # a prompt over this costs five times as much
SEARCH = 0.01


def dollars(model, usage):
    prompt, read, write, out = PRICES[model]
    r, w = usage.get("cache_read_tokens", 0), usage.get("cache_write_tokens", 0)
    rest = usage["input_tokens"] - r - w
    times = 5 if usage["input_tokens"] > LONG.get(model, 10**12) else 1
    return times * (rest * prompt + r * read + w * write + usage["output_tokens"] * out) / 1e6


root = Path(sys.argv[1])
for spec in sys.argv[2:]:
    name, models = spec.split("=")
    model, _, web = models.partition("+")
    web = web or model
    costs = []
    print(f"=== pass {name}: conversation on {model}, lookups on {web}")
    for q in range(1, int(__import__('os').environ.get('LOOKUPS', '10')) + 1):
        logs = glob.glob(str(root / name / f"q{q}" / ".ibexx/sessions/*/events.jsonl"))
        if not logs:
            print(f"  q{q:<2} NO LOG")
            continue
        events = [json.loads(line) for line in open(logs[0], encoding="utf-8")]
        main = side = searches = calls = 0.0
        main_tokens = side_tokens = 0
        tools = []
        for e in events:
            if e["type"] == "model_response":
                main += dollars(model, e["usage"])
                main_tokens += e["usage"]["input_tokens"] + e["usage"]["output_tokens"]
            elif e["type"] == "tool_spent":
                side += dollars(web, e["usage"])
                side_tokens += e["usage"]["input_tokens"] + e["usage"]["output_tokens"]
                searches += e.get("searches", 0)
            elif e["type"] == "tool_result":
                calls += 1
                tools.append(e["tool"] + ("" if e["ok"] else "(failed)"))
        total = main + side + searches * SEARCH
        costs.append(total)
        print(
            f"  q{q:<2} ${total:.4f} = conversation ${main:.4f} ({main_tokens:,} tok) + lookups ${side:.4f} "
            f"({side_tokens:,} tok) + {int(searches)} search(es) ${searches * SEARCH:.2f} | {', '.join(tools)}"
        )
    if costs:
        print(f"  mean ${sum(costs) / len(costs):.4f} | least ${min(costs):.4f} | most ${max(costs):.4f} | all ten ${sum(costs):.3f}")
