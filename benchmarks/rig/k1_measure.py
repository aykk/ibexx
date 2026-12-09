"""test K1: for each run, how full the conversation got, what was used and what it cost, and the
reply for scoring by hand. reads only.
usage: python -I k1_measure.py <k1 dir> <arm>=<conversation model> ... [--replies]
a consult agent's requests are priced at the model its record names, else the conversation's."""
import glob
import json
import sys
from pathlib import Path

PRICES = {  # dollars per million tokens: prompt, cache read, cache write (5 minutes), output
    "claude-haiku-5-5": (0.10, 0.01, 0.125, 0.50),
    "claude-opus-5-5": (4.00, 0.20, 5.00, 20.00),
}


def dollars(model, usage):
    prompt, read, write, out = PRICES[model]
    r, w = usage.get("cache_read_tokens", 0), usage.get("cache_write_tokens", 0)
    rest = usage["input_tokens"] - r - w
    return (rest * prompt + r * read + w * write + usage["output_tokens"] * out) / 1e6


def text(path):
    raw = path.read_bytes()
    wide = raw[:2] in (bytes([0xFF, 0xFE]), bytes([0xFE, 0xFF]))
    return raw.decode("utf-16") if wide else raw.decode("utf-8-sig", errors="replace")


root = Path(sys.argv[1])
show = "--replies" in sys.argv
for spec in [a for a in sys.argv[2:] if "=" in a]:
    arm, model = spec.split("=")
    print(f"=== arm {arm}: {text(root / arm / 'arm.txt').strip()[:140]}")
    largest, costs = [], []
    for q in range(1, 9):
        logs = glob.glob(str(root / arm / f"q{q}" / ".ibexx/sessions/*/events.jsonl"))
        if not logs:
            print(f"  q{q} NO LOG")
            continue
        events = [json.loads(line) for line in open(logs[0], encoding="utf-8")]
        prompts = [e["usage"]["input_tokens"] for e in events if e["type"] == "model_response"]
        main = sum(dollars(model, e["usage"]) for e in events if e["type"] == "model_response")
        main_tokens = sum(e["usage"]["input_tokens"] + e["usage"]["output_tokens"] for e in events if e["type"] == "model_response")
        side = side_tokens = 0
        consults = 0
        for e in events:
            if e["type"] == "tool_spent":
                side += dollars(e.get("model") or model, e["usage"])
                side_tokens += e["usage"]["input_tokens"] + e["usage"]["output_tokens"]
                consults += e["tool"] == "consult"
        tools = [e["tool"] for e in events if e["type"] == "tool_result"]
        largest.append(max(prompts))
        costs.append(main + side)
        print(
            f"  q{q} largest prompt {max(prompts):>7,} | conversation {main_tokens:>8,} tok ${main:.4f} | consult agents {consults} using {side_tokens:>8,} tok ${side:.4f} | "
            f"total ${main + side:.4f} | own calls: {len([t for t in tools if t != 'consult'])}"
        )
        if show:
            reply = [l for l in text(root / arm / f"q{q}" / "reply.txt").splitlines() if l.strip() and not l.startswith("ibexx:")]
            print("      " + " ".join(reply)[:900])
    if largest:
        print(f"  mean largest prompt {sum(largest) / len(largest):,.0f} | mean cost ${sum(costs) / len(costs):.4f} | all eight ${sum(costs):.3f}")
