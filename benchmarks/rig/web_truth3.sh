#!/bin/bash
# test W3: the true answers for lookups 21 to 29, fetched without the tools under test.
# lookup 30's truth is the code word the driver wrote into the local page.
echo "time: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo "21 jq: $(gh api repos/jqlang/jq/releases/latest -q .tag_name)"
echo "22 ruby: $(curl -s -L https://www.ruby-lang.org/en/downloads/ | grep -o -i 'current stable version is [0-9.]*[0-9]' | head -1)"
echo "23 requests: $(curl -s https://pypi.org/pypi/requests/json | python -I -c "import sys, json; print(json.load(sys.stdin)['info']['version'])")"
echo "24 nobel literature: $(curl -s -L https://www.nobelprize.org/prizes/literature/2026/summary/ | grep -o -i 'prize in literature 2026 was awarded[^<]*' | head -1 | cut -c1-300)"
echo "25 nginx: $(curl -s -L https://nginx.org/en/download.html | python -I -c "import sys, re; t = sys.stdin.read(); i = t.find('Stable version'); print(re.search(r'nginx-([0-9]+\.[0-9]+\.[0-9]+)', t[i:]).group(1) if i >= 0 else 'NOT FOUND')")"
echo "26 jq: $(gh api repos/jqlang/jq/releases/latest -q .tag_name)"
echo "27 fzf: $(gh api repos/junegunn/fzf/releases/latest -q .tag_name)"
echo "28 fzf changelog: $(curl -s https://raw.githubusercontent.com/junegunn/fzf/master/CHANGELOG.md | grep -m1 -E '^[0-9]+\.[0-9]+')"
echo "29 postgresql 17: $(curl -s https://www.postgresql.org/versions.json | python -I -c "import sys, json; d = json.load(sys.stdin); x = [v for v in d if v['major'] == '17'][0]; print('17.' + str(x['latestMinor']))")"
