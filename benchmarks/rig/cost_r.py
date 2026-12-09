"""what the recorder's log adds up to. usage:
  python3 -I cost_r.py total            one number: dollars spent so far, practice and runs outside the recorder included
  python3 -I cost_r.py runs [prefix]    one line per run id
  python3 -I cost_r.py shapes [prefix]  the request settings seen per run id
exit code 3 when a model without a price here was seen: the test must stop.

prices: dollars per million tokens, read 2026-12-06 from platform.claude.com/docs/en/about-claude/pricing.
"""
import json
import sys
from collections import defaultdict
from pathlib import Path

REC = Path.home() / "ibexx-eval/bench/runs/r-rec"
PRICES = {
    # prefix of the model's name: input, output, cache read, 5-minute write, 1-hour write
    "claude-opus-5-5": (4.0, 20.0, 0.20, 5.0, 8.0),
    "claude-haiku-5-5": (0.10, 0.50, 0.01, 0.125, 0.20),
    # not seen in the practice runs. claude code's program names it as a helper beside haiku 5.5,
    # so its price is here to keep one helper request from stopping the batch.
    "claude-haiku-4-5": (1.0, 5.0, 0.10, 1.25, 2.0),
}
# haiku 5.5 costs five times as much for a request whose prompt is over this many tokens
LONG = {"claude-haiku-5-5": (100_000, 5.0)}
SEARCH = 10.0 / 1000
TOKEN_KEYS = {"input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"}


def price_of(model):
    for prefix, price in PRICES.items():
        if model and model.startswith(prefix):
            return prefix, price
    return None, None


def cost(rec):
    """dollars for one logged request, and what could not be priced."""
    usage = rec.get("usage") or {}
    if not usage:
        return 0.0, None
    model = rec.get("reply_model") or (rec.get("req") or {}).get("model")
    prefix, price = price_of(model)
    if price is None:
        return 0.0, f"no price for model {model}"
    fresh = usage.get("input_tokens") or 0
    out = usage.get("output_tokens") or 0
    read = usage.get("cache_read_input_tokens") or 0
    wrote = usage.get("cache_creation_input_tokens") or 0
    split = usage.get("cache_creation") or {}
    hour = split.get("ephemeral_1h_input_tokens") or 0
    five = split.get("ephemeral_5m_input_tokens")
    five = wrote - hour if five is None else five
    times = 1.0
    if prefix in LONG and fresh + read + wrote > LONG[prefix][0]:
        times = LONG[prefix][1]
    if usage.get("inference_geo") == "us":
        times *= 1.1
    dollars = times * (fresh * price[0] + out * price[1] + read * price[2] + five * price[3] + hour * price[4]) / 1e6
    dollars += ((usage.get("server_tool_use") or {}).get("web_search_requests") or 0) * SEARCH
    odd = sorted(k for k, v in usage.items() if k.endswith("_tokens") and k not in TOKEN_KEYS and v)
    # claude code's replies list their parts. one part of the kind "message" is the reply itself and
    # equals the totals above (seen in the practice runs). anything else would be work the totals
    # may leave out, so it is named here instead of being priced by a guess.
    parts = usage.get("iterations") or []
    if len(parts) > 1 or any(p.get("type") != "message" for p in parts if isinstance(p, dict)):
        odd.append("iterations: " + ",".join(str(p.get("type")) for p in parts if isinstance(p, dict)))
    return dollars, (f"usage fields not priced: {odd}" if odd else None)


def records():
    log = REC / "requests.jsonl"
    if not log.exists():
        return
    for line in log.read_text().splitlines():
        try:
            yield json.loads(line)
        except ValueError:
            continue


