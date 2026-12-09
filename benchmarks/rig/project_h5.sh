#!/bin/sh
# test H5: seed 401, the conversation sent whole against shortened at 100,000 tokens, two runs each.
S=/mnt/c/Users/USER/AppData/Local/Temp/claude/s/540322264519/scratchpad
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
exec > $L/project-h5-queue.log 2>&1
echo "queued $(date -Is)"
cp $S/bench-rig/drive_session.py $S/bench-rig/check_project.py $S/bench-rig/cost_session.py $S/bench-rig/PREREG.md $B/rig/
sed -i 's/\r$//' $B/rig/drive_session.py $B/rig/check_project.py $B/rig/cost_session.py
. $HOME/.cargo/env
G=$HOME/ibexx-eval/ibexx-git
cd $G || exit 1
git fetch -q origin feat/shorten-long-conversations || exit 1
git checkout -q 319b325 || exit 1
cargo build --release 2>&1 | tail -1
cp target/release/ibexx $HOME/ibexx-eval/ibexx-bin-shorten
R=$B/runs/project-h5
rm -rf $R $R.done; mkdir -p $R
export IBEXX_BIN=$HOME/ibexx-eval/ibexx-bin-shorten
{ echo "ibexx: commit $(git rev-parse HEAD), binary $(sha256sum $IBEXX_BIN | cut -c1-16)"; echo "started: $(date -Is)"; } | tee $R/versions.txt
for run in W-401-r1 S-401-r1 W-401-r2 S-401-r2; do
  case $run in W-*) arm=IBW ;; *) arm=IBC ;; esac
  python3 -I $B/rig/drive_session.py $arm $B/secret/sessions/proj-401.json $B/secret/tasks $R/$run > $L/project-h5-$run.log 2>&1 &
done
wait
echo "ended: $(date -Is)" | tee -a $R/versions.txt
ALL="$R/W-401-r1 $R/W-401-r2 $R/S-401-r1 $R/S-401-r2"
LENIENT=1 python3 -I $B/rig/check_project.py $ALL > $L/project-h5-lenient.log 2>&1
python3 -I $B/rig/check_project.py $ALL > $L/project-h5-strict.log 2>&1
python3 -I $B/rig/cost_session.py $ALL > $L/project-h5-cost.log 2>&1
touch $R.done
echo "test finished $(date -Is)"
