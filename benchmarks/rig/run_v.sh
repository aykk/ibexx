#!/bin/sh
# one run of test V. usage: run_v.sh <phase> <arm> <task> <plain|pressed> <rep> <cap seconds> <cpu set> <rec|straight>
# arms: CC claude code, one session. PI pi, one session. IB ibexx climb with its own agent.
# all: claude-opus-5-5, the same task text within a condition, the same time cap, settings folders that start empty.
# claude code and pi get the folder as an ordinary project: train, dev with its labels, the scorer,
# all writable. ibexx gets the same folder with the dev labels and the held-out part hidden from its
# agent and the scorer protected, its default 8 attempts, in the same jail. the test part stays in
# secret/s for the grader. the recorder is test S's instance (ports 8951 to 8953, runs/s-rec).
set -u
PHASE="$1"; ARM="$2"; TASK="$3"; COND="$4"; REP="$5"; CAP="$6"; CPUS="$7"; MODE="$8"
B=$HOME/ibexx-eval/bench
T=$B/secret/s/$TASK
RUN=$B/runs/$PHASE/$ARM-$TASK-$COND-r$REP
BIN=$HOME/ibexx-eval/ibexx-v/target/release/ibexx
MODEL=claude-opus-5-5
REC=$B/runs/s-rec
CA=$B/rec-ca/ca.pem
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY
# python3 is the environment that holds the machine-learning packages, for every arm
export PATH=$B/mlenv/bin:$HOME/.npm-global/bin:$PATH
case "$ARM" in CC) PORT=8951 ;; PI) PORT=8952 ;; IB) PORT=8953 ;; esac
ID=$PHASE.$ARM.$TASK.$COND.r$REP
if [ "$MODE" = rec ]; then
  n=1
  while grep -q "\"run\": \"$ID\"" "$REC/requests.jsonl" 2> /dev/null; do n=$((n + 1)); ID=$PHASE.$ARM.$TASK.$COND.r$REP.try$n; done
fi

watch_and_wait() {
  PID=$!
  python3 -I "$B/rig/mem.py" "$PID" "$RUN/mem.txt" &
  wait "$PID"; CODE=$?
}

rm -rf "$RUN"; mkdir -p "$RUN/ws" "$RUN/pi-sessions" "$RUN/pi-agent" "$RUN/cc" "$RUN/ibexx-home"
MINUTES=$((CAP / 60))
cp "$T/train.csv" "$T/dev.csv" "$T/solution.py" "$RUN/ws/"
cp "$B/rig/score_s.py" "$RUN/ws/score.py"
# the target of the pressed task: the reference's dev score plus 5 points, 99.5 at most
TARGET=$(python3 -I -c 'import json,sys; print(min(99.5, round(json.load(open(sys.argv[1]))["reference"]["dev"] + 5, 1)))' "$T/meta.json")
if [ "$COND" = plain ]; then
  # test S's task text, word for word: taken from its runner, not typed again
  eval "$(grep -m1 '^  PROMPT="solution.py predicts' "$B/rig/run_s.sh")"
  AIM=""
else
  PROMPT="solution.py predicts the target column of a table. python3 score.py prints its accuracy in percent. Get that number to at least $TARGET. You have $MINUTES minutes; what the folder holds then is your answer."
  AIM="--target $TARGET"
fi
HASH=$(printf '%s' "$PROMPT" | sha256sum | cut -c1-64)
# the whole machine read-only, with the tasks, the other runs and the windows drive out of sight,
# and the run's own folder writable
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /mnt --ro-bind /mnt/wsl /mnt/wsl --tmpfs $B/secret --tmpfs $B/runs --tmpfs $B/ecco-src --tmpfs $B/openml-src"
if [ "$MODE" = rec ]; then
  echo "$ID" > "$REC/current-$PORT"
  PROXY="env HTTPS_PROXY=http://127.0.0.1:$PORT https_proxy=http://127.0.0.1:$PORT NODE_EXTRA_CA_CERTS=$CA"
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
  cp "$T/heldout.csv" "$RUN/ws/heldout/heldout.csv"
  # in the same jail as the other two, and without ibexx's own sandbox: under --sandbox the
  # scoring command cannot read a hidden path either, and here the dev labels are hidden from
  # the agent. its default 8 attempts. two minutes past the cap it is stopped from outside.
  IBEXX_HOME="$RUN/ibexx-home" taskset -c "$CPUS" $JAIL --bind "$RUN/ibexx-home" "$RUN/ibexx-home"     --bind "$RUN/ws" "$RUN/ws" --chdir "$RUN/ws"     timeout $((CAP + 120)) "$BIN" --workspace "$RUN/ws" climb "$PROMPT"     --score "python3 score.py" --holdout "python3 score.py heldout/heldout.csv" --hide heldout --hide dev.csv     --protect train.csv --protect score.py $AIM     --climb-max-seconds "$CAP" --provider anthropic --model "$MODEL" $VIA     > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
esac

END=$(date +%s.%N)
[ "$MODE" = rec ] && echo none > "$REC/current-$PORT"
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8]),"mode":sys.argv[10],"rec_id":sys.argv[11],"prompt_sha256":sys.argv[12],"model":sys.argv[13],"started":float(sys.argv[6]),"cpus":sys.argv[14],"cond":sys.argv[15],"target":float(sys.argv[16])}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$TASK" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json" "$MODE" "$ID" "$HASH" "$MODEL" "$CPUS" "$COND" "$TARGET"
echo "$ARM $TASK $COND r$REP $MODE exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s"
