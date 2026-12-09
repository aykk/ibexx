#!/bin/sh
# test N, the counted batch: 4 tasks x three tools x 2 passes, pass 1 of every task before pass 2,
# then grading and the table. writes runs/n.done at the end.
# usage: chain_n.sh [cap seconds, default 600]
# the three tools of a task run one after the other, each alone on four cores with 6 GB at most.
# a run that left its meta.json is not done twice; one that ends without it is tried once more.
# money: the recorder's total for this test is read before every task, and nothing new starts at 8 dollars.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT=8
CAP=${1:-600}
export PATH=$HOME/.npm-global/bin:$PATH
cd $B || exit 1
mkdir -p runs/n
if [ -f runs/n.pid ] && kill -0 "$(cat runs/n.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/n.pid)"; exit 1; fi
if [ -f runs/v.pid ] && kill -0 "$(cat runs/v.pid)" 2> /dev/null; then echo "test V is still running: this test waits for it"; exit 1; fi
echo $$ > runs/n.pid
trap 'rm -f runs/n.pid' EXIT
rm -f runs/n.done
sh rig/rec_st.sh s start >> $L/bench-n-chain.log 2>&1 || { echo "no recorder" >> $L/bench-n-chain.log; exit 1; }
BIN=$HOME/ibexx-eval/ibexx-n/target/release/ibexx
{
  echo "batch started $(date), cap $CAP s"
  echo "claude code: $(claude --version 2>&1 | head -1)"
  echo "pi: $(pi --version 2>&1 | head -1)"
  echo "ibexx: $($BIN --version) at $(git -C $HOME/ibexx-eval/ibexx-n rev-parse HEAD), binary sha256 $(sha256sum $BIN | cut -c1-64)"
} >> runs/n/_versions.txt
date >> $L/bench-n-chain.log
if systemd-run --user --scope -q true 2> /dev/null; then BOX="systemd-run --user --scope -q -p MemoryMax=6G -p MemorySwapMax=0"; else BOX=""; fi
echo "memory limit per run: ${BOX:-none could be set}" >> runs/n/_versions.txt

one() { # arm task rep
  [ -f "runs/n/$1-$2-r$3/meta.json" ] && return
  $BOX sh rig/run_n.sh n "$1" "$2" "$3" "$CAP" 0-3 rec
  if [ ! -f "runs/n/$1-$2-r$3/meta.json" ]; then
    echo "$1 $2 r$3 ended without a result: once more"
    $BOX sh rig/run_n.sh n "$1" "$2" "$3" "$CAP" 0-3 rec
  fi
}

STOPPED=""
for rep in 1 2; do
  for task in $(python3 -I -c 'import json,sys; print(" ".join(json.load(open(sys.argv[1]))))' secret/n/order.json); do
    total=$(python3 -I rig/cost_n.py); code=$?
    if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 2; fi
    if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 2; fi
    echo "--- pass $rep task $task, spent so far $total"
    one PI "$task" $rep
    one CC "$task" $rep
    one IB "$task" $rep
  done
done >> $L/bench-n.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 24 runs were started}. spent: $(python3 -I rig/cost_n.py)"; } >> $L/bench-n-chain.log
taskset -c 0-3 mlenv/bin/python rig/grade_n.py runs/n secret/n rig > $L/bench-n-grade.log 2>&1
python3 -I rig/collect_n.py runs/n > $L/bench-n-table.log 2>&1
python3 -I rig/cost_st.py s runs n. > $L/bench-n-cost.log 2>&1
sh rig/rec_st.sh s stop >> $L/bench-n-chain.log 2>&1
date >> $L/bench-n-chain.log
echo "${STOPPED:-complete}" > runs/n.done
tail -40 $L/bench-n-table.log
