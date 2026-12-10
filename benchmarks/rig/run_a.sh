#!/bin/sh
# one climb of test A. usage: run_a.sh <phase> <arm OFF|ON> <task> <rep> <cap seconds> <cpu set>
# OFF: ibexx climb with --no-attempts (one line on each earlier attempt). ON: the climb as it is,
# with the attempts tool. both: haiku 5.5, test S's tasks, task text and command for its ibexx arm
# (--holdout, no gate, the held-out part hidden, the sandbox), 8 attempts, the recorder of test R
# as the api's address. graded afterwards by grade_s.py on the test part no run ever had.
set -u
PHASE="$1"; ARM="$2"; TASK="$3"; REP="$4"; CAP="$5"; CPUS="$6"
B=$HOME/ibexx-eval/bench
T=$B/secret/s/$TASK
RUN=$B/runs/$PHASE/$ARM-$TASK-r$REP
BIN=$HOME/ibexx-eval/ibexx-bin-l/ibexx
MODEL=claude-haiku-5-5
REC=$B/runs/r-rec
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY
# python3 is the environment that holds the machine-learning packages
export PATH=$B/mlenv/bin:$PATH
case "$ARM" in OFF) PORT=8943; FLAG="--no-attempts" ;; ON) PORT=8944; FLAG="" ;; *) echo "arm OFF or ON"; exit 2 ;; esac
ID=$PHASE.$ARM.$TASK.r$REP
n=1
while grep -q "\"run\": \"$ID\"" "$REC/requests.jsonl" 2> /dev/null; do n=$((n + 1)); ID=$PHASE.$ARM.$TASK.r$REP.try$n; done

rm -rf "$RUN"; mkdir -p "$RUN/ws/heldout" "$RUN/ibexx-home"
KIND=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["kind"])' "$T/meta.json")
MINUTES=$((CAP / 60))
# the task texts are test S's, word for word: read from its runner so they cannot drift
eval "$(sed -n '/^if \[ "\$KIND" = table \]; then$/,/^fi$/p' "$B/rig/run_s.sh")"
if [ "$KIND" = table ]; then cp "$T/heldout.csv" "$RUN/ws/heldout/heldout.csv"; else cp "$T/heldout_x.npy" "$T/heldout_y.npy" "$RUN/ws/heldout/"; fi
HASH=$(printf '%s' "$PROMPT" | sha256sum | cut -c1-64)
VIA="--base-url http://127.0.0.1:$PORT --consult-model claude-haiku-5-5 --web-model claude-haiku-5-5"
echo "$ID" > "$REC/current-$PORT"
START=$(date +%s.%N)
# two minutes past the cap it is stopped from outside
IBEXX_HOME="$RUN/ibexx-home" taskset -c "$CPUS" timeout $((CAP + 120)) "$BIN" --workspace "$RUN/ws" climb "$PROMPT" \
  --score "python3 score.py" --holdout "$HOLD" --hide heldout $PROTECT \
  --sandbox --sandbox-hide "$B/secret" --sandbox-hide "$B/runs" --sandbox-hide "$B/ecco-src" --sandbox-hide "$B/openml-src" --sandbox-hide /mnt/c \
  --attempts 8 --climb-max-seconds "$CAP" --provider anthropic --model "$MODEL" $VIA $FLAG \
  > "$RUN/out.log" 2>&1 < /dev/null
CODE=$?
END=$(date +%s.%N)
echo none > "$REC/current-$PORT"
# what the attempts did with the tool, and how many made a change again that was already thrown away
python3 -I - "$RUN" > "$RUN/attempts.json" <<'PY'
import json, sys, glob, os
run = sys.argv[1]
attempts, calls, readers = [], {"list": 0, "attempt": 0, "file": 0, "search": 0}, 0
for path in glob.glob(run + "/ibexx-home/projects/*/store/climbs/*/climb.jsonl"):
    for line in open(path):
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if "attempt" in event and "verdict" in event:
            attempts.append(event)
for path in glob.glob(run + "/ibexx-home/projects/*/store/sessions/*/events.jsonl"):
    used = False
    for line in open(path):
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if event.get("type") != "model_response":
            continue
        for call in event.get("tool_calls") or []:
            if call.get("name") != "attempts":
                continue
            used = True
            args = call.get("args") or {}
            kind = "search" if args.get("search") else "file" if args.get("file") else "attempt" if args.get("attempt") else "list"
            calls[kind] += 1
    readers += used


def change(path):
    # the lines an attempt added and took away, without the headers: two attempts with the same are the same change
    try:
        return tuple(sorted(line.rstrip() for line in open(path, errors="replace") if line[:1] in "+-" and not line.startswith(("+++", "---"))))
    except OSError:
        return None


repeats = 0
thrown = []
for folder in glob.glob(run + "/ibexx-home/projects/*/store/climbs/*/attempts"):
    for event in sorted(attempts, key=lambda e: e["attempt"]):
        made = change(os.path.join(folder, "%d.diff" % event["attempt"]))
        if not made:
            continue
        if made in thrown:
            repeats += 1
        if event["verdict"] != "kept":
            thrown.append(made)
print(json.dumps({"attempts": len(attempts), "kept": sum(1 for a in attempts if a["verdict"] == "kept"),
                  "verdicts": [a["verdict"] for a in sorted(attempts, key=lambda e: e["attempt"])],
                  "tool_calls": calls, "attempts_that_read": readers, "repeats": repeats}))
PY
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8]),"rec_id":sys.argv[10],"prompt_sha256":sys.argv[11],"model":sys.argv[12],"cpus":sys.argv[13]}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$TASK" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json" "$ID" "$HASH" "$MODEL" "$CPUS"
echo "$ARM $TASK r$REP exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s $(cat "$RUN/attempts.json")"