def by_run():
    runs = defaultdict(lambda: {"dollars": 0.0, "requests": 0, "ok": 0, "input": 0, "output": 0, "cache_read": 0,
                                "cache_write": 0, "cache_write_1h": 0, "cut": 0, "errors": 0, "models": defaultdict(int), "problems": set()})
    for rec in records():
        if not rec.get("path", "").endswith("/messages"):
            continue
        run = runs[rec.get("run", "none")]
        run["requests"] += 1
        usage = rec.get("usage") or {}
        dollars, problem = cost(rec)
        run["dollars"] += dollars
        if problem:
            run["problems"].add(problem)
        if rec.get("status") == 200 and usage:
            run["ok"] += 1
        elif rec.get("status", 0) >= 400:
            run["errors"] += 1
        if rec.get("cut"):
            run["cut"] += 1
        run["input"] += usage.get("input_tokens") or 0
        run["output"] += usage.get("output_tokens") or 0
        run["cache_read"] += usage.get("cache_read_input_tokens") or 0
        run["cache_write"] += usage.get("cache_creation_input_tokens") or 0
        run["cache_write_1h"] += (usage.get("cache_creation") or {}).get("ephemeral_1h_input_tokens") or 0
        model = rec.get("reply_model") or (rec.get("req") or {}).get("model")
        if usage:
            run["models"][model] += 1
    return runs


def outside():
    """dollars spent on runs that did not go through the recorder (the straight runs of the practice gate)."""
    f = REC / "unrecorded.json"
    return sum(json.loads(f.read_text()).values()) if f.exists() else 0.0


if __name__ == "__main__":
    what = sys.argv[1] if len(sys.argv) > 1 else "total"
    prefix = sys.argv[2] if len(sys.argv) > 2 else ""
    runs = by_run()
    bad = sorted({p for r in runs.values() for p in r["problems"] if p.startswith("no price")})
    if what == "total":
        # with a prefix, only that test's runs: the log holds every test the recorder served
        if prefix:
            print(f"{sum(r['dollars'] for name, r in runs.items() if name.startswith(prefix)):.4f}")
        else:
            print(f"{sum(r['dollars'] for r in runs.values()) + outside():.4f}")
    elif what == "runs":
        print(f"{'run':58} {'$':>8} {'req':>4} {'ok':>4} {'input':>8} {'output':>8} {'cache read':>10} {'cache write':>11} {'of it 1h':>9} {'cut':>3} {'err':>3} models")
        for name in sorted(runs):
            if not name.startswith(prefix):
                continue
            r = runs[name]
            models = ", ".join(f"{m} x{n}" for m, n in sorted(r["models"].items(), key=lambda kv: str(kv[0])))
            print(f"{name:58} {r['dollars']:8.4f} {r['requests']:4} {r['ok']:4} {r['input']:8} {r['output']:8} {r['cache_read']:10} {r['cache_write']:11} {r['cache_write_1h']:9} {r['cut']:3} {r['errors']:3} {models}")
            for p in sorted(r["problems"]):
                print(f"    {p}")
        print(f"recorded total ${sum(r['dollars'] for r in runs.values()):.4f}, outside the recorder ${outside():.4f}")
    elif what == "shapes":
        seen = defaultdict(lambda: defaultdict(int))
        for rec in records():
            req = rec.get("req")
            if not req or not rec.get("run", "").startswith(prefix):
                continue
            key = json.dumps({"model": req.get("model"), "max_tokens": req.get("max_tokens"), "thinking": req.get("thinking"),
                              "effort": (req.get("output_config") or {}).get("effort"), "tools": req.get("tools"),
                              "tools_chars": req.get("tools_chars"), "system_chars": req.get("system_chars"),
                              "markers": req.get("cache_markers"), "unknown": req.get("unknown"), "beta": rec.get("beta"),
                              "keys": req.get("keys")}, sort_keys=True)
            seen[rec["run"]][key] += 1
        for run in sorted(seen):
            print(run)
            for key, n in sorted(seen[run].items(), key=lambda kv: -kv[1]):
                print(f"  x{n} {key}")
    if bad:
        print("; ".join(bad), file=sys.stderr)
        sys.exit(3)
