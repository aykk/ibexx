#!/bin/sh
# readies test Z4 and queues test J3 behind it, on the wsl side: copies the rig, picks the tasks, builds the two
# binaries from the sources handed over, pulls the task images, then runs Z4 and, once it is graded, J3.
# usage: setup_z4.sh <dir holding src-z4base.tar, src-z4guide.tar, commit-z4base, commit-z4guide>
# log ~/ibexx-eval/logs/z4-setup.log
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
# W: the bench folder of a checkout, as the machine running this sees it (the run used the owner's)
W=${W:?set W to the bench folder of a checkout}
H="$1"
cd $B || exit 1
{
  echo "setup started $(date)"
  for f in run_z4.sh chain_z4.sh run_j3.sh chain_j3.sh pick_z4.py explore_z.py PREREG.md; do
    tr -d '\r' < "$W/rig/$f" > "$B/rig/$f" && echo "  copied $f"
  done
  for f in run_z4.sh chain_z4.sh run_j3.sh chain_j3.sh; do sh -n "$B/rig/$f" || { echo "SYNTAX: $f, nothing started"; exit 1; }; done
  "$B/sbenv/bin/python" -I "$B/rig/pick_z4.py" "$B" "$B/secret/z4" || { echo "PICK FAILED, nothing started"; exit 1; }

  # the two binaries, with the newest stable rust beside the default one
  for arm in base guide; do
    SRC=$HOME/ibexx-eval/ibexx-z4$arm-src; BIN=$HOME/ibexx-eval/ibexx-bin-z4$arm
    rm -rf "$SRC"; mkdir -p "$SRC" "$BIN"
    tar -xf "$H/src-z4$arm.tar" -C "$SRC" || { echo "the source of $arm did not unpack, nothing started"; exit 1; }
    # an unpacked file keeps its commit's time, older than the last build in the shared target folder, and
    # cargo then took the guide's source as built already: the first try at 17:32 made two equal binaries
    find "$SRC" -exec touch {} +
    (cd "$SRC" && CARGO_TARGET_DIR=$HOME/ibexx-eval/ibexx-j2-target "$HOME/.cargo/bin/cargo" +stable build --release -q) || { echo "the build of $arm failed, nothing started"; exit 1; }
    cp "$HOME/ibexx-eval/ibexx-j2-target/release/ibexx" "$BIN/ibexx" && tr -d '\r\n' < "$H/commit-z4$arm" > "$BIN/commit"
    echo "built $arm: $("$BIN/ibexx" --version) at $(cat "$BIN/commit"), sha256 $(sha256sum "$BIN/ibexx" | cut -c1-64), $(date +%H:%M)"
  done
  [ "$(sha256sum < $HOME/ibexx-eval/ibexx-bin-z4base/ibexx)" != "$(sha256sum < $HOME/ibexx-eval/ibexx-bin-z4guide/ibexx)" ] || { echo "the two binaries are the same, nothing started"; exit 1; }
  # and the guide's binary holds the guidance, the base's does not
  grep -q "How to work:" $HOME/ibexx-eval/ibexx-bin-z4guide/ibexx && ! grep -q "How to work:" $HOME/ibexx-eval/ibexx-bin-z4base/ibexx || { echo "the guidance is not where it should be, nothing started"; exit 1; }

  # the images
  python3 -I -c 'import json,sys; [print(t["image"]) for t in json.load(open(sys.argv[1]))]' secret/z4/tasks.json | while read -r image; do
    if docker image inspect "$image" > /dev/null 2>&1; then echo "have $image"; else
      docker pull -q "$image" > /dev/null 2>&1 && echo "pulled $image $(date +%H:%M:%S)" || echo "FAILED $image"
    fi
  done
  missing=$(python3 -I -c 'import json,sys; [print(t["image"]) for t in json.load(open(sys.argv[1]))]' secret/z4/tasks.json | while read -r image; do docker image inspect "$image" > /dev/null 2>&1 || echo "$image"; done | wc -l)
  echo "images missing: $missing, C: has $(df -BG --output=avail /mnt/c | tail -1 | tr -dc 0-9) GB, $(date)"
  [ "$missing" -eq 0 ] || { echo "images missing, nothing started"; exit 1; }
  echo "setup over, test Z4 starts $(date)"
} >> "$L/z4-setup.log" 2>&1 || exit 1
sh rig/chain_z4.sh 2.00 900
while [ ! -f runs/z4.done ]; do sleep 60; done
sleep 30
sh rig/chain_j3.sh 1.50 900
