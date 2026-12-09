#!/bin/sh
# test R, the counted batch: 30 tasks, three arms side by side on their own cores, pass 1 of every
# task before pass 2, then grading and the table. no arguments. writes runs/r.done at the end.
# it can be started again after a break: a run that already left its meta.json is not done twice.
# money: the recorder's running total is read before every task, and nothing new starts at 66 dollars.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT=66
export PATH=$HOME/.npm-global/bin:$PATH
cd $B || exit 1
mkdir -p runs/r
# one batch at a time: two would share the recorder's listeners and mix up whose request is whose
if [ -f runs/r.pid ] && kill -0 "$(cat runs/r.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/r.pid)"; exit 1; fi
echo $$ > runs/r.pid
trap 'rm -f runs/r.pid' EXIT
rm -f runs/r.done
sh rig/rec.sh start >> $L/bench-r-chain.log 2>&1 || { echo "no recorder" >> $L/bench-r-chain.log; exit 1; }
{
  echo "batch started $(date)"
  echo "claude code: $(claude --version 2>&1 | head -1)"
  echo "pi: $(pi --version 2>&1 | head -1)"
  echo "ibexx: $($HOME/ibexx-eval/ibexx-r/target/release/ibexx --version) at $(git -C $HOME/ibexx-eval/ibexx-r rev-parse HEAD), binary sha256 $(sha256sum $HOME/ibexx-eval/ibexx-r/target/release/ibexx | cut -c1-64)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
} >> runs/r/_versions.txt
date >> $L/bench-r-chain.log

done_already() { [ -f "runs/r/$1-$2-r$3/meta.json" ]; }
task_id() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1]["instance_id"])' secret/r/tasks.json "$1"; }

STOPPED=""
for rep in 1 2; do
  for pos in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30; do
    iid=$(task_id $pos)
    if done_already PI "$iid" $rep && done_already CC "$iid" $rep && done_already IB "$iid" $rep; then continue; fi
    total=$(python3 -I rig/cost_r.py total); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $pos $iid, spent so far $total"
    done_already PI "$iid" $rep || sh rig/run_r.sh r PI $pos $rep 900 0-3 rec &
    done_already CC "$iid" $rep || sh rig/run_r.sh r CC $pos $rep 900 4-7 rec &
    done_already IB "$iid" $rep || sh rig/run_r.sh r IB $pos $rep 900 8-11 rec &
    wait
  done
done >> $L/bench-r.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 180 runs were started}. spent: $(python3 -I rig/cost_r.py total)"; } >> $L/bench-r-chain.log
sh rig/eval_swe.sh r 4 > $L/bench-r-eval.log 2>&1
python3 -I rig/collect_r.py runs/r > $L/bench-r-table.log 2>&1
python3 -I rig/cost_r.py runs r. > $L/bench-r-cost.log 2>&1
sh rig/rec.sh stop >> $L/bench-r-chain.log 2>&1
date >> $L/bench-r-chain.log
echo "${STOPPED:-complete}" > runs/r.done
tail -40 $L/bench-r-table.log
