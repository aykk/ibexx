#!/bin/bash
# copies test R's rig files from the windows copy to the wsl side, and the prereg with them
B=$HOME/ibexx-eval/bench
W=/mnt/c/Users/USER/dev/ibexx/bench
for f in rec_addon.py rec.sh cost_r.py own_r.py pick_r.py run_r.sh chain_r.sh collect_r.py pull_r.sh pong_r.sh practice_r.sh grade_check_r.sh PREREG.md; do
  [ -f "$W/rig/$f" ] && tr -d '\r' < "$W/rig/$f" > "$B/rig/$f" && echo "  $f"
done
for f in "$B"/rig/*_r.py "$B/rig/rec_addon.py"; do python3 -I -m py_compile "$f" || echo "DOES NOT COMPILE: $f"; done
for f in "$B"/rig/*_r.sh "$B/rig/rec.sh"; do sh -n "$f" || echo "SYNTAX: $f"; done
echo synced
