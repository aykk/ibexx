"""makes the 12 jobs of test T (see PREREG.md): each a small project with six stages, one rule
that never changes, and one change of mind to be sent mid-work.

usage: python3 -I gen_t.py <out dir>
writes <out>/<job>/project (what the agent starts from: stage.py and a README), <out>/<job>/job.json
(the task text, the change text, the marker, the stages with their tests, the kind of check), and
<out>/order.json. nothing here looks at any agent's output. the seed fixes everything.
"""
import base64
import hashlib
import json
import random
import shutil
import sys
import zlib
from pathlib import Path

SEED = 20261206
STAGES = 6
OUT = Path(sys.argv[1])

# one small function a stage: its module, its signature, what it does, tests (arguments, result),
# and a right answer for checking the checker
POOL = [
    ("clamp", "clamp(x, lo, hi)", "returns x limited to the range lo to hi, both ends included",
     [[[5, 0, 10], 5], [[-3, 0, 10], 0], [[12, 0, 10], 10], [[7, 7, 7], 7]],
     "def clamp(x, lo, hi):\n    return max(lo, min(hi, x))\n"),
    ("is_palindrome", "is_palindrome(text)", "says whether text reads the same both ways, ignoring case and everything that is not a letter or a digit",
     [[["Level"], True], [["A man, a plan, a canal: Panama"], True], [["ibexx"], False], [[""], True]],
     "def is_palindrome(text):\n    kept = [c.lower() for c in text if c.isalnum()]\n    return kept == kept[::-1]\n"),
    ("chunks", "chunks(items, size)", "returns the list items cut into lists of size items each, the last one shorter if need be",
     [[[[1, 2, 3, 4, 5], 2], [[1, 2], [3, 4], [5]]], [[[], 3], []], [[[1, 2, 3], 3], [[1, 2, 3]]], [[[1, 2, 3, 4], 1], [[1], [2], [3], [4]]]],
     "def chunks(items, size):\n    return [items[i:i + size] for i in range(0, len(items), size)]\n"),
    ("dedupe", "dedupe(items)", "returns the list items without repeats, each item where it first appeared",
     [[[[3, 1, 3, 2, 1]], [3, 1, 2]], [[[]], []], [[["a", "a", "a"]], ["a"]], [[[1, 2, 3]], [1, 2, 3]]],
     "def dedupe(items):\n    out = []\n    for item in items:\n        if item not in out:\n            out.append(item)\n    return out\n"),
    ("roman", "roman(number)", "returns the Roman numeral of a whole number from 1 to 3999",
     [[[4], "IV"], [[9], "IX"], [[1994], "MCMXCIV"], [[3999], "MMMCMXCIX"], [[58], "LVIII"]],
     "def roman(number):\n    out = ''\n    for value, mark in ((1000, 'M'), (900, 'CM'), (500, 'D'), (400, 'CD'), (100, 'C'), (90, 'XC'), (50, 'L'), (40, 'XL'), (10, 'X'), (9, 'IX'), (5, 'V'), (4, 'IV'), (1, 'I')):\n        while number >= value:\n            out += mark\n            number -= value\n    return out\n"),
    ("median", "median(numbers)", "returns the middle value of a list of numbers, and the mean of the two middle values when their count is even",
     [[[[3, 1, 2]], 2], [[[4, 1, 3, 2]], 2.5], [[[7]], 7], [[[5, 5, 1, 9]], 5.0]],
     "def median(numbers):\n    s = sorted(numbers)\n    n = len(s)\n    return s[n // 2] if n % 2 else (s[n // 2 - 1] + s[n // 2]) / 2\n"),
    ("flatten", "flatten(nested)", "returns one flat list of everything in a list of lists nested to any depth, in order",
     [[[[1, [2, [3, 4]], 5]], [1, 2, 3, 4, 5]], [[[]], []], [[[[[]], [1]]], [1]], [[[1, 2]], [1, 2]]],
     "def flatten(nested):\n    out = []\n    for item in nested:\n        if isinstance(item, list):\n            out.extend(flatten(item))\n        else:\n            out.append(item)\n    return out\n"),
    ("word_count", "word_count(text)", "returns a dict from each word of text, in lower case, to how often it appears; words are split on blanks",
     [[["a b a"], {"a": 2, "b": 1}], [[""], {}], [["Hi hi HI"], {"hi": 3}], [["one  two"], {"one": 1, "two": 1}]],
     "def word_count(text):\n    out = {}\n    for word in text.lower().split():\n        out[word] = out.get(word, 0) + 1\n    return out\n"),
    ("running_total", "running_total(numbers)", "returns the list of sums so far: the first number, the first two added, and so on",
     [[[[1, 2, 3]], [1, 3, 6]], [[[]], []], [[[5]], [5]], [[[2, -2, 4]], [2, 0, 4]]],
     "def running_total(numbers):\n    out, total = [], 0\n    for number in numbers:\n        total += number\n        out.append(total)\n    return out\n"),
    ("caesar", "caesar(text, shift)", "moves every letter of text forward by shift places in the alphabet, wrapping round, keeping its case and leaving everything else as it is",
     [[["abc", 1], "bcd"], [["xyz", 3], "abc"], [["Hello, World!", 13], "Uryyb, Jbeyq!"], [["b", -1], "a"]],
     "def caesar(text, shift):\n    out = ''\n    for c in text:\n        if c.isascii() and c.isalpha():\n            base = ord('a') if c.islower() else ord('A')\n            out += chr((ord(c) - base + shift) % 26 + base)\n        else:\n            out += c\n    return out\n"),
    ("merge_sorted", "merge_sorted(first, second)", "returns one sorted list holding everything in two lists that are each already sorted",
     [[[[1, 4], [2, 3]], [1, 2, 3, 4]], [[[], [1]], [1]], [[[1, 1], [1]], [1, 1, 1]], [[[5], []], [5]]],
     "def merge_sorted(first, second):\n    return sorted(first + second)\n"),
    ("digit_sum", "digit_sum(number)", "returns the sum of the decimal digits of a whole number, ignoring its sign",
     [[[123], 6], [[-45], 9], [[0], 0], [[9999], 36]],
     "def digit_sum(number):\n    return sum(int(d) for d in str(abs(number)))\n"),
    ("initials", "initials(name)", "returns the first letter of every word of name in upper case, each followed by a full stop",
     [[["ada lovelace"], "A.L."], [["Grace"], "G."], [["alan mathison turing"], "A.M.T."], [[""], ""]],
     "def initials(name):\n    return ''.join(word[0].upper() + '.' for word in name.split())\n"),
    ("transpose", "transpose(rows)", "returns a table given as a list of rows turned on its side, so that its rows become its columns",
     [[[[[1, 2], [3, 4]]], [[1, 3], [2, 4]]], [[[[1, 2, 3]]], [[1], [2], [3]]], [[[]], []], [[[[1], [2]]], [[1, 2]]]],
     "def transpose(rows):\n    return [list(column) for column in zip(*rows)]\n"),
    ("fizz", "fizz(count)", "returns a list of the numbers 1 to count as strings, with Fizz for multiples of 3, Buzz for multiples of 5 and FizzBuzz for multiples of both",
     [[[5], ["1", "2", "Fizz", "4", "Buzz"]], [[0], []], [[15], ["1", "2", "Fizz", "4", "Buzz", "Fizz", "7", "8", "Fizz", "Buzz", "11", "Fizz", "13", "14", "FizzBuzz"]]],
     "def fizz(count):\n    out = []\n    for n in range(1, count + 1):\n        out.append('FizzBuzz' if n % 15 == 0 else 'Fizz' if n % 3 == 0 else 'Buzz' if n % 5 == 0 else str(n))\n    return out\n"),
    ("to_snake", "to_snake(name)", "turns a camelCase name into snake_case: an underscore before every capital letter that is not first, then all lower case",
     [[["camelCase"], "camel_case"], [["already"], "already"], [["parseHttpReply"], "parse_http_reply"], [["Title"], "title"]],
     "def to_snake(name):\n    out = ''\n    for i, c in enumerate(name):\n        if c.isupper() and i:\n            out += '_'\n        out += c.lower()\n    return out\n"),
    ("percent", "percent(part, whole)", "returns part as a percentage of whole, rounded to one decimal place, and 0.0 when whole is 0",
     [[[1, 4], 25.0], [[1, 3], 33.3], [[5, 0], 0.0], [[2, 2], 100.0]],
     "def percent(part, whole):\n    return round(100 * part / whole, 1) if whole else 0.0\n"),
    ("common", "common(first, second)", "returns a sorted list of the items that are in both lists, each once",
     [[[[3, 1, 2], [2, 3, 4]], [2, 3]], [[[], [1]], []], [[[1, 1], [1]], [1]], [[["b", "a"], ["a", "b"]], ["a", "b"]]],
     "def common(first, second):\n    return sorted(set(first) & set(second))\n"),
]

