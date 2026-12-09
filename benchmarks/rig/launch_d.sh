#!/bin/bash
# start test D again after its false start: the fixed recorder script, then the chain as it is
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
tr -d '\r' < /mnt/c/Users/USER/dev/ibexx/bench/rig/rec.sh > "$B/rig/rec.sh"
sh "$B/rig/rec.sh" stop
if pgrep -f mitmdump > /dev/null; then echo "a recorder is still there: $(pgrep -f mitmdump | tr '\n' ' ')"; exit 1; fi
if [ -f "$B/runs/d.pid" ] && kill -0 "$(cat "$B/runs/d.pid")" 2> /dev/null; then echo "test D is already running"; exit 1; fi
echo "test D started again $(date)" >> "$L/night.log"
nohup sh -c "sh $B/rig/chain_d.sh; echo \"test D over \$(date): \$(cat $B/runs/d.done 2> /dev/null)\" >> $L/night.log" > /dev/null 2>&1 &
sleep 20
tail -3 "$L/bench-d-chain.log"
tail -5 "$L/bench-d.log"
sh "$B/rig/rec.sh" status
