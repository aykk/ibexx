#!/bin/bash
# readies tests M and D on the wsl side, spending no money: copies the rig, brings rust up to
# date, builds ibexx at the commit the tests name, checks the flags of every arm on a scripted
# run, pulls the task images. log ~/ibexx-eval/logs/night-setup.log; runs/night-setup.done holds
# "ok" or what failed.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
W=/mnt/c/Users/USER/dev/ibexx/bench
PIN=741695a17495001d346c01f100d6f0d2ccd787ec
BIN=$HOME/ibexx-eval/ibexx-m/target/release/ibexx
mkdir -p "$L" "$B/secret/m" "$B/runs"
rm -f "$B/runs/night-setup.done"
FAILED=""
{
  echo "setup started $(date)"
  for f in rec.sh cost_r.py run_m.sh chain_m.sh run_d.sh chain_d.sh eval_swe.sh mem.py rec_addon.py PREREG.md; do
    tr -d '\r' < "$W/rig/$f" > "$B/rig/$f" && echo "  copied $f" || FAILED="copy of $f"
  done
  for f in run_m.sh chain_m.sh run_d.sh chain_d.sh rec.sh; do sh -n "$B/rig/$f" || FAILED="syntax of $f"; done
  python3 -I -m py_compile "$B/rig/cost_r.py" || FAILED="cost_r.py does not compile"

  "$HOME/.cargo/bin/rustup" update stable 2>&1 | tail -2
  echo "cargo: $("$HOME/.cargo/bin/cargo" --version)"

  git -C "$HOME/ibexx-eval/ibexx-m" fetch -q origin && git -C "$HOME/ibexx-eval/ibexx-m" checkout -q --detach "$PIN" || FAILED="checkout of $PIN"
  echo "ibexx-m at $(git -C "$HOME/ibexx-eval/ibexx-m" rev-parse HEAD)"
  # the default toolchain here is pinned to an older one for another project, and stays so
  echo "stable: $("$HOME/.cargo/bin/rustup" run stable rustc --version)"
  (cd "$HOME/ibexx-eval/ibexx-m" && "$HOME/.cargo/bin/cargo" +stable build --release -q 2>&1 | tail -5)
  if [ -x "$BIN" ]; then echo "built: $("$BIN" --version), sha256 $(sha256sum "$BIN" | cut -c1-64)"; else FAILED="the build"; fi

  # every arm's flags on a run whose replies are written out: no model is asked
  if [ -z "$FAILED" ]; then
    S=$(mktemp -d); mkdir -p "$S/ws" "$S/home"
    printf 'def helper():\n    pass\n' > "$S/ws/a.py"
    echo '[{"tool_calls":[{"name":"read_file","args":{"path":"a.py"}}]},{"text":"done"}]' > "$S/s.json"
    for flags in "--no-topo --no-diagnostics" "--no-diagnostics" "--no-diagnostics --delegate" "--no-diagnostics --scripting"; do
      # shellcheck disable=SC2086
      IBEXX_HOME="$S/home" "$BIN" --workspace "$S/ws" run "look" --script "$S/s.json" --allow read,write,irreversible --max-turns 400 $flags > "$S/out.log" 2>&1 < /dev/null
      code=$?
      echo "  scripted run [$flags] exit $code"
      [ $code -eq 0 ] || { FAILED="a scripted run with [$flags]: $(tail -2 "$S/out.log" | tr '\n' ' ')"; }
    done
    found=$(ls "$S"/home/projects/*/store/sessions/*/events.jsonl 2> /dev/null | wc -l)
    echo "  session records where the rig looks for them: $found of 4"
    [ "$found" -eq 4 ] || FAILED="the session records are not where the rig looks"
    rm -rf "$S"
  fi

  python3 -I -c 'import json,sys; [print(t["image"]) for t in json.load(open(sys.argv[1]))]' "$B/secret/m/tasks.json" | while read -r image; do
    if docker image inspect "$image" > /dev/null 2>&1; then echo "have $image"; else
      docker pull -q "$image" > /dev/null 2>&1 && echo "pulled $image $(date +%H:%M:%S)" || echo "FAILED $image"
    fi
  done
  missing=$(python3 -I -c 'import json,sys; [print(t["image"]) for t in json.load(open(sys.argv[1]))]' "$B/secret/m/tasks.json" | while read -r image; do docker image inspect "$image" > /dev/null 2>&1 || echo "$image"; done | wc -l)
  echo "images missing: $missing"
  [ "$missing" -eq 0 ] || FAILED="${FAILED:+$FAILED; }$missing images missing"
  echo "setup over $(date): ${FAILED:-ok}"
} >> "$L/night-setup.log" 2>&1
echo "${FAILED:-ok}" > "$B/runs/night-setup.done"
