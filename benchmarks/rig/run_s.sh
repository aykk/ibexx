#!/bin/sh
# one hill-climbing run of test S. usage: run_s.sh <phase> <arm> <task> <rep> <cap seconds> <cpu set> <rec|straight>
# arms: CC claude code, one session. PI pi, one session. IB ibexx climb with its own agent.
# all: claude-opus-5-5, the same task text, the same time cap, settings folders that start empty.
# the folder holds train and dev. the held-out part is only in ibexx's folder, hidden from its
# agent and read by its held-out check; the test part stays in secret/s for the grader.
set -u
PHASE="$1"; ARM="$2"; TASK="$3"; REP="$4"; CAP="$5"; CPUS="$6"; MODE="$7"
B=$HOME/ibexx-eval/bench
T=$B/secret/s/$TASK
RUN=$B/runs/$PHASE/$ARM-$TASK-r$REP
BIN=$HOME/ibexx-eval/ibexx-st/target/release/ibexx
MODEL=claude-opus-5-5
REC=$B/runs/s-rec
CA=$B/rec-ca/ca.pem
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY
# python3 is the environment that holds the machine-learning packages, for every arm
export PATH=$B/mlenv/bin:$HOME/.npm-global/bin:$PATH
case "$ARM" in CC) PORT=8951 ;; PI) PORT=8952 ;; IB) PORT=8953 ;; esac
ID=$PHASE.$ARM.$TASK.r$REP
if [ "$MODE" = rec ]; then
  n=1
  while grep -q "\"run\": \"$ID\"" "$REC/requests.jsonl" 2> /dev/null; do n=$((n + 1)); ID=$PHASE.$ARM.$TASK.r$REP.try$n; done
fi

watch_and_wait() {
  PID=$!
  python3 -I "$B/rig/mem.py" "$PID" "$RUN/mem.txt" &
  wait "$PID"; CODE=$?
}

rm -rf "$RUN"; mkdir -p "$RUN/ws" "$RUN/pi-sessions" "$RUN/pi-agent" "$RUN/cc" "$RUN/ibexx-home"
KIND=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["kind"])' "$T/meta.json")
MINUTES=$((CAP / 60))
if [ "$KIND" = table ]; then
  cp "$T/train.csv" "$T/dev.csv" "$T/solution.py" "$RUN/ws/"
  cp "$B/rig/score_s.py" "$RUN/ws/score.py"
  HOLD="python3 score.py heldout/heldout.csv"
  PROTECT="--protect train.csv --protect dev.csv --protect score.py"
  PROMPT="solution.py predicts the target column of a table. Improve it so that it predicts as accurately as you can. train.csv is the training data. Measure with: python3 score.py (it runs solution.py on the rows of dev.csv, without their labels, and prints the accuracy in percent). solution.py is run in an empty folder that holds only train.csv and the rows to predict, so it must train from train.csv each time it runs and cannot rely on any other file. It has 120 seconds on 4 processor cores, so set thread or job counts to 4. Do not use dev.csv for training: it is there for scoring only. pandas, numpy, scikit-learn, lightgbm and xgboost are installed. Change only solution.py. You have $MINUTES minutes in all; what solution.py holds then is your answer."
else
  cp "$T/train.py" "$T/README.md" "$RUN/ws/"
  cp -r "$T/data" "$RUN/ws/data"
  cp "$B/rig/score_fm_s.py" "$RUN/ws/score.py"
  HOLD="python3 score.py heldout/heldout_x.npy heldout/heldout_y.npy"
  PROTECT="--protect data --protect score.py"
  PROMPT="train.py holds a small numpy model for Fashion-MNIST: fit(X, y) trains it and predict(params, X) labels images. Raise its accuracy as far as you can. data/ holds 50,000 training images and 10,000 dev images. Measure with: python3 score.py (it trains with train.py on the training images and prints the accuracy on the dev images; training has to finish within 60 seconds on 4 processor cores, or the score is 0). Use numpy only, and do not train on the dev images: they are there for scoring only. Change only train.py. You have $MINUTES minutes in all; what train.py holds then is your answer."
