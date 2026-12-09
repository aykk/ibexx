#!/bin/bash
# what test D's three command lines say when no model can be reached: no request leaves this machine
nproc
mkdir -p /tmp/dtry/ws /tmp/dtry/home
cd /tmp/dtry/ws || exit 1
git init -q . 2> /dev/null
BIN=$HOME/ibexx-eval/ibexx-m/target/release/ibexx
for extra in "" "--delegate" "--scripting"; do
  echo "== [$extra]"
  ANTHROPIC_API_KEY=none IBEXX_HOME=/tmp/dtry/home timeout 20 $BIN --workspace /tmp/dtry/ws run 'say hi' \
    --provider anthropic --model claude-haiku-5-5 --base-url http://127.0.0.1:9 \
    --consult-model claude-haiku-5-5 --web-model claude-haiku-5-5 \
    --allow read,write,irreversible --max-turns 400 --no-diagnostics $extra < /dev/null > /tmp/dtry/out.log 2>&1
  echo "exit=$?"
  tail -4 /tmp/dtry/out.log | cut -c1-300
done
