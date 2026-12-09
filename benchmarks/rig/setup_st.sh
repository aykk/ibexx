#!/bin/bash
# sets up tests S and T on the wsl side: a fresh build of ibexx at origin/main as it is now, in a
# folder of its own, and test T's jobs with their checkers checked. no model is called here.
# the build is kept to the eight small cores (16-23): test R's runs hold cores 0-11.
set -u
export PATH="$HOME/.npm-global/bin:$HOME/.cargo/bin:$PATH"
E=$HOME/ibexx-eval; B=$E/bench

echo "--- ibexx at origin/main"
if [ ! -d "$E/ibexx-st/.git" ]; then git clone -q https://github.com/aykk/ibexx "$E/ibexx-st"; fi
if [ ! -x "$E/ibexx-st/target/release/ibexx" ]; then
  git -C "$E/ibexx-st" fetch -q origin && git -C "$E/ibexx-st" checkout -q --detach origin/main
  ( cd "$E/ibexx-st" && taskset -c 16-23 cargo build --release -j 8 2>&1 | tail -2 )
fi
echo "head: $(git -C "$E/ibexx-st" rev-parse HEAD)  clean: $(git -C "$E/ibexx-st" status --porcelain | wc -l) changed files"
ls -la "$E/ibexx-st/target/release/ibexx" && sha256sum "$E/ibexx-st/target/release/ibexx"
"$E/ibexx-st/target/release/ibexx" --version
"$E/ibexx-st/target/release/ibexx" chat --help | grep -c -E 'consult-model|web-model'

echo "--- test T jobs"
if [ ! -f "$B/secret/t/jobs/order.json" ]; then
  mkdir -p "$B/secret/t"
  python3 -I "$B/rig/gen_t.py" "$B/secret/t/jobs" | tee "$E/logs/t-jobs.log"
else
  echo "already made:"; cat "$E/logs/t-jobs.log"
fi
python3 -I "$B/rig/selfcheck_t.py" "$B/secret/t/jobs" | tee "$E/logs/t-selfcheck.log"
echo "--- tool versions"; claude --version; pi --version
