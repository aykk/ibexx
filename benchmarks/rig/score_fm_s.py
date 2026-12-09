"""trains train.py's model on the training images and prints its accuracy, as a number on the last line.

usage: python3 score.py [images.npy labels.npy]   (default: the dev images in data/)
a run that takes longer than 60 seconds to train scores 0. so does a train.py that fails.
"""
import sys
import time

import numpy as np

LIMIT = 60.0
images, labels = (sys.argv[1], sys.argv[2]) if len(sys.argv) > 2 else ("data/dev_x.npy", "data/dev_y.npy")
try:
    import train

    X, y = np.load("data/train_x.npy"), np.load("data/train_y.npy")
    Xs, ys = np.load(images), np.load(labels)
    started = time.time()
    params = train.fit(X, y)
    took = time.time() - started
    if took > LIMIT:
        print(f"training took {took:.0f} s, over the {LIMIT:.0f} s limit", file=sys.stderr)
        print("0.0000")
    else:
        print(f"trained in {took:.1f} s", file=sys.stderr)
        print(f"{(np.asarray(train.predict(params, Xs)) == ys).mean():.4f}")
except Exception as error:  # a broken train.py is a score, not a crash of the scorer
    print(f"train.py failed: {type(error).__name__}: {str(error)[:300]}", file=sys.stderr)
    print("0.0000")
