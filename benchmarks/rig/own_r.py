"""what each tool itself says a run used, read from its own files. usage: python3 -I own_r.py <run dir>...

pi: its session files. claude code: its json report. ibexx: its event log.
tokens by kind: input (fresh), output, cache_read, cache_write. turns: model replies in the conversation.
"""
import json
import re
import sys
from pathlib import Path

NET = re.compile(r"\b(curl|wget|git clone|git fetch|git pull|pip3? install|github\.com|githubusercontent)\b")


def lines(path):
    for line in path.read_text(errors="replace").splitlines():
        try:
            yield json.loads(line)
        except ValueError:
            continue


def own(run):
    run = Path(run)
    out = {"input": 0, "output": 0, "cache_read": 0, "cache_write": 0, "own_cost": None, "turns": 0, "net_calls": 0, "helper": {}}
    for f in sorted((run / "pi-sessions").rglob("*.jsonl")) if (run / "pi-sessions").exists() else []:
        for e in lines(f):
            m = e.get("message") or {}
            if m.get("role") != "assistant":
                continue
            u = m.get("usage") or {}
            out["turns"] += 1
            out["input"] += u.get("input", 0)
            out["output"] += u.get("output", 0)
            out["cache_read"] += u.get("cacheRead", 0)
            out["cache_write"] += u.get("cacheWrite", 0)
            out["own_cost"] = (out["own_cost"] or 0.0) + ((u.get("cost") or {}).get("total") or 0.0)
            out["net_calls"] += sum(bool(NET.search(json.dumps(c))) for c in m.get("content", []) if isinstance(c, dict) and c.get("type") == "toolCall")
    cc = run / "cc.json"
    if cc.exists() and cc.stat().st_size:
        try:
            d = json.loads(cc.read_text())
        except ValueError:
            d = None
            out["cc_report_unreadable"] = True
        if isinstance(d, dict):
            out["turns"] += d.get("num_turns") or 0
            out["own_cost"] = d.get("total_cost_usd")
            # every model the session used, helper requests included
            for model, u in (d.get("modelUsage") or {}).items():
                out["input"] += u.get("inputTokens", 0)
                out["output"] += u.get("outputTokens", 0)
                out["cache_read"] += u.get("cacheReadInputTokens", 0)
                out["cache_write"] += u.get("cacheCreationInputTokens", 0)
                out["helper"][model] = {"input": u.get("inputTokens", 0), "output": u.get("outputTokens", 0),
                                        "cache_read": u.get("cacheReadInputTokens", 0), "cache_write": u.get("cacheCreationInputTokens", 0),
                                        "cost": u.get("costUSD")}
            out["cc_is_error"] = d.get("is_error")
            out["cc_subtype"] = d.get("subtype")
        for f in (run / "cc").rglob("*.jsonl"):
            for line in f.read_text(errors="replace").splitlines():
                if '"tool_use"' in line and NET.search(line):
                    out["net_calls"] += 1
    logs = []
    for base in (run / "testbed" / ".ibexx" / "sessions", run / "work" / ".ibexx" / "sessions"):
        if base.exists():
            logs += sorted(base.glob("*/events.jsonl"))
    for f in logs:
        for e in lines(f):
            if e.get("type") == "model_response":
                u = e.get("usage") or {}
                out["turns"] += 1
                read, wrote = u.get("cache_read_tokens", 0), u.get("cache_write_tokens", 0)
                # ibexx's input count is the whole prompt; the fresh part is what the cache did not cover
                out["input"] += max(0, u.get("input_tokens", 0) - read - wrote)
                out["output"] += u.get("output_tokens", 0)
                out["cache_read"] += read
                out["cache_write"] += wrote
                out["net_calls"] += sum(bool(NET.search(json.dumps(c))) for c in e.get("tool_calls", []))
            elif e.get("type") == "tool_spent":
                u = e.get("usage") or {}
                h = out["helper"].setdefault(e.get("model") or "same model", {"input": 0, "output": 0, "cache_read": 0, "cache_write": 0})
                read, wrote = u.get("cache_read_tokens", 0), u.get("cache_write_tokens", 0)
                h["input"] += max(0, u.get("input_tokens", 0) - read - wrote)
                h["output"] += u.get("output_tokens", 0)
                h["cache_read"] += read
                h["cache_write"] += wrote
                for key in ("input", "output", "cache_read", "cache_write"):
                    out[key] += {"input": max(0, u.get("input_tokens", 0) - read - wrote), "output": u.get("output_tokens", 0), "cache_read": read, "cache_write": wrote}[key]
            elif e.get("type") == "session_end":
                out["ibexx_end"] = e.get("reason")
    out["prompt_tokens"] = out["input"] + out["cache_read"] + out["cache_write"]
    return out


if __name__ == "__main__":
    print(f"{'run':44} {'turns':>5} {'input':>8} {'output':>8} {'cache read':>10} {'cache write':>11} {'prompt sum':>10} {'own $':>8}  helper models")
    for run in sys.argv[1:]:
        o = own(run)
        cost = "" if o["own_cost"] is None else f"{o['own_cost']:.4f}"
        print(f"{Path(run).name:44} {o['turns']:5} {o['input']:8} {o['output']:8} {o['cache_read']:10} {o['cache_write']:11} {o['prompt_tokens']:10} {cost:>8}  {json.dumps(o['helper']) if o['helper'] else ''}")
