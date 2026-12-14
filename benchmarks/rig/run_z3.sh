#!/bin/sh
# one bug-fix run of test Z3: ibexx as it was (IB0), with guidance on how to work given as its rules file (IBG), with the two tool changes of PR 187 (IBT), with both (IBGT), with the harness running the last check again after a change (IBR, --recheck), and OMP. usage: run_z3.sh <phase> <tool IB0|IBG|IBT|IBGT|IBR|OMP> <tasks file under secret/> <position, 1-based> <rep> <cap seconds> <slot 1-8>
# tools: IB ibexx 0.9.6 (the flags of test J's ONE arm), CC claude code, CX codex, OMP oh-my-pi. each headless,
# each at its defaults, each on the same model through the recorder in the shape it speaks: chat completions
# (IB, OMP), messages (CC), responses (CX). the same task text, jail and grading as test J.
# a slot is a recorder port and three cores of its own.
set -u
PHASE="$1"; ARM="$2"; TASKS="$3"; POS="$4"; REP="$5"; CAP="$6"; SLOT="$7"
B=$HOME/ibexx-eval/bench
BINDIR=$HOME/ibexx-eval/ibexx-bin-j2
BIN=$BINDIR/ibexx
# the other tools, each at its newest release on the day, in a folder of the test's own
ZT=$HOME/ibexx-eval/z-tools
MODEL=${RL_MODEL:-deepseek-v4.1-flash-fast}
REC=$B/runs/rl-rec
MODE=rec
# only the reseller's key is taken from the key file, and it is handed to the one tool that runs
KEY=$(sed -n 's/^REFUSELESS_API_KEY=//p' "$HOME/.ibexx-eval/keys.env")
case "$SLOT" in 1) PORT=8951; CPUS=0-2 ;; 2) PORT=8952; CPUS=3-5 ;; 3) PORT=8953; CPUS=6-8 ;; 4) PORT=8954; CPUS=9-11 ;; 5) PORT=8955; CPUS=12-14 ;; 6) PORT=8956; CPUS=15-17 ;; 7) PORT=8957; CPUS=18-20 ;; 8) PORT=8958; CPUS=21-23 ;; *) echo "slot 1 to 8"; exit 2 ;; esac
case "$ARM" in IB0|IBG|IBT|IBGT|IBR|OMP) ;; *) echo "tool IB0, IBG, IBT, IBGT, IBR or OMP"; exit 2 ;; esac
# the arms with the tool changes run the binary built from main after PRs 187 to 189
RECHECK=""; [ "$ARM" = IBR ] && RECHECK="--recheck"
case "$ARM" in IBT|IBGT|IBR) BINDIR=$HOME/ibexx-eval/ibexx-bin-z3; BIN=$BINDIR/ibexx ;; esac

field() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1][sys.argv[3]])' "$B/secret/$TASKS" "$POS" "$1"; }
IID=$(field instance_id); IMAGE=$(field image); REPO=$(field repo)
RUN=$B/runs/$PHASE/$ARM-$IID-r$REP
NAME=z-swe-$PHASE-$ARM-$IID-r$REP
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
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/sbin /sbin --ro-bind /etc /etc --tmpfs /home --ro-bind $BINDIR $BINDIR --ro-bind $ZT $ZT --ro-bind /opt /opt --ro-bind /var /var --ro-bind /run /run --ro-bind /mnt/wsl /mnt/wsl --dev /dev --proc /proc --tmpfs /tmp --tmpfs $B/secret --tmpfs $B/runs --tmpfs $B/ecco-src --tmpfs $B/openml-src --ro-bind $RUN/bin /rig --bind $RUN/testbed /testbed --chdir /testbed --setenv PATH /rig:$ZT/bun/bun-linux-x64:$ZT/omp/node_modules/.bin:/usr/local/bin:/usr/bin:/bin"
if [ "$MODE" = rec ]; then
  echo "$ID" > "$REC/current-$PORT"
  # the recorder as the api's address. two defaults are tied to the address, so both are named
  VIA="--base-url http://127.0.0.1:$PORT/v1 --consult-model $MODEL"
else
  VIA=""
fi
# the two arms with guidance get it as the rules file of their own ibexx folder, which a session reads at its start
case "$ARM" in IBG|IBGT) cp "$B/rig/z3-rules.md" "$RUN/ibexx-home/rules.md" ;; esac
START=$(date +%s.%N)
# no --yes: reads, writes and commands run without asking, and a web search or page fetch has
# nobody to ask, so it is refused
case "$ARM" in
IB0|IBG|IBT|IBGT|IBR)
  IBEXX_API_KEY="$KEY" IBEXX_PROMPT="$PROMPT" IBEXX_HOME="$RUN/ibexx-home" taskset -c "$CPUS" $JAIL --bind "$RUN/ibexx-home" "$RUN/ibexx-home" \
    timeout "$CAP" sh -c "$BIN --workspace /testbed run \"\$IBEXX_PROMPT\" --model $MODEL $VIA --allow read,write,irreversible --max-turns 400 --no-diagnostics $RECHECK" \
    > "$RUN/out.log" 2>&1 < /dev/null & ;;
