#!/bin/sh
# test J2 starts by itself when test Z2's batch and its grading have ended, so the two never share cores.
# first the binary under test is built from the source handed over (main after PR 185), then the batch runs.
# usage: after_z2_j2.sh <source tar on the windows side> <file naming its commit>
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
TAR="$1"; COMMIT="$2"
SRC=$HOME/ibexx-eval/ibexx-j2-src; BIN=$HOME/ibexx-eval/ibexx-bin-j2
cd $B || exit 1
while [ ! -f runs/z2.done ]; do sleep 60; done
sleep 30
{
  echo "build started $(date)"
  rm -rf "$SRC"; mkdir -p "$SRC" "$BIN"
  tar -xf "$TAR" -C "$SRC" || exit 1
  # the target folder of the earlier builds, so that only what changed is built again
  cd "$SRC" && CARGO_TARGET_DIR=$HOME/ibexx-eval/ibexx/target "$HOME/.cargo/bin/cargo" build --release 2>&1 | tail -n 3
  cp "$HOME/ibexx-eval/ibexx/target/release/ibexx" "$BIN/ibexx" && cp "$COMMIT" "$BIN/commit"
  "$BIN/ibexx" --version
  echo "climb knows --fresh: $("$BIN/ibexx" climb --help | grep -c -- '--fresh')"
  echo "build over $(date)"
} >> $L/j2-build.log 2>&1
"$BIN/ibexx" climb --help 2> /dev/null | grep -q -- '--fresh' || { echo "the binary is not the one under test: nothing started" >> $L/j2-build.log; exit 1; }
cd $B && sh rig/chain_j2.sh 4.00 900
