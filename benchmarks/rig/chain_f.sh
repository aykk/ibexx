#!/bin/sh
# test F. usage: chain_f.sh trial | chain_f.sh counted <number of tasks>
# trial: the trial task, both arms once, to price a run (phase f-trial, not counted).
# counted: the first <number> tasks in turn by project, OFF and ON side by side, pass 1 of every
# task before pass 2 (phase f). it can be started again after a break: a run that already left
# its meta.json is not done twice.
# money: what test F has spent, trial included, is read before every task; nothing new starts at
# 9.40 dollars. the owner's limit is 10.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT=9.40
MODE="$1"; N="${2:-0}"
cd $B || exit 1
case "$MODE" in trial) PHASE=f-trial ;; counted) PHASE=f ;; *) echo "trial or counted"; exit 2 ;; esac
mkdir -p runs/$PHASE
if [ -f runs/f.pid ] && kill -0 "$(cat runs/f.pid)" 2> /dev/null; then echo "test F is already running, pid $(cat runs/f.pid)"; exit 1; fi
echo $$ > runs/f.pid
trap 'rm -f runs/f.pid' EXIT
rm -f runs/$PHASE.done
sh rig/rec.sh start >> $L/bench-f-chain.log 2>&1 || { echo "no recorder" >> $L/bench-f-chain.log; exit 1; }
{
  echo "$PHASE started $(date)"
  echo "ibexx: $($HOME/ibexx-eval/ibexx-bin-f/ibexx --version) at $(cat $HOME/ibexx-eval/ibexx-bin-f/commit), binary sha256 $(sha256sum $HOME/ibexx-eval/ibexx-bin-f/ibexx | cut -c1-64)"
  echo "recorder: $($B/mitmenv/bin/mitmdump --version 2>&1 | head -1)"
} >> runs/$PHASE/_versions.txt
date >> $L/bench-f-chain.log

spent() { python3 -I -c 'import sys; print(round(sum(float(x) for x in sys.argv[1:]), 4))' "$(python3 -I rig/cost_r.py total f.)" "$(python3 -I rig/cost_r.py total f-trial.)"; }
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
echo "tasks: $IDS" >> $L/bench-f-chain.log

STOPPED=""
FIRST=1
for rep in $REPS; do
  for iid in $IDS; do
    if done_already OFF "$iid" $rep && done_already ON "$iid" $rep; then continue; fi
    total=$(spent); code=$?
    if [ $code -ne 0 ] || [ -z "$total" ]; then STOPPED="the cost could not be read"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $iid, spent so far $total"
    done_already OFF "$iid" $rep || sh rig/run_f.sh $PHASE OFF "$iid" $rep 600 &
    done_already ON "$iid" $rep || sh rig/run_f.sh $PHASE ON "$iid" $rep 600 &
    wait
    # the first runs of this start: if they reached no model, nothing more is started
    if [ $FIRST = 1 ]; then
      FIRST=0
      after=$(spent)
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) <= float(sys.argv[2]) else 1)' "$after" "$total"; then
        mkdir -p runs/$PHASE-failed-start; mv "runs/$PHASE/OFF-$iid-r$rep" "runs/$PHASE/ON-$iid-r$rep" runs/$PHASE-failed-start/ 2> /dev/null
        STOPPED="the first runs cost nothing: no model was reached"; break 2
      fi
    fi
  done
done >> $L/bench-f.log 2>&1
{ date; echo "$PHASE runs over. ${STOPPED:-every run was started}. test F has spent: $(spent)"; } >> $L/bench-f-chain.log
sh rig/rec.sh stop >> $L/bench-f-chain.log 2>&1
date >> $L/bench-f-chain.log
echo "${STOPPED:-complete}" > runs/$PHASE.done
