#!/bin/bash
# test W1: the true answers, fetched without the tools under test. kept with the time it ran.
echo "time: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo "1 rust: $(curl -s https://static.rust-lang.org/dist/channel-rust-stable.toml | python -I -c "import sys, tomllib; d = tomllib.loads(sys.stdin.read()); print('release date', d['date'], '| version', d['pkg']['rust']['version'])")"
echo "2 ripgrep: $(gh api repos/BurntSushi/ripgrep/releases/latest -q .tag_name)"
echo "3 node: $(curl -s https://nodejs.org/dist/index.json | python -I -c "import sys, json; d = json.load(sys.stdin); l = [x for x in d if x['lts']]; print('newest LTS', l[0]['version'], l[0]['lts'], '| newest of all', d[0]['version'])")"
echo "4 go: $(curl -s 'https://go.dev/VERSION?m=text' | head -1)"
echo "5 nobel: $(curl -s -L https://www.nobelprize.org/prizes/physics/2026/summary/ | grep -o '<title>[^<]*' | head -1)"
curl -s -L https://www.nobelprize.org/prizes/physics/2026/summary/ | grep -o -i 'prize in physics 2026 was awarded[^<]*' | head -2 | sed 's/^/5 nobel: /'
curl -s -L https://www.nobelprize.org/prizes/physics/2026/summary/ | grep -o 'class="[^"]*laureate[^"]*"[^>]*>[^<]\{3,60\}' | sed 's/.*>//' | sort -u | head -6 | sed 's/^/5 nobel name: /'
curl -s https://www.kernel.org/finger_banner | head -3 | sed 's/^/6 kernel: /'
echo "7 iana: $(curl -s -L https://www.iana.org/help/example-domains | grep -o 'RFC [0-9]*' | sort -u | tr '\n' ',')"
curl -s https://raw.githubusercontent.com/BurntSushi/ripgrep/master/Cargo.toml | grep -E '^(version|rust-version)' | sed 's/^/8 cargo: /'
echo "9 go1.24.0: $(curl -s -L https://go.dev/doc/devel/release | grep -o 'go1\.24\.0 (released [^)]*)' | head -1)"
curl -s https://www.rfc-editor.org/rfc/rfc2606.txt | grep -E '^ +\.(test|example|invalid|localhost)' | sed 's/^ */10 rfc2606: /'
