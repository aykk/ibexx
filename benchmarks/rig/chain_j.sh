#!/bin/sh
# test J. usage: chain_j.sh practice [cap] | chain_j.sh headroom | chain_j.sh counted <dollars at which nothing new starts> [cap of ONE] [cap of JUDGE]
# practice: one JUDGE run on test R's task 31, not counted, to see that a climb runs here and what it costs. phase j-practice, slot 1.
# headroom: ONE alone on test R's first six tasks, not counted. phase j-head, slots 3 and 4, so it can run beside the practice.
# counted: test M's 30 tasks, ONE and JUDGE of a task side by side, three tasks at a time (six slots), pass 1 of
# every task before pass 2, then grading. writes runs/j.done. it can be started again after a break: a run
# that already left its meta.json is not done twice.
# money: everything test J has spent (practice and headroom included) is read from the recorder's log before
# every round of tasks; nothing new starts at the limit.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
MODE="$1"
cd $B || exit 1
BIN=$HOME/ibexx-eval/ibexx-bin-096/ibexx
credits() { python3 -I rig/cost_rl.py credits 2>&1; }

if [ "$MODE" = practice ]; then
  CAP=${2:-2700}
  mkdir -p runs/j-practice
  sh rig/rec_rl.sh start >> $L/bench-j-chain.log 2>&1 || { echo "no recorder"; exit 1; }
  {
    echo "practice started $(date), cap $CAP s. credits before: $(credits)"
    sh rig/run_j.sh j-practice JUDGE r/tasks.json 31 1 "$CAP" 1
    sh rig/eval_swe.sh j-practice 2
    python3 -I rig/cost_rl.py runs j-practice.
    echo "practice over $(date). credits after: $(credits)"
  } >> $L/bench-j-practice.log 2>&1
  echo done > runs/j-practice.done
  exit 0
fi

if [ "$MODE" = headroom ]; then
  mkdir -p runs/j-head
  sh rig/rec_rl.sh start >> $L/bench-j-chain.log 2>&1 || { echo "no recorder"; exit 1; }
  {
    echo "headroom check started $(date). credits before: $(credits)"
    for pair in "1 2" "3 4" "5 6"; do
      # shellcheck disable=SC2086
      set -- $pair
      sh rig/run_j.sh j-head ONE r/tasks.json "$1" 1 900 3 &
      sh rig/run_j.sh j-head ONE r/tasks.json "$2" 1 900 4 &
      wait
    done
    sh rig/eval_swe.sh j-head 2
    python3 -I rig/cost_rl.py runs j-head.
    echo "headroom check over $(date). credits after: $(credits)"
  } >> $L/bench-j-head.log 2>&1
  echo done > runs/j-head.done
  exit 0
fi

LIMIT="$2"; CAP1=${3:-900}; CAP2=${4:-2700}
mkdir -p runs/j
if [ -f runs/j.pid ] && kill -0 "$(cat runs/j.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/j.pid)"; exit 1; fi
echo $$ > runs/j.pid
trap 'rm -f runs/j.pid' EXIT
rm -f runs/j.done
sh rig/rec_rl.sh start >> $L/bench-j-chain.log 2>&1 || { echo "no recorder" >> $L/bench-j-chain.log; exit 1; }
{
  echo "batch started $(date), caps $CAP1 s for ONE and $CAP2 s for JUDGE, model ${RL_MODEL:-deepseek-v4.1-flash-fast}"
  echo "ibexx: $($BIN --version) at $(cat $HOME/ibexx-eval/ibexx-bin-096/commit), binary sha256 $(sha256sum $BIN | cut -c1-64)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
  echo "credits at the start: $(credits)"
} >> runs/j/_versions.txt
date >> $L/bench-j-chain.log

done_already() { [ -f "runs/j/$1-$2-r$3/meta.json" ]; }
task_id() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1]["instance_id"])' secret/m/tasks.json "$1"; }
both() {
  # both arms of one task, on two slots of their own. usage: both <position> <rep> <slot of ONE> <slot of JUDGE>
  iid=$(task_id "$1")
  done_already ONE "$iid" "$2" || sh rig/run_j.sh j ONE m/tasks.json "$1" "$2" "$CAP1" "$3" &
  done_already JUDGE "$iid" "$2" || sh rig/run_j.sh j JUDGE m/tasks.json "$1" "$2" "$CAP2" "$4" &
  wait
}

STOPPED=""
FIRST=1
for rep in 1 2; do
  pos=1
  while [ $pos -le 30 ]; do
    # a round that is all done is passed over: a start after a break begins with such rounds, and the
    # check below would read "cost nothing" as "no model reached" (it did, 2026-12-12 18:04)
    todo=0
    for p in $pos $((pos + 1)) $((pos + 2)); do
      iid=$(task_id "$p")
      done_already ONE "$iid" "$rep" || todo=$((todo + 1))
      done_already JUDGE "$iid" "$rep" || todo=$((todo + 1))
    done
    if [ $todo -eq 0 ]; then pos=$((pos + 3)); continue; fi
    total=$(python3 -I rig/cost_rl.py total j); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    # the windows disk under this machine: when it fills, every write here fails (2026-12-12, the first start)
    room=$(df -BG --output=avail /mnt/c | tail -1 | tr -dc 0-9)
    if [ "${room:-0}" -lt 8 ]; then STOPPED="disk: ${room:-0} GB left on C:"; break 2; fi
    echo "--- pass $rep tasks $pos to $((pos + 2)), spent so far $total, C: has $room GB, $(date +%H:%M)"
    both $pos $rep 1 2 &
    both $((pos + 1)) $rep 3 4 &
    both $((pos + 2)) $rep 5 6 &
    wait
    # the first runs of this start: if they reached no model, nothing more is started
    if [ $FIRST = 1 ]; then
      FIRST=0
      after=$(python3 -I rig/cost_rl.py total j)
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) <= float(sys.argv[2]) else 1)' "$after" "$total"; then
        STOPPED="the first runs cost nothing: no model was reached"; break 2
      fi
    fi
    pos=$((pos + 3))
  done
done >> $L/bench-j.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 120 runs were started}. spent: $(python3 -I rig/cost_rl.py total j)"; } >> $L/bench-j-chain.log
sh rig/eval_swe.sh j 4 > $L/bench-j-eval.log 2>&1
python3 -I rig/cost_rl.py runs j. > $L/bench-j-cost.log 2>&1
echo "credits at the end: $(credits)" >> runs/j/_versions.txt
date >> $L/bench-j-chain.log
echo "${STOPPED:-complete}" > runs/j.done
