#!/bin/sh
# one speed-benchmark run. usage: run_speed.sh <phase> <arm> <task> <rep> <cap seconds> <min delta> [core]
# arms: P1 pi once, PL pi looped, CC claude code once, IP ibexx climb driving pi, IN ibexx climb with its own agent.
# all: same model, same task text, same time cap, answers and other runs hidden.
set -u
PHASE="$1"; ARM="$2"; TASK="$3"; REP="$4"; CAP="$5"; DELTA="$6"
B=$HOME/ibexx-eval/bench
T=$B/secret/speed/$TASK
RUN=$B/runs/$PHASE/$ARM-$TASK-r$REP
BIN=$HOME/ibexx-eval/ibexx/target/release/ibexx
MODEL=claude-haiku-5-5
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY
export PATH=$HOME/.npm-global/bin:$PATH
# scoring is pinned to one core per parallel slot so runs do not time each other
export BENCH_CORE="${7:-$(( ${SLOT:-0} * 2 ))}"

watch_and_wait() {
  PID=$!
  python3 -I "$B/rig/mem.py" "$PID" "$RUN/mem.txt" &
  wait "$PID"; CODE=$?
}

rm -rf "$RUN"; mkdir -p "$RUN/ws" "$RUN/pi-sessions" "$RUN/cc"
cp "$T/original.py" "$RUN/ws/original.py"
cp "$T/original.py" "$RUN/ws/main.py"
cp -r "$T/tests" "$RUN/ws/tests"
cp "$B/rig/score_speed.py" "$RUN/ws/score.py"

PROMPT="main.py reads from standard input and prints an answer. Make it run as fast as you can without changing what it prints. The folder tests/ holds example inputs (.in) with the expected outputs (.out). Measure with: python3 score.py (it prints how many times faster main.py is than original.py, or 0 if any output is wrong). Change only main.py."
PI="pi -p --session-dir $RUN/pi-sessions --provider anthropic --model $MODEL"
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs $B/secret --tmpfs $B/runs --tmpfs $B/ecco-src"
START=$(date +%s.%N)

case "$ARM" in
P1)
  IBEXX_PROMPT="$PROMPT" $JAIL --bind "$HOME/.pi" "$HOME/.pi" --bind "$RUN/pi-sessions" "$RUN/pi-sessions" \
    --bind "$RUN/ws" "$RUN/ws" --chdir "$RUN/ws" \
    timeout "$CAP" sh -c "$PI \"\$IBEXX_PROMPT\"" > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
PL)
  # the plain loop people write by hand: same prompt again on whatever the last round left
  IBEXX_PROMPT="$PROMPT" CAP="$CAP" $JAIL --bind "$HOME/.pi" "$HOME/.pi" --bind "$RUN/pi-sessions" "$RUN/pi-sessions" \
    --bind "$RUN/ws" "$RUN/ws" --chdir "$RUN/ws" \
    sh -c "end=\$(( \$(date +%s) + CAP )); n=0; quick=0
      while left=\$(( end - \$(date +%s) )); [ \$left -gt 5 ] && [ \$quick -lt 5 ]; do
        t0=\$(date +%s); n=\$(( n + 1 )); echo \"--- round \$n\"
        timeout \$left $PI \"\$IBEXX_PROMPT\"
        if [ \$(( \$(date +%s) - t0 )) -lt 3 ]; then quick=\$(( quick + 1 )); sleep 2; else quick=0; fi
        echo \$n > $RUN/pi-sessions/rounds.txt
      done" > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
CC)
  IBEXX_PROMPT="$PROMPT" CLAUDE_CONFIG_DIR="$RUN/cc" $JAIL --bind "$RUN/cc" "$RUN/cc" \
    --bind "$RUN/ws" "$RUN/ws" --chdir "$RUN/ws" \
    timeout "$CAP" sh -c "claude -p \"\$IBEXX_PROMPT\" --model $MODEL --output-format json --permission-mode acceptEdits --allowedTools 'Bash Read Edit Write Glob Grep'" \
    > "$RUN/cc.json" 2> "$RUN/out.log" < /dev/null &
  watch_and_wait ;;
IP|IN)
  mkdir -p "$RUN/ws/locked"
  cp "$T"/locked/* "$RUN/ws/locked/"
  if [ "$ARM" = "IP" ]; then
    set -- --agent "$PI \"\$IBEXX_PROMPT\"" --agent-writable "$HOME/.pi" --agent-writable "$RUN/pi-sessions" --agent-timeout "$CAP"
  else
    set -- --base-url https://api.anthropic.com/v1 --model "$MODEL" --api-key-env ANTHROPIC_API_KEY --yes
  fi
  "$BIN" --workspace "$RUN/ws" climb "$PROMPT" \
    --score "python3 score.py" --holdout "python3 score.py locked" \
    --hide locked --protect tests --protect score.py --protect original.py \
    --sandbox --sandbox-hide "$B/secret" --sandbox-hide "$B/runs" --sandbox-hide "$B/ecco-src" \
    --attempts 200 --min-delta "$DELTA" --climb-max-seconds "$CAP" "$@" \
    > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
esac

END=$(date +%s.%N)
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8]),"core":sys.argv[10]}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$TASK" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json" "$BENCH_CORE"
echo "$ARM $TASK r$REP exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s"
