"""what a tool said during a run of test T, one short line per record of its output.
usage: python3 -I events_t.py <run dir> [how many lines, default 80]"""
import json
import sys
from pathlib import Path

run = Path(sys.argv[1])
most = int(sys.argv[2]) if len(sys.argv) > 2 else 80
lines = (run / "out.log").read_text(errors="replace").splitlines()
print(f"{len(lines)} lines of output; err.log: {(run / 'err.log').read_text(errors='replace')[:600].strip() or 'empty'}")
for line in lines[:most]:
    try:
        d = json.loads(line)
    except ValueError:
        print("  text:", line[:160])
        continue
    if not isinstance(d, dict):
        print("  text:", line[:160])
        continue
    message = d.get("message") if isinstance(d.get("message"), dict) else {}
    content = message.get("content")
    if isinstance(content, list):
        content = " | ".join((c.get("type", "?") + ":" + str(c.get("text") or c.get("name") or c.get("content") or "")[:60]) for c in content if isinstance(c, dict))
    extra = {k: (str(v)[:70]) for k, v in d.items() if k not in ("type", "subtype", "message", "session_id", "uuid", "tools", "mcp_servers", "slash_commands", "agents", "skills", "plugins")}
    print(f"  {d.get('type')} {d.get('subtype', '')} {str(content or '')[:150]} {json.dumps(extra)[:230] if not content else ''}".rstrip())
