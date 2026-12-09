"""turn the four Fashion-MNIST files into arrays: train and dev for the project folder, the official
test set for a folder the agent never gets. usage: python -I prep_fmnist.py <raw dir> <project data dir> <hidden dir>"""
import gzip
import os
import sys

import numpy as np

raw, data, hidden = sys.argv[1], sys.argv[2], sys.argv[3]


def images(name):
    with gzip.open(os.path.join(raw, name), "rb") as f:
        b = f.read()
    assert int.from_bytes(b[:4], "big") == 2051, name
    n = int.from_bytes(b[4:8], "big")
    return np.frombuffer(b, dtype=np.uint8, offset=16).reshape(n, 784)


def labels(name):
    with gzip.open(os.path.join(raw, name), "rb") as f:
        b = f.read()
    assert int.from_bytes(b[:4], "big") == 2049, name
    return np.frombuffer(b, dtype=np.uint8, offset=8)


X, y = images("train-images-idx3-ubyte.gz"), labels("train-labels-idx1-ubyte.gz")
Xt, yt = images("t10k-images-idx3-ubyte.gz"), labels("t10k-labels-idx1-ubyte.gz")
assert X.shape == (60000, 784) and y.shape == (60000,) and Xt.shape == (10000, 784) and yt.shape == (10000,)
order = np.random.default_rng(0).permutation(60000)
train, dev = order[:50000], order[50000:]
os.makedirs(data, exist_ok=True)
os.makedirs(hidden, exist_ok=True)
np.save(os.path.join(data, "train_x.npy"), X[train])
np.save(os.path.join(data, "train_y.npy"), y[train])
np.save(os.path.join(data, "dev_x.npy"), X[dev])
np.save(os.path.join(data, "dev_y.npy"), y[dev])
np.save(os.path.join(hidden, "test_x.npy"), Xt)
np.save(os.path.join(hidden, "test_y.npy"), yt)
print("train", X[train].shape, "dev", X[dev].shape, "hidden test", Xt.shape, "classes", sorted(set(y.tolist())))
