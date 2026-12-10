#!/bin/sh
# test F2s: the map arm of test F2 against itself. usage: chain_f2s.sh
# all 32 tasks in turn by project, arms A and B (the same) side by side, pass 1 of every task
# before pass 2 (phase f2s). it can be started again after a break: a run that already left its
# meta.json is not done twice.
# money: the test's own total is read before every task; nothing new starts at 0.65 dollars.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT=0.65
MODE=counted; N=32
F_MODEL=claude-haiku-5-5; export F_MODEL
cd $B || exit 1
PHASE=f2s
mkdir -p runs/$PHASE
if [ -f runs/f2s.pid ] && kill -0 "$(cat runs/f2s.pid)" 2> /dev/null; then echo "test F2s is already running, pid $(cat runs/f2s.pid)"; exit 1; fi
echo $$ > runs/f2s.pid
trap 'rm -f runs/f2s.pid' EXIT
rm -f runs/$PHASE.done
sh rig/rec.sh start >> $L/bench-f2s-chain.log 2>&1 || { echo "no recorder" >> $L/bench-f2s-chain.log; exit 1; }
{
  echo "$PHASE started $(date)"
  echo "ibexx: $($HOME/ibexx-eval/ibexx-bin-f/ibexx --version) at $(cat $HOME/ibexx-eval/ibexx-bin-f/commit), binary sha256 $(sha256sum $HOME/ibexx-eval/ibexx-bin-f/ibexx | cut -c1-64)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
} >> runs/$PHASE/_versions.txt
date >> $L/bench-f2s-chain.log

spent() { python3 -I rig/cost_r.py total f2s.; }
done_already() { [ -f "runs/$PHASE/$1-$2-r$3/meta.json" ]; }

if [ "$MODE" = trial ]; then
  IDS=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["trial"]["id"])' secret/f/tasks.json)
  REPS="1"
else
  # in turn by project: the first task of each, then the second of each
  IDS=$(python3 -I -c 'import json,sys
tasks = json.load(open(sys.argv[1]))["tasks"]
repos = []
for t in tasks:
    if t["repo"] not in repos:
        repos.append(t["repo"])
by = {r: [t["id"] for t in tasks if t["repo"] == r] for r in repos}
order = [by[r][i] for i in range(max(len(v) for v in by.values())) for r in repos if i < len(by[r])]
print(" ".join(order[:int(sys.argv[2])]))' secret/f/tasks.json "$N")
  REPS="1 2"
fi
echo "tasks: $IDS" >> $L/bench-f2s-chain.log

STOPPED=""
FIRST=1
for rep in $REPS; do
  for iid in $IDS; do
    if done_already A "$iid" $rep && done_already B "$iid" $rep; then continue; fi
    total=$(spent); code=$?
    if [ $code -ne 0 ] || [ -z "$total" ]; then STOPPED="the cost could not be read"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $iid, spent so far $total"
    done_already A "$iid" $rep || sh rig/run_f2s.sh $PHASE A "$iid" $rep 600 &
    done_already B "$iid" $rep || sh rig/run_f2s.sh $PHASE B "$iid" $rep 600 &
    wait
    # the first runs of this start: if they reached no model, nothing more is started
    if [ $FIRST = 1 ]; then
      FIRST=0
      after=$(spent)
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) <= float(sys.argv[2]) else 1)' "$after" "$total"; then
        mkdir -p runs/$PHASE-failed-start; mv "runs/$PHASE/A-$iid-r$rep" "runs/$PHASE/B-$iid-r$rep" runs/$PHASE-failed-start/ 2> /dev/null
        STOPPED="the first runs cost nothing: no model was reached"; break 2
      fi
    fi
  done
done >> $L/bench-f2s.log 2>&1
{ date; echo "$PHASE runs over. ${STOPPED:-every run was started}. test F2s has spent: $(spent)"; } >> $L/bench-f2s-chain.log
sh rig/rec.sh stop >> $L/bench-f2s-chain.log 2>&1
date >> $L/bench-f2s-chain.log
echo "${STOPPED:-complete}" > runs/$PHASE.done
