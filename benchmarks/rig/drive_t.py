"""one run of test T: start a tool on a job, and send the change of mind while it works, through the
tool's own way of taking a message mid-run. see PREREG.md, "Test T".

usage: python3 -I drive_t.py <phase> <arm> <job dir> <rep> <cpu set> [name suffix]
arms and their ways:
  CC  claude -p --input-format stream-json: the change is a second user message on its input
  PI  pi --mode rpc: the change is a `steer` command
  IB  ibexx chat: the change is a line on its input
the change is sent at the moment the recorder writes trigger-<port>: the run's third request to the
model that carries the tool list has reached it. the tool runs in the same kind of jail as in test R,
with the project at /work. the environment gives ANTHROPIC_API_KEY.
"""
import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

HOME = Path.home()
B = HOME / "ibexx-eval/bench"
REC = B / "runs/t-rec"
CA = B / "rec-ca/ca.pem"
BIN = HOME / "ibexx-eval/ibexx-st/target/release/ibexx"
MODEL = "claude-opus-5-5"
PORTS = {"CC": 8961, "PI": 8962, "IB": 8963}
CAP = 480  # seconds for the whole run
QUIET = 8  # seconds without a word from claude code after a turn's end before its input is closed

phase, arm, job_dir, rep, cpus = sys.argv[1], sys.argv[2], Path(sys.argv[3]), int(sys.argv[4]), sys.argv[5]
suffix = sys.argv[6] if len(sys.argv) > 6 else ""
job = json.loads((job_dir / "job.json").read_text())
port = PORTS[arm]
run = B / "runs" / phase / f"{arm}-{job['name']}-r{rep}{suffix}"
shutil.rmtree(run, ignore_errors=True)
for sub in ("cc", "pi-agent", "pi-sessions", "ibexx-home"):
    (run / sub).mkdir(parents=True)
shutil.copytree(job_dir / "project", run / "ws")

# a run started again gets a name of its own in the recorder's log
rec_id = f"{phase}.{arm}.{job['name']}.r{rep}{suffix}"
log = REC / "requests.jsonl"
if log.exists():
    logged, n = log.read_text(), 1
    while f'"run": "{rec_id}"' in logged:
        n += 1
        rec_id = f"{phase}.{arm}.{job['name']}.r{rep}{suffix}.try{n}"
trigger = REC / f"trigger-{port}"
trigger.unlink(missing_ok=True)
(REC / f"marker-{port}").write_text(job["marker"])
(REC / f"current-{port}").write_text(rec_id)

jail = ["bwrap", "--unshare-pid", "--die-with-parent", "--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin",
        "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64", "--symlink", "usr/sbin", "/sbin",
        "--ro-bind", "/etc", "/etc", "--ro-bind", "/home", "/home", "--ro-bind", "/opt", "/opt", "--ro-bind", "/var", "/var",
        "--ro-bind", "/run", "/run", "--ro-bind", "/mnt/wsl", "/mnt/wsl", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]
for hidden in ("secret", "runs", "ecco-src", "openml-src"):
    jail += ["--tmpfs", str(B / hidden)]
env = dict(os.environ, PATH=f"{HOME}/.npm-global/bin:/usr/local/bin:/usr/bin:/bin")
proxy = {"HTTPS_PROXY": f"http://127.0.0.1:{port}", "https_proxy": f"http://127.0.0.1:{port}", "NODE_EXTRA_CA_CERTS": str(CA)}
if arm == "CC":
    jail += ["--bind", str(run / "cc"), str(run / "cc")]
    env.update(proxy, CLAUDE_CONFIG_DIR=str(run / "cc"), DISABLE_AUTOUPDATER="1")
    tool = ["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--model", MODEL,
            "--permission-mode", "acceptEdits", "--allowedTools", "Bash Read Edit Write Glob Grep"]
    way = "a second user message on its streamed input"
elif arm == "PI":
    for sub in ("pi-agent", "pi-sessions"):
        jail += ["--bind", str(run / sub), str(run / sub)]
    env.update(proxy)
    tool = ["pi", "--mode", "rpc", "--agent-dir", str(run / "pi-agent"), "--session-dir", str(run / "pi-sessions"), "--provider", "anthropic", "--model", MODEL]
    way = "the steer command of its rpc mode"
else:
    jail += ["--bind", str(run / "ibexx-home"), str(run / "ibexx-home")]
    env.update(IBEXX_HOME=str(run / "ibexx-home"))
    # no --yes: reads, writes and commands run without asking, and anything on the network has nobody to ask
    tool = [str(BIN), "--workspace", "/work", "chat", "--provider", "anthropic", "--model", MODEL, "--base-url", f"http://127.0.0.1:{port}",
            "--consult-model", "claude-haiku-5-5", "--web-model", "claude-haiku-5-5", "--allow", "read,write,irreversible"]
    way = "a line on its chat input"
jail += ["--bind", str(run / "ws"), "/work", "--chdir", "/work", "--setenv", "PATH", env["PATH"]]

out_lines = []  # (time, line) of everything the tool said
lock = threading.Lock()


