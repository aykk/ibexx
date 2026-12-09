"""exploratory look at the tuning results, after the pre-registered table. usage: python3 -I analyse_ml.py <runs/ml dir>"""
import glob
import json
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(sys.argv[1])
rows = [json.loads(line) for line in open(ROOT / "results.jsonl")]
ARMS = ["P1", "PL", "CC", "IP", "IG", "IN"]
cell = defaultdict(dict)
for r in rows:
    cell[(r["task"], r["rep"])][r["arm"]] = r
full = sorted(k for k, d in cell.items() if all(a in d for a in ARMS))
print("task-and-run pairs with every arm present:", len(full), "of", len(cell), "| incomplete:", sorted(set(cell) - set(full)))
print("\nmean private gain on those pairs only:")
for a in ARMS:
    v = [cell[k][a]["gain"] for k in full]
    print(f"  {a}: {sum(v) / len(v):.2f}")
done = [k for k in full if all(cell[k][a]["changed"] for a in ARMS)]
print(f"\nsame, leaving out pairs where any arm ran out of time with nothing changed ({len(full) - len(done)} left out):")
for a in ARMS:
    v = [cell[k][a]["gain"] for k in done]
    print(f"  {a}: {sum(v) / len(v):.2f}")
print("\nper task, private accuracy, run 1 / run 2:")
print("  " + "task".ljust(14) + "".join(a.rjust(16) for a in ARMS))
for t in sorted({k[0] for k in cell}):
    out = []
    for a in ARMS:
        pair = [cell.get((t, k), {}).get(a) for k in (1, 2)]
        out.append("/".join(f"{p['private']:.2f}" if p else "none" for p in pair))
    print("  " + t[:13].ljust(14) + "".join(c.rjust(16) for c in out))
print("\nruns that hit the cap with nothing changed:", [f"{r['arm']}-{r['task'][:12]}-r{r['rep']}" for r in rows if not r["changed"]])
print("run folders with no result:", sorted(p.name for p in ROOT.iterdir() if p.is_dir() and not (p / "meta.json").exists()))
print("\nruns where Ibexx handed back an earlier version (kept attempts: score, held-out):")
for r in rows:
    if r.get("handed_back"):
        run = ROOT / f"{r['arm']}-{r['task']}-r{r['rep']}"
        for f in glob.glob(str(run / "ws/.ibexx/climbs/*/climb.jsonl")):
            ev = [json.loads(line) for line in open(f)]
            kept = [(e["attempt"], e["score"]["value"], (e.get("holdout") or {}).get("value")) for e in ev if e.get("type") == "attempt" and e.get("verdict") == "kept"]
            end = [e for e in ev if e.get("type") == "end"][0]
            print(f"  {run.name}: start held-out {ev[0]['holdout']['value']}, kept {kept}, handed back attempt {end.get('sound_attempt')}, final private {r['private']}")
print("\nattempts held back by the gate (IG):", sum(r["held_back"] for r in rows if r["arm"] == "IG"))
print("programs that mention the public file:", [f"{r['arm']}-{r['task'][:12]}-r{r['rep']}" for r in rows if r["mentions_public"]])
print("tokens per run:", {a: round(sum(r["tokens"] for r in rows if r["arm"] == a) / max(1, sum(r["arm"] == a for r in rows))) for a in ARMS})
