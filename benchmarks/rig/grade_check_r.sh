#!/bin/sh
# checks the grader on one task of test R with the benchmark's own reference fix: it must be judged
# resolved, or a "not resolved" from this rig would mean nothing. usage: grade_check_r.sh <position, 1-30>
POS="$1"
B=$HOME/ibexx-eval/bench
D=$B/runs/r-gradecheck
rm -rf "$D"; mkdir -p "$D"; cd "$D" || exit 1
IID=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[int(sys.argv[2]) - 1]["instance_id"])' "$B/secret/r/tasks.json" "$POS")
"$B/sbenv/bin/python" - "$IID" <<'PY' 2>&1 | grep -v 'HF_TOKEN\|unauthenticated'
import json, sys
from datasets import load_dataset
row = next(r for r in load_dataset("SWE-bench/SWE-bench_Verified", split="test") if r["instance_id"] == sys.argv[1])
open("preds-gold.jsonl", "w").write(json.dumps({"instance_id": row["instance_id"], "model_name_or_path": "gold", "model_patch": row["patch"]}) + "\n")
open("preds-empty.jsonl", "w").write(json.dumps({"instance_id": row["instance_id"], "model_name_or_path": "nochange", "model_patch": "diff --git a/README.rst b/README.rst\n--- a/README.rst\n+++ b/README.rst\n@@ -1,1 +1,2 @@\n+\n"}) + "\n")
print("reference fix written for", row["instance_id"], len(row["patch"]), "bytes")
PY
"$B/sbenv/bin/swebench" eval verified -p preds-gold.jsonl --run-id r-gradecheck-gold -j 1 -i "$IID" > eval-gold.log 2>&1
echo "reference fix: $(tail -1 eval-gold.log | cut -c1-160)"
find . -name report.json | while read -r f; do echo "$f: $(python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); print({k: v.get("resolved") for k, v in d.items()})' "$f")"; done
