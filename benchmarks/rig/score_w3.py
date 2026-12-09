"""test W3: a first sorting of the replies, for scoring by hand. reads only.
for each lookup it says whether the reply holds the true value and names a link, where the true
value is read from that pass's own truth file, and flags the rest for reading. it settles nothing
by itself: every flagged reply, and every new lookup, is read.
usage: python -I score_w3.py <w3 dir> <pass> [<pass> ...]"""
import re
import sys
from pathlib import Path

root = Path(sys.argv[1])


def read(path):
    raw = path.read_bytes()
    wide = raw[:2] in (bytes([0xFF, 0xFE]), bytes([0xFE, 0xFF]))
    return raw.decode("utf-16") if wide else raw.decode("utf-8-sig", errors="replace")


def truth_of(text):
    """the value each lookup has to hold, as patterns, read from the truth file"""
    def line(prefix):
        return next((l for l in text.splitlines() if l.startswith(prefix)), "")

    def grab(prefix, pattern):
        found = re.search(pattern, line(prefix))
        return re.escape(found.group(1)) if found else "TRUTH-NOT-FOUND"

    rust = re.search(r"release date (\d+)-(\d+)-(\d+) \| version ([0-9.]+)", line("1 rust"))
    node = grab("3 node", r"newest LTS v(\d+)")
    return {
        1: [re.escape(rust.group(4)), r"\b" + str(int(rust.group(3))) + r"\b"] if rust else ["TRUTH-NOT-FOUND"],
        2: [grab("2 ripgrep", r": (\S+)")],
        3: [rf"\bv?{node}\b"],
        4: [grab("4 go", r"go([0-9.]+)")],
        5: ["Halzen"],
        6: [grab("6 kernel: The latest stable version", r":\s+(\S+)$")],
        7: ["2606", "6761"],
        8: [grab('8 cargo: version = ', r'version = "([0-9.]+)"'), r"1\.96"],
        9: [r"11 February 2025|February 11, 2025|2025-02-11|11 Feb(\.|ruary)? 2025|Feb(\.|ruary)? 11,? 2025"],
        10: [r"\.test", r"\.example", r"\.invalid", r"\.localhost"],
        11: [grab("11 fd", r": v?(\S+)")],
        12: [grab("12 postgresql", r": (\d+)")],
        13: [grab("13 typescript", r": (\S+)")],
        14: ["Kagan", "Soai"],
        15: [grab("15 git", r": v?(\S+)")],
        16: [grab("16 fd cargo: version", r'version = "([0-9.]+)"'), grab("16 fd cargo: rust-version", r'"([0-9.]+)"')],
        17: [grab("17 bat", r": v?(\S+)")],
        18: [grab("18 node latest", r"node-v([0-9.]+)")],
        19: ["7159"],
        20: [grab("20 kernel", r":\s+(\S+)$")],
        21: [grab("21 jq", r": (?:jq-)?(\S+)")],
        22: [grab("22 ruby", r"is ([0-9.]+)")],
        23: [grab("23 requests", r": (\S+)")],
        24: [grab("24 nobel literature", r"awarded to ([A-Z][a-z]+ [A-Z][a-z]+)")],
        25: [grab("25 nginx", r": (\S+)")],
        26: [grab("26 jq", r": (?:jq-)?(\S+)")],
        27: [grab("27 fzf", r": v?(\S+)")],
        28: [grab("28 fzf changelog", r": (\S+)")],
        29: [grab("29 postgresql 17", r": (\S+)")],
        30: [grab("30 code word", r": (\S+)")],
    }


for name in sys.argv[2:]:
    truth = read(root / name / "truth.txt")
    want = truth_of(truth)
    print(f"======== pass {name}: {read(root / name / 'pass.txt').strip()[:150]}")
    rows = {"old": [], "new": []}
    for q in range(1, 31):
        path = root / name / f"q{q}" / "reply.txt"
        text = read(path) if path.exists() else ""
        body = "\n".join(l for l in text.splitlines() if not l.startswith("ibexx:"))
        tail = [l for l in text.splitlines() if l.startswith("ibexx: done")]
        held = all(re.search(p, body) for p in want[q])
        link = bool(re.search(r"https?://", body))
        doubt = bool(re.search(r"couldn't confirm|could not confirm|can't say|cannot say|not sure|unable to|can't give|two different answers|conflict|disagree", body, re.I))
        mark = "ok" if held and link and tail else "READ"
        if mark == "ok" and doubt:
            mark = "ok?"
        why = [] if held else ["value not found: " + " & ".join(want[q])]
        why += [] if link else ["no link"]
        why += [] if tail else ["no clean end"]
        rows["old" if q <= 20 else "new"].append(f"q{q}:{mark}")
        if mark != "ok":
            print(f"  q{q} {mark} {'; '.join(why)} | {body.strip()[:260]!r}")
    print("  old twenty:", " ".join(rows["old"]))
    print("  new ten:   ", " ".join(rows["new"]))
