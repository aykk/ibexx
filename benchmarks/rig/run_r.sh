#!/bin/sh
# one bug-fix run of test R. usage: run_r.sh <phase> <arm> <position in tasks.json, 1-based> <rep> <cap seconds> <cpu set> <rec|straight>
# arms: PI pi, CC claude code, IB ibexx's own agent. each runs once, the normal way, on claude-opus-5-5.
# all: same task text, same time cap, the same checkout and environment, settings folders that start empty.
# rec: the tool's requests pass the recorder (rec.sh), which writes down the api's own usage numbers.
# straight: no recorder, for the practice gate only.
set -u
PHASE="$1"; ARM="$2"; POS="$3"; REP="$4"; CAP="$5"; CPUS="$6"; MODE="$7"
B=$HOME/ibexx-eval/bench
BIN=$HOME/ibexx-eval/ibexx-r/target/release/ibexx
MODEL=claude-opus-5-5
REC=$B/runs/r-rec
CA=$B/rec-ca/ca.pem
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY
export PATH=$HOME/.npm-global/bin:$PATH

field() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1][sys.argv[3]])' "$B/secret/r/tasks.json" "$POS" "$1"; }
IID=$(field instance_id); IMAGE=$(field image); REPO=$(field repo)
RUN=$B/runs/$PHASE/$ARM-$IID-r$REP
NAME=ibexx-swe-$PHASE-$ARM-$IID-r$REP
case "$ARM" in CC) PORT=8941 ;; PI) PORT=8942 ;; IB) PORT=8943 ;; esac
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
rm -rf "$RUN"; mkdir -p "$RUN/bin" "$RUN/pi-sessions" "$RUN/pi-agent" "$RUN/cc" "$RUN/ibexx-home"
# the checkout comes out of the task's image, so every arm starts from the same files
SRC=$(docker create "$IMAGE") && docker cp -q "$SRC:/testbed" "$RUN/testbed" && docker rm "$SRC" > /dev/null
git -C "$RUN/testbed" -c user.name=rig -c user.email=rig@localhost add -A > /dev/null 2>&1
git -C "$RUN/testbed" -c user.name=rig -c user.email=rig@localhost commit -q --allow-empty -m "start of the run" > /dev/null 2>&1
# the environment stays in a container that sees the same files, as the same user
docker run -d --name "$NAME" --user "$(id -u):$(id -g)" -e HOME=/tmp -v "$RUN/testbed:/testbed" -w /testbed \
  --cpuset-cpus "$CPUS" --memory 4g "$IMAGE" sleep infinity > /dev/null
printf '#!/bin/sh\n# runs a command in the project environment\nexec docker exec -w /testbed %s bash -c "source /opt/miniconda3/bin/activate && conda activate testbed && $*"\n' "$NAME" > "$RUN/bin/in-env"
chmod +x "$RUN/bin/in-env"

PROMPT="You are in a checkout of $REPO at /testbed. Fix the issue below by changing the source code. Do not change or add tests. The project's Python environment lives in a container that sees this same folder: run commands in it with in-env, for example: in-env python -m pytest path/to/test_file.py. When you are done, the changes in this checkout are your answer, so leave no stray files behind.

<issue>
$(field problem_statement)
</issue>"
HASH=$(printf '%s' "$PROMPT" | sha256sum | cut -c1-64)
# the root is built from pieces on an empty one, so /testbed and /rig can be put where the host has no such folders
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/sbin /sbin --ro-bind /etc /etc --ro-bind /home /home --ro-bind /opt /opt --ro-bind /var /var --ro-bind /run /run --ro-bind /mnt/wsl /mnt/wsl --dev /dev --proc /proc --tmpfs /tmp --tmpfs $B/secret --tmpfs $B/runs --tmpfs $B/ecco-src --tmpfs $B/openml-src --ro-bind $RUN/bin /rig --bind $RUN/testbed /testbed --chdir /testbed --setenv PATH /rig:$HOME/.npm-global/bin:/usr/local/bin:/usr/bin:/bin"
# claude code and pi keep anthropic's own address and are sent through the recorder as a proxy:
# given another address, both change what they send
if [ "$MODE" = rec ]; then
  echo "$ID" > "$REC/current-$PORT"
  PROXY="env HTTPS_PROXY=http://127.0.0.1:$PORT https_proxy=http://127.0.0.1:$PORT NODE_EXTRA_CA_CERTS=$CA"
  # ibexx is given the recorder as its address. its code ties two defaults to the address (the
  # small model for consult agents and for web lookups), so both are named here.
  VIA="--base-url http://127.0.0.1:$PORT --consult-model claude-haiku-5-5 --web-model claude-haiku-5-5"
else
  PROXY="env"
  VIA=""
fi
START=$(date +%s.%N)

case "$ARM" in
PI)
  IBEXX_PROMPT="$PROMPT" taskset -c "$CPUS" $PROXY $JAIL --bind "$RUN/pi-agent" "$RUN/pi-agent" --bind "$RUN/pi-sessions" "$RUN/pi-sessions" \
    timeout "$CAP" sh -c "pi -p --agent-dir $RUN/pi-agent --session-dir $RUN/pi-sessions --provider anthropic --model $MODEL \"\$IBEXX_PROMPT\"" > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
CC)
  IBEXX_PROMPT="$PROMPT" CLAUDE_CONFIG_DIR="$RUN/cc" DISABLE_AUTOUPDATER=1 taskset -c "$CPUS" $PROXY $JAIL --bind "$RUN/cc" "$RUN/cc" \
    timeout "$CAP" sh -c "claude -p \"\$IBEXX_PROMPT\" --model $MODEL --output-format json --permission-mode acceptEdits --allowedTools 'Bash Read Edit Write Glob Grep'" \
    > "$RUN/cc.json" 2> "$RUN/out.log" < /dev/null &
  watch_and_wait ;;
IB)
  # no --yes: reads, writes and commands run without asking, and a web search or page fetch has
  # nobody to ask, so it is refused, as claude code's are
  IBEXX_PROMPT="$PROMPT" IBEXX_HOME="$RUN/ibexx-home" taskset -c "$CPUS" $JAIL --bind "$RUN/ibexx-home" "$RUN/ibexx-home" \
    timeout "$CAP" sh -c "$BIN --workspace /testbed run \"\$IBEXX_PROMPT\" --provider anthropic --model $MODEL $VIA --allow read,write,irreversible --max-turns 400" \
    > "$RUN/out.log" 2>&1 < /dev/null &
  watch_and_wait ;;
esac

END=$(date +%s.%N)
[ "$MODE" = rec ] && echo none > "$REC/current-$PORT"
docker rm -f "$NAME" > /dev/null 2>&1
# the answer: everything that changed since the start, new files included, ibexx's own folder left out
git -C "$RUN/testbed" add -A -- . ':!.ibexx' > /dev/null 2>&1
git -C "$RUN/testbed" diff --cached HEAD > "$RUN/patch.diff"
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8]),"patch_bytes":int(sys.argv[10]),"mode":sys.argv[11],"rec_id":sys.argv[12],"prompt_sha256":sys.argv[13],"model":sys.argv[14],"started":float(sys.argv[6])}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$IID" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json" "$(wc -c < "$RUN/patch.diff")" "$MODE" "$ID" "$HASH" "$MODEL"
echo "$ARM $IID r$REP $MODE exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s patch=$(wc -c < "$RUN/patch.diff")b"