CC)
  # its own address and key are the recorder and the reseller's; every model name it may ask for is the one model
  mkdir -p "$RUN/cc"
  IBEXX_PROMPT="$PROMPT" CLAUDE_CONFIG_DIR="$RUN/cc" ANTHROPIC_BASE_URL="http://127.0.0.1:$PORT" ANTHROPIC_AUTH_TOKEN="$KEY" \
    ANTHROPIC_MODEL="$MODEL" ANTHROPIC_SMALL_FAST_MODEL="$MODEL" ANTHROPIC_DEFAULT_HAIKU_MODEL="$MODEL" ANTHROPIC_DEFAULT_SONNET_MODEL="$MODEL" ANTHROPIC_DEFAULT_OPUS_MODEL="$MODEL" \
    DISABLE_AUTOUPDATER=1 DISABLE_TELEMETRY=1 DISABLE_ERROR_REPORTING=1 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
    taskset -c "$CPUS" $JAIL --bind "$RUN/cc" "$RUN/cc" \
    timeout "$CAP" sh -c "$ZT/npm/node_modules/.bin/claude -p \"\$IBEXX_PROMPT\" --model $MODEL --output-format json --permission-mode acceptEdits --allowedTools 'Bash Read Edit Write Glob Grep'" \
    > "$RUN/cc.json" 2> "$RUN/out.log" < /dev/null & ;;
CX)
  mkdir -p "$RUN/codex"
  printf 'model = "%s"\nmodel_provider = "refuseless"\n\n[model_providers.refuseless]\nname = "refuseless"\nbase_url = "http://127.0.0.1:%s/v1"\nenv_key = "REFUSELESS_API_KEY"\nwire_api = "responses"\n' "$MODEL" "$PORT" > "$RUN/codex/config.toml"
  # its own sandbox is off: the jail around it is the sandbox, and in-env needs the docker socket
  IBEXX_PROMPT="$PROMPT" CODEX_HOME="$RUN/codex" REFUSELESS_API_KEY="$KEY" taskset -c "$CPUS" $JAIL --bind "$RUN/codex" "$RUN/codex" \
    timeout "$CAP" sh -c "$ZT/npm/node_modules/.bin/codex exec --skip-git-repo-check --dangerously-bypass-approvals-and-sandbox \"\$IBEXX_PROMPT\"" \
    > "$RUN/out.log" 2>&1 < /dev/null & ;;
OMP)
  mkdir -p "$RUN/omp-agent" "$RUN/omp-sessions"
  printf 'providers:\n  refuseless:\n    baseUrl: http://127.0.0.1:%s/v1\n    apiKey: REFUSELESS_API_KEY\n    api: openai-completions\n    models:\n      - id: %s\n        contextWindow: 1048576\n        maxTokens: 131072\n' "$PORT" "$MODEL" > "$RUN/omp-agent/models.yml"
  IBEXX_PROMPT="$PROMPT" PI_CODING_AGENT_DIR="$RUN/omp-agent" REFUSELESS_API_KEY="$KEY" taskset -c "$CPUS" $JAIL --bind "$RUN/omp-agent" "$RUN/omp-agent" --bind "$RUN/omp-sessions" "$RUN/omp-sessions" \
    timeout "$CAP" sh -c "omp -p --model refuseless/$MODEL --smol refuseless/$MODEL --slow refuseless/$MODEL --plan refuseless/$MODEL --session-dir $RUN/omp-sessions --auto-approve \"\$IBEXX_PROMPT\"" \
    > "$RUN/out.log" 2>&1 < /dev/null & ;;
esac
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
python3 -I -c 'import json,sys; json.dump({"phase":sys.argv[1],"arm":sys.argv[2],"task":sys.argv[3],"rep":int(sys.argv[4]),"cap":int(sys.argv[5]),"wall":round(float(sys.argv[7])-float(sys.argv[6]),1),"exit":int(sys.argv[8]),"patch_bytes":int(sys.argv[10]),"mode":sys.argv[11],"rec_id":sys.argv[12],"prompt_sha256":sys.argv[13],"model":sys.argv[14],"started":float(sys.argv[6]),"tasks":sys.argv[15],"slot":sys.argv[16]}, open(sys.argv[9],"w"))' \
  "$PHASE" "$ARM" "$IID" "$REP" "$CAP" "$START" "$END" "$CODE" "$RUN/meta.json" "$(wc -c < "$RUN/patch.diff")" "$MODE" "$ID" "$HASH" "$MODEL" "$TASKS" "$SLOT"
# the checkout is not kept: its diff is the answer, and 120 checkouts would fill the disk
rm -rf "$RUN/testbed"
# nor are ibexx's save points
rm -rf "$RUN"/ibexx-home/projects/*/store/objects "$RUN"/ibexx-home/projects/*/store/snapshots
echo "$ARM $IID r$REP $MODE exit=$CODE wall=$(python3 -I -c 'import sys; print(round(float(sys.argv[2])-float(sys.argv[1])))' "$START" "$END")s patch=$(wc -c < "$RUN/patch.diff")b"
