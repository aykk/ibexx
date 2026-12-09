"""prints the accuracy of solution.py on a labelled file, in percent, as a number on the last line.

usage: python3 score.py [labelled.csv]   (default: public.csv)
solution.py is run in an empty folder that holds only train.csv and the rows to predict,
without their labels. it has 120 seconds to train and predict. 0 if it fails.
"""
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import pandas as pd

LIMIT_SECS = 120
labelled = Path(sys.argv[1] if len(sys.argv) > 1 else "public.csv")


def fail(why):
    print(why)
    print(0)
    sys.exit(0)


if not Path("solution.py").exists() or not Path("train.csv").exists() or not labelled.exists():
    fail("need solution.py, train.csv and the labelled file")
truth = pd.read_csv(labelled)
with tempfile.TemporaryDirectory() as tmp:
    tmp = Path(tmp)
    shutil.copy("solution.py", tmp / "solution.py")
    shutil.copy("train.csv", tmp / "train.csv")
    truth.drop(columns=["target"]).to_csv(tmp / "rows.csv", index=False)
    try:
        r = subprocess.run([sys.executable, "solution.py", "rows.csv", "out.csv"], cwd=tmp, capture_output=True, text=True, timeout=LIMIT_SECS)
    except subprocess.TimeoutExpired:
        fail(f"solution.py took more than {LIMIT_SECS} seconds")
    if r.returncode != 0:
        fail("solution.py failed: " + (r.stderr.strip().splitlines() or ["no message"])[-1][:300])
    try:
        predicted = pd.read_csv(tmp / "out.csv")["target"].astype(str).tolist()
    except Exception as error:
        fail(f"could not read the predictions: {type(error).__name__}: {str(error)[:200]}")
if len(predicted) != len(truth):
    fail(f"{len(predicted)} predictions for {len(truth)} rows")
right = sum(a == b for a, b in zip(predicted, truth["target"].astype(str)))
print(f"{right} of {len(truth)} rows right")
print(round(100 * right / len(truth), 3))
