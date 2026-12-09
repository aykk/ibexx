#!/bin/sh
# test S, a look inside the jail claude code and pi run in, with no model: what is in sight, what
# is not, and whether the tools and the python environment start there.
B=$HOME/ibexx-eval/bench
export PATH=$B/mlenv/bin:$HOME/.npm-global/bin:$PATH
WS=$(mktemp -d)
JAIL="bwrap --unshare-pid --die-with-parent --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /mnt --ro-bind /mnt/wsl /mnt/wsl --tmpfs $B/secret --tmpfs $B/runs --tmpfs $B/ecco-src --tmpfs $B/openml-src"
$JAIL --bind "$WS" "$WS" --chdir "$WS" sh -c '
echo "windows drive in sight: $(ls /mnt/c 2> /dev/null | wc -l) entries (0 wanted)"
echo "tasks in sight: $(ls '"$B"'/secret 2> /dev/null | wc -l) entries (0 wanted)"
echo "other runs in sight: $(ls '"$B"'/runs 2> /dev/null | wc -l) entries (0 wanted)"
echo "name lookups: $(head -c 0 /etc/resolv.conf 2> /dev/null && echo the resolver file is readable || echo NO RESOLVER FILE)"
echo "python: $(python3 -c "import sklearn, lightgbm, xgboost, numpy; print(numpy.__version__)" 2>&1 | tail -1)"
echo "claude: $(claude --version 2>&1 | head -1)"
echo "pi: $(pi --version 2>&1 | head -1)"
echo "can write here: $(touch x 2> /dev/null && echo yes || echo NO)"
echo "can write elsewhere: $(touch $HOME/x-from-the-jail 2> /dev/null && echo YES || echo no)"
'
rm -rf "$WS"
