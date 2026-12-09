#!/bin/sh
# the recorder of test R. usage: rec.sh start | stop | status
# one listener per tool, so a request can be given to the run that sent it:
#   8941 claude code and 8942 pi: an https proxy, opening only api.anthropic.com
#   8943 ibexx: stands in for the api's address and passes everything on to it
#   8944 a second ibexx, for a test with two ibexx arms side by side (test M)
#   8945 a third, for test D's three arms
B=$HOME/ibexx-eval/bench
REC=$B/runs/r-rec
CONF=$B/secret/mitm-conf
PIDFILE=$REC/mitmdump.pid
case "$1" in
start)
  mkdir -p "$REC" "$CONF" "$B/rec-ca"
  if [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2> /dev/null; then echo "recorder already up, pid $(cat "$PIDFILE")"; exit 0; fi
  for p in 8941 8942 8943 8944 8945; do echo none > "$REC/current-$p"; done
  REC_DIR=$REC nohup "$B/mitmenv/bin/mitmdump" -q --set confdir="$CONF" --listen-host 127.0.0.1 \
    --mode regular@8941 --mode regular@8942 --mode "reverse:https://api.anthropic.com@8943" \
    --mode "reverse:https://api.anthropic.com@8944" \
    --mode "reverse:https://api.anthropic.com@8945" \
    --allow-hosts '^api\.anthropic\.com(:443)?$' \
    -s "$B/rig/rec_addon.py" >> "$REC/mitmdump.log" 2>&1 &
  echo $! > "$PIDFILE"
  # up when every listener answers
  n=0
  while [ $n -lt 40 ]; do
    if python3 -I -c 'import socket,sys
for p in (8941, 8942, 8943, 8944, 8945):
    socket.create_connection(("127.0.0.1", p), 1).close()' 2> /dev/null; then break; fi
    n=$((n + 1)); sleep 0.5
  done
  if [ $n -ge 40 ]; then echo "recorder did not come up"; tail -5 "$REC/mitmdump.log"; exit 1; fi
  # the listeners that answered may be an older recorder's on its way out: the new one then
  # could not take the ports and is gone, and soon nothing listens (test D's first start)
  sleep 1
  if ! kill -0 "$(cat "$PIDFILE")" 2> /dev/null; then echo "recorder did not stay up"; tail -5 "$REC/mitmdump.log"; rm -f "$PIDFILE"; exit 1; fi
  # the tools are told to trust the public half only; the private half stays where they cannot read
  cp "$CONF/mitmproxy-ca-cert.pem" "$B/rec-ca/ca.pem"
  echo "recorder up, pid $(cat "$PIDFILE")" ;;
stop)
  if [ -f "$PIDFILE" ]; then
    OLD=$(cat "$PIDFILE"); kill "$OLD" 2> /dev/null
    # gone, and its ports with it, before anything is started again
    n=0
    while kill -0 "$OLD" 2> /dev/null && [ $n -lt 60 ]; do n=$((n + 1)); sleep 0.5; done
    kill -0 "$OLD" 2> /dev/null && kill -9 "$OLD" 2> /dev/null
  fi
  rm -f "$PIDFILE"; echo "recorder stopped" ;;
status)
  if [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2> /dev/null; then echo "up, pid $(cat "$PIDFILE"), $(wc -l < "$REC/requests.jsonl" 2> /dev/null || echo 0) requests logged"; else echo down; fi ;;
esac
