#!/bin/sh
# one run of test U. usage: run_u.sh <phase> <arm ONCE|LOOP> <task> <rep> <cap seconds> <cpu set>
# ONCE: ibexx run, one piece of work. LOOP: the same with --until on the visible tests and --rounds 5.
# both: haiku 5.5, the first test's task text word for word, the same jail (answers and other runs
# out of sight), the recorder as the api's address, graded afterwards on both halves by grade.py.
# the scorer exits 0 whatever passes, so the check is that its last line is the number of visible tests.
set -u
PHASE="$1"; ARM="$2"; TASK="$3"; REP="$4"; CAP="$5"; CPUS="$6"
B=$HOME/ibexx-eval/bench
T=$B/secret/tasks/$TASK
RUN=$B/runs/$PHASE/$ARM-$TASK-r$REP
BIN=$HOME/ibexx-eval/ibexx-bin-l/ibexx
MODEL=claude-haiku-5-5
REC=$B/runs/r-rec
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY

meta() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$T/meta.json" "$1"; }
SOL=$(meta solution); TESTFILE=$(meta test_file); NDEV=$(meta n_dev)
case "$ARM" in ONCE) PORT=8943 ;; LOOP) PORT=8944 ;; *) echo "arm ONCE or LOOP"; exit 2 ;; esac
ID=$PHASE.$ARM.$TASK.r$REP
n=1
while grep -q "\"run\": \"$ID\"" "$REC/requests.jsonl" 2> /dev/null; do n=$((n + 1)); ID=$PHASE.$ARM.$TASK.r$REP.try$n; done

rm -rf "$RUN"; mkdir -p "$RUN/ws" "$RUN/ibexx-home"
cp "$T/INSTRUCTIONS.md" "$T/$SOL" "$B/rig/score.py" "$RUN/ws/"
cp "$T/dev_test.py" "$RUN/ws/$TESTFILE"

PROMPT="Read INSTRUCTIONS.md and implement the solution in $SOL. The tests in $TESTFILE show what is expected. Run them with: python3 score.py $TESTFILE (it lists failing tests and prints how many pass). Change only $SOL."
CHECK="out=\$(python3 score.py $TESTFILE); echo \"\$out\"; [ \"\$(echo \"\$out\" | tail -n 1)\" = \"$NDEV\" ]"
HASH=$(printf '%s' "$PROMPT" | sha256sum | cut -c1-64)
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /mnt --ro-bind /mnt/wsl /mnt/wsl --tmpfs $B/secret --tmpfs $B/runs --bind $RUN/ws $RUN/ws --bind $RUN/ibexx-home $RUN/ibexx-home --chdir $RUN/ws"
VIA="--base-url http://127.0.0.1:$PORT --consult-model claude-haiku-5-5 --web-model claude-haiku-5-5"
if [ "$ARM" = LOOP ]; then UNTIL='--until "$IBEXX_CHECK" --rounds 5'; else UNTIL=""; fi
echo "$ID" > "$REC/current-$PORT"
START=$(date +%s.%N)
IBEXX_PROMPT="$PROMPT" IBEXX_CHECK="$CHECK" IBEXX_HOME="$RUN/ibexx-home" taskset -c "$CPUS" $JAIL \
  timeout "$CAP" sh -c "$BIN --workspace $RUN/ws run \"\$IBEXX_PROMPT\" --provider anthropic --model $MODEL $VIA --allow read,write,irreversible $UNTIL" \
  > "$RUN/out.log" 2>&1 < /dev/null
CODE=$?
END=$(date +%s.%N)
echo none > "$REC/current-$PORT"
GRADE=$(python3 -I "$B/rig/grade.py" "$RUN/ws/$SOL" "$T" "$B/rig/score.py" "$RUN/grade")
echo "$GRADE" > "$RUN/grade.json"
# how the loop ended, in its own words
ROUNDS=$(grep -o 'goal met in [0-9]* round' "$RUN/out.log" | grep -o '[0-9]*' | head -1)
MET=$(grep -c 'goal met in' "$RUN/out.log")
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8]),"rec_id":sys.argv[10],"prompt_sha256":sys.argv[11],"model":sys.argv[12],"goal_met":sys.argv[13]!="0","rounds":int(sys.argv[14] or 0)}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$TASK" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json" "$ID" "$HASH" "$MODEL" "$MET" "${ROUNDS:-0}"
echo "$ARM $TASK r$REP exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s $GRADE"
