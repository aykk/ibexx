#!/bin/bash
# wait for test D to be over, at most the seconds given, then say where it is
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
left=${1:-500}
while [ ! -f "$B/runs/d.done" ] && [ "$left" -gt 0 ]; do sleep 20; left=$((left - 20)); done
date +%H:%M:%S
echo "runs: $(grep -c 'rec exit' "$L/bench-d.log")"
grep 'spent so far' "$L/bench-d.log" | tail -1 | cut -c1-90
echo "not exit 0: $(grep 'rec exit' "$L/bench-d.log" | tail -n +4 | grep -vc 'exit=0')"
tail -4 "$L/bench-d-eval.log" 2> /dev/null | cut -c1-160
[ -f "$B/runs/d.done" ] && echo "done: $(cat "$B/runs/d.done")"
exit 0
