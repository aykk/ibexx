#!/bin/sh
# makes test S's tasks (rig/prep_s.py) on the eight small cores, which test R's runs do not use.
# no model is called. the log is kept: it holds every task's starting scores on its three parts.
B=$HOME/ibexx-eval/bench; L=$HOME/ibexx-eval/logs
cd $B || exit 1
taskset -c 16-23 mlenv/bin/python rig/prep_s.py openml-src secret/ml secret/s rig /mnt/c/Users/USER/dev/ibexx/bench/fmnist 2>&1 | grep -v -i 'warn' | tee $L/s-prep.log
