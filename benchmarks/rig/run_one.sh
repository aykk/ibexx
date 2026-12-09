#!/bin/sh
# one benchmark run. usage: run_one.sh <phase> <arm A|B> <task> <rep> <cap seconds>
# arm A: pi alone, one session. arm B: pi inside an ibexx climb.
# both: same model, same task text, same time cap, same view of the disk
# (answers and other runs hidden), graded the same way afterwards.
set -u
PHASE="$1"; ARM="$2"; TASK="$3"; REP="$4"; CAP="$5"
B=$HOME/ibexx-eval/bench
T=$B/secret/tasks/$TASK
RUN=$B/runs/$PHASE/$ARM-$TASK-r$REP
BIN=$HOME/ibexx-eval/ibexx/target/release/ibexx
MODEL=claude-haiku-5-5
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY
export PATH=$HOME/.npm-global/bin:$PATH

meta() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$T/meta.json" "$1"; }
SOL=$(meta solution); TESTFILE=$(meta test_file); NDEV=$(meta n_dev)

# sample the memory of everything the run starts, then wait for it
watch_and_wait() {
  PID=$!
  python3 -I "$B/rig/mem.py" "$PID" "$RUN/mem.txt" &
  wait "$PID"; CODE=$?
}

rm -rf "$RUN"; mkdir -p "$RUN/ws" "$RUN/pi-sessions"
cp "$T/INSTRUCTIONS.md" "$T/$SOL" "$B/rig/score.py" "$RUN/ws/"
cp "$T/dev_test.py" "$RUN/ws/$TESTFILE"

PROMPT="Read INSTRUCTIONS.md and implement the solution in $SOL. The tests in $TESTFILE show what is expected. Run them with: python3 score.py $TESTFILE (it lists failing tests and prints how many pass). Change only $SOL."
PI="pi -p --session-dir $RUN/pi-sessions --provider anthropic --model $MODEL"
START=$(date +%s.%N)

if [ "$ARM" = "A" ]; then
  IBEXX_PROMPT="$PROMPT" /usr/bin/time -v -o "$RUN/time.txt" \
    bwrap --unshare-pid --die-with-parent --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp \
      --tmpfs "$B/secret" --tmpfs "$B/runs" \
      --bind "$HOME/.pi" "$HOME/.pi" --bind "$RUN/pi-sessions" "$RUN/pi-sessions" \
      --bind "$RUN/ws" "$RUN/ws" --chdir "$RUN/ws" \
      timeout "$CAP" sh -c "$PI \"\$IBEXX_PROMPT\"" > "$RUN/out.log" 2>&1 &
  watch_and_wait
else
  mkdir -p "$RUN/ws/locked"
  cp "$T/locked_test.py" "$RUN/ws/locked/locked_test.py"
  /usr/bin/time -v -o "$RUN/time.txt" \
    "$BIN" --workspace "$RUN/ws" climb "$PROMPT" \
      --score "python3 score.py $TESTFILE" --holdout "python3 score.py locked/locked_test.py" \
      --hide locked --protect "$TESTFILE" --protect score.py \
      --sandbox --sandbox-hide "$B/secret" --sandbox-hide "$B/runs" \
      --agent "$PI \"\$IBEXX_PROMPT\"" \
      --agent-writable "$HOME/.pi" --agent-writable "$RUN/pi-sessions" \
      --attempts 20 --target "$NDEV" --climb-max-seconds "$CAP" --agent-timeout "$CAP" \
      > "$RUN/out.log" 2>&1 &
  watch_and_wait
fi

END=$(date +%s.%N)
GRADE=$(python3 -I "$B/rig/grade.py" "$RUN/ws/$SOL" "$T" "$B/rig/score.py" "$RUN/grade")
echo "$GRADE" > "$RUN/grade.json"
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8])}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$TASK" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json"
echo "$ARM $TASK r$REP exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s $GRADE"
