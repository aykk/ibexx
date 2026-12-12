#!/bin/sh
# test Z's batch starts when test J's has ended, so the two never share cores
cd $HOME/ibexx-eval/bench
while [ ! -f runs/j.done ]; do sleep 60; done
sleep 30
sh rig/chain_z.sh 5.00 900
