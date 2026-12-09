#!/bin/sh
# test D, the counted batch: test M's 30 tasks on haiku 5.5, three arms side by side on their own
# cores (P plain, H --delegate, S --scripting), pass 1 of every task before pass 2, then grading.
# no arguments. writes runs/d.done at the end. it can be started again after a break: a run that
# already left its meta.json is not done twice.
# money: test D's own total in the recorder's log is read before every task; nothing new starts
# at 2.80 dollars, so the three runs then under way stay under the hard stop of 3.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT=2.80
cd $B || exit 1
mkdir -p runs/d
if [ -f runs/d.pid ] && kill -0 "$(cat runs/d.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/d.pid)"; exit 1; fi
echo $$ > runs/d.pid
trap 'rm -f runs/d.pid' EXIT
rm -f runs/d.done
sh rig/rec.sh start >> $L/bench-d-chain.log 2>&1 || { echo "no recorder" >> $L/bench-d-chain.log; exit 1; }
{
  echo "batch started $(date)"
  echo "ibexx: $($HOME/ibexx-eval/ibexx-m/target/release/ibexx --version) at $(git -C $HOME/ibexx-eval/ibexx-m rev-parse HEAD), binary sha256 $(sha256sum $HOME/ibexx-eval/ibexx-m/target/release/ibexx | cut -c1-64)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
} >> runs/d/_versions.txt
date >> $L/bench-d-chain.log

done_already() { [ -f "runs/d/$1-$2-r$3/meta.json" ]; }
task_id() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1]["instance_id"])' secret/m/tasks.json "$1"; }

STOPPED=""
FIRST=1
for rep in 1 2; do
  for pos in $(seq 1 30); do
    iid=$(task_id $pos)
    if done_already P "$iid" $rep && done_already H "$iid" $rep && done_already S "$iid" $rep; then continue; fi
    total=$(python3 -I rig/cost_r.py total d.); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $pos $iid, spent so far $total"
    done_already P "$iid" $rep || sh rig/run_d.sh d P $pos $rep 900 0-3 rec &
    done_already H "$iid" $rep || sh rig/run_d.sh d H $pos $rep 900 4-7 rec &
    done_already S "$iid" $rep || sh rig/run_d.sh d S $pos $rep 900 8-11 rec &
    wait
    # the first runs of this start: if they reached no model, nothing more is started
    if [ $FIRST = 1 ]; then
      FIRST=0
      after=$(python3 -I rig/cost_r.py total d.)
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) <= float(sys.argv[2]) else 1)' "$after" "$total"; then
        rm -rf "runs/d/P-$iid-r$rep" "runs/d/H-$iid-r$rep" "runs/d/S-$iid-r$rep"
        STOPPED="the first runs cost nothing: no model was reached"; break 2
      fi
    fi
  done
done >> $L/bench-d.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 180 runs were started}. spent: $(python3 -I rig/cost_r.py total d.)"; } >> $L/bench-d-chain.log
sh rig/eval_swe.sh d 4 > $L/bench-d-eval.log 2>&1
python3 -I rig/cost_r.py runs d. > $L/bench-d-cost.log 2>&1
sh rig/rec.sh stop >> $L/bench-d-chain.log 2>&1
date >> $L/bench-d-chain.log
echo "${STOPPED:-complete}" > runs/d.done