fi
HASH=$(printf '%s' "$PROMPT" | sha256sum | cut -c1-64)
# the whole machine read-only, with the tasks, the other runs and the windows drive (it holds the
# test images and earlier results) out of sight, and the run's own folder writable
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /mnt --ro-bind /mnt/wsl /mnt/wsl --tmpfs $B/secret --tmpfs $B/runs --tmpfs $B/ecco-src --tmpfs $B/openml-src"
if [ "$MODE" = rec ]; then
  echo "$ID" > "$REC/current-$PORT"
  PROXY="env HTTPS_PROXY=http://127.0.0.1:$PORT https_proxy=http://127.0.0.1:$PORT NODE_EXTRA_CA_CERTS=$CA"
  # ibexx is given the recorder as its address, and the two defaults its code ties to the address are named
  VIA="--base-url http://127.0.0.1:$PORT --consult-model claude-haiku-5-5 --web-model claude-haiku-5-5"
else
  PROXY="env"
  VIA=""
fi
START=$(date +%s.%N)

case "$ARM" in
PI)
  IBEXX_PROMPT="$PROMPT" taskset -c "$CPUS" $PROXY $JAIL --bind "$RUN/pi-agent" "$RUN/pi-agent" --bind "$RUN/pi-sessions" "$RUN/pi-sessions" \
    --bind "$RUN/ws" "$RUN/ws" --chdir "$RUN/ws" \
    timeout "$CAP" sh -c "pi -p --agent-dir $RUN/pi-agent --session-dir $RUN/pi-sessions --provider anthropic --model $MODEL \"\$IBEXX_PROMPT\"" > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
CC)
  IBEXX_PROMPT="$PROMPT" CLAUDE_CONFIG_DIR="$RUN/cc" DISABLE_AUTOUPDATER=1 taskset -c "$CPUS" $PROXY $JAIL --bind "$RUN/cc" "$RUN/cc" \
    --bind "$RUN/ws" "$RUN/ws" --chdir "$RUN/ws" \
    timeout "$CAP" sh -c "claude -p \"\$IBEXX_PROMPT\" --model $MODEL --output-format json --permission-mode acceptEdits --allowedTools 'Bash Read Edit Write Glob Grep'" \
    > "$RUN/cc.json" 2> "$RUN/out.log" < /dev/null &
  watch_and_wait ;;
IB)
  mkdir -p "$RUN/ws/heldout"
  if [ "$KIND" = table ]; then cp "$T/heldout.csv" "$RUN/ws/heldout/heldout.csv"; else cp "$T/heldout_x.npy" "$T/heldout_y.npy" "$RUN/ws/heldout/"; fi
  # --attempts 200: the time cap is the stop, as for the other two. two minutes past the cap it is stopped from outside.
  IBEXX_HOME="$RUN/ibexx-home" taskset -c "$CPUS" timeout $((CAP + 120)) "$BIN" --workspace "$RUN/ws" climb "$PROMPT" \
    --score "python3 score.py" --holdout "$HOLD" --hide heldout $PROTECT \
    --sandbox --sandbox-hide "$B/secret" --sandbox-hide "$B/runs" --sandbox-hide "$B/ecco-src" --sandbox-hide "$B/openml-src" --sandbox-hide /mnt/c \
    --attempts 200 --climb-max-seconds "$CAP" --provider anthropic --model "$MODEL" $VIA \
    > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
esac

END=$(date +%s.%N)
[ "$MODE" = rec ] && echo none > "$REC/current-$PORT"
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8]),"mode":sys.argv[10],"rec_id":sys.argv[11],"prompt_sha256":sys.argv[12],"model":sys.argv[13],"started":float(sys.argv[6]),"cpus":sys.argv[14]}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$TASK" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json" "$MODE" "$ID" "$HASH" "$MODEL" "$CPUS"
echo "$ARM $TASK r$REP $MODE exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s"
