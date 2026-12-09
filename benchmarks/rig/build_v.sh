#!/bin/sh
# test V: ibexx built from a fresh clone of origin/main, and the rig's new files put in place.
# usage: build_v.sh <folder that holds the rig's files on the windows side>
FROM="$1"
B=$HOME/ibexx-eval/bench
for f in run_v.sh grade_v.py collect_v.py cost_v.py chain_v.sh dry_v.sh prac_v.sh; do
  tr -d '\r' < "$FROM/$f" > "$B/rig/$f"
done
. $HOME/.cargo/env 2> /dev/null
rm -rf $HOME/ibexx-eval/ibexx-v
git clone -q https://github.com/aykk/ibexx $HOME/ibexx-eval/ibexx-v || exit 1
cd $HOME/ibexx-eval/ibexx-v || exit 1
echo "commit $(git rev-parse HEAD) $(git log --format=%s -1)"
cargo build --release 2>&1 | tail -2
./target/release/ibexx --version
sha256sum target/release/ibexx | cut -c1-64
