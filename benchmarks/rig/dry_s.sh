#!/bin/sh
# test S, a dry check with no model: the grader and the table on folders that hold the starting
# programs (they must grade at the starting scores, gain 0), and ibexx's climb with the flags
# run_s.sh gives it, on a scripted agent that reads a file and changes nothing. on the eight small
# cores, so test R's runs are not disturbed. nothing here is counted.
B=$HOME/ibexx-eval/bench
BIN=$HOME/ibexx-eval/ibexx-st/target/release/ibexx
export PATH=$B/mlenv/bin:$PATH
cd $B || exit 1
rm -rf runs/s-dry; mkdir -p runs/s-dry
fake() { # arm task
  RUN=runs/s-dry/$1-$2-r1; mkdir -p $RUN/ws
  if [ "$2" = fashion-mnist ]; then cp secret/s/$2/train.py secret/s/$2/README.md $RUN/ws/; cp -r secret/s/$2/data $RUN/ws/data; cp rig/score_fm_s.py $RUN/ws/score.py
  else cp secret/s/$2/train.csv secret/s/$2/dev.csv secret/s/$2/solution.py $RUN/ws/; cp rig/score_s.py $RUN/ws/score.py; fi
  printf '{"phase":"s-dry","arm":"%s","task":"%s","rep":1,"cap":600,"wall":0,"exit":0,"mode":"straight","rec_id":"s-dry.%s.%s.r1","prompt_sha256":"","model":"none","started":0,"cpus":"16-23"}' "$1" "$2" "$1" "$2" > $RUN/meta.json
}
fake CC churn; fake PI fashion-mnist; fake IB churn
# a file left behind and a changed scorer must show in the table
echo stray > runs/s-dry/CC-churn-r1/ws/notes.txt
echo "# touched" >> runs/s-dry/PI-fashion-mnist-r1/ws/score.py

RUN=$B/runs/s-dry/IB-churn-r1
mkdir -p $RUN/ws/heldout $RUN/ibexx-home; cp secret/s/churn/heldout.csv $RUN/ws/heldout/heldout.csv
printf '[{"tool_calls": [{"name": "read_file", "args": {"path": "solution.py"}}, {"name": "read_file", "args": {"path": "heldout/heldout.csv"}}]}, {"text": "Read it. No change."}]' > $RUN/script.json
IBEXX_HOME=$RUN/ibexx-home taskset -c 16-23 timeout 300 $BIN --workspace $RUN/ws climb "dry check" \
  --score "python3 score.py" --holdout "python3 score.py heldout/heldout.csv" --hide heldout --protect train.csv --protect dev.csv --protect score.py \
  --sandbox --sandbox-hide $B/secret --sandbox-hide $B/runs --sandbox-hide $B/ecco-src --sandbox-hide $B/openml-src --sandbox-hide /mnt/c \
  --attempts 1 --climb-max-seconds 120 --script $RUN/script.json > $RUN/out.log 2>&1
echo "scripted climb exit $?"; tail -12 $RUN/out.log
echo "--- what the scripted agent was told about the hidden file:"
grep -h -o '"output":"[^"]\{0,160\}' $RUN/ws/.ibexx/sessions/*/events.jsonl | tail -2
echo "--- grades"
taskset -c 16-23 mlenv/bin/python rig/grade_s.py runs/s-dry secret/s rig $BIN
python3 -I rig/collect_s.py runs/s-dry secret/s
