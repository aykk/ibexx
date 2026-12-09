#!/bin/sh
# run a slice of the speed task order for the given arms.
# usage: batch_speed.sh <phase> <from> <to> <reps> <cap> <parallel> <min delta> "<arms>"
# <from>..<to> are 1-based positions in secret/speed/order.json.
set -u
PHASE="$1"; FROM="$2"; TO="$3"; REPS="$4"; CAP="$5"; PAR="$6"; DELTA="$7"; ARMS="$8"
B=$HOME/ibexx-eval/bench
python3 -I -c '
import json, sys
order = json.load(open(sys.argv[1]))
for rep in range(1, int(sys.argv[4]) + 1):
    for task in order[int(sys.argv[2]) - 1:int(sys.argv[3])]:
        for arm in sys.argv[7].split():
            print(arm, task, rep, sys.argv[5], sys.argv[6])
' "$B/secret/speed/order.json" "$FROM" "$TO" "$REPS" "$CAP" "$DELTA" "$ARMS" |
  xargs -P "$PAR" -L 1 --process-slot-var=SLOT sh -c 'systemd-run --user --scope -q -p MemoryMax=2G -p MemorySwapMax=0 sh "$0/rig/run_speed.sh" "$1" "$2" "$3" "$4" "$5" "$6"' "$B" "$PHASE" 2>&1 |
  sed "s/^/[$PHASE] /"
