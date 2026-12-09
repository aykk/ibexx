#!/bin/sh
# test V: put the rig's files from the windows side in place. usage: sync_v.sh <folder>
B=$HOME/ibexx-eval/bench
for f in run_v.sh grade_v.py collect_v.py cost_v.py chain_v.sh dry_v.sh prac_v.sh; do
  tr -d '\r' < "$1/$f" > "$B/rig/$f"
done
sha256sum $B/rig/run_v.sh $B/rig/grade_v.py $B/rig/collect_v.py $B/rig/chain_v.sh | cut -c1-12,65-
