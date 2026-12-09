#!/bin/bash
# start test F2: bring the two changed rig files over, check them, start the chain detached
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
W=/mnt/c/Users/USER/dev/ibexx/bench
for f in run_f.sh chain_f2.sh PREREG.md; do
  tr -d '\r' < "$W/rig/$f" > "$B/rig/$f" || { echo "copy of $f failed"; exit 1; }
done
sh -n "$B/rig/run_f.sh" && sh -n "$B/rig/chain_f2.sh" || { echo "syntax"; exit 1; }
grep -q 'MODEL=${F_MODEL:-claude-opus-5-5}' "$B/rig/run_f.sh" || { echo "the run script does not take its model from the chain"; exit 1; }
grep -q 'F_MODEL=claude-haiku-5-5' "$B/rig/chain_f2.sh" || { echo "the chain does not name haiku"; exit 1; }
if pgrep -f mitmdump > /dev/null; then echo "a recorder is still up"; exit 1; fi
rm -f "$B/runs/f2.done"
nohup sh "$B/rig/chain_f2.sh" > /dev/null 2>&1 &
sleep 70
tail -2 "$L/bench-f2-chain.log" | cut -c1-140
tail -5 "$L/bench-f2.log" | cut -c1-160
grep -o '"reply_model": "[^"]*"' "$B/runs/r-rec/requests.jsonl" | tail -3
