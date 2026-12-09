#!/bin/bash
# wait for test M2 to be over, at most the seconds given, then say where it is
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
left=${1:-0}
while [ ! -f "$B/runs/m2.done" ] && [ "$left" -gt 0 ]; do sleep 20; left=$((left - 20)); done
date +%H:%M:%S
echo "runs: $(grep -c 'rec exit' "$L/bench-m2.log" 2> /dev/null)"
grep 'spent so far' "$L/bench-m2.log" 2> /dev/null | tail -1 | cut -c1-90
echo "not exit 0: $(grep 'rec exit' "$L/bench-m2.log" 2> /dev/null | grep -vc 'exit=0')"
tail -3 "$L/bench-m2.log" 2> /dev/null | cut -c1-140
tail -3 "$L/bench-m2-eval.log" 2> /dev/null | cut -c1-140
grep -o '"reply_model": "[^"]*"' "$B/runs/r-rec/requests.jsonl" | tail -1
[ -f "$B/runs/m2.done" ] && echo "done: $(cat "$B/runs/m2.done")"
exit 0
