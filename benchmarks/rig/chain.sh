#!/bin/sh
# the whole unattended job: speed runs, speed grading, then the weak-model runs.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
cd $B
rm -rf runs/speed runs/weak runs/speed.done runs/weak.done
date > $L/bench-chain.log
sh rig/batch_speed.sh speed 1 12 2 600 5 0.06 "P1 PL CC IP IN" > $L/bench-speed.log 2>&1
date >> $L/bench-chain.log
python3 -I rig/grade_speed.py runs/speed secret/speed rig/score_speed.py 4 > $L/bench-speed-grade.log 2>&1
python3 -I rig/collect_speed.py runs/speed > $L/bench-speed-table.log 2>&1
date >> $L/bench-chain.log; touch runs/speed.done
sh rig/batch_weak.sh weak 1 10 2 600 "P1 PL IP IN" > $L/bench-weak.log 2>&1
python3 -I rig/collect.py runs/weak > $L/bench-weak-table.log 2>&1
date >> $L/bench-chain.log; touch runs/weak.done
