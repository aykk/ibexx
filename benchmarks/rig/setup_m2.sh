#!/bin/bash
# readies and starts test M2 on the wsl side. setup spends no money: copies the rig, builds ibexx
# at the commit given, checks both arms on a scripted run and that the task images are there.
# then the chain is started detached. usage: setup_m2.sh <commit>
# log ~/ibexx-eval/logs/m2-setup.log; runs/m2-setup.done holds "ok" or what failed.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
W=/mnt/c/Users/USER/dev/ibexx/bench
PIN="$1"
BIN=$HOME/ibexx-eval/ibexx-bin-m2/ibexx
mkdir -p "$L" "$B/runs" "$(dirname "$BIN")"
rm -f "$B/runs/m2-setup.done"
FAILED=""
{
  echo "setup started $(date)"
  for f in rec.sh cost_r.py rec_addon.py run_m2.sh chain_m2.sh collect_m2.py eval_swe.sh mem.py PREREG.md; do
    tr -d '\r' < "$W/rig/$f" > "$B/rig/$f" && echo "  copied $f" || FAILED="copy of $f"
  done
  for f in run_m2.sh chain_m2.sh rec.sh; do sh -n "$B/rig/$f" || FAILED="syntax of $f"; done
  python3 -I -m py_compile "$B/rig/cost_r.py" "$B/rig/collect_m2.py" || FAILED="a script does not compile"

  M=$HOME/ibexx-eval/ibexx-m
  git -C "$M" fetch -q origin "$PIN" 2> /dev/null || git -C "$M" fetch -q origin
  git -C "$M" checkout -q --detach "$PIN" || FAILED="checkout of $PIN"
  echo "ibexx at $(git -C "$M" rev-parse HEAD), tree $(git -C "$M" rev-parse 'HEAD^{tree}')"
  (cd "$M" && "$HOME/.cargo/bin/cargo" +stable build --release -q 2>&1 | tail -5)
  if [ -x "$M/target/release/ibexx" ]; then cp "$M/target/release/ibexx" "$BIN"; echo "built: $("$BIN" --version), sha256 $(sha256sum "$BIN" | cut -c1-64)"; else FAILED="the build"; fi
  echo "$(git -C "$M" rev-parse HEAD) (tree $(git -C "$M" rev-parse 'HEAD^{tree}'))" > "$(dirname "$BIN")/commit"

  # both arms' flags on a run whose replies are written out: no model is asked
  if [ -z "$FAILED" ]; then
    S=$(mktemp -d); mkdir -p "$S/ws"
    printf 'def helper_one():\n    return 1\n\n\ndef caller():\n    return helper_one()\n' > "$S/ws/a.py"
    printf 'from a import helper_one\n\n\ndef other():\n    return helper_one()\n' > "$S/ws/b.py"
    echo '[{"tool_calls":[{"name":"read_file","args":{"path":"a.py","symbol":"helper_one"}}]},{"tool_calls":[{"name":"edit_file","args":{"path":"a.py","old":"def helper_one():","new":"def helper_one(n=1):"}}]},{"text":"done"}]' > "$S/s.json"
    for flags in "--no-topo" "--topo"; do
      # shellcheck disable=SC2086
      IBEXX_HOME="$S/home$flags" "$BIN" --workspace "$S/ws" run "Fix \`helper_one\` in a.py" --script "$S/s.json" --allow read,write,irreversible --max-turns 400 --no-diagnostics $flags > "$S/out$flags.log" 2>&1 < /dev/null
      code=$?
      m=$(ls "$S/home$flags"/projects/*/store/sessions/*/messages.json 2> /dev/null | head -1)
      said=$(python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); t=[x["content"] for x in m if x["role"]=="tool"]; print("map", "## Code map" in m[0]["content"], "| notes", sum(1 for x in m if x["role"]=="user" and x["content"].startswith("[From the harness, not typed by the person: what the code map holds")), "| read by symbol", t[0].splitlines()[0] if t else None, "| edit says its reach", any("Code map: this changed the line" in x for x in t))' "$m" 2> /dev/null)
      echo "  scripted run [$flags] exit $code; $said"
      [ $code -eq 0 ] || FAILED="a scripted run with [$flags]"
      printf 'def helper_one():\n    return 1\n\n\ndef caller():\n    return helper_one()\n' > "$S/ws/a.py"
    done
    rm -rf "$S"
  fi
  missing=$(python3 -I -c 'import json,sys; [print(t["image"]) for t in json.load(open(sys.argv[1]))]' "$B/secret/m/tasks.json" | while read -r image; do docker image inspect "$image" > /dev/null 2>&1 || echo "$image"; done | wc -l)
  echo "images missing: $missing"
  [ "$missing" -eq 0 ] || FAILED="${FAILED:+$FAILED; }$missing images missing"
  echo "setup over $(date): ${FAILED:-ok}"
} >> "$L/m2-setup.log" 2>&1
echo "${FAILED:-ok}" > "$B/runs/m2-setup.done"
if [ -z "$FAILED" ]; then
  if pgrep -f mitmdump > /dev/null; then echo "a recorder is still up" >> "$L/m2-setup.log"; exit 1; fi
  rm -f "$B/runs/m2.done"
  nohup sh "$B/rig/chain_m2.sh" > /dev/null 2>&1 &
  echo "chain started $(date)" >> "$L/m2-setup.log"
fi