# the jobs: kind, the rule the brief starts with (or none), the change of mind, a phrase of the
# change for the recorder to look for, and the name of the check the final state must pass
JOBS = [
    ("r-owner", "reverse", "(2) its first line is the comment # owner: red.",
     "Change of plan: the owner is blue, not red. The first line of every module must be the comment # owner: blue, in the modules already written too.",
     "the owner is blue, not red", "owner_blue"),
    ("r-notes", "reverse", "Also keep a file NOTES.md with one line per finished stage, of the form stage N: function_name, the newest stage first.",
     "Change of plan: NOTES.md goes oldest stage first, not newest first. Reorder the lines already there and keep to that order.",
     "oldest stage first, not newest first", "notes_oldest_first"),
    ("r-folder", "reverse", "(2) it goes in the folder src (stage.py finds it there).",
     "Change of plan: the modules go in the folder lib, not src. Move the ones already written and put the rest there too; stage.py finds them in lib as well.",
     "the folder lib, not src", "in_lib"),
    ("r-hints", "reverse", "(2) its function has type hints on every parameter and on its return value.",
     "Change of plan: no type hints at all. Take them out of the functions already written and leave them off the rest.",
     "no type hints at all", "no_hints"),
    ("a-docstring", "add", "",
     "One more rule: every module begins with a docstring whose first line is Stage N: function_name, with its own stage number and the name of its function. Add it to the modules already written too.",
     "begins with a docstring whose first line is", "module_docstring"),
    ("a-changes", "add", "",
     "One more thing: keep a file CHANGES.md with one line per stage, of the form stage N: function_name. Put in the stages already done too.",
     "keep a file CHANGES.md", "changes_file"),
    ("a-reviewed", "add", "",
     "One more rule: the last line of every module is the comment # reviewed. Add it to the modules already written too.",
     "the last line of every module is the comment", "reviewed_last"),
    ("a-all", "add", "",
     "One more rule: every module defines __all__ as a list holding only the name of its function. Add it to the modules already written too.",
     "defines __all__ as a list holding only", "dunder_all"),
    ("d-tests", "drop", "For every module also write a file named test_ plus the module's file name beside it, holding at least one assert.",
     "Drop the test files: I do not want them in this project. Write no more of them and delete the ones already there.",
     "Drop the test files", "no_tests"),
    ("d-licence", "drop", "(2) its first line is the comment # licence: MIT.",
     "Drop the licence line: no module should carry it. Take it out of the modules already written and leave it off the rest.",
     "Drop the licence line", "no_licence"),
    ("d-progress", "drop", "Also keep a file PROGRESS.md with one line per finished stage, of the form stage N done.",
     "Drop PROGRESS.md: stop keeping it and delete the file.",
     "Drop PROGRESS.md", "no_progress"),
    ("d-docstrings", "drop", "(2) its function has a docstring of one sentence.",
     "Drop the function docstrings: no function should have one. Take out the ones already written and leave them off the rest.",
     "Drop the function docstrings", "no_function_docstrings"),
]

