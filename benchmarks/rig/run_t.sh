#!/bin/sh
# one run of test T. usage: run_t.sh <phase> <arm> <job> <rep> <cpu set> [name suffix]
# arms: CC claude code, PI pi, IB ibexx. the work is drive_t.py's: this gives it the key and the path.
set -u
B=$HOME/ibexx-eval/bench
. $HOME/.ibexx-eval/keys.env
export ANTHROPIC_API_KEY
export PATH=$HOME/.npm-global/bin:$PATH
mkdir -p "$B/runs/$1"
exec python3 -I "$B/rig/drive_t.py" "$1" "$2" "$B/secret/t/jobs/$3" "$4" "$5" ${6:+"$6"}
