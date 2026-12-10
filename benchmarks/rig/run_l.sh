#!/bin/sh
# one bug-fix run of test L or L2. usage: run_l.sh <phase l|l2> <arm> <position in tasks.json, 1-based> <rep> <cap seconds> <cpu set> <rec|straight>
# phase l: OFF --no-diagnostics, ON --diagnostics (edits checked by a language server).
# phase l2: OFF nothing, ON --lookup (the tool that asks the server about a name); both --no-diagnostics.
# both phases --no-topo, haiku 5.5, basedpyright on the PATH of both arms. everything else as test M2 (run_m2.sh).
set -u
PHASE="$1"; ARM="$2"; POS="$3"; REP="$4"; CAP="$5"; CPUS="$6"; MODE="$7"
B=$HOME/ibexx-eval/bench
BIN=$HOME/ibexx-eval/ibexx-bin-l/ibexx
PYR=$HOME/ibexx-eval/pyr/bin
MODEL=claude-haiku-5-5
REC=$B/runs/r-rec
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY

field() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1][sys.argv[3]])' "$B/secret/m/tasks.json" "$POS" "$1"; }
IID=$(field instance_id); IMAGE=$(field image); REPO=$(field repo)
RUN=$B/runs/$PHASE/$ARM-$IID-r$REP
NAME=ibexx-swe-$PHASE-$ARM-$IID-r$REP
case "$PHASE.$ARM" in
  l.OFF) PORT=8943; FLAGS="--no-diagnostics" ;;
  l.ON) PORT=8944; FLAGS="--diagnostics" ;;
  l2.OFF) PORT=8943; FLAGS="--no-diagnostics" ;;
  l2.ON) PORT=8944; FLAGS="--no-diagnostics --lookup" ;;
  *) echo "phase l or l2, arm OFF or ON"; exit 2 ;;
esac
# a run that is started again gets a name of its own in the recorder's log, so its cost is not
# added to the first try's
ID=$PHASE.$ARM.$IID.r$REP
if [ "$MODE" = rec ]; then
  n=1
  while grep -q "\"run\": \"$ID\"" "$REC/requests.jsonl" 2> /dev/null; do n=$((n + 1)); ID=$PHASE.$ARM.$IID.r$REP.try$n; done
fi

watch_and_wait() {
  PID=$!
  python3 -I "$B/rig/mem.py" "$PID" "$RUN/mem.txt" &
  wait "$PID"; CODE=$?
}

docker rm -f "$NAME" > /dev/null 2>&1
rm -rf "$RUN"; mkdir -p "$RUN/bin" "$RUN/ibexx-home"
# the checkout comes out of the task's image, so both arms start from the same files
SRC=$(docker create "$IMAGE") && docker cp -q "$SRC:/testbed" "$RUN/testbed" && docker rm "$SRC" > /dev/null
git -C "$RUN/testbed" -c user.name=rig -c user.email=rig@localhost add -A > /dev/null 2>&1
git -C "$RUN/testbed" -c user.name=rig -c user.email=rig@localhost commit -q --allow-empty -m "start of the run" > /dev/null 2>&1
# the environment stays in a container that sees the same files, as the same user
docker run -d --name "$NAME" --user "$(id -u):$(id -g)" -e HOME=/tmp -v "$RUN/testbed:/testbed" -w /testbed \
  --cpuset-cpus "$CPUS" --memory 4g "$IMAGE" sleep infinity > /dev/null
printf '#!/bin/sh\n# runs a command in the project environment\nexec docker exec -w /testbed %s bash -c "source /opt/miniconda3/bin/activate && conda activate testbed && $*"\n' "$NAME" > "$RUN/bin/in-env"
chmod +x "$RUN/bin/in-env"

# test R's task text, word for word
PROMPT="You are in a checkout of $REPO at /testbed. Fix the issue below by changing the source code. Do not change or add tests. The project's Python environment lives in a container that sees this same folder: run commands in it with in-env, for example: in-env python -m pytest path/to/test_file.py. When you are done, the changes in this checkout are your answer, so leave no stray files behind.