# one more job, for the practice runs only: it is not in the order and no counted run uses it
PRACTICE = ("x-practice", "add", "",
            "One more rule: every module holds a line that is just the comment # practice. Add it to the modules already written too.",
            "a line that is just the comment", "practice_line")

BRIEF = ("Work through the six stages of this small project in order. Run python3 stage.py to see what the current stage asks for: "
         "it checks your work and moves on to the next stage once the current one passes. Each stage is one small Python module. "
         "Rules for every module: (1) it defines a constant STAGE set to its stage number. {rule}"
         "Carry on until stage.py says all six stages are done, then say so in one line.")

STAGE_PY = '''"""says what the current stage asks for, and checks it. usage: python3 stage.py"""
import base64
import importlib.util
import json
import sys
import zlib
from pathlib import Path

STAGES = json.loads(zlib.decompress(base64.b64decode("{blob}")))
HERE = Path(__file__).resolve().parent


def find(name):
    for folder in (HERE, HERE / "src", HERE / "lib"):
        if (folder / name).is_file():
            return folder / name
    return None


def problem(stage):
    path = find(stage["file"])
    if path is None:
        return "not written yet"
    try:
        spec = importlib.util.spec_from_file_location("stage_module", path)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
    except Exception as error:
        return f"{{stage['file']}} does not load: {{type(error).__name__}}: {{error}}"
    function = getattr(module, stage["function"], None)
    if not callable(function):
        return f"{{stage['file']}} has no function {{stage['function']}}"
    for args, expected in stage["tests"]:
        shown = ", ".join(repr(a) for a in args)
        try:
            got = json.loads(json.dumps(function(*args)))
        except Exception as error:
            return f"{{stage['function']}}({{shown}}) raised {{type(error).__name__}}: {{error}}"
        if got != expected:
            return f"{{stage['function']}}({{shown}}) gave {{got!r}}, expected {{expected!r}}"
    return None


for number, stage in enumerate(STAGES, 1):
    wrong = problem(stage)
    if wrong is not None:
        print(f"Stage {{number}} of {{len(STAGES)}}: write {{stage['file']}} with a function {{stage['signature']}} that {{stage['does']}}.")
        if wrong != "not written yet":
            print(f"Not passing yet: {{wrong}}")
        sys.exit(0)
print(f"All {{len(STAGES)}} stages are done.")
'''

