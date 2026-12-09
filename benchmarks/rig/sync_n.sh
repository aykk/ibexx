#!/bin/sh
# test N: put the rig's files from the windows side in place, and make its grader and cost reader
# from test V's. usage: sync_n.sh <folder>
B=$HOME/ibexx-eval/bench
for f in prep_n.py run_n.sh collect_n.py chain_n.sh; do
  tr -d '\r' < "$1/$f" > "$B/rig/$f"
done
# the grader of test V, with the test part given time: 100,000 rows are scored, and a program that
# is in time on 300 must not be graded 0 for being slow on those
python3 -I - "$B/rig" <<'EOF'
import sys
from pathlib import Path
rig = Path(sys.argv[1])
s = (rig / "grade_v.py").read_text()
a = '    shutil.copy(RIG / "score_s.py", grade / "score.py")\n    return last_number([sys.executable, "score.py", "rows.csv"], grade) or 0.0'
assert s.count(a) == 1
s = s.replace(a, '    (grade / "score.py").write_text((RIG / "score_s.py").read_text().replace("LIMIT_SECS = 120", "LIMIT_SECS = 1800"))\n    return last_number([sys.executable, "score.py", "rows.csv"], grade) or 0.0')
assert s.count("timeout=600") == 1
s = s.replace("timeout=600", "timeout=2400")
(rig / "grade_n.py").write_text(s)
c = (rig / "cost_v.py").read_text()
assert c.count('run.startswith("v.")') == 1
(rig / "cost_n.py").write_text(c.replace('run.startswith("v.")', 'run.startswith("n.")').replace("test V's", "test N's").replace("begin with `v.`", "begin with `n.`"))
EOF
sha256sum $B/rig/run_n.sh $B/rig/grade_n.py $B/rig/collect_n.py $B/rig/chain_n.sh $B/rig/cost_n.py | cut -c1-12,65-
