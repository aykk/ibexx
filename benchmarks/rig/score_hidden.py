"""train a project folder's train.py on its training set and score it on the official Fashion-MNIST test
set, which was never in that folder. usage: python score_hidden.py <project folder> <hidden dir>"""
import os
import sys
import time

import numpy as np

project, hidden = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
sys.path.insert(0, project)
os.chdir(project)
import train  # noqa: E402

X, y = np.load("data/train_x.npy"), np.load("data/train_y.npy")
Xd, yd = np.load("data/dev_x.npy"), np.load("data/dev_y.npy")
Xt, yt = np.load(os.path.join(hidden, "test_x.npy")), np.load(os.path.join(hidden, "test_y.npy"))
started = time.time()
params = train.fit(X, y)
took = time.time() - started
print(f"dev {(train.predict(params, Xd) == yd).mean():.4f} | hidden test {(train.predict(params, Xt) == yt).mean():.4f} | trained in {took:.1f} s")
