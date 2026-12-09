#!/bin/sh
# test P2: the plan kept for longer work only. session 101, the branch's new commit, three runs at once.
S=/mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
exec > $L/plan-cost2-queue.log 2>&1
echo "queued $(date -Is)"
cp $S/bench-rig/plan_use.py $S/bench-rig/PREREG.md $B/rig/
sed -i 's/\r$//' $B/rig/plan_use.py
. $HOME/.cargo/env
G=$HOME/ibexx-eval/ibexx-git
cd $G || exit 1
git fetch -q origin feat/show-where-the-work-stands || exit 1
R=$B/runs/plan-cost2
rm -rf $R $R.done; mkdir -p $R
git checkout -q 9333eeb || exit 1
cargo build --release 2>&1 | tail -1
cp target/release/ibexx $HOME/ibexx-eval/ibexx-bin-plan2
echo "plan2: commit $(git rev-parse HEAD), binary $(sha256sum $HOME/ibexx-eval/ibexx-bin-plan2 | cut -c1-16)" | tee -a $R/versions.txt
echo "started $(date -Is)" | tee -a $R/versions.txt
for run in P2-101-r1 P2-101-r2 P2-101-r3; do
  IBEXX_BIN=$HOME/ibexx-eval/ibexx-bin-plan2 python3 -I $B/rig/drive_session.py IBC $B/secret/sessions/dev-101.json $B/secret/tasks $R/$run > $L/plan-cost2-$run.log 2>&1 &
done
wait
echo "ended $(date -Is)" | tee -a $R/versions.txt
M=$B/runs/plan-cost
ALL="$R/P2-101-r1 $R/P2-101-r2 $R/P2-101-r3"
python3 -I $B/rig/check_session.py $ALL > $L/plan-cost2-table.log 2>&1
python3 -I $B/rig/cost_session.py $M/M-101-r1 $M/M-101-r2 $M/M-101-r3 $ALL > $L/plan-cost2-cost.log 2>&1
IBEXX_BIN=$HOME/ibexx-eval/ibexx-bin-plan2 python3 -I $B/rig/plan_use.py $ALL > $L/plan-cost2-use.log 2>&1
touch $R.done
echo "test finished $(date -Is)"
