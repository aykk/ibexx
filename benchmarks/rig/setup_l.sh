#!/bin/bash
# readies tests L and L2 on the wsl side, spending no money: copies the rig, builds ibexx at the
# commit given, puts basedpyright in a folder of its own, and checks inside the same jail the
# counted runs use, with written-out replies, that an edit gets the server's report with
# --diagnostics and none without, and that --lookup answers. usage: setup_l.sh <commit>
# log ~/ibexx-eval/logs/l-setup.log; runs/l-setup.done holds "ok" or what failed. starts nothing.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
W=/mnt/c/Users/USER/dev/ibexx/bench
PIN="$1"
BIN=$HOME/ibexx-eval/ibexx-bin-l/ibexx
PYR=$HOME/ibexx-eval/pyr/bin
mkdir -p "$L" "$B/runs" "$(dirname "$BIN")"
rm -f "$B/runs/l-setup.done"
FAILED=""
{
  echo "setup started $(date)"
  for f in rec.sh cost_r.py rec_addon.py run_l.sh chain_l.sh collect_l.py eval_swe.sh mem.py PREREG.md; do
    tr -d '\r' < "$W/rig/$f" > "$B/rig/$f" && echo "  copied $f" || FAILED="copy of $f"
  done
  for f in run_l.sh chain_l.sh rec.sh; do sh -n "$B/rig/$f" || FAILED="syntax of $f"; done
  python3 -I -m py_compile "$B/rig/cost_r.py" "$B/rig/collect_l.py" || FAILED="a script does not compile"

  M=$HOME/ibexx-eval/ibexx-m
  git -C "$M" fetch -q origin "$PIN" 2> /dev/null || git -C "$M" fetch -q origin
  git -C "$M" checkout -q --detach "$PIN" || FAILED="checkout of $PIN"
  echo "ibexx at $(git -C "$M" rev-parse HEAD), tree $(git -C "$M" rev-parse 'HEAD^{tree}')"
  (cd "$M" && "$HOME/.cargo/bin/cargo" +stable build --release -q 2>&1 | tail -5)
  if [ -x "$M/target/release/ibexx" ]; then cp "$M/target/release/ibexx" "$BIN"; echo "built: $("$BIN" --version), sha256 $(sha256sum "$BIN" | cut -c1-64)"; else FAILED="the build"; fi
  echo "$(git -C "$M" rev-parse HEAD) (tree $(git -C "$M" rev-parse 'HEAD^{tree}'))" > "$(dirname "$BIN")/commit"

  # the language server, in a folder of its own: nothing of the machine's own python is changed
  if [ ! -x "$PYR/basedpyright-langserver" ]; then
    python3 -m venv "$HOME/ibexx-eval/pyr" 2>&1 | tail -2
    "$PYR/pip" install -q basedpyright 2>&1 | tail -2
  fi
  if [ -x "$PYR/basedpyright-langserver" ]; then echo "language server: $("$PYR/basedpyright" --version 2>&1 | head -1)"; else FAILED="${FAILED:+$FAILED; }basedpyright is not there"; fi

  # inside the jail of the counted runs, replies written out, no model asked
  if [ -z "$FAILED" ]; then
    S=$(mktemp -d -p "$HOME/ibexx-eval"); RUN=$S
    mkdir -p "$S/bin" "$S/testbed/pkg" "$S/ibexx-home"
    printf 'def helper(count):\n    return count + 1\n' > "$S/testbed/pkg/core.py"
    : > "$S/testbed/pkg/__init__.py"
    printf 'from pkg.core import helper\n\n\ndef total():\n    return helper(2)\n' > "$S/testbed/a.py"
    cat > "$S/s.json" <<'JSON'
[
 {"tool_calls": [{"name": "edit_file", "args": {"path": "a.py", "old": "    return helper(2)", "new": "    return helper(3)"}}]},
 {"tool_calls": [{"name": "shell", "args": {"command": "sleep 8"}}]},
 {"tool_calls": [{"name": "edit_file", "args": {"path": "a.py", "old": "    return helper(3)", "new": "    return helper(3) + no_such_name_here"}}]},
 {"tool_calls": [{"name": "lookup", "args": {"what": "definition", "path": "a.py", "line": 5, "name": "helper"}}]},
 {"text": "Done."}
]
JSON
    eval "$(grep '^JAIL=' "$B/rig/run_l.sh")"
    for flags in "--no-diagnostics" "--diagnostics" "--no-diagnostics --lookup"; do
      rm -rf "$S/ibexx-home"; mkdir -p "$S/ibexx-home"
      printf 'from pkg.core import helper\n\n\ndef total():\n    return helper(2)\n' > "$S/testbed/a.py"
      # shellcheck disable=SC2086
      IBEXX_HOME="$S/ibexx-home" $JAIL --bind "$S/ibexx-home" "$S/ibexx-home" --ro-bind "$S/s.json" /s.json \
        timeout 120 sh -c "$BIN --workspace /testbed run 'Change a.py' --script /s.json --allow read,write,irreversible --max-turns 400 --no-topo $flags" > "$S/out.log" 2>&1 < /dev/null
      code=$?
      said=$(python3 -I -c '
import json, sys, glob
out = []
for path in glob.glob(sys.argv[1] + "/ibexx-home/projects/*/store/sessions/*/events.jsonl"):
    for line in open(path):
        e = json.loads(line)
        if e.get("type") == "tool_result" and e.get("tool") in ("edit_file", "lookup"):
            text = e.get("output") or ""
            out.append("%s ok=%s report=%s :: %s" % (e["tool"], e.get("ok"), "The language server finds" in text, " / ".join(text.strip().splitlines()[-2:])[:160]))
print(" || ".join(out))' "$S")
      echo "  scripted run [$flags] exit $code; $said"
      [ $code -eq 0 ] || { FAILED="a scripted run with [$flags]"; tail -5 "$S/out.log"; }
      case "$flags" in
        "--diagnostics") echo "$said" | grep -q 'edit_file ok=True report=True' || FAILED="${FAILED:+$FAILED; }no report of the server with --diagnostics" ;;
        "--no-diagnostics") echo "$said" | grep -q 'report=True' && FAILED="${FAILED:+$FAILED; }a report of the server without --diagnostics" ;;
        *) echo "$said" | grep -q 'lookup ok=True.*pkg/core.py:1' || FAILED="${FAILED:+$FAILED; }the lookup did not name the definition" ;;
      esac
    done
    rm -rf "$S"
  fi
  missing=$(python3 -I -c 'import json,sys; [print(t["image"]) for t in json.load(open(sys.argv[1]))]' "$B/secret/m/tasks.json" | while read -r image; do docker image inspect "$image" > /dev/null 2>&1 || echo "$image"; done | wc -l)
  echo "images missing: $missing"
  [ "$missing" -eq 0 ] || FAILED="${FAILED:+$FAILED; }$missing images missing"
  echo "setup over $(date): ${FAILED:-ok}"
} >> "$L/l-setup.log" 2>&1
echo "${FAILED:-ok}" > "$B/runs/l-setup.done"
tail -22 "$L/l-setup.log"
