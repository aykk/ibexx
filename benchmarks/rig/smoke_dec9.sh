#!/bin/bash
# a live check, not a test: do the features built on 2026-12-09 work when a real model drives
# them? four short runs on claude-haiku-5-5, each told to use the feature, through the recorder's
# third listener (8945) so they are counted apart from the test running beside them.
# what it shows: the mechanics with a real model. what it does not: that a model would choose them.
B=$HOME/ibexx-eval/bench
BIN=$HOME/ibexx-eval/ibexx-bin-m2/ibexx
REC=$B/runs/r-rec
S=$HOME/ibexx-eval/smoke-dec9
OUT=$S/report.txt
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY
rm -rf "$S"; mkdir -p "$S"
: > "$OUT"

project() {
  # a small python project with a bug the tests catch
  d="$S/$1/ws"; mkdir -p "$d/pkg" "$d/tests"
  printf 'def add(a, b):\n    return a - b\n\n\ndef scale(values, factor):\n    """Each value times factor."""\n    return [v * factor for v in values]\n\n\ndef mean(values):\n    return sum(values) / len(values)\n' > "$d/pkg/calc.py"
  printf 'from pkg.calc import add, mean\n\n\ndef total(values):\n    out = 0\n    for v in values:\n        out = add(out, v)\n    return out\n\n\ndef report(values):\n    return {"total": total(values), "mean": mean(values)}\n' > "$d/pkg/report.py"
  : > "$d/pkg/__init__.py"; : > "$d/tests/__init__.py"
  printf 'import unittest\n\nfrom pkg.calc import add\nfrom pkg.report import total\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n\n    def test_total(self):\n        self.assertEqual(total([1, 2, 3]), 6)\n' > "$d/tests/test_calc.py"
  (cd "$d" && git init -q . && git add -A && git -c user.name=rig -c user.email=rig@localhost commit -q -m start)
  echo "$d"
}

run() {
  # run <name> <flags> <prompt>
  name="$1"; flags="$2"; prompt="$3"
  d="$S/$name/ws"
  echo "smoke.$name" > "$REC/current-8945"
  # shellcheck disable=SC2086
  IBEXX_PROMPT="$prompt" IBEXX_HOME="$S/$name/home" timeout 300 sh -c "$BIN --workspace $d run \"\$IBEXX_PROMPT\" --provider anthropic --model claude-haiku-5-5 --base-url http://127.0.0.1:8945 --consult-model claude-haiku-5-5 --web-model claude-haiku-5-5 --allow read,write,irreversible --max-turns 40 --no-diagnostics $flags" > "$S/$name/out.log" 2> "$S/$name/err.log" < /dev/null
  code=$?
  echo none > "$REC/current-8945"
  echo "== $name: exit $code" >> "$OUT"
}

events() { cat "$S/$1"/home/projects/*/store/sessions/*/events.jsonl 2> /dev/null; }
helper_events() { cat "$S/$1"/home/projects/*/store/helpers/*/events.jsonl "$S/$1"/home/projects/*/helpers/*/events.jsonl 2> /dev/null; }
count() { grep -c "$1" ; }

# 1. a helper sent alone: works in the project, runs the tests through the gate
project lone > /dev/null
run lone "--delegate" "Use the delegate tool, once, to send one helper: it must fix the bug that makes the tests in this project fail, and run python3 -m unittest -q to check its fix. Do not fix it yourself. Then tell me what the helper reported."
{
  echo "   delegate calls by the agent: $(events lone | grep '"type":"gate_decision"' | grep -c '"tool":"delegate"')"
  echo "   commands the helper ran: $(helper_events lone | grep '"type":"gate_decision"' | grep -c '"tool":"shell"')"
  echo "   the helper's edits: $(helper_events lone | grep '"type":"gate_decision"' | grep -c '"tool":"edit_file"\|"tool":"write_file"')"
  echo "   said to the agent: $(events lone | grep '"type":"tool_result"' | grep '"tool":"delegate"' | grep -o 'Changed in the project: [^"\\]*' | head -1)"
  echo "   the tests now: $(cd "$S/lone/ws" && python3 -m unittest -q 2>&1 | tail -1)"
} >> "$OUT"

# 2. two helpers sent together: each in a copy, changes put back
project pair > /dev/null
run pair "--delegate" "Use the delegate tool twice in one reply, so the two helpers work at the same time. Helper one: in pkg/calc.py fix add so that it adds. Helper two: in pkg/report.py add a function count(values) that returns len(values). Do not make either change yourself. Then tell me what each reported."
{
  echo "   delegate calls by the agent: $(events pair | grep '"type":"gate_decision"' | grep -c '"tool":"delegate"')"
  echo "   put into the project, as said: $(events pair | grep '"type":"tool_result"' | grep '"tool":"delegate"' | grep -o 'Put into the project: [^"\\]*' | tr '\n' ' ')"
  echo "   helpers that were offered a shell: $(helper_events pair | grep -c '"tool":"shell"')"
  echo "   add fixed: $(grep -c 'return a + b' "$S/pair/ws/pkg/calc.py") | count added: $(grep -c 'def count' "$S/pair/ws/pkg/report.py")"
} >> "$OUT"

# 3. a consult agent has the map where nothing is said
project consult > /dev/null
run consult "" "Use the consult tool to find out which functions call add in this project, and where each is. Do not search yourself. Then tell me what it found."
{
  c=$(ls "$S/consult"/home/projects/*/store/consults/*/events.jsonl "$S/consult"/home/projects/*/consults/*/events.jsonl 2> /dev/null | head -1)
  echo "   consult calls by the agent: $(events consult | grep '"type":"gate_decision"' | grep -c '"tool":"consult"')"
  echo "   the consult agent's record: ${c:-none found}"
  echo "   its answer names report.py: $(events consult | grep '"type":"tool_result"' | grep '"tool":"consult"' | grep -c 'report.py')"
} >> "$OUT"

# 4. read one definition by its name
project symbol > /dev/null
run symbol "" "Read only the function scale from pkg/calc.py, with read_file and its symbol argument, and tell me in one sentence what it does. Read nothing else."
{
  echo "   reads by symbol: $(events symbol | grep '"type":"model_response"' | grep -c '"symbol"')"
  echo "   what came back starts: $(events symbol | grep '"type":"tool_result"' | grep '"tool":"read_file"' | grep -o '"output":"[^"]\{0,60\}' | head -1)"
  echo "   read_file calls in all: $(events symbol | grep '"type":"gate_decision"' | grep -c '"tool":"read_file"')"
} >> "$OUT"

echo "cost of the four: $(cd $B && python3 -I rig/cost_r.py total smoke.)" >> "$OUT"
cat "$OUT"
