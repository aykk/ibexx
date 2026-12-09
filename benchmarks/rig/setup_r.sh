#!/bin/bash
# sets up test R on the wsl side: rig files from the windows copy, the recorder's python, a fresh
# build of ibexx at the commit under test, and the task pick. no model is called here.
set -u
export PATH="$HOME/.npm-global/bin:$HOME/.cargo/bin:$PATH"
E=$HOME/ibexx-eval; B=$E/bench
W=/mnt/c/Users/USER/dev/ibexx/bench
COMMIT=d3c03c5

echo "--- prereg: headings only in the wsl copy (none means the windows copy holds everything)"
grep '^#' "$B/rig/PREREG.md" > /tmp/r_wsl_head.txt
grep '^#' "$W/rig/PREREG.md" > /tmp/r_win_head.txt
only=$(grep -vxFf /tmp/r_win_head.txt /tmp/r_wsl_head.txt | wc -l)
echo "only in wsl: $only"
if [ "$only" = 0 ]; then cp "$B/rig/PREREG.md" "$B/rig/PREREG.before-r.md"; tr -d '\r' < "$W/rig/PREREG.md" > "$B/rig/PREREG.md"; echo "prereg copied to wsl"; fi

echo "--- rig files"
for f in rec_addon.py rec.sh cost_r.py pick_r.py run_r.sh chain_r.sh collect_r.py pull_r.sh pong_r.sh practice_r.sh; do
  [ -f "$W/rig/$f" ] && tr -d '\r' < "$W/rig/$f" > "$B/rig/$f" && echo "  $f"
done

echo "--- recorder python"
if [ ! -x "$B/mitmenv/bin/mitmdump" ]; then
  python3 -m venv "$B/mitmenv" && "$B/mitmenv/bin/pip" install -q mitmproxy 2>&1 | tail -2
fi
"$B/mitmenv/bin/mitmdump" --version 2>&1 | head -3

echo "--- ibexx at $COMMIT"
if [ ! -d "$E/ibexx-r/.git" ]; then git clone -q https://github.com/aykk/ibexx "$E/ibexx-r"; fi
git -C "$E/ibexx-r" fetch -q origin && git -C "$E/ibexx-r" checkout -q "$COMMIT"
echo "head: $(git -C "$E/ibexx-r" rev-parse HEAD)  clean: $(git -C "$E/ibexx-r" status --porcelain | wc -l) changed files"
( cd "$E/ibexx-r" && cargo build --release 2>&1 | tail -2 )
ls -la "$E/ibexx-r/target/release/ibexx" && sha256sum "$E/ibexx-r/target/release/ibexx"
"$E/ibexx-r/target/release/ibexx" --version

echo "--- task pick"
mkdir -p "$B/secret/r"
if [ ! -f "$B/secret/r/tasks.json" ]; then
  ( cd "$B" && sbenv/bin/python rig/pick_r.py "$W/results/swe-tasks.json" secret/r 2>&1 | grep -v 'HF_TOKEN\|unauthenticated' | tee "$E/logs/r-pick.log" )
else
  echo "already picked:"; cat "$E/logs/r-pick.log"
fi
echo "--- tool versions"; claude --version; pi --version
