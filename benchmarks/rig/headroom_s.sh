#!/bin/sh
# test S, the headroom check: the two tasks that are not counted, each tool once, three arms side
# by side, then graded. shows whether the tasks leave room to tell the tools apart, and what a run
# costs. usage: headroom_s.sh [cap seconds, default 600]
# it does not start while test R runs: every run here is measured against a time limit.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
CAP=${1:-600}
export PATH=$HOME/.npm-global/bin:$PATH
cd $B || exit 1
if [ -f runs/r.pid ] && kill -0 "$(cat runs/r.pid)" 2> /dev/null; then echo "test R is still running: this check waits for it"; exit 1; fi
sh rig/rec_st.sh s start || exit 1
if systemd-run --user --scope -q true 2> /dev/null; then BOX="systemd-run --user --scope -q -p MemoryMax=3G -p MemorySwapMax=0"; else BOX=""; fi
echo "memory limit per run: ${BOX:-none could be set}"
for task in $(python3 -I -c 'import json,sys; print(" ".join(json.load(open(sys.argv[1]))))' secret/s/headroom.json); do
  echo "--- headroom task $task, spent so far $(python3 -I rig/cost_st.py s total)"
  $BOX sh rig/run_s.sh s-head PI "$task" 1 "$CAP" 0-3 rec &
  $BOX sh rig/run_s.sh s-head CC "$task" 1 "$CAP" 4-7 rec &
  $BOX sh rig/run_s.sh s-head IB "$task" 1 "$CAP" 8-11 rec &
  wait
done 2>&1 | tee -a $L/bench-s-head.log
taskset -c 0-3 mlenv/bin/python rig/grade_s.py runs/s-head secret/s rig $HOME/ibexx-eval/ibexx-st/target/release/ibexx >> $L/bench-s-head.log 2>&1
python3 -I rig/collect_s.py runs/s-head secret/s | tee $L/bench-s-head-table.log
python3 -I rig/cost_st.py s runs s-head | tee -a $L/bench-s-head-table.log
