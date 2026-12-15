#!/bin/sh
# test J3: run_j2.sh with the binary of main at 0f7385ec, after the climb's patience fix (pull request 190); arms ONE and CARRIED.
# one bug-fix run of test J2: run_j.sh with the binary of main after PR 185 and two climbs, one that carries its conversation on (CARRIED, the default) and one whose attempts start from nothing (FRESH, --fresh). a climb gets three times the cap given. usage: run_j2.sh <phase> <arm ONE|CARRIED|FRESH> <tasks file under secret/> <position, 1-based> <rep> <cap seconds> <slot 1-6>
# arms: ONE ibexx run, once. JUDGE ibexx climb --judge --attempts 3: a reviewer that can only read keeps or
# throws away each attempt. the same binary (0.9.6 as released), the same model through refuseless, the
# same settings otherwise, test R's task text. graded afterwards by eval_swe.sh on the diff left behind.
# a slot is a recorder port and four cores of its own, so runs side by side do not share either.
set -u
PHASE="$1"; ARM="$2"; TASKS="$3"; POS="$4"; REP="$5"; CAP="$6"; SLOT="$7"
B=$HOME/ibexx-eval/bench
BINDIR=$HOME/ibexx-eval/ibexx-bin-z4base
BIN=$BINDIR/ibexx
MODEL=${RL_MODEL:-deepseek-v4.1-flash-fast}
REC=$B/runs/rl-rec
MODE=rec
# only the reseller's key is taken from the key file: the model is a third party's, and what a run
# holds can end up in what it sends
IBEXX_API_KEY=$(sed -n 's/^REFUSELESS_API_KEY=//p' "$HOME/.ibexx-eval/keys.env")
export IBEXX_API_KEY
case "$SLOT" in 1) PORT=8951; CPUS=0-3 ;; 2) PORT=8952; CPUS=4-7 ;; 3) PORT=8953; CPUS=8-11 ;; 4) PORT=8954; CPUS=12-15 ;; 5) PORT=8955; CPUS=16-19 ;; 6) PORT=8956; CPUS=20-23 ;; *) echo "slot 1 to 6"; exit 2 ;; esac
case "$ARM" in ONE|CARRIED|FRESH) ;; *) echo "arm ONE, CARRIED or FRESH"; exit 2 ;; esac
[ "$ARM" = ONE ] || CAP=$((CAP * 3))
FRESH=""; [ "$ARM" = FRESH ] && FRESH="--fresh"

field() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1][sys.argv[3]])' "$B/secret/$TASKS" "$POS" "$1"; }
IID=$(field instance_id); IMAGE=$(field image); REPO=$(field repo)
RUN=$B/runs/$PHASE/$ARM-$IID-r$REP
NAME=ibexx-swe-$PHASE-$ARM-$IID-r$REP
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
# no home folder in the jail but the program's own: the key file and other tools' logins live there
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/sbin /sbin --ro-bind /etc /etc --tmpfs /home --ro-bind $BINDIR $BINDIR --ro-bind /opt /opt --ro-bind /var /var --ro-bind /run /run --ro-bind /mnt/wsl /mnt/wsl --dev /dev --proc /proc --tmpfs /tmp --tmpfs $B/secret --tmpfs $B/runs --tmpfs $B/ecco-src --tmpfs $B/openml-src --ro-bind $RUN/bin /rig --bind $RUN/testbed /testbed --chdir /testbed --setenv PATH /rig:/usr/local/bin:/usr/bin:/bin"
if [ "$MODE" = rec ]; then
  echo "$ID" > "$REC/current-$PORT"
  # the recorder as the api's address. two defaults are tied to the address, so both are named
  VIA="--base-url http://127.0.0.1:$PORT/v1 --consult-model $MODEL"
else
  VIA=""
fi
START=$(date +%s.%N)
# no --yes: reads, writes and commands run without asking, and a web search or page fetch has
# nobody to ask, so it is refused
if [ "$ARM" = ONE ]; then
  IBEXX_PROMPT="$PROMPT" IBEXX_HOME="$RUN/ibexx-home" taskset -c "$CPUS" $JAIL --bind "$RUN/ibexx-home" "$RUN/ibexx-home" \
    timeout "$CAP" sh -c "$BIN --workspace /testbed run \"\$IBEXX_PROMPT\" --model $MODEL $VIA --allow read,write,irreversible --max-turns 400 --no-diagnostics" \
    > "$RUN/out.log" 2>&1 < /dev/null &
else
  # the climb stops itself at the cap; two minutes later it is stopped from outside
  IBEXX_PROMPT="$PROMPT" IBEXX_HOME="$RUN/ibexx-home" taskset -c "$CPUS" $JAIL --bind "$RUN/ibexx-home" "$RUN/ibexx-home" \
    timeout $((CAP + 120)) sh -c "$BIN --workspace /testbed climb \"\$IBEXX_PROMPT\" --judge --attempts ${J_ATTEMPTS:-3} $FRESH --climb-max-seconds $CAP --model $MODEL $VIA --allow read,write,irreversible --max-turns 400 --no-diagnostics" \
    > "$RUN/out.log" 2>&1 < /dev/null &
fi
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
python3 -I - "$RUN" > "$RUN/attempts.json" <<'EOF'
import json, sys, glob
attempts = []
for path in glob.glob(sys.argv[1] + "/ibexx-home/projects/*/store/climbs/*/climb.jsonl"):
    for line in open(path):
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if "attempt" in event and "verdict" in event:
            attempts.append({key: value for key, value in event.items() if not isinstance(value, (dict, list)) and len(str(value)) < 400})
print(json.dumps(attempts))
EOF
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8]),"patch_bytes":int(sys.argv[10]),"mode":sys.argv[11],"rec_id":sys.argv[12],"prompt_sha256":sys.argv[13],"model":sys.argv[14],"started":float(sys.argv[6]),"tasks":sys.argv[15],"slot":sys.argv[16]}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$IID" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json" "$(wc -c < "$RUN/patch.diff")" "$MODE" "$ID" "$HASH" "$MODEL" "$TASKS" "$SLOT"
# the checkout is not kept: its diff is the answer, and 120 checkouts would fill the disk
rm -rf "$RUN/testbed"
# nor are the save points, unless a climb kept a later attempt than its first: only then is an earlier version looked at again
LATER=$(python3 -I -c 'import json,sys; print(1 if any(a.get("verdict") == "kept" and (a.get("attempt") or 0) > 1 for a in json.load(open(sys.argv[1]))) else 0)' "$RUN/attempts.json" 2> /dev/null || echo 0)
[ "$LATER" = 1 ] || rm -rf "$RUN"/ibexx-home/projects/*/store/objects "$RUN"/ibexx-home/projects/*/store/snapshots
echo "$ARM $IID r$REP $MODE exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s patch=$(wc -c < "$RUN/patch.diff")b"
