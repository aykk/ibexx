"""what the recorder kept of test D's requests: status, model, and what came back. reads only.
usage: python3 -I dlook.py <prefix>"""
import json
import sys
from pathlib import Path

prefix = sys.argv[1]
path = Path.home() / "ibexx-eval/bench/runs/r-rec/requests.jsonl"
n = 0
for line in path.read_text().splitlines():
    try:
        rec = json.loads(line)
    except ValueError:
        continue
    if not str(rec.get("run", "")).startswith(prefix):
        continue
    n += 1
    keep = {k: rec.get(k) for k in ("run", "status", "reply_model", "stop_reason", "ms", "path", "port", "ended", "streamed", "request_bytes")}
    print(json.dumps(keep))
    for k in ("error", "body", "reply", "problem", "note"):
        if rec.get(k):
            print("   ", k, str(rec[k])[:600])
    req = rec.get("req") or {}
    print("    req:", {k: req.get(k) for k in ("model", "tools", "system_chars", "max_tokens", "stream")})
    print("    usage:", rec.get("usage"))
print("records:", n)
