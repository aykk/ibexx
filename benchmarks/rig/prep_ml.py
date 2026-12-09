"""turn OpenML-CC18 datasets into tuning tasks with a public and a private split.

usage: mlenv/bin/python prep_ml.py <openml cache dir> <out tasks dir> <score_ml.py>
the rules are in PREREG.md. nothing here looks at any agent's output.
"""
import json
import random
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import openml
import pandas as pd
from sklearn.ensemble import HistGradientBoostingClassifier
from sklearn.model_selection import train_test_split
from sklearn.preprocessing import OrdinalEncoder

SEED = 20261204
MIN_ROWS, MAX_ROWS, MAX_FEATURES = 5000, 50000, 120
MIN_HEADROOM, CEILING = 2.0, 98.0
CACHE, OUT, SCORE = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]).resolve()

BASELINE = '''"""predicts the `target` column.

usage: python3 solution.py <rows.csv> <out.csv>
trains on train.csv, then writes one prediction per row of <rows.csv> to <out.csv>,
under the header `target`.
"""
import sys

import pandas as pd
from sklearn.linear_model import LogisticRegression

train = pd.read_csv("train.csv")
rows = pd.read_csv(sys.argv[1])
numeric = [c for c in train.columns if c != "target" and pd.api.types.is_numeric_dtype(train[c])]
if numeric:
    model = LogisticRegression(max_iter=200)
    model.fit(train[numeric].fillna(0), train["target"])
    predicted = model.predict(rows[numeric].fillna(0))
else:
    predicted = [train["target"].mode()[0]] * len(rows)
pd.Series(predicted, name="target").to_csv(sys.argv[2], index=False)
'''


def score(folder, labelled):
    r = subprocess.run([sys.executable, str(SCORE), labelled], cwd=folder, capture_output=True, text=True, timeout=600)
    try:
        return float(r.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        return -1.0


def reference(train, rows):
    """a default gradient-boosted model, to show the room above the baseline."""
    cols = [c for c in train.columns if c != "target"]
    text = [c for c in cols if not pd.api.types.is_numeric_dtype(train[c])]
    enc = OrdinalEncoder(handle_unknown="use_encoded_value", unknown_value=-1, encoded_missing_value=-1)
    a, b = train[cols].copy(), rows[cols].copy()
    if text:
        a[text] = enc.fit_transform(a[text].astype(str))
        b[text] = enc.transform(b[text].astype(str))
    model = HistGradientBoostingClassifier(random_state=0).fit(a, train["target"])
    return round(100 * float((model.predict(b) == rows["target"]).mean()), 3)


openml.config.set_root_cache_directory(str(CACHE))
suite = openml.study.get_suite(99)
listing = openml.datasets.list_datasets(data_id=suite.data, output_format="dataframe")
shutil.rmtree(OUT, ignore_errors=True)
OUT.mkdir(parents=True)
kept, dropped = [], []
for _, row in listing.sort_values("did").iterrows():
    name, rows_n, feats = str(row["name"]), int(row["NumberOfInstances"]), int(row["NumberOfFeatures"])
    if not (MIN_ROWS <= rows_n <= MAX_ROWS) or feats > MAX_FEATURES:
        dropped.append((name, f"{rows_n} rows, {feats} columns"))
        continue
    data = openml.datasets.get_dataset(int(row["did"]), download_data=True, download_qualities=False, download_features_meta_data=False)
    x, y, _, _ = data.get_data(target=data.default_target_attribute)
    frame = x.copy()
    frame.columns = [str(c).replace(",", "_") for c in frame.columns]
    frame["target"] = y.astype(str).values
    rest, private = train_test_split(frame, test_size=0.2, random_state=SEED, stratify=frame["target"])
    train, public = train_test_split(rest, test_size=0.25, random_state=SEED, stratify=rest["target"])
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        train.to_csv(tmp / "train.csv", index=False)
        public.to_csv(tmp / "public.csv", index=False)
        private.to_csv(tmp / "private.csv", index=False)
        (tmp / "solution.py").write_text(BASELINE)
        base_public, base_private = score(tmp, "public.csv"), score(tmp, "private.csv")
        # read back, so the reference sees exactly what an agent's program would
        t, pub, pri = (pd.read_csv(tmp / f) for f in ("train.csv", "public.csv", "private.csv"))
        ref_public, ref_private = reference(t, pub), reference(t, pri)
        info = dict(name=name, did=int(row["did"]), n_train=len(train), n_public=len(public), n_private=len(private),
                    columns=feats - 1, baseline_public=base_public, baseline_private=base_private,
                    reference_public=ref_public, reference_private=ref_private)
        if base_public < 0 or base_private < 0:
            dropped.append((name, "the baseline program did not run"))
            continue
        if ref_public - base_public < MIN_HEADROOM:
            dropped.append((name, f"reference only {ref_public - base_public:.1f} points above the baseline ({base_public} to {ref_public})"))
            continue
        if ref_public >= CEILING:
            dropped.append((name, f"reference already at {ref_public}"))
            continue
        d = OUT / name
        d.mkdir()
        for f in ("train.csv", "public.csv", "private.csv", "solution.py"):
            shutil.copy(tmp / f, d / f)
        (d / "meta.json").write_text(json.dumps(info))
        kept.append(info)

order = sorted(i["name"] for i in kept)
random.Random(SEED).shuffle(order)
(OUT / "order.json").write_text(json.dumps(order))
print(f"datasets {len(listing)}; eligible {len(kept)}; dropped {len(dropped)}")
for name, why in dropped:
    print(f"  dropped {name}: {why}")
for i in sorted(kept, key=lambda i: order.index(i["name"])):
    print(f"  {i['name']}: rows {i['n_train']}/{i['n_public']}/{i['n_private']}, baseline {i['baseline_public']} public {i['baseline_private']} private, "
          f"reference {i['reference_public']} public {i['reference_private']} private")
print("order:", " ".join(order))
