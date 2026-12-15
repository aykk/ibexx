#!/bin/sh
# test Z4, the counted batch: the three arms of a task side by side, two tasks at a time, each run on three cores. usage: chain_z4.sh <dollars at which nothing new starts> [cap] ["tools"]
# 30 tasks no earlier run used (pick_z4.py), pass 1
# of every task before pass 2, then grading. writes runs/z4.done. it can be started again after a break: a run
# that already left its meta.json is not done twice.
# money: everything test Z has spent (practice included) is read from the recorder's log before every round.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT="$1"; CAP=${2:-900}; TOOLS=${3:-"BASE GUIDE OMP"}
cd $B || exit 1
BIN=$HOME/ibexx-eval/ibexx-bin-z4base/ibexx; BIN3=$HOME/ibexx-eval/ibexx-bin-z4guide/ibexx
ZT=$HOME/ibexx-eval/z-tools
credits() { python3 -I rig/cost_rl.py credits 2>&1; }
mkdir -p runs/z4
if [ -f runs/z4.pid ] && kill -0 "$(cat runs/z4.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/z4.pid)"; exit 1; fi
echo $$ > runs/z4.pid
trap 'rm -f runs/z4.pid' EXIT
rm -f runs/z4.done
sh rig/rec_rl.sh start >> $L/bench-z4-chain.log 2>&1 || { echo "no recorder" >> $L/bench-z4-chain.log; exit 1; }
# counted at the price list of test Z, so the two tests can be set side by side; the list of the day is kept beside it
cp runs/rl-rec/models.json runs/rl-rec/models.z4-start.json; cp runs/rl-rec/models.first-start.json runs/rl-rec/models.json
{
  echo "batch started $(date), cap $CAP s, tools $TOOLS, model ${RL_MODEL:-deepseek-v4.1-flash-fast}"
  echo "ibexx of BASE: $($BIN --version) at $(cat $HOME/ibexx-eval/ibexx-bin-z4base/commit), binary sha256 $(sha256sum $BIN | cut -c1-64)"
  echo "ibexx of GUIDE: $($BIN3 --version) at $(cat $HOME/ibexx-eval/ibexx-bin-z4guide/commit), binary sha256 $(sha256sum $BIN3 | cut -c1-64)"
  echo "tasks: $(python3 -I -c 'import json,sys; print(" ".join(t["instance_id"] for t in json.load(open(sys.argv[1]))))' secret/z4/tasks.json)"
  echo "omp: $(PATH=$ZT/bun/bun-linux-x64:$PATH HOME=/tmp/omp-version-home $ZT/omp/node_modules/.bin/omp --version 2>&1 | head -1)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
  echo "credits at the start: $(credits)"
} >> runs/z4/_versions.txt
date >> $L/bench-z4-chain.log

done_already() { [ -f "runs/z4/$1-$2-r$3/meta.json" ]; }
task_id() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1]["instance_id"])' secret/z4/tasks.json "$1"; }
task() {
  # every tool on one task, each on a slot of its own. usage: task <position> <rep> <first slot>
  iid=$(task_id "$1"); slot=$3
  for tool in $TOOLS; do
    done_already "$tool" "$iid" "$2" || sh rig/run_z4.sh z4 "$tool" z4/tasks.json "$1" "$2" "$CAP" "$slot" &
    slot=$((slot + 1))
  done
  wait
}

STOPPED=""
FIRST=1
for rep in 1 2; do
  pos=1
  while [ $pos -le 30 ]; do
    # a round that is all done is passed over, or a start after a break stops at the check below
    todo=0
    for p in $pos $((pos + 1)); do
      iid=$(task_id "$p")
      for tool in $TOOLS; do done_already "$tool" "$iid" "$rep" || todo=$((todo + 1)); done
    done
    if [ $todo -eq 0 ]; then pos=$((pos + 2)); continue; fi
    total=$(python3 -I rig/cost_rl.py total z4.); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    room=$(df -BG --output=avail /mnt/c | tail -1 | tr -dc 0-9)
    if [ "${room:-0}" -lt 8 ]; then STOPPED="disk: ${room:-0} GB left on C:"; break 2; fi
    echo "--- pass $rep tasks $pos and $((pos + 1)), spent so far $total, C: has $room GB, $(date +%H:%M)"
    task $pos $rep 1 &
    task $((pos + 1)) $rep 4 &
    wait
    if [ $FIRST = 1 ]; then
      FIRST=0
      after=$(python3 -I rig/cost_rl.py total z4.)
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) <= float(sys.argv[2]) else 1)' "$after" "$total"; then
        STOPPED="the first runs cost nothing: no model was reached"; break 2
      fi
    fi
    pos=$((pos + 2))
  done
done >> $L/bench-z4.log 2>&1
{ date; echo "runs over. ${STOPPED:-all runs were started}. spent: $(python3 -I rig/cost_rl.py total z4.)"; } >> $L/bench-z4-chain.log
sh rig/eval_swe.sh z4 4 > $L/bench-z4-eval.log 2>&1
python3 -I rig/cost_rl.py runs z4. > $L/bench-z4-cost.log 2>&1
echo "credits at the end: $(credits)" >> runs/z4/_versions.txt
date >> $L/bench-z4-chain.log
echo "${STOPPED:-complete}" > runs/z4.done
