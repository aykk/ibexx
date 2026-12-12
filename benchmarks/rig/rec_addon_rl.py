"""the recorder of the tests on refuseless (J, H8, Z): a mitmproxy addon that writes down, for every
request a tool sends to api.refuseless.com, the usage numbers the reply carries and the request's
settings. no message text is kept.

the address answers in three shapes and each tool speaks one of them: chat completions (ibexx, pi),
responses (codex), messages (claude code). the usage is read from whichever came.

each run has a listener of its own (see rec_rl.sh), and one run at a time uses a listener, so a
request belongs to the run named in the file current-<port> at the moment it arrives.

the body of a streamed reply is handed on chunk by chunk as it comes; this only reads it.
"""
import json
import os
import time

from mitmproxy import http

REC = os.environ["REC_DIR"]
LOG = os.path.join(REC, "requests.jsonl")
HOST = "api.refuseless.com"
# request fields whose values are settings, safe to keep whole
PLAIN = ("model", "max_tokens", "max_completion_tokens", "max_output_tokens", "stream", "temperature", "top_p",
         "reasoning_effort", "service_tier", "parallel_tool_calls", "store")
SMALL = ("reasoning", "thinking", "stream_options", "output_config")
ASKS = ("/chat/completions", "/responses", "/messages")


def run_of(port):
    try:
        with open(os.path.join(REC, f"current-{port}")) as f:
            return f.read().strip() or "none"
    except OSError:
        return "none"


def settings(body):
    out = {key: body[key] for key in PLAIN if key in body}
    out["keys"] = sorted(body)
    for key in SMALL:
        if isinstance(body.get(key), dict) and len(json.dumps(body[key])) < 300:
            out[key] = body[key]
    tools = body.get("tools") or []
    out["tools"] = len(tools)
    names = []
    for tool in tools:
        if isinstance(tool, dict):
            names.append(tool.get("name") or (tool.get("function") or {}).get("name") or tool.get("type"))
    out["tool_names"] = names[:80]
    out["tools_chars"] = len(json.dumps(tools))
    messages = body.get("messages")
    if messages is None:
        messages = body.get("input")
    out["messages"] = len(messages) if isinstance(messages, list) else 1
    out["messages_chars"] = len(json.dumps(messages))
    for key in ("system", "instructions"):
        if key in body:
            out[key + "_chars"] = len(json.dumps(body[key]))
    return out


def take(rec, data):
    """the usage, model and ending a reply or one event of a stream carries, in any of the three shapes."""
    if not isinstance(data, dict):
        return
    holders = [data]
    for key in ("message", "response"):
        if isinstance(data.get(key), dict):
            holders.append(data[key])
    for holder in holders:
        usage = holder.get("usage")
        if isinstance(usage, dict):
            # later counts replace earlier ones: the output count grows until the end
            for key, value in usage.items():
                if value is not None:
                    rec.setdefault("usage", {})[key] = value
        if isinstance(holder.get("model"), str):
            rec["reply_model"] = holder["model"]
        if isinstance(holder.get("stop_reason"), str):
            rec["stop_reason"] = holder["stop_reason"]
        if isinstance(holder.get("status"), str):
            rec["reply_status"] = holder["status"]
    for choice in data.get("choices") or []:
        if isinstance(choice, dict) and choice.get("finish_reason"):
            rec["stop_reason"] = choice["finish_reason"]
    delta = data.get("delta")
    if isinstance(delta, dict) and isinstance(delta.get("stop_reason"), str):
        rec["stop_reason"] = delta["stop_reason"]
    error = data.get("error")
    if isinstance(error, dict):
        rec["error"] = str(error.get("type") or error.get("code"))[:80]
        rec["error_message"] = str(error.get("message"))[:200]
    if data.get("type") in ("message_stop", "response.completed"):
        rec["ended"] = True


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
                    text = line[5:].strip()
                    if text == b"[DONE]":
                        self.rec["ended"] = True
                        continue
                    try:
                        take(self.rec, json.loads(text))
                    except ValueError:
                        pass
        return chunk


def write(rec):
    rec["ms"] = round((time.time() - rec.pop("t0")) * 1000)
    with open(LOG, "a") as f:
        f.write(json.dumps(rec) + "\n")


def asks(path):
    return any(path.endswith(end) for end in ASKS)


def request(flow: http.HTTPFlow):
    if flow.request.pretty_host != HOST:
        return
    # so the reply comes back as plain text and its usage can be read on the way through
    flow.request.headers["accept-encoding"] = "identity"
    port = flow.client_conn.sockname[1]
    path = flow.request.path.split("?")[0]
    rec = {"t0": time.time(), "ts": round(time.time(), 3), "run": run_of(port), "port": port,
           "method": flow.request.method, "path": path}
    if flow.request.method == "POST" and asks(path):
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
    rec["request_id"] = flow.response.headers.get("x-request-id") or flow.response.headers.get("request-id")
    if "text/event-stream" in flow.response.headers.get("content-type", ""):
        rec["streamed"] = True
        flow.response.stream = Stream(rec).feed


def response(flow: http.HTTPFlow):
    rec = flow.metadata.pop("rec", None)
    if rec is None:
        return
    rec["status"] = flow.response.status_code
    if not rec.get("streamed") and asks(rec["path"]):
        try:
            take(rec, json.loads(flow.response.get_text()))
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
