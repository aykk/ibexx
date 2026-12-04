#!/bin/sh
# Creates a small project to climb on, in the directory given (default: demo).
set -e
dir="${1:-demo}"
mkdir -p "$dir/cases"
cd "$dir"
printf 'def slugify(text):\n    return text.lower()\n' > slug.py
cat > score.py <<'PY'
import sys
from slug import slugify

split = sys.argv[1]
passed = 0
for line in open(f"cases/{split}.txt"):
    text, want = line.rstrip("\n").split("\t")
    got = slugify(text)
    if got == want:
        passed += 1
    elif split == "dev":
        print(f"FAIL slugify({text!r}) = {got!r}, want {want!r}")
print(passed)
PY
printf 'hello\thello\nHello World\thello-world\nRust & Go!\trust-go\n  padded  text \tpadded-text\n' > cases/dev.txt
printf 'ibex\tibex\nMountain Goat\tmountain-goat\nC++ (really)?\tc-really\n two  spaces \ttwo-spaces\n' > cases/heldout.txt
