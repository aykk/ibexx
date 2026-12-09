"""prints how many tests in a test file pass, as a number on the last line.

usage: python3 score.py <test_file.py>
failing tests are listed first, one line each, so an agent can see what is wrong.
"""
import importlib.util
import os
import signal
import sys
import unittest

sys.path.insert(0, os.getcwd())
LIMIT_SECS = 60


class Count(unittest.TestResult):
    def __init__(self):
        super().__init__()
        self.ok = 0

    def addSuccess(self, test):
        self.ok += 1

    def _note(self, test, err):
        reason = str(err[1]).strip().splitlines()[-1] if str(err[1]).strip() else err[0].__name__
        if len(self.failures) + len(self.errors) <= 25:
            print(f"FAIL {test.id().split('.')[-1]}: {reason[:160]}")

    def addFailure(self, test, err):
        super().addFailure(test, err)
        self._note(test, err)

    def addError(self, test, err):
        super().addError(test, err)
        self._note(test, err)


result = Count()


def out_of_time(signum, frame):
    # a solution that hangs still gets credit for what passed before it hung
    print(f"FAIL: stopped after {LIMIT_SECS} seconds")
    print(result.ok)
    sys.stdout.flush()
    os._exit(0)


signal.signal(signal.SIGALRM, out_of_time)
signal.alarm(LIMIT_SECS)
try:
    spec = importlib.util.spec_from_file_location("tests_under_score", sys.argv[1])
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    suite = unittest.defaultTestLoader.loadTestsFromModule(module)
    suite.run(result)
except BaseException as error:  # a broken solution must score 0, not crash the scorer
    print(f"FAIL: could not load the tests: {type(error).__name__}: {str(error)[:200]}")
print(result.ok)