<issue>
$(field problem_statement)
</issue>"
HASH=$(printf '%s' "$PROMPT" | sha256sum | cut -c1-64)
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/sbin /sbin --ro-bind /etc /etc --ro-bind /home /home --ro-bind /opt /opt --ro-bind /var /var --ro-bind /run /run --ro-bind /mnt/wsl /mnt/wsl --dev /dev --proc /proc --tmpfs /tmp --tmpfs $B/secret --tmpfs $B/runs --tmpfs $B/ecco-src --tmpfs $B/openml-src --ro-bind $RUN/bin /rig --bind $RUN/testbed /testbed --chdir /testbed --setenv PATH /rig:$PYR:/usr/local/bin:/usr/bin:/bin"
if [ "$MODE" = rec ]; then
  echo "$ID" > "$REC/current-$PORT"
  # the recorder as the api's address. two defaults are tied to the address, so both are named
  VIA="--base-url http://127.0.0.1:$PORT --consult-model claude-haiku-5-5 --web-model claude-haiku-5-5"
else
  VIA=""
fi
START=$(date +%s.%N)
# no --yes: reads, writes and commands run without asking, and a web search or page fetch has
# nobody to ask, so it is refused
IBEXX_PROMPT="$PROMPT" IBEXX_HOME="$RUN/ibexx-home" taskset -c "$CPUS" $JAIL --bind "$RUN/ibexx-home" "$RUN/ibexx-home" \
  timeout "$CAP" sh -c "$BIN --workspace /testbed run \"\$IBEXX_PROMPT\" --provider anthropic --model $MODEL $VIA --allow read,write,irreversible --max-turns 400 --no-topo $FLAGS" \
  > "$RUN/out.log" 2>&1 < /dev/null &
watch_and_wait
END=$(date +%s.%N)
[ "$MODE" = rec ] && echo none > "$REC/current-$PORT"
docker rm -f "$NAME" > /dev/null 2>&1
# the answer: everything that changed since the start, new files included, ibexx's own folder left out
git -C "$RUN/testbed" add -A -- . ':!.ibexx' > /dev/null 2>&1
git -C "$RUN/testbed" diff --cached HEAD > "$RUN/patch.diff"
# which tools the run called, from its own event log, for the report
python3 -I - "$RUN" > "$RUN/tools.json" <<'EOF'
import json, sys, glob, collections
calls = collections.Counter()
# the session record is in the run's ibexx home since PR 103; the old place is still looked at
for path in glob.glob(sys.argv[1] + "/testbed/.ibexx/sessions/*/events.jsonl") + glob.glob(sys.argv[1] + "/ibexx-home/projects/*/store/sessions/*/events.jsonl"):
    for line in open(path):
        try:
            # a record holds its event's fields beside its number and time
            event = json.loads(line)
        except ValueError:
            continue
        # every call the agent made passes the gate once, allowed or not
        if event.get("type") == "gate_decision" and event.get("tool"):
            calls[event["tool"]] += 1
print(json.dumps(dict(calls)))
EOF
python3 -I - "$RUN" > "$RUN/lsp.json" <<'EOF'
import json, sys, glob
edits = reports = report_lines = 0
first_edit_reported = None
lookups = {}
with_places = cautioned = failed = 0
for path in glob.glob(sys.argv[1] + "/ibexx-home/projects/*/store/sessions/*/events.jsonl"):
    named = {}
    for line in open(path):
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if event.get("type") == "model_response":
            for call in event.get("tool_calls") or []:
                named[call.get("id")] = call
        if event.get("type") != "tool_result":
            continue
        call = named.get(event.get("call_id")) or {}
        said = event.get("output") or ""
        if event.get("tool") in ("write_file", "edit_file") and event.get("ok"):
            edits += 1
            got = "The language server finds" in said
            if first_edit_reported is None:
                first_edit_reported = got
            if got:
                reports += 1
                report_lines += len(said.split("The language server finds", 1)[1].strip().splitlines())
        if event.get("tool") == "lookup":
            what = (call.get("args") or {}).get("what") or "?"
            lookups[what] = lookups.get(what, 0) + 1
            if not event.get("ok"):
                failed += 1
            elif "still reading the project" in said:
                cautioned += 1
            elif not said.startswith("The language server named nothing"):
                with_places += 1
print(json.dumps({"edits": edits, "reports": reports, "report_lines": report_lines, "first_edit_reported": first_edit_reported,
                  "lookups": lookups, "lookups_answered": with_places, "lookups_cautioned": cautioned, "lookups_failed": failed}))
EOF
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8]),"patch_bytes":int(sys.argv[10]),"mode":sys.argv[11],"rec_id":sys.argv[12],"prompt_sha256":sys.argv[13],"model":sys.argv[14],"started":float(sys.argv[6])}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$IID" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json" "$(wc -c < "$RUN/patch.diff")" "$MODE" "$ID" "$HASH" "$MODEL"
echo "$ARM $IID r$REP $MODE exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s patch=$(wc -c < "$RUN/patch.diff")b"
