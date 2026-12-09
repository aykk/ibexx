#!/bin/bash
# readies test F on the wsl side, spending no money: copies the rig and the task list, builds
# ibexx at the commit the test names, brings each project's history over, and makes one git
# checkout a task at the commit's parent, with nothing later in it. log
# ~/ibexx-eval/logs/f-setup.log; runs/f-setup.done holds "ok" or what failed.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
W=/mnt/c/Users/USER/dev/ibexx/bench
DEV=/mnt/c/Users/USER/dev
PIN=b6d7c33
SRC=$HOME/ibexx-eval/f-src
WS=$HOME/ibexx-eval/f-ws
BIN=$HOME/ibexx-eval/ibexx-bin-f/ibexx
mkdir -p "$L" "$B/secret/f" "$B/runs" "$SRC" "$WS" "$(dirname "$BIN")"
rm -f "$B/runs/f-setup.done"
FAILED=""
{
  echo "setup started $(date)"
  for f in rec.sh cost_r.py rec_addon.py run_f.sh chain_f.sh collect_f.py PREREG.md; do
    tr -d '\r' < "$W/rig/$f" > "$B/rig/$f" && echo "  copied $f" || FAILED="copy of $f"
  done
  tr -d '\r' < "$W/secret/f/tasks.json" > "$B/secret/f/tasks.json" || FAILED="copy of the task list"
  for f in run_f.sh chain_f.sh rec.sh; do sh -n "$B/rig/$f" || FAILED="syntax of $f"; done
  python3 -I -m py_compile "$B/rig/cost_r.py" "$B/rig/collect_f.py" || FAILED="a script does not compile"

  # test M's and D's program is kept as it was, beside the new one
  M=$HOME/ibexx-eval/ibexx-m
  [ -f "$HOME/ibexx-eval/ibexx-bin-m-741695a" ] || cp "$M/target/release/ibexx" "$HOME/ibexx-eval/ibexx-bin-m-741695a"
  git -C "$M" fetch -q origin && git -C "$M" checkout -q --detach "$PIN" || FAILED="checkout of $PIN"
  echo "ibexx at $(git -C "$M" rev-parse HEAD)"
  (cd "$M" && "$HOME/.cargo/bin/cargo" +stable build --release -q 2>&1 | tail -5)
  if [ -x "$M/target/release/ibexx" ]; then cp "$M/target/release/ibexx" "$BIN"; echo "built: $("$BIN" --version), sha256 $(sha256sum "$BIN" | cut -c1-64)"; else FAILED="the build"; fi
  git -C "$M" rev-parse HEAD > "$(dirname "$BIN")/commit"

  # each project's history, read from the windows side once
  for repo in $(python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); print(" ".join(sorted({t["repo"] for t in d["tasks"]})))' "$B/secret/f/tasks.json"); do
    if [ ! -d "$SRC/$repo.git" ]; then
      git clone -q --mirror "$DEV/$repo" "$SRC/$repo.git" 2>&1 | tail -2 || FAILED="clone of $repo"
    else
      git -C "$SRC/$repo.git" remote update > /dev/null 2>&1
    fi
    git -C "$SRC/$repo.git" config uploadpack.allowAnySHA1InWant true
    echo "  history of $repo: $(git -C "$SRC/$repo.git" rev-list --all --count 2> /dev/null) commits"
  done

  # one checkout a task: the commit's parent, and its history, and nothing after it
  python3 -I -c 'import json,sys
d=json.load(open(sys.argv[1]))
for t in d["tasks"] + [d["trial"]]:
    print(t["id"], t["repo"], t["parent"], t["commit"])' "$B/secret/f/tasks.json" | while read -r id repo parent commit; do
    d="$WS/$id"
    if [ "$(git -C "$d" rev-parse HEAD 2> /dev/null)" != "$parent" ]; then
      rm -rf "$d"; mkdir -p "$d"
      git -C "$d" init -q
      git -C "$d" fetch -q "$SRC/$repo.git" "$parent" && git -C "$d" checkout -q --detach FETCH_HEAD || echo "FAILED checkout $id"
    fi
    # the commit the task is taken from must not be in it
    if git -C "$d" cat-file -e "$commit" 2> /dev/null; then echo "FAILED $id holds its own answer"; fi
    echo "  $id at $(git -C "$d" rev-parse --short HEAD 2> /dev/null), $(git -C "$d" ls-files | wc -l) files, $(git -C "$d" rev-list --count HEAD 2> /dev/null) commits of history"
  done
  bad=$(python3 -I -c 'import json,sys
d=json.load(open(sys.argv[1]))
for t in d["tasks"] + [d["trial"]]:
    print(t["id"], t["parent"], " ".join(t["gold"]))' "$B/secret/f/tasks.json" | while read -r id parent gold; do
      [ "$(git -C "$WS/$id" rev-parse HEAD 2> /dev/null)" = "$parent" ] || echo "$id"
      for g in $gold; do [ -f "$WS/$id/$g" ] || echo "$id:$g"; done
    done | wc -l)
  echo "checkouts not at their commit, or without a file of their answer: $bad"
  [ "$bad" -eq 0 ] || FAILED="${FAILED:+$FAILED; }$bad checkouts wrong"

  # both arms' flags on a run whose reply is written out: no model is asked
  if [ -z "$FAILED" ]; then
    S=$(mktemp -d); mkdir -p "$S/home"
    T="$WS/$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["trial"]["id"])' "$B/secret/f/tasks.json")"
    printf '[{"tool_calls":[{"name":"search","args":{"pattern":"GoalLoop"}}]},{"text":"FILES:\\nsrc/goal.rs"}]' > "$S/s.json"
    for flags in "--no-topo" "--topo"; do
      # shellcheck disable=SC2086
      IBEXX_HOME="$S/home$flags" "$BIN" --workspace "$T" run "Where is the \`GoalLoop\` kept?" --script "$S/s.json" --allow read --max-turns 60 --no-diagnostics $flags > "$S/out$flags.log" 2>&1 < /dev/null
      code=$?
      m=$(ls "$S/home$flags"/projects/*/store/sessions/*/messages.json 2> /dev/null | head -1)
      notes=$(python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); print(sum(1 for x in m if x["role"]=="user" and x["content"].startswith("[From the harness, not typed by the person: what the code map holds")), sum(1 for x in m if x["role"]=="tool" and x["content"].startswith("Code map:")), "## Code map" in m[0]["content"])' "$m" 2> /dev/null)
      echo "  scripted run [$flags] exit $code; notes, searches with the map's line, map in the prompt: $notes; last line: $(tail -1 "$S/out$flags.log" | cut -c1-80)"
      [ $code -eq 0 ] || FAILED="a scripted run with [$flags]"
    done
    rm -rf "$S"
  fi
  echo "setup over $(date): ${FAILED:-ok}"
} >> "$L/f-setup.log" 2>&1
echo "${FAILED:-ok}" > "$B/runs/f-setup.done"
