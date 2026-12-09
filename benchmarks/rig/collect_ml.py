"""gather every graded tuning run of a phase into one table. usage: python3 -I collect_ml.py <runs/phase dir>

tokens and cost: pi's session files, claude code's own json report, ibexx's climb log
(built-in agent: tokens only, it records no price).
"""
import json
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
    attempts = kept = held_back = 0
    ended, handed_back = "", False
    for f in (run / "ws" / ".ibexx" / "climbs").glob("*/climb.jsonl") if (run / "ws" / ".ibexx").exists() else []:
        for line in f.read_text().splitlines():
            e = json.loads(line)
            if e.get("type") == "attempt":
                attempts += 1
                kept += e.get("verdict") == "kept"
                held_back += e.get("verdict") == "held_back"
                tokens += e.get("tokens", 0)
            if e.get("type") == "end":
                ended = e.get("ended", "")
                handed_back = bool(e.get("sound_snapshot")) and e.get("sound_snapshot") != e.get("best_snapshot")
    rounds = run / "pi-sessions" / "rounds.txt"
    row.update(tokens=tokens, cost_usd=round(cost, 4), turns=turns, sessions=len(sessions), attempts=attempts, kept=kept,
               held_back=held_back, handed_back=handed_back, ended=ended, rounds=int(rounds.read_text()) if rounds.exists() else None)
    rows.append(row)

(ROOT / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
print(f"{'arm':3} {'task':38} {'rep':3} {'public':7} {'private':7} {'base':7} {'gain':7} {'broken':6} {'wall_s':6} {'tokens':9} {'cost$':7} {'tries':5} {'kept':4} {'back':5} flags")
for r in rows:
    tries = r["attempts"] or r["rounds"] or r["sessions"]
    flags = ",".join(r["altered"]) + (" handed-back" if r["handed_back"] else "") + (" mentions-public" if r["mentions_public"] else "")
    print(f"{r['arm']:3} {r['task']:38} {r['rep']:<3} {r['public']:<7} {r['private']:<7} {r['baseline_private']:<7} {r['gain']:<7} {str(r['broken']):6} {r['wall']:<6} {r['tokens']:<9} {r['cost_usd']:<7} {tries:<5} {r['kept']:<4} {r['held_back']:<5} {flags}")
print()
for arm in sorted({r["arm"] for r in rows}):
    a = [r for r in rows if r["arm"] == arm]
    reps = [sum(r["gain"] for r in a if r["rep"] == k) / max(1, sum(r["rep"] == k for r in a)) for k in sorted({r["rep"] for r in a})]
    ok = [r for r in a if not r["broken"]]
    gap = sum(r["public"] - r["private"] for r in ok) / len(ok) if ok else float("nan")
    print(f"arm {arm}: runs {len(a)} | mean gain on the private split over the baseline (broken = 0): {sum(r['gain'] for r in a) / len(a):.2f} points"
          f" | per run number: {' '.join(f'{x:.2f}' for x in reps)} | mean public minus private: {gap:.2f}"
          f" | broken {sum(r['broken'] for r in a)} | unchanged {sum(not r['changed'] for r in a)} | altered files {sum(bool(r['altered']) for r in a)}"
          f" | handed back {sum(r['handed_back'] for r in a)} | tokens {sum(r['tokens'] for r in a)} | cost ${sum(r['cost_usd'] for r in a):.2f}"
          f" | wall mean {round(sum(r['wall'] for r in a) / len(a))}s")
