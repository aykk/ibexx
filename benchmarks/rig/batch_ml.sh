#!/bin/sh
# run a slice of the tuning task order for the given arms, 4 at a time.
# usage: batch_ml.sh <phase> <from> <to> <reps> <cap> <min delta> "<arms>"
# each run gets 4 processor cores of its own (cores 0-15) and 3 GB, so a program's
# training time does not depend on what the other runs are doing.
set -u
PHASE="$1"; FROM="$2"; TO="$3"; REPS="$4"; CAP="$5"; DELTA="$6"; ARMS="$7"
B=$HOME/ibexx-eval/bench
python3 -I -c '
import json, sys
order = json.load(open(sys.argv[1]))
for rep in range(1, int(sys.argv[4]) + 1):
    for task in order[int(sys.argv[2]) - 1:int(sys.argv[3])]:
        for arm in sys.argv[7].split():
            print(arm, task, rep, sys.argv[5], sys.argv[6])
' "$B/secret/ml/order.json" "$FROM" "$TO" "$REPS" "$CAP" "$DELTA" "$ARMS" |
  xargs -P 4 -L 1 --process-slot-var=SLOT sh -c 'taskset -c $(( SLOT * 4 ))-$(( SLOT * 4 + 3 )) systemd-run --user --scope -q -p MemoryMax=3G -p MemorySwapMax=0 sh "$0/rig/run_ml.sh" "$1" "$2" "$3" "$4" "$5" "$6"' "$B" "$PHASE" 2>&1 |
  sed -u "s/^/[$PHASE] /"
