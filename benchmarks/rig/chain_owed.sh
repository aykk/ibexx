#!/bin/sh
# the owed tests after L has begun, in the order and under the one ceiling PREREG.md fixes:
# L (already running: waited for), then A, then U, then L2. a test starts only if what is left
# under the ceiling covers its projected cost; its own stop line is the lower of its entry's and
# what is left. no arguments. log: ~/ibexx-eval/logs/bench-owed.log. writes runs/owed.done.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
CEILING=3.00
cd $B || exit 1
say() { echo "$(date '+%m-%d %H:%M:%S') $*" >> $L/bench-owed.log; }
total() { python3 -I rig/cost_r.py total "$1"; }
spent() { python3 -I -c 'import sys; print(round(sum(float(x) for x in sys.argv[1:]), 4))' "$(total l.)" "$(total a-practice.)" "$(total a.)" "$(total u.)" "$(total l2.)"; }
left() { python3 -I -c 'import sys; print(round(float(sys.argv[1]) - float(sys.argv[2]), 4))' $CEILING "$(spent)"; }
fits() { python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= float(sys.argv[2]) else 1)' "$(left)" "$1"; }
lower() { python3 -I -c 'import sys; print(min(float(sys.argv[1]), float(sys.argv[2])))' "$1" "$2"; }

say "started. ceiling $CEILING dollars"
while [ ! -f runs/l.done ]; do sleep 30; done
python3 -I rig/collect_l.py runs/l secret/m/tasks.json 20261212 > $L/bench-l-table.log 2>&1
say "L over: $(cat runs/l.done). spent on L $(total l.). left under the ceiling $(left)"

# ---- A: one practice climb prices it
if fits 0.20; then
  sh rig/chain_a.sh practice 600 > /dev/null 2>&1
  price=$(total a-practice.)
  ok=$(python3 -I -c '
import json, glob, sys
runs = glob.glob("runs/a-practice/ON-*")
good = bool(runs) and all(json.load(open(r + "/attempts.json")).get("attempts", 0) >= 1 for r in runs) and all(glob.glob(r + "/grade.json") for r in runs)
print("yes" if good else "no")' 2> /dev/null)
  projected=$(python3 -I -c 'import sys; print(round(36 * float(sys.argv[1]), 3))' "$price")
  say "A practice: one climb cost $price, so 36 climbs about $projected. it ran and was graded: ${ok:-no}. left $(left)"
  if [ "${ok:-no}" != yes ] || [ "$price" = "0.0000" ]; then
    say "A not started: the practice climb did not run whole"
  elif fits "$projected"; then
    stop=$(lower 1.80 "$(left)")
    say "A starts, nothing new at $stop"
    sh rig/chain_a.sh counted "$stop" 600
    python3 -I rig/collect_a.py runs/a 20261213 > $L/bench-a-table.log 2>&1
    say "A over: $(cat runs/a.done). spent on A $(total a.). left $(left)"
  else
    say "A not started: 36 climbs at the practice price do not fit under what is left"
  fi
else
  say "A not started: nothing left for its practice climb"
fi

# ---- U
if fits 1.10; then
  stop=$(lower 1.60 "$(left)")
  say "U starts, nothing new at $stop"
  sh rig/chain_u.sh "$stop" 600
  python3 -I rig/collect_u.py runs/u 20261214 > $L/bench-u-table.log 2>&1
  say "U over: $(cat runs/u.done). spent on U $(total u.). left $(left)"
else
  say "U not started: $(left) left under the ceiling, 1.10 projected"
fi

# ---- L2
if fits 0.80; then
  stop=$(lower 1.20 "$(left)")
  say "L2 starts, nothing new at $stop"
  sh rig/chain_l.sh l2 "$stop"
  python3 -I rig/collect_l.py runs/l2 secret/m/tasks.json 20261215 > $L/bench-l2-table.log 2>&1
  say "L2 over: $(cat runs/l2.done). spent on L2 $(total l2.). left $(left)"
else
  say "L2 not started: $(left) left under the ceiling, 0.80 projected"
fi
say "all over. spent in all $(spent)"
echo "spent $(spent)" > runs/owed.done
