#!/bin/sh
# weak-model runs, one at a time (one GPU). usage: batch_weak.sh <phase> <from> <to> <reps> <cap> "<arms>"
# <from>..<to> are 1-based positions in secret/tasks/order.json; the dry-run spare (transpose) is never in a batch.
set -u
PHASE="$1"; FROM="$2"; TO="$3"; REPS="$4"; CAP="$5"; ARMS="$6"
B=$HOME/ibexx-eval/bench
python3 -I -c '
import json, sys
order = [t for t in json.load(open(sys.argv[1])) if t != "transpose"]
for rep in range(1, int(sys.argv[4]) + 1):
    for task in order[int(sys.argv[2]) - 1:int(sys.argv[3])]:
        for arm in sys.argv[6].split():
            print(arm, task, rep, sys.argv[5])
' "$B/secret/tasks/order.json" "$FROM" "$TO" "$REPS" "$CAP" "$ARMS" |
  xargs -P 1 -L 1 sh -c 'sh "$0/rig/run_weak.sh" "$1" "$2" "$3" "$4" "$5"' "$B" "$PHASE" 2>&1 |
  sed "s/^/[$PHASE] /"
