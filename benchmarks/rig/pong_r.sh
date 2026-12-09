#!/bin/sh
# the shape check of test R's practice gate: one fixed one-line message through each tool, straight
# to the api and through the recorder. the tool's own count of prompt tokens must be the same both
# ways, or the recorder changes what the tool sends. usage: pong_r.sh <arms, e.g. "PI CC IB"> <modes, e.g. "straight rec">
B=$HOME/ibexx-eval/bench
BIN=$HOME/ibexx-eval/ibexx-r/target/release/ibexx
MODEL=claude-opus-5-5
REC=$B/runs/r-rec
CA=$B/rec-ca/ca.pem
MSG="Reply with exactly the word pong."
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY
export PATH=$HOME/.npm-global/bin:$PATH

for ARM in $1; do
  for MODE in $2; do
    D=$B/runs/r-pong/$ARM-$MODE
    rm -rf "$D"; mkdir -p "$D/work" "$D/cc" "$D/pi-agent" "$D/pi-sessions" "$D/ibexx-home"
    case "$ARM" in CC) PORT=8941 ;; PI) PORT=8942 ;; IB) PORT=8943 ;; esac
    if [ "$MODE" = rec ]; then
      echo "pong.$ARM" > "$REC/current-$PORT"
      PROXY="env HTTPS_PROXY=http://127.0.0.1:$PORT https_proxy=http://127.0.0.1:$PORT NODE_EXTRA_CA_CERTS=$CA"
      VIA="--base-url http://127.0.0.1:$PORT --consult-model claude-haiku-5-5 --web-model claude-haiku-5-5"
    else
      PROXY="env"; VIA=""
    fi
    cd "$D/work" || exit 1
    case "$ARM" in
    PI) $PROXY timeout 180 pi -p --agent-dir "$D/pi-agent" --session-dir "$D/pi-sessions" --provider anthropic --model $MODEL "$MSG" > "$D/out.log" 2>&1 < /dev/null ;;
    CC) CLAUDE_CONFIG_DIR="$D/cc" DISABLE_AUTOUPDATER=1 $PROXY timeout 180 claude -p "$MSG" --model $MODEL --output-format json --permission-mode acceptEdits --allowedTools 'Bash Read Edit Write Glob Grep' > "$D/cc.json" 2> "$D/out.log" < /dev/null ;;
    IB) IBEXX_HOME="$D/ibexx-home" timeout 180 $BIN --workspace "$D/work" run "$MSG" --provider anthropic --model $MODEL $VIA --allow read,write,irreversible --max-turns 400 > "$D/out.log" 2>&1 < /dev/null ;;
    esac
    echo "$ARM $MODE exit=$? : $(tail -c 200 "$D/out.log" | tr '\n' ' ')"
    [ "$MODE" = rec ] && echo none > "$REC/current-$PORT"
  done
done
cd "$B" && python3 -I rig/own_r.py runs/r-pong/*
