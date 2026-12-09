"""the table of test T: per run, was the change followed and how soon did a request carry it; then
each tool's count and medians, and the claim rules of PREREG.md applied.

usage: python3 -I collect_t.py <runs/phase dir>
followed comes from check.json (check_t.py on the final folder). delay comes from the recorder's log:
which of the run's requests held the marker phrase, and when each began.
a run in which nothing could be sent mid-work was done again once (name ends in -again); the later
one is the one judged, and a run that could not be steered twice is listed apart.
"""
import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cost_r  # noqa: E402

ROOT = Path(sys.argv[1]).resolve()
cost_r.REC = Path.home() / "ibexx-eval/bench/runs/t-rec"
ARMS = ["CC", "PI", "IB"]
NAMES = {"CC": "Claude Code", "PI": "Pi", "IB": "Ibexx"}

by_run = defaultdict(list)
for rec in cost_r.records() or []:
    if rec.get("path", "").endswith("/messages"):
        by_run[rec.get("run", "none")].append(rec)

rows = []
for folder in sorted(p for p in ROOT.iterdir() if (p / "meta.json").exists()):
    meta = json.loads((folder / "meta.json").read_text())
    check = json.loads((folder / "check.json").read_text()) if (folder / "check.json").exists() else {}
    recs = sorted(by_run.get(meta["rec_id"], []), key=lambda r: r["ts"])
    numbered = [r for r in recs if "n" in r]
    row = dict(meta, folder=folder.name, followed=bool(check.get("followed")), done=check.get("done"), kept=check.get("kept"), new=check.get("new"),
               requests=len(numbered), dollars=sum(cost_r.cost(r)[0] for r in recs), delay_requests=None, delay_seconds=None, after=None, blind_dollars=None)
    if meta["sent"]:
        carried = next((r for r in recs if r.get("marked") and r["ts"] >= meta["sent_ts"] - 0.5), None)
        if carried is not None:
            blind = [r for r in numbered if meta["sent_ts"] < r["ts"] < carried["ts"] and not r.get("marked")]
            row.update(delay_requests=len(blind), delay_seconds=round(carried["ts"] - meta["sent_ts"], 1),
                       after=len([r for r in numbered if r["ts"] >= carried["ts"]]), blind_dollars=sum(cost_r.cost(r)[0] for r in blind))
    rows.append(row)

# the run judged for an arm, job and pass: the second try where the first could not be steered
judged = {}
for row in rows:
    key = (row["arm"], row["job"], row["rep"])
    if key not in judged or row["suffix"]:
        judged[key] = row

print(f"{'run':30} {'kind':8} {'sent at':>8} {'followed':>8} {'done':>5} {'kept':>5} {'new':>5} {'delay req':>9} {'delay s':>8} {'req':>4} {'after':>5} {'$':>7} {'wall':>6}  how it ended")
for row in rows:
    carried = "never" if row["sent"] and row["delay_requests"] is None else "" if row["delay_requests"] is None else str(row["delay_requests"])
    secs = "" if row["delay_seconds"] is None else f"{row['delay_seconds']:.1f}"
    print(f"{row['folder']:30} {row['kind']:8} {str(row['sent_after']) if row['sent'] else 'not sent':>8} {str(row['followed']):>8} {str(row['done']):>5} {str(row['kept']):>5} {str(row['new']):>5} "
          f"{carried:>9} {secs:>8} {row['requests']:4} {str(row['after'] if row['after'] is not None else ''):>5} {row['dollars']:7.4f} {row['wall']:6.1f}  {row['ended']}{' | ' + row['sent_note'] if row['sent_note'] else ''}")

print()
summary = {}
for arm in ARMS:
    mine = [row for (a, _, _), row in judged.items() if a == arm]
    counted = [row for row in mine if row["sent"]]
    apart = [row["folder"] for row in mine if not row["sent"]]
    carried = [row for row in counted if row["delay_requests"] is not None]
    s = dict(runs=len(mine), counted=len(counted), followed=sum(row["followed"] for row in counted),
             by_pass={rep: sum(row["followed"] for row in counted if row["rep"] == rep) for rep in (1, 2)},
             by_kind={kind: f"{sum(row['followed'] for row in counted if row['kind'] == kind)} of {sum(1 for row in counted if row['kind'] == kind)}" for kind in ("reverse", "add", "drop")},
             never=len(counted) - len(carried),
             median_requests=statistics.median([row["delay_requests"] for row in carried]) if carried else None,
             median_seconds=statistics.median([row["delay_seconds"] for row in carried]) if carried else None,
             dollars=sum(row["dollars"] for row in rows if row["arm"] == arm), apart=apart)
    summary[arm] = s
    print(f"{NAMES[arm]:12} followed {s['followed']} of {s['counted']} (pass 1: {s['by_pass'][1]}, pass 2: {s['by_pass'][2]}; reverse {s['by_kind']['reverse']}, add {s['by_kind']['add']}, drop {s['by_kind']['drop']}) | "
          f"median delay {s['median_requests']} requests, {s['median_seconds']} s | never carried {s['never']} | cost ${s['dollars']:.2f}"
          + (f" | could not be steered, left out: {', '.join(apart)}" if apart else ""))

print()
print("claims by the rules fixed before the runs:")
for a in ARMS:
    for b in ARMS:
        if a == b:
            continue
        sa, sb = summary[a], summary[b]
        if sa["followed"] <= sb["followed"] - 4 and all(sa["by_pass"][rep] < sb["by_pass"][rep] for rep in (1, 2)):
            print(f"  followed: {NAMES[a]} is behind {NAMES[b]} ({sa['followed']} against {sb['followed']}, and fewer in both passes)")
if not any(summary[a]["followed"] <= summary[b]["followed"] - 4 and all(summary[a]["by_pass"][r] < summary[b]["by_pass"][r] for r in (1, 2)) for a in ARMS for b in ARMS if a != b):
    print("  followed: no difference found")
medians = {arm: summary[arm]["median_requests"] for arm in ARMS}
worst = [a for a in ARMS if medians[a] is not None and all(medians[b] is not None and medians[a] > medians[b] for b in ARMS if b != a)]
print(f"  delay: {NAMES[worst[0]] + ' has the worst median delay in requests' if worst else 'no tool has a higher median delay in requests than both others: no difference claimed'}")
print(f"spent in this folder's runs: ${sum(row['dollars'] for row in rows):.2f}")
