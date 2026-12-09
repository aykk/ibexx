#!/bin/sh
# pulls the images of test R's tasks, one after another. safe to start again: an image already here is skipped.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
rm -f "$B/runs/r-images.done"
python3 -I -c 'import json,sys; [print(t["image"]) for t in json.load(open(sys.argv[1]))]' "$B/secret/r/tasks.json" | while read -r image; do
  if docker image inspect "$image" > /dev/null 2>&1; then echo "have $image"; else
    docker pull -q "$image" > /dev/null 2>&1 && echo "pulled $image $(date +%H:%M:%S)" || echo "FAILED $image"
  fi
done > "$L/r-pull.log" 2>&1
missing=$(python3 -I -c 'import json,sys; [print(t["image"]) for t in json.load(open(sys.argv[1]))]' "$B/secret/r/tasks.json" | while read -r image; do docker image inspect "$image" > /dev/null 2>&1 || echo "$image"; done | wc -l)
echo "missing: $missing" >> "$L/r-pull.log"
echo "$missing" > "$B/runs/r-images.done"
tail -3 "$L/r-pull.log"; docker system df | head -2
