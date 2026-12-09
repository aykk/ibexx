#!/bin/sh
# test V, practice: one task that is not among the four (phoneme), pressed, each tool once, then
# graded. not counted. shows that the three runners and the grader work with a live model, and
# what a run costs. usage: prac_v.sh [cap seconds, default 600]
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
CAP=${1:-600}
export PATH=$HOME/.npm-global/bin:$PATH
cd $B || exit 1
sh rig/rec_st.sh s start || exit 1
if systemd-run --user --scope -q true 2> /dev/null; then BOX="systemd-run --user --scope -q -p MemoryMax=6G -p MemorySwapMax=0"; else BOX=""; fi
echo "memory limit per run: ${BOX:-none could be set}"
for arm in PI CC IB; do
  $BOX sh rig/run_v.sh v-prac $arm phoneme pressed 1 "$CAP" 0-3 rec
done 2>&1 | tee -a $L/bench-v-prac.log
taskset -c 0-3 mlenv/bin/python rig/grade_v.py runs/v-prac secret/s rig >> $L/bench-v-prac.log 2>&1
python3 -I rig/collect_v.py runs/v-prac | tee $L/bench-v-prac-table.log
python3 -I rig/cost_st.py s runs v-prac | tee -a $L/bench-v-prac-table.log
