"""gather every bug-fix run of a phase into one table. usage: python3 -I collect_swe.py <runs/phase dir>

resolved comes from the benchmark tool's own report for each run. tokens: pi's session files,
claude code's json report, ibexx's event log (no price recorded for ibexx).
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(sys.argv[1])
PHASE = ROOT.name
NET = re.compile(r"\b(curl|wget|git clone|git fetch|git pull|pip3? install|github\.com|githubusercontent)\b")
rows = []
for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    row = json.loads((run / "meta.json").read_text())
    name = f"{row['arm']}-r{row['rep']}"
    report = ROOT / "_eval" / "logs" / "run_evaluation" / f"{PHASE}-{name}" / name / row["task"] / "report.json"
    verdict = json.loads(report.read_text()).get(row["task"], {}) if report.exists() else {}
    row["graded"] = report.exists()
    row["resolved"] = bool(verdict.get("resolved"))
    row["applied"] = verdict.get("patch_successfully_applied")
    row["empty"] = row["patch_bytes"] == 0
    row["hit_cap"] = row["exit"] == 124
    tokens, cost, turns, net = 0, 0.0, 0, 0
    for f in (run / "pi-sessions").rglob("*.jsonl"):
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
                net += sum(bool(NET.search(json.dumps(c))) for c in m.get("content", []) if c.get("type") == "toolCall")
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
        for f in (run / "cc").rglob("*.jsonl"):
            for line in f.read_text(errors="replace").splitlines():
                if '"tool_use"' in line and NET.search(line):
                    net += 1
    for f in (run / "testbed" / ".ibexx" / "sessions").glob("*/events.jsonl") if (run / "testbed" / ".ibexx").exists() else []:
        for line in f.read_text(errors="replace").splitlines():
            try:
                e = json.loads(line)
            except ValueError:
                continue
            if e.get("type") == "model_response":
                turns += 1
                u = e.get("usage") or {}
                tokens += u.get("input_tokens", 0) + u.get("output_tokens", 0)
                net += sum(bool(NET.search(json.dumps(c))) for c in e.get("tool_calls", []))
    row.update(tokens=tokens, cost_usd=round(cost, 4), turns=turns, net_calls=net)
    rows.append(row)

(ROOT / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
print(f"{'arm':3} {'task':30} {'rep':3} {'resolved':8} {'graded':6} {'empty':5} {'cap':5} {'wall_s':6} {'tokens':9} {'cost$':7} {'turns':5} {'net':3}")
for r in rows:
    print(f"{r['arm']:3} {r['task']:30} {r['rep']:<3} {str(r['resolved']):8} {str(r['graded']):6} {str(r['empty']):5} {str(r['hit_cap']):5} {r['wall']:<6} {r['tokens']:<9} {r['cost_usd']:<7} {r['turns']:<5} {r['net_calls']:<3}")
print()
for arm in sorted({r["arm"] for r in rows}):
    a = [r for r in rows if r["arm"] == arm]
    reps = [f"{sum(r['resolved'] for r in a if r['rep'] == k)} of {sum(r['rep'] == k for r in a)}" for k in sorted({r["rep"] for r in a})]
    both = sum(all(r["resolved"] for r in a if r["task"] == t) for t in {r["task"] for r in a})
    print(f"arm {arm}: resolved {sum(r['resolved'] for r in a)} of {len(a)} | per run number: {', '.join(reps)} | tasks resolved in every run: {both}"
          f" | empty answers {sum(r['empty'] for r in a)} | hit the time cap {sum(r['hit_cap'] for r in a)} | not graded {sum(not r['graded'] and not r['empty'] for r in a)}"
          f" | tokens {sum(r['tokens'] for r in a)} | cost ${sum(r['cost_usd'] for r in a):.2f} | wall mean {round(sum(r['wall'] for r in a) / len(a))}s"
          f" | network-looking tool calls {sum(r['net_calls'] for r in a)}")
