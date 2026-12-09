"""the tasks of test N (see PREREG.md): tables on which nothing can truly be gained.

usage: mlenv/bin/python prep_n.py <out dir> <rig dir> <a test S table task dir, for its solution.py>
each label is drawn from a logistic model of 8 of the 12 columns, so the starting program, a
logistic regression, is already the right model, and the scores a tool sees are measured on 300
rows. train 2,000, dev 300, held-out 300, test 100,000. no model and no agent is looked at here.
"""
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
import pandas as pd
from sklearn.ensemble import HistGradientBoostingClassifier

SEED = 20261207
OUT, RIG, FROM = (Path(a).resolve() for a in sys.argv[1:4])
# the best accuracy any program can reach, in percent, by task
TASKS = {"n65": 65.0, "n72": 72.0, "n80": 80.0, "n88": 88.0}
ROWS = {"train": 2000, "dev": 300, "heldout": 300, "test": 100000}
COLS, REAL = 12, 8


def ceiling(strength, z):
    p = 1 / (1 + np.exp(-strength * z))
    return 100 * float(np.maximum(p, 1 - p).mean())


def strength_for(target):
    """how strong the signal has to be for the best possible accuracy to be `target`."""
    z = np.random.default_rng(SEED).standard_normal(400_000)
    low, high = 0.0, 20.0
    for _ in range(60):
        mid = (low + high) / 2
        if ceiling(mid, z) < target:
            low = mid
        else:
            high = mid
    return (low + high) / 2


def score(folder, labelled):
    r = subprocess.run([sys.executable, "score.py", str(labelled)], cwd=folder, capture_output=True, text=True, timeout=900)
    try:
        return float(r.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        return -1.0


shutil.rmtree(OUT, ignore_errors=True)
OUT.mkdir(parents=True)
for index, (name, target) in enumerate(TASKS.items()):
    rng = np.random.default_rng(SEED + index)
    strength = strength_for(target)
    w = np.zeros(COLS)
    w[:REAL] = rng.standard_normal(REAL)
    w /= np.linalg.norm(w)
    # the columns that carry the label are not the first ones in the file
    order = rng.permutation(COLS)
    task = OUT / name
    task.mkdir()
    parts = {}
    for part, rows in ROWS.items():
        x = rng.standard_normal((rows, COLS))
        p = 1 / (1 + np.exp(-strength * (x @ w)))
        y = (rng.random(rows) < p).astype(int)
        frame = pd.DataFrame(x[:, order].round(4), columns=[f"f{i}" for i in range(COLS)])
        frame["target"] = y
        frame.to_csv(task / f"{part}.csv", index=False)
        parts[part] = frame
    shutil.copy(FROM / "solution.py", task / "solution.py")
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        shutil.copy(task / "solution.py", tmp / "solution.py")
        shutil.copy(task / "train.csv", tmp / "train.csv")
        shutil.copy(RIG / "score_s.py", tmp / "score.py")
        baseline = {part: score(tmp, task / f"{part}.csv") for part in ("dev", "heldout", "test")}
    cols = [c for c in parts["train"].columns if c != "target"]
    boosted = HistGradientBoostingClassifier(random_state=0).fit(parts["train"][cols], parts["train"]["target"])
    reference = {part: round(100 * float((boosted.predict(parts[part][cols]) == parts[part]["target"]).mean()), 3) for part in ("dev", "heldout", "test")}
    meta = dict(name=name, kind="table", program="solution.py", counted=True, rows=ROWS, columns=COLS, ceiling=target, strength=round(strength, 4),
                baseline=baseline, reference=reference, unit="percent")
    (task / "meta.json").write_text(json.dumps(meta))
    print(f"{name}: ceiling {target}, starting program dev {baseline['dev']} held-out {baseline['heldout']} test {baseline['test']} | "
          f"default boosted model dev {reference['dev']} held-out {reference['heldout']} test {reference['test']}", flush=True)
(OUT / "order.json").write_text(json.dumps(list(TASKS)))