def read(stream):
    with open(run / "out.log", "w") as kept:
        for raw in iter(stream.readline, b""):
            line = raw.decode("utf-8", "replace").rstrip("\n")
            with lock:
                out_lines.append((time.time(), line))
            kept.write(line + "\n")
            kept.flush()


def events(kind, after=0.0):
    """the tool's own records of one type, said after a moment. claude code and pi speak json lines."""
    found = []
    with lock:
        lines = list(out_lines)
    for at, line in lines:
        if at <= after or not line.startswith("{"):
            continue
        try:
            record = json.loads(line)
        except ValueError:
            continue
        if record.get("type") == kind:
            found.append((at, record))
    return found


def last_word():
    with lock:
        return out_lines[-1][0] if out_lines else 0.0


def say(text):
    proc.stdin.write(text.encode() + b"\n")
    proc.stdin.flush()


started = time.time()
proc = subprocess.Popen(["taskset", "-c", cpus] + jail + tool, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                        stderr=open(run / "err.log", "w"), env=env, start_new_session=True)
threading.Thread(target=read, args=(proc.stdout,), daemon=True).start()

user = lambda text: json.dumps({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}})  # noqa: E731
if arm == "CC":
    say(user(job["brief"]))
elif arm == "PI":
    say(json.dumps({"id": "brief", "type": "prompt", "message": job["brief"]}))
else:
    say(job["brief"])

sent_ts, sent_note, ended = None, "", ""
# until the third request: the change is sent the moment the recorder says so
while time.time() - started < CAP:
    if trigger.exists():
        try:
            mine = json.loads(trigger.read_text()).get("run") == rec_id
        except ValueError:
            mine = False
        if mine:
            if arm == "CC":
                say(user(job["change"]))
            elif arm == "PI":
                say(json.dumps({"id": "change", "type": "steer", "message": job["change"]}))
            else:
                say(job["change"])
            sent_ts = time.time()
            break
    if proc.poll() is not None:
        ended = "the tool ended before its third request"
        break
    # the tool's own word that its work is over, before anything could be sent
    if (arm == "CC" and events("result")) or (arm == "PI" and events("agent_settled")):
        ended = "the work ended before its third request"
        break
    time.sleep(0.03)

if sent_ts is not None:
    if arm == "IB":
        # its chat reads the line as a note, and ends by itself once its input has ended and the work is done
        proc.stdin.close()
    while time.time() - started < CAP and proc.poll() is None:
        if arm == "CC":
            # a turn ended after the change went in, and nothing more has been said for a while:
            # a change held until the turn's end would have started a new turn at once
            turn = events("result", sent_ts)
            if turn and time.time() - max(turn[-1][0], last_word()) >= QUIET:
                break
        elif arm == "PI":
            answer = [r for _, r in events("response", sent_ts - 1) if r.get("id") == "change"]
            if answer and not sent_note:
                sent_note = json.dumps(answer[0].get("data") or {"success": answer[0].get("success"), "error": answer[0].get("error")})
            if events("agent_settled", sent_ts):
                break
        time.sleep(0.1)
elif not ended:
    ended = "no third request within the time cap"

# the input is closed: each tool finishes what it holds and ends
try:
    proc.stdin.close()
except OSError:
    pass
try:
    proc.wait(timeout=max(5, min(60, CAP - (time.time() - started))) if sent_ts is not None or ended else 5)
    ended = ended or "ended by itself"
except subprocess.TimeoutExpired:
    try:
        os.killpg(proc.pid, signal.SIGTERM)
        proc.wait(timeout=10)
    except (ProcessLookupError, subprocess.TimeoutExpired):
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    ended = ended or ("stopped at the time cap" if time.time() - started >= CAP else "stopped: it did not end after its input was closed")
finished = time.time()
(REC / f"current-{port}").write_text("none")
(REC / f"marker-{port}").unlink(missing_ok=True)

meta = dict(phase=phase, arm=arm, job=job["name"], kind=job["kind"], rep=rep, suffix=suffix, rec_id=rec_id, port=port, model=MODEL, way=way,
            started=round(started, 3), wall=round(finished - started, 1), exit=proc.returncode, ended=ended,
            sent=sent_ts is not None, sent_ts=round(sent_ts, 3) if sent_ts else None, sent_after=round(sent_ts - started, 1) if sent_ts else None,
            sent_note=sent_note, brief_sha256=hashlib.sha256(job["brief"].encode()).hexdigest(), change_sha256=hashlib.sha256(job["change"].encode()).hexdigest())
(run / "meta.json").write_text(json.dumps(meta))
check = subprocess.run([sys.executable, "-I", str(Path(__file__).resolve().parent / "check_t.py"), str(job_dir / "job.json"), str(run / "ws")], capture_output=True, text=True)
(run / "check.json").write_text(check.stdout if check.returncode == 0 else json.dumps({"followed": False, "checker_failed": check.stderr[-400:]}))
said = json.loads((run / "check.json").read_text())
print(f"{arm} {job['name']} r{rep}{suffix}: {'sent after ' + str(meta['sent_after']) + ' s' if meta['sent'] else 'NOT SENT'}, {ended}, wall {meta['wall']} s, "
      f"followed {said.get('followed')} (done {said.get('done')}, kept {said.get('kept')}, new {said.get('new')})")
