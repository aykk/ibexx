#!/bin/sh
# test H8 after the machine went down (2026-12-12 17:38): the sessions that were cut off are run again
# from the start under new names, as chain_h8.sh says a broken run is. the cut-off ones are put aside
# in runs/h8-broke first, kept and not counted.
# usage: chain_h8_again.sh <dollars in all at which the runs are stopped> <run name> ...
# a run's name begins with its arm: W-402-r3 D-402-r4 T-402-r4.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
LIMIT="$1"; shift
export RL_REC=$B/runs/h8-rec RL_PORTS="8971 8972 8973 8974 8975 8976 8977 8978"
cd $B || exit 1
BIN=$HOME/ibexx-eval/ibexx-bin-096/ibexx
R=$B/runs/h8
S=secret/sessions/projlong-402-x10.json
credits() { python3 -I rig/cost_rl.py credits 2>&1; }
[ -f "$S" ] || { echo "no session file" >> $L/h8-chain.log; exit 1; }
for run in "$@"; do
  [ -e "$R/$run" ] && { echo "$run is already there" >> $L/h8-chain.log; exit 1; }
done
mkdir -p runs/h8-broke
for old in "$R"/*-402-r*; do
  # a session that ran to its end left a mark
  [ -d "$old" ] && [ ! -f "$old/done" ] && mv "$old" runs/h8-broke/
done
rm -f runs/h8.done
sh rig/rec_rl.sh start >> $L/h8-chain.log 2>&1 || { echo "no recorder" >> $L/h8-chain.log; exit 1; }
{
  echo "started again $(date) after the machine went down: $*"
  echo "put aside, not counted: $(ls runs/h8-broke | tr '\n' ' ')"
  echo "ibexx: $($BIN --version) at $(cat $HOME/ibexx-eval/ibexx-bin-096/commit), binary sha256 $(sha256sum $BIN | cut -c1-64)"
  echo "session: $(sha256sum "$S" | cut -c1-64)"
  echo "credits at this start: $(credits)"
} >> "$R/_versions.txt"
port=8971
for run in "$@"; do
  arm=${run%%-*}
  python3 -I rig/drive_session_rl.py "$arm" "$S" secret/tasks "$R/$run" "$port" "h8.$run" > "$L/h8-$run.log" 2>&1 &
  port=$((port + 1))
done
# money and disk are looked at every two minutes while the runs go: at the limit they are stopped
STOPPED=""
while pgrep -f "drive_session_rl.py" > /dev/null; do
  sleep 120
  total=$(python3 -I rig/cost_rl.py total h8)
  room=$(df -BG --output=avail /mnt/c | tail -1 | tr -dc 0-9)
  if python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$total" "$LIMIT"; then STOPPED="money limit: $total dollars spent"; fi
  if [ "${room:-0}" -lt 6 ]; then STOPPED="disk: ${room:-0} GB left on C:"; fi
  if [ -n "$STOPPED" ]; then pkill -f "drive_session_rl.py"; break; fi
done
wait
{ date; echo "runs over, second start. ${STOPPED:-all ran to their end}. spent: $(python3 -I rig/cost_rl.py total h8)"; } >> $L/h8-chain.log
ALL=$(ls -d "$R"/*-402-r*)
# shellcheck disable=SC2086
LENIENT=1 python3 -I rig/check_project.py $ALL > $L/h8-lenient.log 2>&1
# shellcheck disable=SC2086
python3 -I rig/check_project.py $ALL > $L/h8-strict.log 2>&1
python3 -I rig/cost_rl.py runs h8. > $L/h8-cost.log 2>&1
echo "credits at the end: $(credits)" >> "$R/_versions.txt"
echo "${STOPPED:-complete}" > runs/h8.done
