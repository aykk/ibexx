#!/bin/sh
# kills any program of the test user that holds more than 4 GB of memory, and writes down which.
# a session's own command once grew to 13 GB and took the machine down with it (2026-12-12 17:38):
# a command's time is bounded by the tool that runs it, its memory is not.
# usage: memguard.sh [limit in kB]
L=$HOME/ibexx-eval/logs/memguard.log
LIMIT_KB=${1:-4000000}
echo "guard up $(date), limit $LIMIT_KB kB, pid $$" >> "$L"
while :; do
  ps -u "$(id -u)" -o pid=,rss=,comm= | while read -r pid rss comm; do
    if [ "${rss:-0}" -gt "$LIMIT_KB" ]; then
      what=$(tr '\0' ' ' < "/proc/$pid/cmdline" 2> /dev/null | cut -c1-300)
      where=$(readlink "/proc/$pid/cwd" 2> /dev/null)
      kill -9 "$pid" 2> /dev/null
      echo "$(date '+%F %T') killed pid $pid ($comm) at $rss kB: $what | cwd $where" >> "$L"
    fi
  done
  sleep 1
done
