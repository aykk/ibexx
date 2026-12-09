#!/bin/sh
# test M, the counted batch: 30 tasks, ibexx without topo (IB) and with it (IT) side by side on
# their own cores, pass 1 of every task before pass 2, then grading. no arguments. writes
# runs/m.done at the end. it can be started again after a break: a run that already left its
# meta.json is not done twice.
# money: test M's own total in the recorder's log is read before every task; nothing new starts
# at 24 dollars, so the two runs then under way stay under the hard stop of 25.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT=24
cd $B || exit 1
mkdir -p runs/m
if [ -f runs/m.pid ] && kill -0 "$(cat runs/m.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/m.pid)"; exit 1; fi
echo $$ > runs/m.pid
trap 'rm -f runs/m.pid' EXIT
rm -f runs/m.done
sh rig/rec.sh start >> $L/bench-m-chain.log 2>&1 || { echo "no recorder" >> $L/bench-m-chain.log; exit 1; }
{
  echo "batch started $(date)"
  echo "ibexx: $($HOME/ibexx-eval/ibexx-m/target/release/ibexx --version) at $(git -C $HOME/ibexx-eval/ibexx-m rev-parse HEAD), binary sha256 $(sha256sum $HOME/ibexx-eval/ibexx-m/target/release/ibexx | cut -c1-64)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
} >> runs/m/_versions.txt
date >> $L/bench-m-chain.log

done_already() { [ -f "runs/m/$1-$2-r$3/meta.json" ]; }
task_id() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1]["instance_id"])' secret/m/tasks.json "$1"; }

STOPPED=""
FIRST=1
for rep in 1 2; do
  for pos in $(seq 1 30); do
    iid=$(task_id $pos)
    if done_already IB "$iid" $rep && done_already IT "$iid" $rep; then continue; fi
    total=$(python3 -I rig/cost_r.py total m.); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $pos $iid, spent so far $total"
    done_already IB "$iid" $rep || sh rig/run_m.sh m IB $pos $rep 900 0-3 rec &
    done_already IT "$iid" $rep || sh rig/run_m.sh m IT $pos $rep 900 4-7 rec &
    wait
    # the first runs of this start: if they reached no model, nothing more is started
    if [ $FIRST = 1 ]; then
      FIRST=0
      after=$(python3 -I rig/cost_r.py total m.)
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) <= float(sys.argv[2]) else 1)' "$after" "$total"; then
        rm -rf "runs/m/IB-$iid-r$rep" "runs/m/IT-$iid-r$rep"
        STOPPED="the first runs cost nothing: no model was reached"; break 2
      fi
    fi
  done
done >> $L/bench-m.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 120 runs were started}. spent: $(python3 -I rig/cost_r.py total m.)"; } >> $L/bench-m-chain.log
sh rig/eval_swe.sh m 4 > $L/bench-m-eval.log 2>&1
python3 -I rig/cost_r.py runs m. > $L/bench-m-cost.log 2>&1
sh rig/rec.sh stop >> $L/bench-m-chain.log 2>&1
date >> $L/bench-m-chain.log
echo "${STOPPED:-complete}" > runs/m.done
