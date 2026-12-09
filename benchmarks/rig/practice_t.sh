#!/bin/sh
# test T, practice: the practice job (not one of the 12), each tool once, one at a time, on four
# cores test R does not use. shows whether each tool takes a message mid-work the way its docs say,
# and which request carries it. usage: practice_t.sh [arms, default "CC PI IB"] [name suffix]
B=$HOME/ibexx-eval/bench
cd $B || exit 1
sh rig/rec_st.sh t start || exit 1
for arm in ${1:-CC PI IB}; do
  sh rig/run_t.sh t-practice $arm x-practice 1 12-15 ${2:-}
done
echo
python3 -I rig/collect_t.py runs/t-practice
echo
python3 -I rig/cost_st.py t runs t-practice
