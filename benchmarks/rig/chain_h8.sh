#!/bin/sh
# test H8. usage: chain_h8.sh pilot <extra> [messages] | chain_h8.sh counted <extra> <dollars at which the runs are stopped>
# pilot: the development seed 301, W only, the first 40 messages, not counted: tokens and seconds a message,
# and how well the model keeps the rules at all.
# counted: seed 402, generated here once. W twice, D three times, T three times, all eight side by side,
# each through a listener of its own on a recorder of its own (runs/h8-rec, so test J's is left alone).
# a session cannot be taken up again in the middle: a run that broke off is run again from the start.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
MODE="$1"; EXTRA="$2"
export RL_REC=$B/runs/h8-rec RL_PORTS="8971 8972 8973 8974 8975 8976 8977 8978"
cd $B || exit 1
BIN=$HOME/ibexx-eval/ibexx-bin-096/ibexx
credits() { python3 -I rig/cost_rl.py credits 2>&1; }

if [ "$MODE" = pilot ]; then
  N=${3:-40}
  R=$B/runs/h8-pilot
  [ -e "$R/W-301" ] && { echo "the pilot's folder is already there"; exit 1; }
  mkdir -p "$R"
  S=secret/sessions/projlong-301-x$EXTRA.json
  python3 -I rig/gen_project_long.py secret/tasks 301 "$S" "$EXTRA" > $L/h8-pilot.log 2>&1
  sh rig/rec_rl.sh start >> $L/h8-pilot.log 2>&1 || { echo "no recorder"; exit 1; }
  echo "pilot started $(date), $N messages. credits before: $(credits)" >> $L/h8-pilot.log
  python3 -I rig/drive_session_rl.py W "$S" secret/tasks "$R/W-301" 8971 h8-pilot.W-301 "$N" > $L/h8-pilot-W.log 2>&1
  LENIENT=1 python3 -I rig/check_project.py "$R/W-301" > $L/h8-pilot-lenient.log 2>&1
  python3 -I rig/cost_rl.py runs h8-pilot >> $L/h8-pilot.log 2>&1
  echo "pilot over $(date). credits after: $(credits)" >> $L/h8-pilot.log
  echo done > runs/h8-pilot.done
  exit 0
fi

LIMIT="$3"
R=$B/runs/h8
[ -e "$R" ] && { echo "runs/h8 is already there"; exit 1; }
mkdir -p "$R"
S=secret/sessions/projlong-402-x$EXTRA.json
# the held-back seed is generated once
[ -f "$S" ] || python3 -I rig/gen_project_long.py secret/tasks 402 "$S" "$EXTRA" > $L/h8-gen.log 2>&1
sh rig/rec_rl.sh start >> $L/h8-chain.log 2>&1 || { echo "no recorder" >> $L/h8-chain.log; exit 1; }
{
  echo "batch started $(date), extra $EXTRA, model deepseek-v4.1-flash-fast"
  echo "ibexx: $($BIN --version) at $(cat $HOME/ibexx-eval/ibexx-bin-096/commit), binary sha256 $(sha256sum $BIN | cut -c1-64)"
  echo "session: $(sha256sum "$S" | cut -c1-64) $(cat $L/h8-gen.log 2> /dev/null | head -1)"
  echo "credits at the start: $(credits)"
} >> "$R/_versions.txt"
port=8971
ALL=""
for run in W-402-r1 W-402-r2 D-402-r1 D-402-r2 D-402-r3 T-402-r1 T-402-r2 T-402-r3; do
  arm=${run%%-*}
  python3 -I rig/drive_session_rl.py "$arm" "$S" secret/tasks "$R/$run" "$port" "h8.$run" > "$L/h8-$run.log" 2>&1 &
  ALL="$ALL $R/$run"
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
{ date; echo "runs over. ${STOPPED:-all eight ran to their end}. spent: $(python3 -I rig/cost_rl.py total h8)"; } >> $L/h8-chain.log
# shellcheck disable=SC2086
LENIENT=1 python3 -I rig/check_project.py $ALL > $L/h8-lenient.log 2>&1
# shellcheck disable=SC2086
python3 -I rig/check_project.py $ALL > $L/h8-strict.log 2>&1
python3 -I rig/cost_rl.py runs h8. > $L/h8-cost.log 2>&1
echo "credits at the end: $(credits)" >> "$R/_versions.txt"
echo "${STOPPED:-complete}" > runs/h8.done
