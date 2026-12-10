#!/bin/sh
# test U, the counted batch: the first test's 28 exercises, ONCE and LOOP side by side on their
# own cores, pass 1 of every task before pass 2. usage: chain_u.sh <dollars at which nothing new
# starts> [cap seconds, default 600]. writes runs/u.done at the end. it can be started again after
# a break: a run that already left its meta.json is not done twice.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT="$1"; CAP=${2:-600}
cd $B || exit 1
mkdir -p runs/u
if [ -f runs/u.pid ] && kill -0 "$(cat runs/u.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/u.pid)"; exit 1; fi
echo $$ > runs/u.pid
trap 'rm -f runs/u.pid' EXIT
rm -f runs/u.done
sh rig/rec.sh start >> $L/bench-u-chain.log 2>&1 || { echo "no recorder" >> $L/bench-u-chain.log; exit 1; }
{
  echo "batch started $(date)"
  echo "ibexx: $($HOME/ibexx-eval/ibexx-bin-l/ibexx --version) at $(cat $HOME/ibexx-eval/ibexx-bin-l/commit), binary sha256 $(sha256sum $HOME/ibexx-eval/ibexx-bin-l/ibexx | cut -c1-64)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
} >> runs/u/_versions.txt
date >> $L/bench-u-chain.log

done_already() { [ -f "runs/u/$1-$2-r$3/meta.json" ]; }
TASKS=$(python3 -I -c 'import json,sys; print(" ".join(t for t in json.load(open(sys.argv[1])) if t != "transpose"))' secret/tasks/order.json)

STOPPED=""
FIRST=1
for rep in 1 2; do
  for task in $TASKS; do
    if done_already ONCE "$task" $rep && done_already LOOP "$task" $rep; then continue; fi
    total=$(python3 -I rig/cost_r.py total u.); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $task, spent so far $total"
    done_already ONCE "$task" $rep || sh rig/run_u.sh u ONCE "$task" $rep "$CAP" 0-3 &
    done_already LOOP "$task" $rep || sh rig/run_u.sh u LOOP "$task" $rep "$CAP" 4-7 &
    wait
    if [ $FIRST = 1 ]; then
      FIRST=0
      after=$(python3 -I rig/cost_r.py total u.)
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) <= float(sys.argv[2]) else 1)' "$after" "$total"; then
        rm -rf "runs/u/ONCE-$task-r$rep" "runs/u/LOOP-$task-r$rep"
        STOPPED="the first runs cost nothing: no model was reached"; break 2
      fi
      # the first pair shows whether the rig works: both ended as a run ends, both were graded,
      # and the loop said how its rounds went. if not, no more money goes into it
      good=$(python3 -I -c '
import json, sys
ok = True
for arm in ("ONCE", "LOOP"):
    run = "runs/u/%s-%s-r%s" % (arm, sys.argv[1], sys.argv[2])
    meta = json.load(open(run + "/meta.json")); grade = json.load(open(run + "/grade.json"))
    ok = ok and meta["exit"] in (0, 2) and grade.get("n_locked", 0) > 0
ok = ok and "round" in open("runs/u/LOOP-%s-r%s/out.log" % (sys.argv[1], sys.argv[2])).read()
print("yes" if ok else "no")' "$task" "$rep" 2> /dev/null)
      if [ "${good:-no}" != yes ]; then STOPPED="the first pair did not run as a run should: see its out.log and grade.json"; break 2; fi
    fi
  done
done >> $L/bench-u.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 112 runs were started}. spent: $(python3 -I rig/cost_r.py total u.)"; } >> $L/bench-u-chain.log
python3 -I rig/cost_r.py runs u. > $L/bench-u-cost.log 2>&1
sh rig/rec.sh stop >> $L/bench-u-chain.log 2>&1
date >> $L/bench-u-chain.log
echo "${STOPPED:-complete}" > runs/u.done
