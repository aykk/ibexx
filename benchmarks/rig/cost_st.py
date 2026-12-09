"""what the recorder of test S or test T adds up to, priced by test R's own table and code (cost_r.py).
usage:
  python3 -I cost_st.py <s|t> total            one number: dollars spent so far in that test, practice included
  python3 -I cost_st.py <s|t> runs [prefix]    one line per run id
  python3 -I cost_st.py <s|t> shapes [prefix]  the request settings seen per run id
exit code 3 when a model without a price was seen: the test must stop.
"""
import sys
from pathlib import Path

# -I leaves this folder off the search path, and the prices live beside this file
sys.path.insert(0, str(Path(__file__).resolve().parent))
import cost_r  # noqa: E402

name, what = sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else "total"
prefix = sys.argv[3] if len(sys.argv) > 3 else ""
if name not in ("s", "t"):
    sys.exit("usage: cost_st.py <s|t> total|runs|shapes [prefix]")
cost_r.REC = Path.home() / f"ibexx-eval/bench/runs/{name}-rec"

runs = cost_r.by_run()
bad = sorted({p for r in runs.values() for p in r["problems"] if p.startswith("no price")})
if what == "total":
    print(f"{sum(r['dollars'] for r in runs.values()) + cost_r.outside():.4f}")
elif what == "runs":
    print(f"{'run':52} {'$':>8} {'req':>4} {'ok':>4} {'input':>8} {'output':>8} {'cache read':>10} {'cache write':>11} {'of it 1h':>9} {'cut':>3} {'err':>3} models")
    for run in sorted(runs):
        if not run.startswith(prefix):
            continue
        r = runs[run]
        models = ", ".join(f"{m} x{n}" for m, n in sorted(r["models"].items(), key=lambda kv: str(kv[0])))
        print(f"{run:52} {r['dollars']:8.4f} {r['requests']:4} {r['ok']:4} {r['input']:8} {r['output']:8} {r['cache_read']:10} {r['cache_write']:11} {r['cache_write_1h']:9} {r['cut']:3} {r['errors']:3} {models}")
        for p in sorted(r["problems"]):
            print(f"    {p}")
    print(f"recorded total ${sum(r['dollars'] for r in runs.values()):.4f}, outside the recorder ${cost_r.outside():.4f}")
elif what == "shapes":
    import json
    from collections import defaultdict

    seen = defaultdict(lambda: defaultdict(int))
    for rec in cost_r.records():
        req = rec.get("req")
        if not req or not rec.get("run", "").startswith(prefix):
            continue
        key = json.dumps({"model": req.get("model"), "max_tokens": req.get("max_tokens"), "thinking": req.get("thinking"),
                          "effort": (req.get("output_config") or {}).get("effort"), "tools": req.get("tools"),
                          "system_chars": req.get("system_chars"), "markers": req.get("cache_markers"), "beta": rec.get("beta")}, sort_keys=True)
        seen[rec["run"]][key] += 1
    for run in sorted(seen):
        print(run)
        for key, n in sorted(seen[run].items(), key=lambda kv: -kv[1]):
            print(f"  x{n} {key}")
if bad:
    print("; ".join(bad), file=sys.stderr)
    sys.exit(3)
