#!/bin/sh
# the night of 2026-12-09: setup (no money), then test M, then test D, one after the other.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
W=/mnt/c/Users/USER/dev/ibexx/bench
mkdir -p "$L" "$B/rig"
echo "night started $(date)" >> $L/night.log
tr -d '\r' < "$W/rig/setup_night.sh" > "$B/rig/setup_night.sh"
bash "$B/rig/setup_night.sh"
state=$(cat "$B/runs/night-setup.done" 2> /dev/null)
if [ "$state" != ok ]; then echo "setup failed, nothing was run: $state $(date)" >> $L/night.log; exit 1; fi
echo "setup ok $(date)" >> $L/night.log
sh "$B/rig/chain_m.sh"
echo "test M over $(date): $(cat "$B/runs/m.done" 2> /dev/null)" >> $L/night.log
sh "$B/rig/chain_d.sh"
echo "test D over $(date): $(cat "$B/runs/d.done" 2> /dev/null)" >> $L/night.log
