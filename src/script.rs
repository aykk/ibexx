//! The `script` tool: the agent writes a short Python script that calls
//! Ibexx's tools, and only what the script prints comes back. Several
//! look-ups and their sifting then take one turn instead of one turn each.
//!
//! The script reaches the tools through a server on this machine's own
//! address that lives as long as the script, with a token made for that one
//! run. Every call it makes goes through the agent's own path: the
//! allowance, the person's hooks, the gate, the log and the save point, as a
//! call the agent made itself would. The script is itself code that can do
//! anything Python can, so its own effect is that of a shell command, and
//! it runs in the run's OS sandbox when there is one.

use crate::effects::Effect;
use crate::tools::{run_agent_sh, Tool, ToolCtx};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

/// How long a script may run when it does not say.
const DEFAULT_SECS: u64 = 120;
/// The most calls one script may make.
const MAX_CALLS: usize = 200;
/// The largest request body the server reads.
const MAX_BODY: usize = 4 * 1024 * 1024;

/// What every script starts with: `tools.<name>(**args)` calls a tool and
/// returns its text, and raises `ToolError` when the call failed or was declined.
const PRELUDE: &str = r#"
import json as _json, os as _os, urllib.request as _request

class ToolError(Exception):
    pass

class _Tools:
    def __getattr__(self, name):
        def call(**args):
            body = _json.dumps({"name": name, "args": args}).encode()
            req = _request.Request(_os.environ["IBEXX_API"], data=body, headers={
                "Authorization": "Bearer " + _os.environ["IBEXX_TOKEN"],
                "Content-Type": "application/json"})
            with _request.urlopen(req, timeout=3600) as reply:
                out = _json.loads(reply.read().decode())
            if not out["ok"]:
                raise ToolError(out["content"])
            return out["content"]
        return call

tools = _Tools()
del _Tools
"#;

/// The tool as the model sees it. The agent runs it itself, so that the
/// calls a script makes take the agent's own path.
pub struct ScriptTool;

impl Tool for ScriptTool {
    fn name(&self) -> &str {
        "script"
    }
    fn description(&self) -> &str {
        "Run a short Python 3 script that calls your other tools, and get back only what it prints. Use it to do several look-ups and sift them in one step, instead of one call at a time: for example, search for a name, read each file found, and print only the lines that matter. In the script, `tools.<tool name>(argument=value, ...)` calls a tool and returns its text, for example `tools.search(pattern=\"def load\")` or `tools.read_file(path=\"src/app.py\")`; a call that fails or is declined raises `ToolError`. Each call is allowed or asked about as if you made it yourself. Print what you want to see; nothing else comes back."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "code": {"type": "string", "description": "The Python 3 script."},
                "timeout_secs": {"type": "integer", "minimum": 1, "description": "How long it may run. Defaults to 120."}
            },
            "required": ["code"]
        })
    }
    /// a script can do whatever Python can, so it is asked about as a shell command is
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Irreversible
    }
    fn run(&self, _ctx: &ToolCtx, _args: &Value) -> Result<String> {
        bail!("the script tool runs only inside an agent, which takes its calls")
    }
}

/// The Python found on this machine, if any: `python3`, else `python`, as
/// long as it says it is Python 3. On Windows `python3` can be a stub that
/// only offers to install it.
pub fn python() -> Option<&'static str> {
    static FOUND: OnceLock<Option<&'static str>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        ["python3", "python"].into_iter().find(|name| {
            let mut command = Command::new(name);
            command
                .arg("--version")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            crate::tools::windowless(&mut command)
                .output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| {
                    let said = format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    said.trim_start().starts_with("Python 3")
                })
                .unwrap_or(false)
        })
    })
}

