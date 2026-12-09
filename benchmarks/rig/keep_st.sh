#!/bin/sh
# copies what tests S and T have made so far to the private results folder on the windows side:
# test T's practice (table, cost, the recorder's log, each run's meta, check and output) and
# test S's preparation (the split log, the order, the dry check). nothing of test R's is touched.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
W=/mnt/c/Users/USER/dev/ibexx/bench/results
cd $B || exit 1
mkdir -p $W/t-practice $W/s-prep
python3 -I rig/collect_t.py runs/t-practice > $W/t-practice/table.txt
python3 -I rig/cost_st.py t runs > $W/t-practice/cost.txt
python3 -I rig/cost_st.py t shapes > $W/t-practice/settings-seen.txt
cp runs/t-rec/requests.jsonl $W/t-practice/requests.jsonl
cp $L/t-jobs.log $L/t-selfcheck.log $W/t-practice/
for d in runs/t-practice/*/; do
  n=$(basename "$d"); mkdir -p "$W/t-practice/$n"
  cp "$d/meta.json" "$d/check.json" "$d/out.log" "$W/t-practice/$n/"
done
cp $L/s-prep.log secret/s/order.json secret/s/headroom.json $W/s-prep/
[ -f $L/s-dry.log ] && cp $L/s-dry.log $W/s-prep/dry-check.txt
for f in bench-s-head.log bench-s-head-table.log; do [ -f $L/$f ] && cp $L/$f $W/s-prep/; done
ls $W/t-practice $W/s-prep
