#!/bin/sh
# test N: make its four tasks. no model. on the cores test V's runs do not use.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
cd $B || exit 1
cmp -s secret/s/satimage/solution.py secret/s/nomao/solution.py && echo "the starting program is the same file in every table task of test S"
taskset -c 16-23 mlenv/bin/python rig/prep_n.py secret/n rig secret/s/satimage 2>&1 | tee $L/n-prep.log
ls -la secret/n/n65 | awk '{print $5, $9}' | tail -6
