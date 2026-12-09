"""the requests of one run as the recorder of test S or T saw them, one line each: settings and
counts only. usage: python3 -I peek_st.py <s|t> <run id prefix>"""
import json
import sys
from pathlib import Path

log = Path.home() / f"ibexx-eval/bench/runs/{sys.argv[1]}-rec/requests.jsonl"
first = None
for line in log.read_text().splitlines():
    r = json.loads(line)
    if not r.get("run", "").startswith(sys.argv[2]):
        continue
    q = r.get("req") or {}
    u = r.get("usage") or {}
    first = first or r["ts"]
    print(f"{r['run']} +{r['ts'] - first:6.1f}s {r.get('method')} {r.get('path')} status {r.get('status')} n {r.get('n')} marked {r.get('marked')} "
          f"model {q.get('model')} tools {q.get('tools')} msgs {q.get('messages')} max {q.get('max_tokens')} effort {(q.get('output_config') or {}).get('effort')} "
          f"thinking {q.get('thinking')} unknown {q.get('unknown')} stop {r.get('stop_reason')} out {u.get('output_tokens')} took {r.get('ms')} ms")