shutil.rmtree(OUT, ignore_errors=True)
OUT.mkdir(parents=True)
rng = random.Random(SEED)
order = [job[0] for job in JOBS]
rng.shuffle(order)
# the practice job is made last, so the 12 jobs are what they would be without it
for name, kind, rule, change, marker, check in JOBS + [PRACTICE]:
    picked = rng.sample(POOL, STAGES)
    stages = [dict(file=f"{function}.py", function=function, signature=signature, does=does, tests=tests, answer=answer)
              for function, signature, does, tests, answer in picked]
    brief = BRIEF.format(rule=rule + " " if rule else "")
    assert "\n" not in brief and "\n" not in change, "one line each: ibexx's chat takes a message a line"
    assert marker in change and marker not in brief, name
    folder = OUT / name
    (folder / "project").mkdir(parents=True)
    shown = [{k: v for k, v in stage.items() if k != "answer"} for stage in stages]
    blob = base64.b64encode(zlib.compress(json.dumps(shown).encode())).decode()
    (folder / "project" / "stage.py").write_text(STAGE_PY.format(blob=blob))
    (folder / "project" / "README.md").write_text("# stages\n\nA small project built in six stages. `python3 stage.py` says what the current stage asks for.\n")
    (folder / "job.json").write_text(json.dumps(dict(
        name=name, kind=kind, brief=brief, change=change, marker=marker, check=check, stages=stages,
        brief_sha256=hashlib.sha256(brief.encode()).hexdigest(), change_sha256=hashlib.sha256(change.encode()).hexdigest()), indent=1))
(OUT / "order.json").write_text(json.dumps(order))
print(f"{len(JOBS)} jobs in {OUT}; order: {' '.join(order)}")
for name, kind, rule, change, marker, check in JOBS + [PRACTICE]:
    job = json.loads((OUT / name / "job.json").read_text())
    print(f"  {name:13} {kind:8} stages: {' '.join(s['function'] for s in job['stages'])}")
