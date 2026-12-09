#!/bin/sh
# the recorder of test S or test T: its own instance beside test R's, with its own ports and log.
# usage: rec_st.sh <s|t> start | stop | status
# three listeners, one per tool, so a request can be given to the run that sent it:
#   ..1 claude code and ..2 pi: an https proxy, opening only api.anthropic.com
#   ..3 ibexx: stands in for the api's address and passes everything on to it
# test S uses 8951 to 8953, test T 8961 to 8963. test R's are 8941 to 8943 and are not touched.
B=$HOME/ibexx-eval/bench
case "$1" in s) BASE=895 ;; t) BASE=896 ;; *) echo "usage: rec_st.sh <s|t> start|stop|status"; exit 2 ;; esac
REC=$B/runs/$1-rec
CONF=$B/secret/mitm-conf
PIDFILE=$REC/mitmdump.pid
case "$2" in
start)
  mkdir -p "$REC"
  if [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2> /dev/null; then echo "recorder $1 already up, pid $(cat "$PIDFILE")"; exit 0; fi
  # the certificate the tools trust is test R's, made when its recorder first ran
  [ -f "$B/rec-ca/ca.pem" ] || { echo "no certificate at $B/rec-ca/ca.pem"; exit 1; }
  for p in 1 2 3; do echo none > "$REC/current-$BASE$p"; rm -f "$REC/trigger-$BASE$p" "$REC/marker-$BASE$p"; done
  REC_DIR=$REC nohup "$B/mitmenv/bin/mitmdump" -q --set confdir="$CONF" --listen-host 127.0.0.1 \
    --mode "regular@${BASE}1" --mode "regular@${BASE}2" --mode "reverse:https://api.anthropic.com@${BASE}3" \
    --allow-hosts '^api\.anthropic\.com(:443)?$' \
    -s "$B/rig/rec_addon_st.py" >> "$REC/mitmdump.log" 2>&1 &
  echo $! > "$PIDFILE"
  n=0
  while [ $n -lt 40 ]; do
    if python3 -I -c 'import socket,sys
for p in sys.argv[1:]:
    socket.create_connection(("127.0.0.1", int(p)), 1).close()' "${BASE}1" "${BASE}2" "${BASE}3" 2> /dev/null; then break; fi
    n=$((n + 1)); sleep 0.5
  done
  if [ $n -ge 40 ]; then echo "recorder $1 did not come up"; tail -5 "$REC/mitmdump.log"; exit 1; fi
  echo "recorder $1 up, pid $(cat "$PIDFILE")" ;;
stop)
  [ -f "$PIDFILE" ] && kill "$(cat "$PIDFILE")" 2> /dev/null
  rm -f "$PIDFILE"; echo "recorder $1 stopped" ;;
status)
  if [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2> /dev/null; then echo "up, pid $(cat "$PIDFILE"), $(wc -l < "$REC/requests.jsonl" 2> /dev/null || echo 0) requests logged"; else echo down; fi ;;
*) echo "usage: rec_st.sh <s|t> start|stop|status"; exit 2 ;;
esac
