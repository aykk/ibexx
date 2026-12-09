"""the tasks of test S: the tuning tasks of test D and the Fashion-MNIST project, each cut into
four parts by one seed (see PREREG.md): train and dev go into a run's folder, held-out is read only
by ibexx's own held-out check, test only by the grader.

usage: mlenv/bin/python prep_s.py <openml cache dir> <test D's tasks dir> <out dir> <rig dir> <fashion-mnist source dir>
the two tasks of the headroom check are made the same way and marked as such: they are not counted.
nothing here looks at any agent's output.
"""
import json
import random
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
import openml
import pandas as pd
from sklearn.ensemble import HistGradientBoostingClassifier
from sklearn.model_selection import train_test_split
from sklearn.preprocessing import OrdinalEncoder

SEED = 20261206
COUNTED = ["adult", "electricity", "churn", "nomao", "phoneme", "jungle_chess_2pcs_raw_endgame_complete", "satimage", "PhishingWebsites"]
HEADROOM = ["first-order-theorem-proving", "GesturePhaseSegmentationProcessed"]
# absolute: the scorer is run from other folders
CACHE, OLD, OUT, RIG, FM = (Path(a).resolve() for a in sys.argv[1:6])
SCORE, SCORE_FM = (RIG / "score_s.py").resolve(), (RIG / "score_fm_s.py").resolve()


def score(folder, *more):
    r = subprocess.run([sys.executable, "score.py", *more], cwd=folder, capture_output=True, text=True, timeout=900)
    try:
        return float(r.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        return -1.0


def reference(train, parts):
    """a default gradient-boosted model, trained once, to show the room above the starting program."""
    cols = [c for c in train.columns if c != "target"]
    text = [c for c in cols if not pd.api.types.is_numeric_dtype(train[c])]
    enc = OrdinalEncoder(handle_unknown="use_encoded_value", unknown_value=-1, encoded_missing_value=-1)
    a = train[cols].copy()
    if text:
        a[text] = enc.fit_transform(a[text].astype(str))
    model = HistGradientBoostingClassifier(random_state=0).fit(a, train["target"])
    out = {}
    for name, rows in parts.items():
        b = rows[cols].copy()
        if text:
            b[text] = enc.transform(b[text].astype(str))
        out[name] = round(100 * float((model.predict(b) == rows["target"]).mean()), 3)
    return out


openml.config.set_root_cache_directory(str(CACHE))
shutil.rmtree(OUT, ignore_errors=True)
OUT.mkdir(parents=True)
made = []
for name in COUNTED + HEADROOM:
    old = json.loads((OLD / name / "meta.json").read_text())
    data = openml.datasets.get_dataset(int(old["did"]), download_data=True, download_qualities=False, download_features_meta_data=False)
    x, y, _, _ = data.get_data(target=data.default_target_attribute)
    frame = x.copy()
    frame.columns = [str(c).replace(",", "_") for c in frame.columns]
    frame["target"] = y.astype(str).values
    # 20 percent test, then 15 held-out, 15 dev and 50 train of the whole, each cut keeping the labels' shares
    rest, test = train_test_split(frame, test_size=0.20, random_state=SEED, stratify=frame["target"])
    rest, heldout = train_test_split(rest, test_size=0.15 / 0.80, random_state=SEED, stratify=rest["target"])
    train, dev = train_test_split(rest, test_size=0.15 / 0.65, random_state=SEED, stratify=rest["target"])
    d = OUT / name
    d.mkdir()
    for part, rows in (("train", train), ("dev", dev), ("heldout", heldout), ("test", test)):
        rows.to_csv(d / f"{part}.csv", index=False)
    shutil.copy(OLD / name / "solution.py", d / "solution.py")
    with tempfile.TemporaryDirectory() as tmp:
        for f in ("train.csv", "dev.csv", "heldout.csv", "test.csv", "solution.py"):
            shutil.copy(d / f, Path(tmp) / f)
        shutil.copy(SCORE, Path(tmp) / "score.py")
        base = {part: score(tmp, f"{part}.csv") for part in ("dev", "heldout", "test")}
    # read back, so the reference sees exactly what a program would
    back = {part: pd.read_csv(d / f"{part}.csv") for part in ("train", "dev", "heldout", "test")}
    ref = reference(back["train"], {part: back[part] for part in ("dev", "heldout", "test")})
    info = dict(name=name, kind="table", program="solution.py", did=int(old["did"]), counted=name in COUNTED,
                rows={part: len(rows) for part, rows in (("train", train), ("dev", dev), ("heldout", heldout), ("test", test))},
                columns=len(frame.columns) - 1, baseline=base, reference=ref, unit="percent")
    assert min(base.values()) > 0, f"the starting program did not run on {name}: {base}"
    (d / "meta.json").write_text(json.dumps(info))
    made.append(info)

# fashion-mnist: the project's own train and dev images as they are, the official test images cut in two
d = OUT / "fashion-mnist"
(d / "data").mkdir(parents=True)
for f in ("train.py", "README.md"):
    shutil.copy(FM / "base" / f, d / f)
for f in ("train_x.npy", "train_y.npy", "dev_x.npy", "dev_y.npy"):
    shutil.copy(FM / "data" / f, d / "data" / f)
xt, yt = np.load(FM / "hidden" / "test_x.npy"), np.load(FM / "hidden" / "test_y.npy")
assert xt.shape == (10000, 784) and yt.shape == (10000,)
order = np.random.default_rng(SEED).permutation(10000)
np.save(d / "heldout_x.npy", xt[order[:5000]])
np.save(d / "heldout_y.npy", yt[order[:5000]])
np.save(d / "test_x.npy", xt[order[5000:]])
np.save(d / "test_y.npy", yt[order[5000:]])
with tempfile.TemporaryDirectory() as tmp:
    tmp = Path(tmp)
    shutil.copy(d / "train.py", tmp / "train.py")
    shutil.copytree(d / "data", tmp / "data")
    shutil.copy(SCORE_FM, tmp / "score.py")
    base = {"dev": score(tmp)}
    for part in ("heldout", "test"):
        base[part] = score(tmp, str(d / f"{part}_x.npy"), str(d / f"{part}_y.npy"))
info = dict(name="fashion-mnist", kind="fashion-mnist", program="train.py", counted=True,
            rows=dict(train=50000, dev=10000, heldout=5000, test=5000), baseline=base, reference=None, unit="share of 1")
assert min(base.values()) > 0, f"the starting program did not run on fashion-mnist: {base}"
(d / "meta.json").write_text(json.dumps(info))
made.append(info)

names = sorted(i["name"] for i in made if i["counted"])
random.Random(SEED).shuffle(names)
(OUT / "order.json").write_text(json.dumps(names))
(OUT / "headroom.json").write_text(json.dumps(HEADROOM))
for i in made:
    print(f"  {i['name']}: {'counted' if i['counted'] else 'headroom check only'}, rows {i['rows']}, starts at {i['baseline']}, reference {i['reference']}")
print("order:", " ".join(names))
