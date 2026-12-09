#!/bin/sh
# grade a phase of bug-fix runs with the benchmark's own tool. usage: eval_swe.sh <phase> <workers>
# one predictions file per arm and run number, because the tool takes one answer per task per file.
set -u
PHASE="$1"; JOBS="$2"
B=$HOME/ibexx-eval/bench
R=$B/runs/$PHASE
mkdir -p "$R/_eval"; cd "$R/_eval"
python3 -I - "$R" <<'PY'
import json, sys
from collections import defaultdict
from pathlib import Path
root = Path(sys.argv[1])
groups = defaultdict(list)
for run in sorted(p for p in root.iterdir() if (p / "meta.json").exists()):
    m = json.loads((run / "meta.json").read_text())
    patch = (run / "patch.diff").read_text(errors="replace") if (run / "patch.diff").exists() else ""
    groups[f"{m['arm']}-r{m['rep']}"].append({"instance_id": m["task"], "model_name_or_path": f"{m['arm']}-r{m['rep']}", "model_patch": patch})
for name, preds in groups.items():
    (root / "_eval" / f"preds-{name}.jsonl").write_text("".join(json.dumps(p) + "\n" for p in preds))
    (root / "_eval" / f"ids-{name}.txt").write_text(" ".join(p["instance_id"] for p in preds if p["model_patch"].strip()))
    print(name, len(preds), "answers,", sum(not p["model_patch"].strip() for p in preds), "empty")
PY
for f in preds-*.jsonl; do
  name=${f#preds-}; name=${name%.jsonl}
  ids=$(cat "ids-$name.txt")
  [ -z "$ids" ] && continue
  args=""; for i in $ids; do args="$args -i $i"; done
  # shellcheck disable=SC2086
  "$B/sbenv/bin/swebench" eval verified -p "$f" --run-id "$PHASE-$name" -j "$JOBS" $args > "eval-$name.log" 2>&1
  echo "$name graded: $(tail -1 "eval-$name.log" | cut -c1-120)"
done
