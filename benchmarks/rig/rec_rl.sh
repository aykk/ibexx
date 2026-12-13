#!/bin/sh
# the recorder of the tests on refuseless. usage: rec_rl.sh start | stop | status
# twelve listeners, 8951 to 8962. each stands in for the address and passes everything on to it, so
# a request can be given to the run that sent it: one run at a time uses a listener.
# at the start the address's own list of models, with its prices, is kept beside the log: the
# prices a batch is counted at are the ones the address named that day.
B=$HOME/ibexx-eval/bench
# a second recorder beside the first: RL_REC names its folder and RL_PORTS its listeners
REC=${RL_REC:-$B/runs/rl-rec}
CONF=$B/secret/mitm-conf
PIDFILE=$REC/mitmdump.pid
PORTS=${RL_PORTS:-"8951 8952 8953 8954 8955 8956 8957 8958 8959 8960 8961 8962"}
case "$1" in
start)
  mkdir -p "$REC" "$CONF"
  if [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2> /dev/null; then echo "recorder already up, pid $(cat "$PIDFILE")"; exit 0; fi
  for p in $PORTS; do echo none > "$REC/current-$p"; done
  KEY=$(sed -n 's/^REFUSELESS_API_KEY=//p' "$HOME/.ibexx-eval/keys.env")
  curl -s -m 30 -H "Authorization: Bearer $KEY" https://api.refuseless.com/v1/models > "$REC/models.new" \
    && python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); assert d["data"][0]["pricing"]' "$REC/models.new" \
    && mv "$REC/models.new" "$REC/models.json"
  [ -f "$REC/models.json" ] || { echo "the address gave no list of models with prices"; exit 1; }
  MODES=""; for p in $PORTS; do MODES="$MODES --mode reverse:https://api.refuseless.com@$p"; done
  # shellcheck disable=SC2086
  REC_DIR=$REC nohup "$B/mitmenv/bin/mitmdump" -q --set confdir="$CONF" --listen-host 127.0.0.1 $MODES \
    -s "$B/rig/rec_addon_rl.py" >> "$REC/mitmdump.log" 2>&1 &
  echo $! > "$PIDFILE"
  # up when every listener answers
  n=0
  while [ $n -lt 40 ]; do
    if python3 -I -c 'import socket,sys
for p in sys.argv[1:]:
    socket.create_connection(("127.0.0.1", int(p)), 1).close()' $PORTS 2> /dev/null; then break; fi
    n=$((n + 1)); sleep 0.5
  done
  if [ $n -ge 40 ]; then echo "recorder did not come up"; tail -5 "$REC/mitmdump.log"; exit 1; fi
  sleep 1
  if ! kill -0 "$(cat "$PIDFILE")" 2> /dev/null; then echo "recorder did not stay up"; tail -5 "$REC/mitmdump.log"; rm -f "$PIDFILE"; exit 1; fi
  echo "recorder up, pid $(cat "$PIDFILE")" ;;
stop)
  if [ -f "$PIDFILE" ]; then
    OLD=$(cat "$PIDFILE"); kill "$OLD" 2> /dev/null
    n=0
    while kill -0 "$OLD" 2> /dev/null && [ $n -lt 60 ]; do n=$((n + 1)); sleep 0.5; done
    kill -0 "$OLD" 2> /dev/null && kill -9 "$OLD" 2> /dev/null
  fi
  rm -f "$PIDFILE"; echo "recorder stopped" ;;
status)
  if [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2> /dev/null; then echo "up, pid $(cat "$PIDFILE"), $(wc -l < "$REC/requests.jsonl" 2> /dev/null || echo 0) requests logged"; else echo down; fi ;;
esac
