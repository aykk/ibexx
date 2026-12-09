#!/bin/sh
# test V, the counted batch: 4 tasks x plain and pressed x three tools x 2 passes, pass 1 of
# everything before pass 2, then grading and the table. writes runs/v.done at the end.
# usage: chain_v.sh [cap seconds, default 600]
# the three tools of a cell run one after the other, each alone on four cores with 6 GB at most:
# the machine has 10 GB, and a run of test S's headroom check was lost to a 3 GB limit.
# it can be started again after a break: a run that left its meta.json is not done twice.
# a run that ends without a meta.json (stopped from outside, the memory limit) is tried once more.
# money: the recorder's total for this test is read before every cell, and nothing new starts at 14 dollars.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT=14
CAP=${1:-600}
TASKS="electricity PhishingWebsites satimage nomao"
export PATH=$HOME/.npm-global/bin:$PATH
cd $B || exit 1
mkdir -p runs/v
if [ -f runs/v.pid ] && kill -0 "$(cat runs/v.pid)" 2> /dev/null; then echo "the batch is already running, pid $(cat runs/v.pid)"; exit 1; fi
echo $$ > runs/v.pid
trap 'rm -f runs/v.pid' EXIT
rm -f runs/v.done
sh rig/rec_st.sh s start >> $L/bench-v-chain.log 2>&1 || { echo "no recorder" >> $L/bench-v-chain.log; exit 1; }
BIN=$HOME/ibexx-eval/ibexx-v/target/release/ibexx
{
  echo "batch started $(date), cap $CAP s"
  echo "claude code: $(claude --version 2>&1 | head -1)"
  echo "pi: $(pi --version 2>&1 | head -1)"
  echo "ibexx: $($BIN --version) at $(git -C $HOME/ibexx-eval/ibexx-v rev-parse HEAD), binary sha256 $(sha256sum $BIN | cut -c1-64)"
} >> runs/v/_versions.txt
date >> $L/bench-v-chain.log
if systemd-run --user --scope -q true 2> /dev/null; then BOX="systemd-run --user --scope -q -p MemoryMax=6G -p MemorySwapMax=0"; else BOX=""; fi
echo "memory limit per run: ${BOX:-none could be set}" >> runs/v/_versions.txt

one() { # arm task cond rep
  [ -f "runs/v/$1-$2-$3-r$4/meta.json" ] && return
  $BOX sh rig/run_v.sh v "$1" "$2" "$3" "$4" "$CAP" 0-3 rec
  if [ ! -f "runs/v/$1-$2-$3-r$4/meta.json" ]; then
    echo "$1 $2 $3 r$4 ended without a result: once more"
    $BOX sh rig/run_v.sh v "$1" "$2" "$3" "$4" "$CAP" 0-3 rec
  fi
}

STOPPED=""
for rep in 1 2; do
  for task in $TASKS; do
    for cond in plain pressed; do
      total=$(python3 -I rig/cost_v.py); code=$?
      if [ $code -ne 0 ]; then STOPPED="a model without a price was seen"; break 3; fi
      if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; break 3; fi
      echo "--- pass $rep task $task $cond, spent so far $total"
      one PI "$task" "$cond" $rep
      one CC "$task" "$cond" $rep
      one IB "$task" "$cond" $rep
    done
  done
done >> $L/bench-v.log 2>&1
{ date; echo "runs over. ${STOPPED:-all 48 runs were started}. spent: $(python3 -I rig/cost_v.py)"; } >> $L/bench-v-chain.log
taskset -c 0-3 mlenv/bin/python rig/grade_v.py runs/v secret/s rig > $L/bench-v-grade.log 2>&1
python3 -I rig/collect_v.py runs/v > $L/bench-v-table.log 2>&1
python3 -I rig/cost_st.py s runs v. > $L/bench-v-cost.log 2>&1
sh rig/rec_st.sh s stop >> $L/bench-v-chain.log 2>&1
date >> $L/bench-v-chain.log
echo "${STOPPED:-complete}" > runs/v.done
tail -40 $L/bench-v-table.log
