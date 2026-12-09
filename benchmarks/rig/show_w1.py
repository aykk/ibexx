"""test W1: print every reply beside the truth, for scoring by hand, and check that each link in a
reply loads. reads the replies; fetches only the links they name.
usage: python -I show_w1.py <w1 dir> <pass> [<pass> ...]"""
import re
import sys
import urllib.request
from pathlib import Path

root = Path(sys.argv[1])
LINK = re.compile(r"https?://[^\s)>\]\"'`*]+")
seen = {}


def loads(url):
    url = url.rstrip(".,;:")
    if url not in seen:
        try:
            request = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0 (link check)"})
            with urllib.request.urlopen(request, timeout=20) as response:
                seen[url] = str(response.status)
        except Exception as error:  # noqa: BLE001
            seen[url] = f"FAILED {type(error).__name__} {getattr(error, 'code', '')}".strip()
    return seen[url]


def read(path):
    """powershell writes some of these files as utf-16 and some as utf-8"""
    raw = path.read_bytes()
    wide = raw[:2] in (bytes([0xFF, 0xFE]), bytes([0xFE, 0xFF]))
    return raw.decode("utf-16") if wide else raw.decode("utf-8-sig", errors="replace")


for name in sys.argv[2:]:
    print(f"======== pass {name}")
    print(read(root / name / "pass.txt").strip())
    print("--- truth")
    print(read(root / name / "truth.txt").strip()[:3400])
    for q in range(1, int(__import__('os').environ.get('LOOKUPS', '10')) + 1):
        path = root / name / f"q{q}" / "reply.txt"
        text = read(path) if path.exists() else "NO REPLY FILE"
        lines = [line for line in text.splitlines() if line.strip()]
        reply = [line for line in lines if not line.startswith("ibexx:")]
        tail = [line for line in lines if line.startswith("ibexx:")]
        print(f"--- {name} q{q}")
        print("\n".join(line[:420] for line in reply[:14]))
        links = []
        for url in LINK.findall("\n".join(reply)):
            if url not in links:
                links.append(url)
        for url in links[:6]:
            print(f"    link {loads(url)}: {url[:110]}")
        if not links:
            print("    NO LINK IN THE REPLY")
        print("    " + " | ".join(line[7:100] for line in tail[:1]))
