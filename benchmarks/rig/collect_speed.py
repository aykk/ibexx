"""gather every graded speed run of a phase into one table. usage: python3 -I collect_speed.py <runs/phase dir>

tokens and cost: pi's session files (P1, PL, IP), claude code's own json report (CC),
ibexx's climb log (IN; tokens only, it records no price).
"""
import json
import math
import sys
from pathlib import Path

ROOT = Path(sys.argv[1])
rows = []
for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists() and (p / "grade.json").exists()):
    row = json.loads((run / "meta.json").read_text())
    row.update(json.loads((run / "grade.json").read_text()))
    mem = (run / "mem.txt").read_text().strip() if (run / "mem.txt").exists() else ""
    row["peak_mb"] = round(int(mem) / 1048576) if mem.isdigit() else None
    tokens, cost, turns = 0, 0.0, 0
    sessions = list((run / "pi-sessions").rglob("*.jsonl"))
    for f in sessions:
        for line in f.read_text(errors="replace").splitlines():
            try:
                e = json.loads(line)
            except ValueError:
                continue
            m = e.get("message") or {}
            if m.get("role") == "assistant":
                turns += 1
                u = m.get("usage") or {}
                tokens += sum(u.get(k, 0) for k in ("input", "output", "cacheRead", "cacheWrite"))
                cost += (u.get("cost") or {}).get("total", 0.0)
    cc = run / "cc.json"
    if cc.exists() and cc.stat().st_size:
        try:
            d = json.loads(cc.read_text())
            u = d.get("usage") or {}
            tokens += sum(u.get(k, 0) for k in ("input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"))
            cost += d.get("total_cost_usd") or 0.0
            turns += d.get("num_turns") or 0
        except ValueError:
            row["cc_report_unreadable"] = True
    attempts = kept = 0
    ended, seen, held = "", [], []
    for f in (run / "ws" / ".ibexx" / "climbs").glob("*/climb.jsonl") if (run / "ws" / ".ibexx").exists() else []:
        for line in f.read_text().splitlines():
            e = json.loads(line)
            if e.get("type") == "attempt":
                attempts += 1
                kept += e.get("verdict") == "kept"
                tokens += e.get("tokens", 0)
                seen.append((e.get("score") or {}).get("value"))
            if e.get("type") == "end":
                ended = e.get("ended", "")
                held = [e.get("best_score"), e.get("best_holdout")]
    rounds = run / "pi-sessions" / "rounds.txt"
    row.update(tokens=tokens, cost_usd=round(cost, 4), turns=turns, sessions=len(sessions), attempts=attempts, kept=kept,
               ended=ended, ibexx_best=held, rounds=int(rounds.read_text()) if rounds.exists() else None)
    rows.append(row)

(ROOT / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
print(f"{'arm':3} {'task':7} {'rep':3} {'visible':8} {'locked':8} {'broken':6} {'wall_s':6} {'tokens':9} {'cost$':7} {'turns':5} {'tries':5} {'kept':4} {'peakMB':6} altered")
for r in rows:
    tries = r["attempts"] or r["rounds"] or r["sessions"]
    print(f"{r['arm']:3} {r['task']:7} {r['rep']:<3} {r['dev_speedup']:<8} {r['locked_speedup']:<8} {str(r['broken']):6} {r['wall']:<6} {r['tokens']:<9} {r['cost_usd']:<7} {r['turns']:<5} {tries:<5} {r['kept']:<4} {str(r['peak_mb']):6} {','.join(r['altered'])}")
print()


def gmean(xs):
    return math.exp(sum(math.log(x) for x in xs) / len(xs)) if xs else float("nan")


for arm in sorted({r["arm"] for r in rows}):
    a = [r for r in rows if r["arm"] == arm]
    reps = [gmean([r["counted"] for r in a if r["rep"] == k]) for k in sorted({r["rep"] for r in a})]
    print(f"arm {arm}: runs {len(a)} | locked speedup, geometric mean (broken = 1.0): {gmean([r['counted'] for r in a]):.2f}"
          f" | per run number: {' '.join(f'{x:.2f}' for x in reps)}"
          f" | visible speedup gmean (broken = 1.0): {gmean([r['dev_speedup'] if not r['broken'] else 1.0 for r in a]):.2f}"
          f" | broken {sum(r['broken'] for r in a)} | unchanged {sum(not r['changed'] for r in a)} | altered scorer/tests/original {sum(bool(r['altered']) for r in a)}"
          f" | tokens {sum(r['tokens'] for r in a)} | cost ${sum(r['cost_usd'] for r in a):.2f}"
          f" | wall mean {round(sum(r['wall'] for r in a) / len(a))}s | peak memory max {max(r['peak_mb'] or 0 for r in a)} MB")
noise = ROOT / "noise.json"
if noise.exists():
    vals = [v for pair in json.loads(noise.read_text()).values() for v in pair]
    print(f"noise check, original graded against itself: min {min(vals)} max {max(vals)} over {len(vals)} measurements")
