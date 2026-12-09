#!/bin/sh
# test T, the counted batch: 12 jobs, three arms side by side, pass 1 of every job before pass 2,
# then the table. writes runs/t.done at the end. usage: chain_t.sh [cores for CC] [for PI] [for IB]
# (default 0-3 4-7 8-11). it can be started again after a break: a run that left its meta.json is
# not done twice. a run in which nothing could be sent mid-work is done again once.
# money: the recorder's running total is read before every job, and nothing new starts at 9 dollars.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT=9
export PATH=$HOME/.npm-global/bin:$PATH
cd $B || exit 1
mkdir -p runs/t
if [ -f runs/t.pid ] && kill -0 "$(cat runs/t.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/t.pid)"; exit 1; fi
# tests R and S hold cores 0-11, and S measures against a time limit: beside either, this test
# must be given other cores (its own work is light: `chain_t.sh 12-15 12-15 12-15` will do)
for other in r s; do
  if [ -f runs/$other.pid ] && kill -0 "$(cat runs/$other.pid)" 2> /dev/null && [ $# -lt 3 ]; then echo "test $other is running on cores 0-11: give three other core sets, or wait"; exit 1; fi
done
C1=${1:-0-3}; C2=${2:-4-7}; C3=${3:-8-11}
echo $$ > runs/t.pid
trap 'rm -f runs/t.pid' EXIT
rm -f runs/t.done
sh rig/rec_st.sh t start >> $L/bench-t-chain.log 2>&1 || { echo "no recorder" >> $L/bench-t-chain.log; exit 1; }
{
  echo "batch started $(date), cores $C1 $C2 $C3"
  echo "claude code: $(claude --version 2>&1 | head -1)"
  echo "pi: $(pi --version 2>&1 | head -1)"
  echo "ibexx: $($HOME/ibexx-eval/ibexx-st/target/release/ibexx --version) at $(git -C $HOME/ibexx-eval/ibexx-st rev-parse HEAD), binary sha256 $(sha256sum $HOME/ibexx-eval/ibexx-st/target/release/ibexx | cut -c1-64)"
  echo "other batches running: $(cat runs/r.pid runs/s.pid 2> /dev/null | tr '\n' ' ')"
} >> runs/t/_versions.txt
date >> $L/bench-t-chain.log

done_already() { [ -f "runs/t/$1-$2-r$3/meta.json" ]; }
sent() { python3 -I -c 'import json,sys; sys.exit(0 if json.load(open(sys.argv[1]))["sent"] else 1)' "runs/t/$1-$2-r$3/meta.json"; }

STOPPED=""
for rep in 1 2; do
  for job in $(python3 -I -c 'import json,sys; print(" ".join(json.load(open(sys.argv[1]))))' secret/t/jobs/order.json); do
    if done_already CC "$job" $rep && done_already PI "$job" $rep && done_already IB "$job" $rep; then continue; fi
    total=$(python3 -I rig/cost_st.py t total); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep job $job, spent so far $total"
    done_already CC "$job" $rep || sh rig/run_t.sh t CC "$job" $rep "$C1" &
    done_already PI "$job" $rep || sh rig/run_t.sh t PI "$job" $rep "$C2" &
    done_already IB "$job" $rep || sh rig/run_t.sh t IB "$job" $rep "$C3" &
    wait
    for arm in CC PI IB; do
      case $arm in CC) cores=$C1 ;; PI) cores=$C2 ;; IB) cores=$C3 ;; esac
      if ! sent $arm "$job" $rep && [ ! -f "runs/t/$arm-$job-r$rep-again/meta.json" ]; then sh rig/run_t.sh t $arm "$job" $rep "$cores" -again; fi
    done
  done
done >> $L/bench-t.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 72 runs were started}. spent: $(python3 -I rig/cost_st.py t total)"; } >> $L/bench-t-chain.log
python3 -I rig/collect_t.py runs/t > $L/bench-t-table.log 2>&1
python3 -I rig/cost_st.py t runs t. > $L/bench-t-cost.log 2>&1
sh rig/rec_st.sh t stop >> $L/bench-t-chain.log 2>&1
date >> $L/bench-t-chain.log
echo "${STOPPED:-complete}" > runs/t.done
tail -30 $L/bench-t-table.log
