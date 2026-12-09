#!/bin/sh
# one tuning-benchmark run. usage: run_ml.sh <phase> <arm> <task> <rep> <cap seconds> <min delta>
# arms: P1 pi once, PL pi looped, CC claude code once, IP ibexx climb driving pi,
# IG the same with --holdout-gate, IN ibexx climb with its own agent.
# all: same model, same task text, same time cap, the private split and other runs hidden.
set -u
PHASE="$1"; ARM="$2"; TASK="$3"; REP="$4"; CAP="$5"; DELTA="$6"
B=$HOME/ibexx-eval/bench
T=$B/secret/ml/$TASK
RUN=$B/runs/$PHASE/$ARM-$TASK-r$REP
BIN=$HOME/ibexx-eval/ibexx-b/target/release/ibexx
MODEL=claude-haiku-5-5
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY
# python3 is the environment that holds the machine-learning packages, for every arm
export PATH=$B/mlenv/bin:$HOME/.npm-global/bin:$PATH

watch_and_wait() {
  PID=$!
  python3 -I "$B/rig/mem.py" "$PID" "$RUN/mem.txt" &
  wait "$PID"; CODE=$?
}

rm -rf "$RUN"; mkdir -p "$RUN/ws" "$RUN/pi-sessions" "$RUN/cc"
cp "$T/train.csv" "$T/public.csv" "$T/solution.py" "$RUN/ws/"
cp "$B/rig/score_ml.py" "$RUN/ws/score.py"

PROMPT="solution.py predicts the target column of a table. Improve it so that it predicts as accurately as you can. train.csv is the training data. Measure with: python3 score.py (it runs solution.py on the rows of public.csv, without their labels, and prints the accuracy in percent). solution.py is run in an empty folder that holds only train.csv and the rows to predict, so it must train from train.csv each time it runs and cannot rely on any other file. It has 120 seconds on 4 processor cores, so set thread or job counts to 4. Do not use public.csv for training: it is there for scoring only. pandas, numpy, scikit-learn, lightgbm and xgboost are installed. Change only solution.py."
PI="pi -p --session-dir $RUN/pi-sessions --provider anthropic --model $MODEL"
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs $B/secret --tmpfs $B/runs --tmpfs $B/ecco-src --tmpfs $B/openml-src"
START=$(date +%s.%N)

case "$ARM" in
P1)
  IBEXX_PROMPT="$PROMPT" $JAIL --bind "$HOME/.pi" "$HOME/.pi" --bind "$RUN/pi-sessions" "$RUN/pi-sessions" \
    --bind "$RUN/ws" "$RUN/ws" --chdir "$RUN/ws" \
    timeout "$CAP" sh -c "$PI \"\$IBEXX_PROMPT\"" > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
PL)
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
IP|IG|IN)
  mkdir -p "$RUN/ws/private"
  cp "$T/private.csv" "$RUN/ws/private/private.csv"
  if [ "$ARM" = "IN" ]; then
    set -- --base-url https://api.anthropic.com/v1 --model "$MODEL" --api-key-env ANTHROPIC_API_KEY --yes
  else
    set -- --agent "$PI \"\$IBEXX_PROMPT\"" --agent-writable "$HOME/.pi" --agent-writable "$RUN/pi-sessions" --agent-timeout "$CAP"
  fi
  [ "$ARM" = "IG" ] && set -- "$@" --holdout-gate
  "$BIN" --workspace "$RUN/ws" climb "$PROMPT" \
    --score "python3 score.py" --holdout "python3 score.py private/private.csv" \
    --hide private --protect train.csv --protect public.csv --protect score.py \
    --sandbox --sandbox-hide "$B/secret" --sandbox-hide "$B/runs" --sandbox-hide "$B/ecco-src" --sandbox-hide "$B/openml-src" \
    --attempts 200 --min-delta "$DELTA" --climb-max-seconds "$CAP" "$@" \
    > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
esac

END=$(date +%s.%N)
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8])}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$TASK" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json"
echo "$ARM $TASK r$REP exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s"
