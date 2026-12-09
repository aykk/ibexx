#!/bin/bash
# readies test M on the wsl side, spending no money: copies the rig, picks the tasks, builds ibexx
# from origin/main, pulls the task images. log ~/ibexx-eval/logs/m-setup.log, done marker
# runs/m-setup.done (holds the number of images still missing).
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
W=/mnt/c/Users/USER/dev/ibexx/bench
mkdir -p "$L" "$B/secret/m" "$B/runs"
rm -f "$B/runs/m-setup.done"
{
  echo "setup started $(date)"
  for f in rec.sh cost_r.py pick_m.py run_m.sh chain_m.sh eval_swe.sh mem.py rec_addon.py PREREG.md; do
    tr -d '\r' < "$W/rig/$f" > "$B/rig/$f" && echo "  copied $f"
  done
  for f in "$B/rig/pick_m.py" "$B/rig/cost_r.py"; do python3 -I -m py_compile "$f" || echo "DOES NOT COMPILE: $f"; done
  for f in "$B/rig/run_m.sh" "$B/rig/chain_m.sh" "$B/rig/rec.sh"; do sh -n "$f" || echo "SYNTAX: $f"; done

  # the tasks: test E's 21 ids and test R's 30 left out
  "$B/sbenv/bin/python" "$B/rig/pick_m.py" "$W/results/swe-tasks.json" "$B/secret/r/tasks.json" "$B/secret/m" || echo "PICK FAILED"

  # the binary under test, from a clone of origin/main
  if [ -d "$HOME/ibexx-eval/ibexx-m/.git" ]; then
    git -C "$HOME/ibexx-eval/ibexx-m" fetch -q origin && git -C "$HOME/ibexx-eval/ibexx-m" checkout -q --detach origin/main
  else
    git clone -q https://github.com/aykk/ibexx "$HOME/ibexx-eval/ibexx-m"
  fi
  echo "ibexx-m at $(git -C "$HOME/ibexx-eval/ibexx-m" rev-parse HEAD)"
  (cd "$HOME/ibexx-eval/ibexx-m" && "$HOME/.cargo/bin/cargo" build --release -q) && echo "built: $("$HOME/ibexx-eval/ibexx-m/target/release/ibexx" --version)" || echo "BUILD FAILED"

  # the images
  python3 -I -c 'import json,sys; [print(t["image"]) for t in json.load(open(sys.argv[1]))]' "$B/secret/m/tasks.json" | while read -r image; do
    if docker image inspect "$image" > /dev/null 2>&1; then echo "have $image"; else
      docker pull -q "$image" > /dev/null 2>&1 && echo "pulled $image $(date +%H:%M:%S)" || echo "FAILED $image"
    fi
  done
  missing=$(python3 -I -c 'import json,sys; [print(t["image"]) for t in json.load(open(sys.argv[1]))]' "$B/secret/m/tasks.json" | while read -r image; do docker image inspect "$image" > /dev/null 2>&1 || echo "$image"; done | wc -l)
  echo "images missing: $missing"
  echo "setup over $(date)"
  echo "$missing" > "$B/runs/m-setup.done"
} >> "$L/m-setup.log" 2>&1
