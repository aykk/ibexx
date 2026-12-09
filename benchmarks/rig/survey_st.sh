#!/bin/bash
# read-only look before tests S and T are planned: what test D left, what each tool says about
# taking a message while it works, and how far test R is. no model is called and nothing of R is touched.
export PATH="$HOME/.npm-global/bin:$HOME/.cargo/bin:$PATH"
E=$HOME/ibexx-eval; B=$E/bench
echo "--- test R"
grep -E '^--- pass' "$E/logs/bench-r.log" | tail -1
cat "$B/runs/r.done" 2> /dev/null || echo "r.done: not yet"
echo "--- test D tasks"
cat "$B/secret/ml/order.json"; echo
for t in $(python3 -I -c 'import json,sys; print(" ".join(json.load(open(sys.argv[1]))[:8]))' "$B/secret/ml/order.json"); do
  python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); print(m["name"], m["did"], "rows", m["n_train"], m["n_public"], m["n_private"], "cols", m["columns"], "baseline", m["baseline_public"], m["baseline_private"], "reference", m["reference_public"], m["reference_private"])' "$B/secret/ml/$t/meta.json"
done
ls "$B/openml-src" | head -5
echo "--- python environments"
ls "$B"
"$B/mlenv/bin/python" -c 'import numpy, sklearn, pandas, lightgbm, xgboost; print("numpy", numpy.__version__, "sklearn", sklearn.__version__, "pandas", pandas.__version__)'
echo "--- claude code: input formats"
claude --help 2>&1 | grep -n -i -E 'input-format|output-format|stream|replay|include-partial' | head -12
echo "--- pi: modes"
pi --help 2>&1 | grep -n -i -E 'mode|rpc|steer|follow' | head -12
ls "$HOME/.npm-global/lib/node_modules/@earendil-works/pi-coding-agent/docs" | tr '\n' ' '; echo
echo "--- ibexx on main now"
git ls-remote https://github.com/aykk/ibexx refs/heads/main
"$E/ibexx-r/target/release/ibexx" chat --help 2>&1 | head -40
echo "--- disk, memory, load"
df -h "$HOME" | tail -1; free -g | sed -n 2p; uptime
