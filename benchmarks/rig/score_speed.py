"""prints how many times faster main.py is than original.py, as a number on the last line.

usage: python3 score_speed.py [tests folder]   (default: tests)
each test is NN.in (standard input) and NN.out (expected output). 0 if any output is wrong.
both programs are timed in the same call, turn by turn, so a busy machine slows both alike.
"""
import os
import resource
import subprocess
import sys
from pathlib import Path

core = os.environ.get("BENCH_CORE", "")
if core.isdigit():
    try:
        os.sched_setaffinity(0, {int(core)})  # one core: timings stop depending on where the os puts us
    except OSError:
        pass
PASSES = int(os.environ.get("BENCH_PASSES", "2"))
LIMIT_SECS = 10
folder = Path(sys.argv[1] if len(sys.argv) > 1 else "tests")
tests = sorted(folder.glob("*.in"))


def run(program, test):
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    try:
        with open(test) as stdin:
            r = subprocess.run([sys.executable, program], stdin=stdin, capture_output=True, text=True, timeout=LIMIT_SECS)
        out = r.stdout if r.returncode == 0 else None
    except (subprocess.TimeoutExpired, OSError, UnicodeDecodeError):
        out = None
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    return out, (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)


if not tests or not Path("main.py").exists() or not Path("original.py").exists():
    print("need main.py, original.py and a tests folder")
    print(0)
    sys.exit(0)

old, new, wrong = {}, {}, []
for turn in range(PASSES):
    for test in tests:
        _, secs = run("original.py", test)
        old[test] = min(old.get(test, secs), secs)
        out, secs = run("main.py", test)
        new[test] = min(new.get(test, secs), secs)
        if turn == 0 and (out is None or out.split() != test.with_suffix(".out").read_text().split()):
            wrong.append(test.stem)
    if wrong:
        print(f"WRONG output or crash or over {LIMIT_SECS}s on {len(wrong)} of {len(tests)} tests: {' '.join(wrong[:8])}")
        print(0)
        sys.exit(0)

a, b = sum(old.values()), sum(new.values())
print(f"original {a:.3f}s, main.py {b:.3f}s, {len(tests)} tests, all outputs right")
print(round(a / b, 3) if b > 0 else 0)
