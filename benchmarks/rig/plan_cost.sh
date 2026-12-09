#!/bin/sh
# test P: what keeping the plan costs. session 101, main against the branch, three runs each, arms mixed.
S=/mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
exec > $L/plan-cost-queue.log 2>&1
echo "queued $(date -Is)"
cp $S/bench-rig/drive_session.py $S/bench-rig/check_session.py $S/bench-rig/cost_session.py $S/bench-rig/plan_use.py $S/bench-rig/PREREG.md $B/rig/
sed -i 's/\r$//' $B/rig/drive_session.py $B/rig/check_session.py $B/rig/cost_session.py $B/rig/plan_use.py
. $HOME/.cargo/env
G=$HOME/ibexx-eval/ibexx-git
[ -d $G/.git ] || git clone -q https://github.com/aykk/ibexx $G
cd $G || exit 1
git fetch -q origin main feat/show-where-the-work-stands || exit 1
R=$B/runs/plan-cost
rm -rf $R $R.done; mkdir -p $R
for pair in "main 300d821" "plan 4ddfed6"; do
  set -- $pair
  git checkout -q $2 || exit 1
  cargo build --release 2>&1 | tail -1
  cp target/release/ibexx $HOME/ibexx-eval/ibexx-bin-$1
  echo "$1: commit $(git rev-parse HEAD), binary $(sha256sum $HOME/ibexx-eval/ibexx-bin-$1 | cut -c1-16)" | tee -a $R/versions.txt
done
echo "started $(date -Is)" | tee -a $R/versions.txt
for wave in "M-101-r1 P-101-r1 M-101-r2" "P-101-r2 M-101-r3 P-101-r3"; do
  for run in $wave; do
    case $run in M-*) bin=main ;; *) bin=plan ;; esac
    IBEXX_BIN=$HOME/ibexx-eval/ibexx-bin-$bin python3 -I $B/rig/drive_session.py IBC $B/secret/sessions/dev-101.json $B/secret/tasks $R/$run > $L/plan-cost-$run.log 2>&1 &
  done
  wait
  echo "wave done $(date -Is): $wave"
done
echo "ended $(date -Is)" | tee -a $R/versions.txt
ALL="$R/M-101-r1 $R/M-101-r2 $R/M-101-r3 $R/P-101-r1 $R/P-101-r2 $R/P-101-r3"
python3 -I $B/rig/check_session.py $ALL > $L/plan-cost-table.log 2>&1
python3 -I $B/rig/cost_session.py $ALL > $L/plan-cost-cost.log 2>&1
IBEXX_BIN=$HOME/ibexx-eval/ibexx-bin-plan python3 -I $B/rig/plan_use.py $R/P-101-r1 $R/P-101-r2 $R/P-101-r3 > $L/plan-cost-use.log 2>&1
touch $R.done
echo "test finished $(date -Is)"