/// A token nobody else can guess, made for one run.
fn token() -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.update(nanos.to_le_bytes());
    // the address of a fresh allocation adds what the clock does not
    let here = Box::new(0u8);
    hasher.update((&*here as *const u8 as usize).to_le_bytes());
    // the operating system's own randomness, through the hash map's seed
    let seed = std::collections::hash_map::RandomState::new();
    hasher.update(std::hash::BuildHasher::hash_one(&seed, nanos).to_le_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Run `code`, sending each tool call it makes to `call`, which answers
/// whether it went well and with what text. What the script printed, or
/// why it failed.
pub fn run(
    ctx: &ToolCtx,
    args: &Value,
    call: &(dyn Fn(&str, Value) -> (bool, String) + Sync),
) -> Result<String> {
    let code = args
        .get("code")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing string argument `code`"))?;
    let Some(python) = python() else {
        bail!("the script tool needs Python 3, as `python3` or `python`, and neither was found");
    };
    let timeout = Duration::from_secs(
        args.get("timeout_secs")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_SECS),
    );
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let address = format!("http://{}/call", listener.local_addr()?);
    let token = token();
    let over = AtomicBool::new(false);
    let calls = AtomicUsize::new(0);
    // the script goes in by the environment: a file in the temporary folder
    // would not be seen inside the sandbox, which has a /tmp of its own
    let script = format!("{PRELUDE}\n{code}\n");
    let starter = format!(
        "{python} -c \"import os; exec(compile(os.environ['IBEXX_SCRIPT'], 'script', 'exec'))\""
    );
    let envs = [
        ("IBEXX_API", address.as_str()),
        ("IBEXX_TOKEN", token.as_str()),
        ("IBEXX_SCRIPT", script.as_str()),
        ("PYTHONIOENCODING", "utf-8"),
    ];
    let out = thread::scope(|scope| {
        scope.spawn(|| serve(&listener, &token, &over, &calls, call));
        let out = run_agent_sh(
            &ctx.workspace,
            &starter,
            timeout,
            ctx.sandbox.as_ref(),
            &envs,
            ctx.stop.as_deref(),
        );
        over.store(true, Ordering::SeqCst);
        out
    })?;
    let mut text = out.combined();
    if let Some(why) = out.over_memory_words() {
        bail!("{why}. What the script had printed:\n{text}");
    }
    if out.timed_out {
        bail!(
            "the script ran longer than {} seconds. What it had printed:\n{text}",
            timeout.as_secs()
        );
    }
    if out.code != Some(0) {
        let code = out
            .code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_string());
        bail!("the script ended with status {code}:\n{text}");
    }
    if text.trim().is_empty() {
        text = "(the script printed nothing)".to_string();
    }
    Ok(text)
}

/// Take the script's calls until it is over. One at a time: a script waits
/// for each answer before it goes on.
fn serve(
    listener: &TcpListener,
    token: &str,
    over: &AtomicBool,
    calls: &AtomicUsize,
    call: &(dyn Fn(&str, Value) -> (bool, String) + Sync),
) {
    while !over.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = answer(stream, token, calls, call);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn answer(
    stream: TcpStream,
    token: &str,
    calls: &AtomicUsize,
    call: &(dyn Fn(&str, Value) -> (bool, String) + Sync),
) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut length = 0usize;
    let mut authorized = false;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if !line.starts_with("POST ") {
        return reply(stream, 405, &json!({"ok": false, "content": "only POST"}));
    }
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.parse().unwrap_or(0),
                "authorization" => authorized = value == format!("Bearer {token}"),
                _ => {}
            }
        }
    }
    // only the script holds the token: anything else on this machine is turned away. what it
    // sent is read first: closed with it unread, the connection was reset, and the caller saw
    // that in place of the answer
    if !authorized {
        let _ = std::io::copy(
            &mut (&mut reader).take(length.min(MAX_BODY) as u64),
            &mut std::io::sink(),
        );
        return reply(stream, 403, &json!({"ok": false, "content": "wrong token"}));
    }
    if length > MAX_BODY {
        return reply(
            stream,
            413,
            &json!({"ok": false, "content": "request too large"}),
        );
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let request: Value = serde_json::from_slice(&body)?;
    let name = request.get("name").and_then(Value::as_str).unwrap_or("");
    let args = request.get("args").cloned().unwrap_or_else(|| json!({}));
    let (ok, content) = if name == "script" {
        (false, "A script cannot start another script.".to_string())
    } else if calls.fetch_add(1, Ordering::SeqCst) >= MAX_CALLS {
        (
            false,
            format!("A script may make at most {MAX_CALLS} calls."),
        )
    } else {
        call(name, args)
    };
    reply(stream, 200, &json!({"ok": ok, "content": content}))
}

fn reply(mut stream: TcpStream, status: u16, body: &Value) -> Result<()> {
    let body = body.to_string();
    let words = match status {
        200 => "OK",
        403 => "Forbidden",
        405 => "Method Not Allowed",
        _ => "Payload Too Large",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {words}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()?;
    Ok(())
}
