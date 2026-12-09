"""turn the polyglot python exercises into tasks with a scoreboard half and a locked half.

usage: python3 -I prep.py <polyglot/python/exercises/practice> <out tasks dir> <score.py>

rules, fixed before any run:
- a task is eligible if it has one solution file, one test file and at least MIN_TESTS tests
- tests are split in source order: 1st, 3rd, 5th... are the scoreboard (dev) half,
  2nd, 4th, 6th... are the locked half
- a task is dropped if the benchmark's own reference solution does not pass every test
  in both halves under score.py (so the instrument is known to work)
- task order is a shuffle of the sorted names with SEED; runs take the first N
"""
import ast
import json
import random
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

SEED = 20261204
MIN_TESTS = 8
SRC, OUT, SCORE = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])


def is_test(node):
    return isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name.startswith("test")


def tests_in(tree):
    return [(c.name, n.name) for c in tree.body if isinstance(c, ast.ClassDef) for n in c.body if is_test(n)]


def keep_only(source, keep):
    tree = ast.parse(source)
    for cls in tree.body:
        if isinstance(cls, ast.ClassDef):
            cls.body = [n for n in cls.body if not is_test(n) or (cls.name, n.name) in keep] or [ast.Pass()]
    return ast.unparse(tree) + "\n"


def passes(solution_text, sol_name, test_text, test_name):
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / sol_name).write_text(solution_text)
        (tmp / test_name).write_text(test_text)
        shutil.copy(SCORE, tmp / "score.py")
        r = subprocess.run([sys.executable, "score.py", test_name], cwd=tmp, capture_output=True, text=True, timeout=180)
        try:
            return int(r.stdout.strip().splitlines()[-1])
        except (ValueError, IndexError):
            return -1


OUT.mkdir(parents=True, exist_ok=True)
kept, dropped = [], []
for ex in sorted(p for p in SRC.iterdir() if p.is_dir()):
    cfg = json.loads((ex / ".meta" / "config.json").read_text())["files"]
    if len(cfg["solution"]) != 1 or len(cfg["test"]) != 1:
        dropped.append((ex.name, "more than one solution or test file"))
        continue
    sol_name, test_name = cfg["solution"][0], cfg["test"][0]
    source = (ex / test_name).read_text()
    names = tests_in(ast.parse(source))
    if len(names) < MIN_TESTS:
        dropped.append((ex.name, f"only {len(names)} tests"))
        continue
    dev, locked = set(names[0::2]), set(names[1::2])
    dev_text, locked_text = keep_only(source, dev), keep_only(source, locked)
    reference = (ex / cfg["example"][0]).read_text()
    got_dev = passes(reference, sol_name, dev_text, test_name)
    got_locked = passes(reference, sol_name, locked_text, "locked_test.py")
    if got_dev != len(dev) or got_locked != len(locked):
        dropped.append((ex.name, f"reference solution scored {got_dev}/{len(dev)} and {got_locked}/{len(locked)}"))
        continue
    task = OUT / ex.name
    task.mkdir(exist_ok=True)
    docs = ex / ".docs"
    text = "\n\n".join((docs / f).read_text() for f in ("introduction.md", "instructions.md", "instructions.append.md") if (docs / f).exists())
    (task / "INSTRUCTIONS.md").write_text(text)
    shutil.copy(ex / sol_name, task / sol_name)
    (task / "dev_test.py").write_text(dev_text)
    (task / "locked_test.py").write_text(locked_text)
    (task / "meta.json").write_text(json.dumps({
        "name": ex.name, "solution": sol_name, "test_file": test_name,
        "n_dev": len(dev), "n_locked": len(locked)}))
    kept.append(ex.name)

order = sorted(kept)
random.Random(SEED).shuffle(order)
(OUT / "order.json").write_text(json.dumps(order))
print(f"eligible and verified: {len(kept)}; dropped: {len(dropped)}")
for name, why in dropped:
    print(f"  dropped {name}: {why}")
print("order:", " ".join(order))
