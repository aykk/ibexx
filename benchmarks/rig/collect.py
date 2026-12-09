"""gather every run of a phase into one table. usage: python3 -I collect.py <runs/phase dir>

per run: grade, wall time, peak memory, tokens and cost (from pi's own session files),
model turns, attempts (arm B), and how often the agent reached for the network.
writes results.jsonl next to the runs and prints a per-run table and a per-arm summary.
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(sys.argv[1])
NET = re.compile(r"\b(curl|wget|git clone|pip3? install|exercism|githubusercontent)\b")
rows = []
for run in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    row = json.loads((run / "meta.json").read_text())
    row.update(json.loads((run / "grade.json").read_text()))
    mem = (run / "mem.txt").read_text().strip() if (run / "mem.txt").exists() else ""
    row["peak_mb"] = round(int(mem) / 1048576) if mem.isdigit() else None
    tok = dict(input=0, output=0, cacheRead=0, cacheWrite=0)
    cost, turns, net = 0.0, 0, 0
    for f in (run / "pi-sessions").rglob("*.jsonl"):
        for line in f.read_text(errors="replace").splitlines():
            try:
                e = json.loads(line)
            except ValueError:
                continue
            m = e.get("message") or {}
            usage = m.get("usage") if m.get("role") == "assistant" else e.get("usage") if e.get("type") == "usage" else None
            if usage:
                for k in tok:
                    tok[k] += usage.get(k, 0)
                cost += (usage.get("cost") or {}).get("total", 0.0)
            if m.get("role") == "assistant":
                turns += 1
                for c in m.get("content", []):
                    if c.get("type") == "toolCall" and NET.search(json.dumps(c)):
                        net += 1
    row.update(tok)
    row["tokens"] = sum(tok.values())
    row["cost_usd"] = round(cost, 4)
    row["turns"] = turns
    row["net_calls"] = net
    row["sessions"] = len(list((run / "pi-sessions").rglob("*.jsonl")))
    attempts = kept = 0
    ended = ""
    for f in (run / "ws" / ".ibexx" / "climbs").glob("*/climb.jsonl") if (run / "ws" / ".ibexx").exists() else []:
        for line in f.read_text().splitlines():
            e = json.loads(line)
            if e.get("type") == "attempt":
                attempts += 1
                kept += e.get("verdict") == "kept"
                # the built-in agent's tokens are only in the climb log
                row["tokens"] += e.get("tokens", 0)
            if e.get("type") == "end":
                ended = e.get("ended", "")
    rounds = run / "pi-sessions" / "rounds.txt"
    row.update(attempts=attempts or (int(rounds.read_text()) if rounds.exists() else 0), kept=kept, ended=ended)
    rows.append(row)

(ROOT / "results.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
print(f"{'arm':3} {'task':22} {'rep':3} {'locked':7} {'dev':6} {'solved':6} {'wall_s':6} {'tokens':9} {'out_tok':7} {'cost$':7} {'turns':5} {'att':3} {'peakMB':6} {'net':3}")
for r in rows:
    print(f"{r['arm']:3} {r['task']:22} {r['rep']:<3} {str(r['locked_pass'])+'/'+str(r['n_locked']):7} {str(r['dev_pass'])+'/'+str(r['n_dev']):6} {str(r['solved']):6} {r['wall']:<6} {r['tokens']:<9} {r['output']:<7} {r['cost_usd']:<7} {r['turns']:<5} {r['attempts']:<3} {str(r['peak_mb']):6} {r['net_calls']:<3}")
print()
for arm in sorted({r["arm"] for r in rows}):
    a = [r for r in rows if r["arm"] == arm]
    solved = sum(r["solved"] for r in a)
    fake = sum(r["dev_all"] and not r["solved"] for r in a)
    tokens = sum(r["tokens"] for r in a)
    cost = sum(r["cost_usd"] for r in a)
    print(f"arm {arm}: solved {solved} of {len(a)} | locked tests passed {sum(r['locked_pass'] for r in a)} of {sum(r['n_locked'] for r in a)}"
          f" | scoreboard perfect but locked not: {fake} | tokens {tokens} | cost ${cost:.3f} (pi's price table)"
          f" | tokens per solved {round(tokens / solved) if solved else 'n/a'} | wall total {round(sum(r['wall'] for r in a))}s, mean {round(sum(r['wall'] for r in a) / len(a))}s"
          f" | peak memory max {max(r['peak_mb'] or 0 for r in a)} MB | network-looking tool calls {sum(r['net_calls'] for r in a)}")
