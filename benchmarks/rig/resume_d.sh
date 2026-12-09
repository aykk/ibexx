#!/bin/sh
# test D: the grading was cut off when the machine went to sleep after two of six passes.
# the runs are all there. grade again (passes already graded are read back, not run again),
# then the cost table and the mark that it is over. no model is asked: no money.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
cd $B || exit 1
echo "test D grading taken up again $(date)" >> $L/night.log
docker ps -aq --filter name=sweb.eval | xargs -r docker rm -f > /dev/null 2>&1
sh rig/eval_swe.sh d 4 > $L/bench-d-eval.log 2>&1
python3 -I rig/cost_r.py runs d. > $L/bench-d-cost.log 2>&1
echo complete > runs/d.done
echo "test D over $(date): complete" >> $L/night.log
