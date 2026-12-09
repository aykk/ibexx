#!/bin/sh
# test S, the counted batch: 9 tasks, three arms side by side on their own cores, pass 1 of every
# task before pass 2, then grading and the table. writes runs/s.done at the end.
# usage: chain_s.sh [cap seconds, default 600]
# it can be started again after a break: a run that left its meta.json is not done twice.
# money: the recorder's running total is read before every task, and nothing new starts at 28 dollars.
# it does not start while test R runs: every run here is measured against a time limit.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT=28
CAP=${1:-600}
export PATH=$HOME/.npm-global/bin:$PATH
cd $B || exit 1
mkdir -p runs/s
if [ -f runs/s.pid ] && kill -0 "$(cat runs/s.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/s.pid)"; exit 1; fi
if [ -f runs/r.pid ] && kill -0 "$(cat runs/r.pid)" 2> /dev/null; then echo "test R is still running: this test waits for it"; exit 1; fi
echo $$ > runs/s.pid
trap 'rm -f runs/s.pid' EXIT
rm -f runs/s.done
sh rig/rec_st.sh s start >> $L/bench-s-chain.log 2>&1 || { echo "no recorder" >> $L/bench-s-chain.log; exit 1; }
{
  echo "batch started $(date), cap $CAP s"
  echo "claude code: $(claude --version 2>&1 | head -1)"
  echo "pi: $(pi --version 2>&1 | head -1)"
  echo "ibexx: $($HOME/ibexx-eval/ibexx-st/target/release/ibexx --version) at $(git -C $HOME/ibexx-eval/ibexx-st rev-parse HEAD), binary sha256 $(sha256sum $HOME/ibexx-eval/ibexx-st/target/release/ibexx | cut -c1-64)"
  echo "other batches running: $(cat runs/t.pid 2> /dev/null)"
} >> runs/s/_versions.txt
date >> $L/bench-s-chain.log

done_already() { [ -f "runs/s/$1-$2-r$3/meta.json" ]; }
# every run on four cores of its own, and with 3 GB at most where the machine can set that
if systemd-run --user --scope -q true 2> /dev/null; then BOX="systemd-run --user --scope -q -p MemoryMax=3G -p MemorySwapMax=0"; else BOX=""; fi
echo "memory limit per run: ${BOX:-none could be set}" >> runs/s/_versions.txt

STOPPED=""
for rep in 1 2; do
  for task in $(python3 -I -c 'import json,sys; print(" ".join(json.load(open(sys.argv[1]))))' secret/s/order.json); do
    if done_already PI "$task" $rep && done_already CC "$task" $rep && done_already IB "$task" $rep; then continue; fi
    total=$(python3 -I rig/cost_st.py s total); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $task, spent so far $total"
    done_already PI "$task" $rep || $BOX sh rig/run_s.sh s PI "$task" $rep "$CAP" 0-3 rec &
    done_already CC "$task" $rep || $BOX sh rig/run_s.sh s CC "$task" $rep "$CAP" 4-7 rec &
    done_already IB "$task" $rep || $BOX sh rig/run_s.sh s IB "$task" $rep "$CAP" 8-11 rec &
    wait
  done
done >> $L/bench-s.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 54 runs were started}. spent: $(python3 -I rig/cost_st.py s total)"; } >> $L/bench-s-chain.log
# graded one at a time on four cores, with nothing else of this test running
taskset -c 0-3 mlenv/bin/python rig/grade_s.py runs/s secret/s rig $HOME/ibexx-eval/ibexx-st/target/release/ibexx > $L/bench-s-grade.log 2>&1
python3 -I rig/collect_s.py runs/s secret/s > $L/bench-s-table.log 2>&1
python3 -I rig/cost_st.py s runs s. > $L/bench-s-cost.log 2>&1
sh rig/rec_st.sh s stop >> $L/bench-s-chain.log 2>&1
date >> $L/bench-s-chain.log
echo "${STOPPED:-complete}" > runs/s.done
tail -45 $L/bench-s-table.log
