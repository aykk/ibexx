"""the recorder of test R: a mitmproxy addon that writes down, for every request a tool sends to
api.anthropic.com, the api's own usage numbers and the request's settings. no message text is kept.

each tool has a listener of its own (see rec.sh), and one run at a time uses a listener, so a
request belongs to the run named in the file current-<port> at the moment it arrives.

the body of a streamed reply is handed on chunk by chunk as it comes; this only reads it.
"""
import json
import os
import time

from mitmproxy import http

REC = os.environ["REC_DIR"]
LOG = os.path.join(REC, "requests.jsonl")
# request fields whose values are settings, safe to keep whole
PLAIN = ("model", "max_tokens", "stream", "temperature", "top_p", "top_k", "speed", "service_tier", "inference_geo")
KNOWN = set(PLAIN) | {"messages", "system", "tools", "thinking", "output_config", "metadata", "cache_control",
                      "tool_choice", "stop_sequences", "betas", "context_management", "mcp_servers", "container"}


def run_of(port):
    try:
        with open(os.path.join(REC, f"current-{port}")) as f:
            return f.read().strip() or "none"
    except OSError:
        return "none"


def markers(node, found):
    """count the cache markers in a request by lifetime, wherever they sit."""
    if isinstance(node, dict):
        mark = node.get("cache_control")
        if isinstance(mark, dict):
            ttl = mark.get("ttl", "5m")
            found[ttl] = found.get(ttl, 0) + 1
        for value in node.values():
            markers(value, found)
    elif isinstance(node, list):
        for value in node:
            markers(value, found)


def shape(value):
    """a field this script does not know: its kind and, for a mapping, its keys. never its text."""
    if isinstance(value, dict):
        return {"keys": sorted(value)[:20]}
    if isinstance(value, list):
        return {"items": len(value)}
    if isinstance(value, (bool, int, float)) or value is None:
        return value
    return {"chars": len(str(value))}


def settings(body):
    out = {key: body[key] for key in PLAIN if key in body}
    out["keys"] = sorted(body)
    if "thinking" in body:
        out["thinking"] = body["thinking"]
    config = body.get("output_config")
    if isinstance(config, dict):
        out["output_config"] = {"effort": config.get("effort"), "keys": sorted(config)}
    tools = body.get("tools") or []
    out["tools"] = len(tools)
    out["tool_names"] = [t.get("name") or t.get("type") for t in tools if isinstance(t, dict)][:80]
    out["tools_chars"] = len(json.dumps(tools))
    system = body.get("system")
    out["system_chars"] = len(system) if isinstance(system, str) else sum(len(b.get("text", "")) for b in system or [] if isinstance(b, dict))
    messages = body.get("messages") or []
    out["messages"] = len(messages)
    out["messages_chars"] = len(json.dumps(messages))
    found = {}
    markers(body, found)
    out["cache_markers"] = found
    if isinstance(body.get("tool_choice"), dict):
        out["tool_choice"] = body["tool_choice"].get("type")
    out["unknown"] = {key: shape(body[key]) for key in body if key not in KNOWN}
    return out


class Stream:
    """reads the events of a streamed reply as they pass, for the usage they carry."""

    def __init__(self, rec):
        self.rec = rec
        self.rest = b""

    def feed(self, chunk):
        self.rest += chunk
        while True:
            cut = self.rest.find(b"\n\n")
            other = self.rest.find(b"\r\n\r\n")
            if other != -1 and (cut == -1 or other < cut):
                event, self.rest = self.rest[:other], self.rest[other + 4:]
            elif cut != -1:
                event, self.rest = self.rest[:cut], self.rest[cut + 2:]
            else:
                break
            for line in event.splitlines():
                if line.startswith(b"data:"):
                    try:
                        self.take(json.loads(line[5:].strip()))
                    except ValueError:
                        pass
        return chunk

    def take(self, data):
        rec = self.rec
        kind = data.get("type")
        if kind == "message_start":
            message = data.get("message") or {}
            rec["reply_model"] = message.get("model")
            rec["usage"] = dict(message.get("usage") or {})
        elif kind == "message_delta":
            # later counts replace earlier ones: the output count grows until the end
            for key, value in (data.get("usage") or {}).items():
                if value is not None:
                    rec.setdefault("usage", {})[key] = value
            rec["stop_reason"] = (data.get("delta") or {}).get("stop_reason")
        elif kind == "message_stop":
            rec["ended"] = True
        elif kind == "error":
            rec["stream_error"] = (data.get("error") or {}).get("type")


def write(rec):
    rec["ms"] = round((time.time() - rec.pop("t0")) * 1000)
    with open(LOG, "a") as f:
        f.write(json.dumps(rec) + "\n")


def request(flow: http.HTTPFlow):
    if flow.request.pretty_host != "api.anthropic.com":
        return
    # so the reply comes back as plain text and its usage can be read on the way through
    flow.request.headers["accept-encoding"] = "identity"
    port = flow.client_conn.sockname[1]
    path = flow.request.path.split("?")[0]
    rec = {"t0": time.time(), "ts": round(time.time(), 3), "run": run_of(port), "port": port,
           "method": flow.request.method, "path": path}
    if flow.request.method == "POST" and path.endswith("/messages"):
        rec["beta"] = flow.request.headers.get("anthropic-beta")
        rec["version"] = flow.request.headers.get("anthropic-version")
        rec["agent"] = flow.request.headers.get("user-agent")
        rec["request_bytes"] = len(flow.request.raw_content or b"")
        try:
            rec["req"] = settings(json.loads(flow.request.get_text()))
        except (ValueError, AttributeError, TypeError) as e:
            rec["req_unread"] = type(e).__name__
    flow.metadata["rec"] = rec


def responseheaders(flow: http.HTTPFlow):
    rec = flow.metadata.get("rec")
    if rec is None:
        return
    rec["status"] = flow.response.status_code
    rec["request_id"] = flow.response.headers.get("request-id")
    if "text/event-stream" in flow.response.headers.get("content-type", ""):
        rec["streamed"] = True
        flow.response.stream = Stream(rec).feed


def response(flow: http.HTTPFlow):
    rec = flow.metadata.pop("rec", None)
    if rec is None:
        return
    rec["status"] = flow.response.status_code
    if not rec.get("streamed") and rec["path"].endswith("/messages"):
        try:
            data = json.loads(flow.response.get_text())
            rec["reply_model"] = data.get("model")
            rec["usage"] = data.get("usage")
            rec["stop_reason"] = data.get("stop_reason")
            if data.get("type") == "error":
                rec["error"] = (data.get("error") or {}).get("type")
        except (ValueError, AttributeError, TypeError):
            rec["reply_unread"] = True
    write(rec)


def error(flow: http.HTTPFlow):
    # a reply cut off on the way, as when a run is stopped at its time cap: what was seen is kept
    rec = flow.metadata.pop("rec", None)
    if rec is None:
        return
    rec["cut"] = str(flow.error)[:120] if flow.error else True
    write(rec)
