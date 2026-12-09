#!/bin/sh
# one weak-model run on a polyglot task. usage: run_weak.sh <phase> <arm> <task> <rep> <cap seconds>
# arms: P1 pi once, PL pi looped until the visible tests pass, IP ibexx climb driving pi,
# IN ibexx climb with its own agent. all on the same local model.
set -u
PHASE="$1"; ARM="$2"; TASK="$3"; REP="$4"; CAP="$5"
B=$HOME/ibexx-eval/bench
T=$B/secret/tasks/$TASK
RUN=$B/runs/$PHASE/$ARM-$TASK-r$REP
BIN=$HOME/ibexx-eval/ibexx/target/release/ibexx
MODEL=qwen-7b-16k
export PATH=$HOME/.npm-global/bin:$PATH

meta() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$T/meta.json" "$1"; }
SOL=$(meta solution); TESTFILE=$(meta test_file); NDEV=$(meta n_dev)

watch_and_wait() {
  PID=$!
  python3 -I "$B/rig/mem.py" "$PID" "$RUN/mem.txt" &
  wait "$PID"; CODE=$?
}

ollama stop "$MODEL" > /dev/null 2>&1
rm -rf "$RUN"; mkdir -p "$RUN/ws" "$RUN/pi-sessions"
cp "$T/INSTRUCTIONS.md" "$T/$SOL" "$B/rig/score.py" "$RUN/ws/"
cp "$T/dev_test.py" "$RUN/ws/$TESTFILE"

PROMPT="Read INSTRUCTIONS.md and implement the solution in $SOL. The tests in $TESTFILE show what is expected. Run them with: python3 score.py $TESTFILE (it lists failing tests and prints how many pass). Change only $SOL."
PI="pi -p --session-dir $RUN/pi-sessions --provider ollama --model $MODEL"
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs $B/secret --tmpfs $B/runs --tmpfs $B/ecco-src"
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
        [ \"\$(python3 score.py $TESTFILE | tail -1)\" = \"$NDEV\" ] && break
      done" > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
IP|IN)
  mkdir -p "$RUN/ws/locked"
  cp "$T/locked_test.py" "$RUN/ws/locked/locked_test.py"
  if [ "$ARM" = "IP" ]; then
    set -- --agent "$PI \"\$IBEXX_PROMPT\"" --agent-writable "$HOME/.pi" --agent-writable "$RUN/pi-sessions" --agent-timeout "$CAP"
  else
    set -- --base-url http://localhost:11434/v1 --model "$MODEL" --yes
  fi
  timeout -k 10 $(( CAP + 120 )) "$BIN" --workspace "$RUN/ws" climb "$PROMPT" \
    --score "python3 score.py $TESTFILE" --holdout "python3 score.py locked/locked_test.py" \
    --hide locked --protect "$TESTFILE" --protect score.py \
    --sandbox --sandbox-hide "$B/secret" --sandbox-hide "$B/runs" --sandbox-hide "$B/ecco-src" \
    --attempts 200 --target "$NDEV" --climb-max-seconds "$CAP" "$@" \
    > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
esac

END=$(date +%s.%N)
GRADE=$(python3 -I "$B/rig/grade.py" "$RUN/ws/$SOL" "$T" "$B/rig/score.py" "$RUN/grade")
echo "$GRADE" > "$RUN/grade.json"
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8])}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$TASK" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json"
echo "$ARM $TASK r$REP exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s $GRADE"
