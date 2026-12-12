"""what the refuseless recorder's log adds up to. usage:
  python3 -I cost_rl.py total [prefix]    one number: dollars, for run ids that start with the prefix
  python3 -I cost_rl.py runs [prefix]     one line per run id
  python3 -I cost_rl.py json [prefix]     the same as one json object, for a collector
  python3 -I cost_rl.py credits           what the address itself says the key has spent, and what is left
exit code 3 when a model without a price was seen: the test must stop.

prices: dollars per million tokens, from the address's own list of models, kept by rec_rl.sh at the
recorder's start (runs/rl-rec/models.json). a request is priced by the model it asked for.
"""
import json
import os
import sys
import urllib.request
from collections import defaultdict
from pathlib import Path

# RL_REC names another recorder's folder (test H8 has its own)
REC = Path(os.environ.get("RL_REC") or Path.home() / "ibexx-eval/bench/runs/rl-rec")


def prices():
    out = {}
    for model in json.loads((REC / "models.json").read_text())["data"]:
        p = model["pricing"]
        out[model["id"]] = (p["input_per_m"], p["cached_input_per_m"], p["output_per_m"])
    return out


def tokens(usage, path):
    """fresh input, cached input and output tokens of one reply, whichever shape it came in."""
    if path.endswith("/messages"):
        # anthropic's shape: the input count leaves the cached ones out
        fresh = (usage.get("input_tokens") or 0) + (usage.get("cache_creation_input_tokens") or 0)
        cached = usage.get("cache_read_input_tokens") or 0
        out = usage.get("output_tokens") or 0
    else:
        # openai's two shapes: the input count holds the cached ones
        whole = usage.get("prompt_tokens")
        if whole is None:
            whole = usage.get("input_tokens") or 0
        details = usage.get("prompt_tokens_details") or usage.get("input_tokens_details") or {}
        cached = details.get("cached_tokens") or 0
        fresh = max(whole - cached, 0)
        out = usage.get("completion_tokens")
        if out is None:
            out = usage.get("output_tokens") or 0
    return fresh, cached, out


def read(prefix):
    price = prices()
    runs = defaultdict(lambda: {"requests": 0, "answered": 0, "fresh": 0, "cached": 0, "out": 0, "dollars": 0.0, "no_usage": 0, "errors": 0, "ms": 0})
    unpriced = set()
    log = REC / "requests.jsonl"
    if not log.exists():
        return runs, unpriced
    for line in log.read_text().splitlines():
        try:
            rec = json.loads(line)
        except ValueError:
            continue
        if not rec.get("run", "").startswith(prefix) or "req" not in rec:
            continue
        run = runs[rec["run"]]
        run["requests"] += 1
        run["ms"] += rec.get("ms") or 0
        if rec.get("status") != 200 or rec.get("error"):
            run["errors"] += 1
        usage = rec.get("usage")
        if not usage:
            run["no_usage"] += 1
            continue
        model = rec["req"].get("model")
        if model not in price:
            unpriced.add(str(model))
            continue
        fresh, cached, out = tokens(usage, rec["path"])
        p = price[model]
        run["answered"] += 1
        run["fresh"] += fresh
        run["cached"] += cached
        run["out"] += out
        run["dollars"] += (fresh * p[0] + cached * p[1] + out * p[2]) / 1e6
    return runs, unpriced


def credits():
    key = ""
    for line in (Path.home() / ".ibexx-eval/keys.env").read_text().splitlines():
        if line.startswith("REFUSELESS_API_KEY="):
            key = line.split("=", 1)[1].strip()
    req = urllib.request.Request("https://api.refuseless.com/v1/credits", headers={"Authorization": "Bearer " + key, "User-Agent": "curl/8"})
    data = json.loads(urllib.request.urlopen(req, timeout=30).read())
    return {"key_spent": data.get("key_spent"), "available": data.get("available")}


def main():
    what = sys.argv[1] if len(sys.argv) > 1 else "total"
    prefix = sys.argv[2] if len(sys.argv) > 2 else ""
    if what == "credits":
        print(json.dumps(credits()))
        return 0
    runs, unpriced = read(prefix)
    if what == "total":
        print(f"{sum(run['dollars'] for run in runs.values()):.4f}")
    elif what == "json":
        print(json.dumps(runs))
    else:
        for name in sorted(runs):
            run = runs[name]
            print(f"{name}  requests {run['requests']} (no usage {run['no_usage']}, errors {run['errors']})  fresh {run['fresh']}  cached {run['cached']}  out {run['out']}  ${run['dollars']:.4f}")
        print(f"total ${sum(run['dollars'] for run in runs.values()):.4f} over {len(runs)} runs")
    if unpriced:
        print("no price for: " + ", ".join(sorted(unpriced)), file=sys.stderr)
        return 3
    return 0


sys.exit(main())
