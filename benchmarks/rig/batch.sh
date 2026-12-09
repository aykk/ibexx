#!/bin/sh
# run a slice of the task order for both arms. usage: batch.sh <phase> <from> <to> <reps> <cap> <parallel>
# <from>..<to> are 1-based positions in secret/tasks/order.json. the spare task used
# for dry runs (transpose) is never part of a batch.
set -u
PHASE="$1"; FROM="$2"; TO="$3"; REPS="$4"; CAP="$5"; PAR="$6"
B=$HOME/ibexx-eval/bench
python3 -I -c '
import json, sys
order = [t for t in json.load(open(sys.argv[1])) if t != "transpose"]
for task in order[int(sys.argv[2]) - 1:int(sys.argv[3])]:
    for rep in range(1, int(sys.argv[4]) + 1):
        for arm in "AB":
            print(arm, task, rep, sys.argv[5])
' "$B/secret/tasks/order.json" "$FROM" "$TO" "$REPS" "$CAP" |
  xargs -P "$PAR" -L 1 sh -c 'sh "$0/rig/run_one.sh" "$1" "$2" "$3" "$4" "$5"' "$B" "$PHASE" 2>&1 |
  sed "s/^/[$PHASE] /"
