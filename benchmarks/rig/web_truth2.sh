#!/bin/bash
# test W2: the true answers for lookups 11 to 20, fetched without the tools under test.
echo "time: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo "11 fd: $(gh api repos/sharkdp/fd/releases/latest -q .tag_name)"
echo "12 postgresql: $(curl -s https://www.postgresql.org/versions.json | python -I -c "import sys, json; d = json.load(sys.stdin); top = max(d, key=lambda x: float(x['major'])); print(top['major'] + '.' + str(top['latestMinor']), '| released', top.get('relDate'), '| current', top.get('current'))")"
echo "13 typescript: $(npm view typescript version 2>/dev/null)"
echo "14 nobel chemistry: $(curl -s -L https://www.nobelprize.org/prizes/chemistry/2026/summary/ | grep -o -i 'prize in chemistry 2026 was awarded[^<]*' | head -1 | cut -c1-300)"
echo "15 git: $(gh api 'repos/git/git/tags?per_page=40' -q '.[].name' | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -1)"
curl -s https://raw.githubusercontent.com/sharkdp/fd/master/Cargo.toml | grep -E '^(version|rust-version)' | sed 's/^/16 fd cargo: /'
echo "17 bat: $(gh api repos/sharkdp/bat/releases/latest -q .tag_name)"
echo "18 node latest: $(curl -s https://nodejs.org/dist/latest/SHASUMS256.txt | head -1 | grep -o 'node-v[0-9.]*[0-9]')"
echo "19 rfc8259: $(curl -s https://www.rfc-editor.org/rfc/rfc8259.txt | grep -m1 'Obsoletes')"
echo "20 kernel: $(curl -s https://www.kernel.org/finger_banner | grep -i mainline)"
