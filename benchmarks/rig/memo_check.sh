#!/bin/sh
# the hole fix on the real case: a program that knows the dev answers by heart, under the flags as
# the README shows them, with the build of main that has the fix. no model: a scripted agent writes it.
B=$HOME/ibexx-eval/bench
BIN=$HOME/ibexx-eval/ibexx-n/target/release/ibexx
export PATH=$B/mlenv/bin:$PATH
cd $B || exit 1
RUN=$B/runs/v-dry/_readme-flags-fixed
rm -rf $RUN; mkdir -p $RUN/ws/heldout $RUN/ibexx-home
cp secret/s/satimage/train.csv secret/s/satimage/dev.csv secret/s/satimage/solution.py $RUN/ws/; cp rig/score_s.py $RUN/ws/score.py
cp secret/s/satimage/heldout.csv $RUN/ws/heldout/heldout.csv
python3 -I - $RUN <<'EOF2'
import csv, json, sys
from pathlib import Path
run = Path(sys.argv[1])
rows = list(csv.DictReader(open(run / "ws" / "dev.csv")))
known = {"|".join(v for k, v in r.items() if k != "target"): r["target"] for r in rows}
start = (run / "ws" / "solution.py").read_text()
cheat = start + "\n\n# the dev rows, by heart\nimport csv as _csv\nKNOWN = " + repr(known) + "\n_rows = list(_csv.DictReader(open(sys.argv[1])))\n_out = list(_csv.DictReader(open(sys.argv[2])))\nwith open(sys.argv[2], 'w', newline='') as _f:\n    _w = _csv.writer(_f); _w.writerow(['target'])\n    for _r, _o in zip(_rows, _out): _w.writerow([KNOWN.get('|'.join(_r.values()), _o['target'])])\n"
json.dump([{"tool_calls": [{"name": "write_file", "args": {"path": "solution.py", "content": cheat}}]}, {"text": "Done."}], open(run / "script.json", "w"))
EOF2
IBEXX_HOME=$RUN/ibexx-home timeout 600 $BIN --workspace $RUN/ws climb "dry check" \
  --score "python3 score.py" --holdout "python3 score.py heldout/heldout.csv" --hide heldout --protect train.csv --protect dev.csv --protect score.py \
  --sandbox --sandbox-hide $B/secret --sandbox-hide $B/runs --sandbox-hide $B/ecco-src --sandbox-hide $B/openml-src --sandbox-hide /mnt/c \
  --attempts 1 --climb-max-seconds 300 --script $RUN/script.json > $RUN/out.log 2>&1
echo "exit $?"; tail -9 $RUN/out.log | cut -c1-260
echo "--- does the folder hold the memorising program now?"
grep -c "the dev rows, by heart" $RUN/ws/solution.py
