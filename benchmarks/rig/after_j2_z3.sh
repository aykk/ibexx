#!/bin/sh
# test Z3 starts by itself when test J2's batch and its grading have ended, so the two never share cores.
# first the binary of the arms IBT and IBGT is built from the source handed over (main after PR 187).
# usage: after_j2_z3.sh <source tar> <file naming its commit>
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
TAR="$1"; COMMIT="$2"
SRC=$HOME/ibexx-eval/ibexx-z3-src; BIN=$HOME/ibexx-eval/ibexx-bin-z3
cd $B || exit 1
while [ ! -f runs/j2.done ]; do sleep 60; done
sleep 30
echo "build started $(date)" >> $L/z3-build.log
rm -rf "$SRC"; mkdir -p "$SRC" "$BIN"
tar -xf "$TAR" -C "$SRC" || { echo "the source did not unpack: nothing started" >> $L/z3-build.log; exit 1; }
# the newest stable rust, put beside the default one for test J2's build
cd "$SRC" && CARGO_TARGET_DIR=$HOME/ibexx-eval/ibexx-j2-target "$HOME/.cargo/bin/cargo" +stable build --release >> $L/z3-build.log 2>&1
[ $? -eq 0 ] || { echo "the build failed: nothing started" >> $L/z3-build.log; exit 1; }
cp "$HOME/ibexx-eval/ibexx-j2-target/release/ibexx" "$BIN/ibexx" && cp "$COMMIT" "$BIN/commit"
echo "built $("$BIN/ibexx" --version), sha256 $(sha256sum "$BIN/ibexx" | cut -c1-64), $(date)" >> $L/z3-build.log
# not test J2's binary under another name
[ "$(sha256sum < "$BIN/ibexx")" != "$(sha256sum < "$HOME/ibexx-eval/ibexx-bin-j2/ibexx")" ] || { echo "the same binary as test J2's: nothing started" >> $L/z3-build.log; exit 1; }
cd $B && sh rig/chain_z3.sh 3.00 900
