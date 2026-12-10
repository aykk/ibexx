#!/bin/sh
# test L or L2, the counted batch: test M's 30 tasks on haiku 5.5, the arm without (OFF) and
# with (ON) side by side on their own cores, pass 1 of every task before pass 2, then grading.
# usage: chain_l.sh <phase l|l2> <dollars at which nothing new starts>. writes runs/<phase>.done
# at the end. it can be started again after a break: a run that already left its meta.json is
# not done twice.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
P="$1"; LIMIT="$2"
[ "$P" = l ] || [ "$P" = l2 ] || { echo "phase l or l2"; exit 2; }
cd $B || exit 1
mkdir -p runs/$P
if [ -f runs/$P.pid ] && kill -0 "$(cat runs/$P.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/$P.pid)"; exit 1; fi
echo $$ > runs/$P.pid
trap 'rm -f runs/$P.pid' EXIT
rm -f runs/$P.done
sh rig/rec.sh start >> $L/bench-$P-chain.log 2>&1 || { echo "no recorder" >> $L/bench-$P-chain.log; exit 1; }
{
  echo "batch started $(date)"
  echo "ibexx: $($HOME/ibexx-eval/ibexx-bin-l/ibexx --version) at $(cat $HOME/ibexx-eval/ibexx-bin-l/commit), binary sha256 $(sha256sum $HOME/ibexx-eval/ibexx-bin-l/ibexx | cut -c1-64)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
  echo "language server: $($HOME/ibexx-eval/pyr/bin/basedpyright --version 2>&1 | head -1)"
} >> runs/$P/_versions.txt
date >> $L/bench-$P-chain.log

done_already() { [ -f "runs/$P/$1-$2-r$3/meta.json" ]; }
task_id() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1]["instance_id"])' secret/m/tasks.json "$1"; }

STOPPED=""
FIRST=1
for rep in 1 2; do
  for pos in $(seq 1 30); do
    iid=$(task_id $pos)
    if done_already OFF "$iid" $rep && done_already ON "$iid" $rep; then continue; fi
    total=$(python3 -I rig/cost_r.py total $P.); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $pos $iid, spent so far $total"
    done_already OFF "$iid" $rep || sh rig/run_l.sh $P OFF $pos $rep 900 0-3 rec &
    done_already ON "$iid" $rep || sh rig/run_l.sh $P ON $pos $rep 900 4-7 rec &
    wait
    # the first runs of this start: if they reached no model, nothing more is started
    if [ $FIRST = 1 ]; then
      FIRST=0
      after=$(python3 -I rig/cost_r.py total $P.)
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) <= float(sys.argv[2]) else 1)' "$after" "$total"; then
        rm -rf "runs/$P/OFF-$iid-r$rep" "runs/$P/ON-$iid-r$rep"
        STOPPED="the first runs cost nothing: no model was reached"; break 2
      fi
    fi
  done
done >> $L/bench-$P.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 120 runs were started}. spent: $(python3 -I rig/cost_r.py total $P.)"; } >> $L/bench-$P-chain.log
sh rig/eval_swe.sh $P 4 > $L/bench-$P-eval.log 2>&1
python3 -I rig/cost_r.py runs $P. > $L/bench-$P-cost.log 2>&1
sh rig/rec.sh stop >> $L/bench-$P-chain.log 2>&1
date >> $L/bench-$P-chain.log
echo "${STOPPED:-complete}" > runs/$P.done
