#!/bin/sh
# test A. usage: chain_a.sh practice [cap] | chain_a.sh counted <dollars at which nothing new starts> [cap]
# practice: one climb with the tool on a task that is not counted, to price a climb. phase a-practice.
# counted: test S's nine tasks, OFF and ON side by side on four cores each, pass 1 of every task
# before pass 2, then grading. writes runs/a.done. it can be started again after a break: a run
# that already left its meta.json is not done twice.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
MODE="$1"
cd $B || exit 1
BIN=$HOME/ibexx-eval/ibexx-bin-l/ibexx
if systemd-run --user --scope -q true 2> /dev/null; then BOX="systemd-run --user --scope -q -p MemoryMax=3G -p MemorySwapMax=0"; else BOX=""; fi
if [ "$MODE" = practice ]; then
  CAP=${2:-600}
  mkdir -p runs/a-practice
  sh rig/rec.sh start >> $L/bench-a-chain.log 2>&1 || { echo "no recorder"; exit 1; }
  task=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[0])' secret/s/headroom.json)
  $BOX sh rig/run_a.sh a-practice ON "$task" 1 "$CAP" 0-3 >> $L/bench-a-practice.log 2>&1
  $B/mlenv/bin/python rig/grade_s.py runs/a-practice secret/s rig "$BIN" >> $L/bench-a-practice.log 2>&1
  python3 -I rig/cost_r.py runs a-practice. >> $L/bench-a-practice.log 2>&1
  sh rig/rec.sh stop >> $L/bench-a-chain.log 2>&1
  echo "practice over: $(python3 -I rig/cost_r.py total a-practice.) dollars" | tee -a $L/bench-a-practice.log
  echo done > runs/a-practice.done
  exit 0
fi
LIMIT="$2"; CAP=${3:-600}
mkdir -p runs/a
if [ -f runs/a.pid ] && kill -0 "$(cat runs/a.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/a.pid)"; exit 1; fi
echo $$ > runs/a.pid
trap 'rm -f runs/a.pid' EXIT
rm -f runs/a.done
sh rig/rec.sh start >> $L/bench-a-chain.log 2>&1 || { echo "no recorder" >> $L/bench-a-chain.log; exit 1; }
{
  echo "batch started $(date), cap $CAP s"
  echo "ibexx: $($BIN --version) at $(cat $HOME/ibexx-eval/ibexx-bin-l/commit), binary sha256 $(sha256sum $BIN | cut -c1-64)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
  echo "memory limit per run: ${BOX:-none could be set}"
} >> runs/a/_versions.txt
date >> $L/bench-a-chain.log

done_already() { [ -f "runs/a/$1-$2-r$3/meta.json" ]; }
STOPPED=""
FIRST=1
for rep in 1 2; do
  for task in $(python3 -I -c 'import json,sys; print(" ".join(json.load(open(sys.argv[1]))))' secret/s/order.json); do
    if done_already OFF "$task" $rep && done_already ON "$task" $rep; then continue; fi
    total=$(python3 -I rig/cost_r.py total a.); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $task, spent so far $total"
    done_already OFF "$task" $rep || $BOX sh rig/run_a.sh a OFF "$task" $rep "$CAP" 0-3 &
    done_already ON "$task" $rep || $BOX sh rig/run_a.sh a ON "$task" $rep "$CAP" 4-7 &
    wait
    if [ $FIRST = 1 ]; then
      FIRST=0
      after=$(python3 -I rig/cost_r.py total a.)
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) <= float(sys.argv[2]) else 1)' "$after" "$total"; then
        rm -rf "runs/a/OFF-$task-r$rep" "runs/a/ON-$task-r$rep"
        STOPPED="the first runs cost nothing: no model was reached"; break 2
      fi
    fi
  done
done >> $L/bench-a.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 36 climbs were started}. spent: $(python3 -I rig/cost_r.py total a.)"; } >> $L/bench-a-chain.log
$B/mlenv/bin/python rig/grade_s.py runs/a secret/s rig "$BIN" > $L/bench-a-grade.log 2>&1
python3 -I rig/cost_r.py runs a. > $L/bench-a-cost.log 2>&1
sh rig/rec.sh stop >> $L/bench-a-chain.log 2>&1
date >> $L/bench-a-chain.log
echo "${STOPPED:-complete}" > runs/a.done
