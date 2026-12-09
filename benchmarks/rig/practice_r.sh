#!/bin/sh
# the practice task of test R (position 31), three arms side by side. usage: practice_r.sh <straight|rec>
# straight runs go to runs/r-prac-straight, recorded ones to runs/r-prac-rec.
MODE="$1"
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
cd "$B" || exit 1
[ "$MODE" = rec ] && { sh rig/rec.sh start || exit 1; }
PHASE=r-prac-$MODE
( sh rig/run_r.sh $PHASE PI 31 1 900 0-3 "$MODE" &
  sh rig/run_r.sh $PHASE CC 31 1 900 4-7 "$MODE" &
  sh rig/run_r.sh $PHASE IB 31 1 900 8-11 "$MODE" &
  wait ) 2>&1 | tee "$L/r-prac-$MODE.log"
python3 -I rig/own_r.py runs/$PHASE/PI-* runs/$PHASE/CC-* runs/$PHASE/IB-*
[ "$MODE" = rec ] && python3 -I rig/cost_r.py runs "$PHASE."
exit 0
