#!/bin/sh
# test M2, the counted batch: test M's 30 tasks on haiku 5.5, ibexx without the code map (OFF)
# and with it (ON) side by side on their own cores, pass 1 of every task before pass 2, then
# grading. no arguments. writes runs/m2.done at the end. it can be started again after a break: a
# run that already left its meta.json is not done twice.
# money: test M2's own total in the recorder's log is read before every task; nothing new starts
# at 1.50 dollars.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT=1.50
cd $B || exit 1
mkdir -p runs/m2
if [ -f runs/m2.pid ] && kill -0 "$(cat runs/m2.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/m2.pid)"; exit 1; fi
echo $$ > runs/m2.pid
trap 'rm -f runs/m2.pid' EXIT
rm -f runs/m2.done
sh rig/rec.sh start >> $L/bench-m2-chain.log 2>&1 || { echo "no recorder" >> $L/bench-m2-chain.log; exit 1; }
{
  echo "batch started $(date)"
  echo "ibexx: $($HOME/ibexx-eval/ibexx-bin-m2/ibexx --version) at $(cat $HOME/ibexx-eval/ibexx-bin-m2/commit), binary sha256 $(sha256sum $HOME/ibexx-eval/ibexx-bin-m2/ibexx | cut -c1-64)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
} >> runs/m2/_versions.txt
date >> $L/bench-m2-chain.log

done_already() { [ -f "runs/m2/$1-$2-r$3/meta.json" ]; }
task_id() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1]["instance_id"])' secret/m/tasks.json "$1"; }

STOPPED=""
FIRST=1
for rep in 1 2; do
  for pos in $(seq 1 30); do
    iid=$(task_id $pos)
    if done_already OFF "$iid" $rep && done_already ON "$iid" $rep; then continue; fi
    total=$(python3 -I rig/cost_r.py total m2.); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $pos $iid, spent so far $total"
    done_already OFF "$iid" $rep || sh rig/run_m2.sh m2 OFF $pos $rep 900 0-3 rec &
    done_already ON "$iid" $rep || sh rig/run_m2.sh m2 ON $pos $rep 900 4-7 rec &
    wait
    # the first runs of this start: if they reached no model, nothing more is started
    if [ $FIRST = 1 ]; then
      FIRST=0
      after=$(python3 -I rig/cost_r.py total m2.)
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) <= float(sys.argv[2]) else 1)' "$after" "$total"; then
        rm -rf "runs/m2/OFF-$iid-r$rep" "runs/m2/ON-$iid-r$rep"
        STOPPED="the first runs cost nothing: no model was reached"; break 2
      fi
    fi
  done
done >> $L/bench-m2.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 120 runs were started}. spent: $(python3 -I rig/cost_r.py total m2.)"; } >> $L/bench-m2-chain.log
sh rig/eval_swe.sh m2 4 > $L/bench-m2-eval.log 2>&1
python3 -I rig/cost_r.py runs m2. > $L/bench-m2-cost.log 2>&1
sh rig/rec.sh stop >> $L/bench-m2-chain.log 2>&1
date >> $L/bench-m2-chain.log
echo "${STOPPED:-complete}" > runs/m2.done
