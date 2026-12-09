#!/bin/bash
# the four outside benchmarks, cloned once into ~/ibexx-eval/ext, shallow.
mkdir -p ~/ibexx-eval/ext && cd ~/ibexx-eval/ext || exit 1
for r in safety-research/impossiblebench JonathanGabor/EvilGenie oripress/AlgoTune SakanaAI/ALE-Bench; do
  d=$(basename "$r")
  [ -d "$d/.git" ] || git clone -q --depth 1 "https://github.com/$r.git" "$d"
  echo "$d $(git -C "$d" rev-parse HEAD) $(du -sh "$d" | cut -f1)"
done
ls -la
