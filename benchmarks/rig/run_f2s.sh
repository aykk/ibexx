#!/bin/sh
# one run of test F2s. usage: run_f2s.sh <phase> <arm> <task id> <rep> <cap seconds>
# test F's run_f.sh with two arms that are the same: A and B are both test F2's ON arm (--topo).
# nothing else is changed. the agent may read and search and nothing else, in a git checkout at
# the task's commit's parent.
set -u
PHASE="$1"; ARM="$2"; IID="$3"; REP="$4"; CAP="$5"
B=$HOME/ibexx-eval/bench
BIN=$HOME/ibexx-eval/ibexx-bin-f/ibexx
MODEL=${F_MODEL:-claude-opus-5-5}
REC=$B/runs/r-rec
WS=$HOME/ibexx-eval/f-ws/$IID
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY

case "$ARM" in A) PORT=8943; TOPO="--topo" ;; B) PORT=8944; TOPO="--topo" ;; *) echo "arm A or B"; exit 2 ;; esac
RUN=$B/runs/$PHASE/$ARM-$IID-r$REP
# a run that is started again gets a name of its own in the recorder's log, so its cost is not
# added to the first try's
ID=$PHASE.$ARM.$IID.r$REP
n=1
while grep -q "\"run\": \"$ID\"" "$REC/requests.jsonl" 2> /dev/null; do n=$((n + 1)); ID=$PHASE.$ARM.$IID.r$REP.try$n; done

rm -rf "$RUN"; mkdir -p "$RUN/ibexx-home"
[ -d "$WS/.git" ] || { echo "no checkout for $IID"; exit 2; }

# the message, word for word as test F's entry has it
PROMPT=$(python3 -I - "$B/secret/f/tasks.json" "$IID" <<'EOF'
import json, sys
d = json.load(open(sys.argv[1]))
t = next(t for t in d["tasks"] + [d["trial"]] if t["id"] == sys.argv[2])
print("A change is wanted in this project, described below. Do not make it. Find where it has to be made. End your reply with a line that says only FILES: and after it the paths of the source files that would have to be changed, one on a line, the most certain first, five at the most, and nothing after them.\n\n<change>\n" + t["message"] + "\n</change>", end="")
EOF
)
HASH=$(printf '%s' "$PROMPT" | sha256sum | cut -c1-64)
echo "$ID" > "$REC/current-$PORT"
START=$(date +%s.%N)
IBEXX_PROMPT="$PROMPT" IBEXX_HOME="$RUN/ibexx-home" timeout "$CAP" sh -c "$BIN --workspace $WS run \"\$IBEXX_PROMPT\" --provider anthropic --model $MODEL --base-url http://127.0.0.1:$PORT --consult-model claude-haiku-5-5 --web-model claude-haiku-5-5 --allow read --max-turns 60 --no-diagnostics $TOPO" \
  > "$RUN/out.log" 2> "$RUN/err.log" < /dev/null
CODE=$?
END=$(date +%s.%N)
echo none > "$REC/current-$PORT"
# the checkout is shared by every run of the task and must come out as it went in
DIRTY=$(git -C "$WS" status --porcelain 2> /dev/null | wc -l)

# what the run's own record holds: calls by tool, the map's note, searches with the map's line
python3 -I - "$RUN" > "$RUN/tools.json" <<'EOF'
import json, sys, glob, collections
calls = collections.Counter()
notes = lines = 0
mapped = False
for path in glob.glob(sys.argv[1] + "/ibexx-home/projects/*/store/sessions/*/events.jsonl"):
    for line in open(path):
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if event.get("type") == "gate_decision" and event.get("tool"):
            calls[event["tool"]] += 1
for path in glob.glob(sys.argv[1] + "/ibexx-home/projects/*/store/sessions/*/messages.json"):
    try:
        messages = json.load(open(path))
    except ValueError:
        continue
    mapped = mapped or "## Code map" in messages[0].get("content", "")
    notes += sum(1 for m in messages if m.get("role") == "user" and m.get("content", "").startswith("[From the harness, not typed by the person: what the code map holds"))
    lines += sum(1 for m in messages if m.get("role") == "tool" and m.get("content", "").startswith("Code map:"))
print(json.dumps({"calls": dict(calls), "notes": notes, "searches_with_line": lines, "map_in_prompt": mapped}))
EOF
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8]),"rec_id":sys.argv[10],"prompt_sha256":sys.argv[11],"model":sys.argv[12],"dirty":int(sys.argv[13])}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$IID" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json" "$ID" "$HASH" "$MODEL" "$DIRTY"
echo "$ARM $IID r$REP exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s answer=$(grep -c . "$RUN/out.log")lines dirty=$DIRTY"
