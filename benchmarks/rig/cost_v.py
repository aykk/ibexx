"""dollars spent so far in test V's counted runs: the recorder's ids that begin with `v.`.
usage: python3 -I cost_v.py     prints one number. exit code 3 when a model without a price was seen.
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cost_r  # noqa: E402

cost_r.REC = Path.home() / "ibexx-eval/bench/runs/s-rec"
runs = cost_r.by_run()
mine = {run: r for run, r in runs.items() if run.startswith("v.")}
print(f"{sum(r['dollars'] for r in mine.values()):.4f}")
if any(p.startswith("no price") for r in mine.values() for p in r["problems"]):
    sys.exit(3)
