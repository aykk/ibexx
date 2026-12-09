#!/bin/sh
# test N and check X3: ibexx built from a fresh clone of origin/main
. $HOME/.cargo/env 2> /dev/null
rm -rf $HOME/ibexx-eval/ibexx-n
git clone -q https://github.com/aykk/ibexx $HOME/ibexx-eval/ibexx-n || exit 1
cd $HOME/ibexx-eval/ibexx-n || exit 1
echo "commit $(git rev-parse HEAD) $(git log --format=%s -1)"
cargo build --release 2>&1 | tail -1
./target/release/ibexx --version
grep -c "did not improve with it" target/release/ibexx
