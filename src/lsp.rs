//! Problems a language server finds after an edit: the edit tool's answer
//! says which ones the edit brought, so the agent mends them at once instead
//! of finding them several steps later when a build fails.
//!
//! One server runs for each folder and language, started the first time a
//! file of that language is changed: rust-analyzer, pyright, the TypeScript
//! server, gopls or clangd, whichever is on the PATH. With none there, edits
//! say nothing more than before. It is asked for with `"diagnostics": true`
//! in the settings file: what the extra lines do to the agent's work is not
//! measured yet.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// How long the first look at a file, and the look after a change, may take
/// before the edit is answered without one.
const WAIT: Duration = Duration::from_secs(4);
/// How long a server may take to start before it is given up on.
const START: Duration = Duration::from_secs(15);
/// Problems listed under an edit; the rest are counted.
const SHOWN: usize = 8;

/// The servers this machine has, by the file extensions they are for.
const KNOWN: &[(&[&str], &str, &str)] = &[
    (&["rs"], "rust-analyzer", "rust-analyzer"),
    (&["py"], "pyright-langserver", "pyright-langserver --stdio"),
    (
        &["ts", "tsx", "js", "jsx", "mjs", "cjs"],
        "typescript-language-server",
        "typescript-language-server --stdio",
    ),
    (&["go"], "gopls", "gopls"),
    (&["c", "h", "cc", "cpp", "hpp", "cxx"], "clangd", "clangd"),
];

/// What a language server reported of one line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Problem {
    /// counted from one
    pub line: u64,
    /// 1 error, 2 warning, 3 information, 4 hint
    pub severity: u64,
    pub message: String,
}

/// The language servers of a run, started as files of each language are
/// changed, and kept between edits.
pub struct Lsp {
    /// the command for each file extension
    commands: HashMap<String, String>,
    servers: Mutex<Running>,
}

/// The server of each folder and file extension; None for one that would not start.
type Running = HashMap<(PathBuf, String), Option<Arc<Server>>>;

impl std::fmt::Debug for Lsp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lsp")
            .field("commands", &self.commands)
            .finish()
    }
}

/// The servers found on this machine's PATH, one set for the whole program,
/// so a server started for one message is still there for the next.
pub fn shared() -> Arc<Lsp> {
    SHARED.get_or_init(|| Arc::new(Lsp::found())).clone()
}
static SHARED: OnceLock<Arc<Lsp>> = OnceLock::new();

/// End every server this program started through [`shared`].
pub fn end_all() {
    if let Some(lsp) = SHARED.get() {
        lsp.end();
    }
}

fn on_path(program: &str) -> bool {
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|ext| format!("{program}.{ext}"))
            .collect()
    } else {
        vec![program.to_string()]
    };
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| names.iter().any(|name| dir.join(name).is_file()))
    })
}

impl Lsp {
    /// The servers on this machine's PATH.
    pub fn found() -> Lsp {
        let mut commands = HashMap::new();
        for (exts, program, command) in KNOWN {
            if on_path(program) {
                for ext in *exts {
                    commands.insert(ext.to_string(), command.to_string());
                }
            }
        }
        Lsp {
            commands,
            servers: Mutex::default(),
        }
    }

    /// These servers and no others: a command for each file extension.
    pub fn with(commands: &[(&str, &str)]) -> Lsp {
        Lsp {
            commands: commands
                .iter()
                .map(|(ext, command)| (ext.to_string(), command.to_string()))
                .collect(),
            servers: Mutex::default(),
        }
    }

    fn end(&self) {
        for server in self
            .servers
            .lock()
            .expect("servers lock")
            .drain()
            .filter_map(|(_, s)| s)
        {
            server.end();
        }
    }

    /// What the edit of `path` from `before` to `after` brought, as lines
    /// for the edit's answer. None when no server is there for the file,
    /// when it did not answer in time, or when the edit brought nothing.
    pub fn problems_after(
        &self,
        workspace: &Path,
        path: &Path,
        before: Option<&str>,
        after: &str,
    ) -> Option<String> {
        let ext = path.extension()?.to_string_lossy().to_lowercase();
        let command = self.commands.get(&ext)?.clone();
        let server = {
            let mut servers = self.servers.lock().expect("servers lock");
            servers
                .entry((workspace.to_path_buf(), ext.clone()))
                // one that would not start is not tried again at every edit
                .or_insert_with(|| Server::start(&command, workspace).ok())
                .clone()?
        };
        let brought = server.brought(path, &ext, before, after).ok()?;
        say(&brought)
    }
}

/// The lines for an edit's answer: errors and warnings the edit brought.
fn say(brought: &[Problem]) -> Option<String> {
    let mut listed: Vec<&Problem> = brought.iter().filter(|p| p.severity <= 2).collect();
    if listed.is_empty() {
        return None;
    }
    listed.sort_by_key(|p| (p.severity, p.line));
    let mut text = String::from("The language server finds this edit brought:");
    for problem in listed.iter().take(SHOWN) {
        let kind = if problem.severity == 1 {
            "error"
        } else {
            "warning"
        };
        text.push_str(&format!(
            "\n  line {}: {kind}: {}",
            problem.line, problem.message
        ));
    }
    if listed.len() > SHOWN {
        text.push_str(&format!("\n  and {} more", listed.len() - SHOWN));
    }
    Some(text)
}

/// What a server has said of each file, and its answers to requests.
#[derive(Default)]
struct Heard {
    /// for each file: how many times problems were reported, and the last ones
    problems: HashMap<String, (u64, Vec<Problem>)>,
    answers: HashMap<u64, Value>,
    /// the version each open file is at
    open: HashMap<String, i64>,
    gone: bool,
}

struct Server {
    child: Mutex<Child>,
    input: Mutex<ChildStdin>,
    heard: Arc<(Mutex<Heard>, Condvar)>,
    next: AtomicU64,
}

fn send(input: &mut ChildStdin, message: &Value) -> Result<()> {
    let body = message.to_string();
    write!(input, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    input.flush()?;
    Ok(())
}

fn uri_of(path: &Path) -> Result<String> {
    url::Url::from_file_path(path)
        .map(|url| url.to_string())
        .map_err(|_| anyhow!("{} is not a path a server can be told", path.display()))
}

fn language_of(ext: &str) -> &'static str {
    match ext {
        "rs" => "rust",
        "py" => "python",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "jsx" => "javascriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "go" => "go",
        "c" | "h" => "c",
        _ => "cpp",
    }
}

impl Server {
    fn start(command: &str, workspace: &Path) -> Result<Arc<Server>> {
        let mut starting = Command::new(crate::tools::shell());
        // a server runs in the project folder, among files the agent writes
        crate::tools::without_keys(&mut starting);
        let mut child = crate::tools::windowless(&mut starting)
            .arg("-c")
            .arg(command)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("starting the language server `{command}`"))?;
        let input = child.stdin.take().expect("stdin is piped");
        let output = child.stdout.take().expect("stdout is piped");
        let heard: Arc<(Mutex<Heard>, Condvar)> = Arc::default();
        let server = Arc::new(Server {
            child: Mutex::new(child),
            input: Mutex::new(input),
            heard: heard.clone(),
            next: AtomicU64::new(1),
        });
        // what the server says is read on a thread of its own, and a request
        // it makes of the client is answered at once: one left unanswered can
        // hold the server up
        let answering = Arc::downgrade(&server);
        thread::spawn(move || {
            let mut reader = BufReader::new(output);
            while let Ok(message) = read_message(&mut reader) {
                let (lock, ready) = &*heard;
                if let (Some(id), Some(_)) = (message.get("id"), message.get("method")) {
                    if let Some(server) = answering.upgrade() {
                        let reply = json!({"jsonrpc": "2.0", "id": id, "result": null});
                        let _ = send(&mut server.input.lock().expect("input lock"), &reply);
                    }
                    continue;
                }
                let mut state = lock.lock().expect("heard lock");
                if let Some(id) = message.get("id").and_then(Value::as_u64) {
                    state.answers.insert(id, message);
                } else if message.get("method").and_then(Value::as_str)
                    == Some("textDocument/publishDiagnostics")
                {
                    let params = &message["params"];
                    let uri = params["uri"].as_str().unwrap_or_default().to_string();
                    let problems = params["diagnostics"]
                        .as_array()
                        .map(|list| list.iter().filter_map(problem_of).collect())
                        .unwrap_or_default();
                    let entry = state.problems.entry(uri).or_default();
                    entry.0 += 1;
                    entry.1 = problems;
                }
                ready.notify_all();
            }
            let (lock, ready) = &*heard;
            lock.lock().expect("heard lock").gone = true;
            ready.notify_all();
        });
        let root = uri_of(workspace)?;
        let id = server.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": root,
                "workspaceFolders": [{"uri": root, "name": "workspace"}],
                "capabilities": {"textDocument": {"publishDiagnostics": {}}},
            }),
        )?;
        server.answer(id, START)?;
        server.notify("initialized", json!({}))?;
        Ok(server)
    }

    fn request(&self, method: &str, params: Value) -> Result<u64> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        send(&mut self.input.lock().expect("input lock"), &message)?;
        Ok(id)
    }

    fn notify(&self, method: &str, params: Value) -> Result<()> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        send(&mut self.input.lock().expect("input lock"), &message)
    }

    fn answer(&self, id: u64, within: Duration) -> Result<Value> {
        let (lock, ready) = &*self.heard;
        let until = Instant::now() + within;
        let mut state = lock.lock().expect("heard lock");
        loop {
            if let Some(answer) = state.answers.remove(&id) {
                return Ok(answer);
            }
            let left = until.saturating_duration_since(Instant::now());
            if state.gone || left.is_zero() {
                bail!("the language server did not answer");
            }
            state = ready.wait_timeout(state, left).expect("heard lock").0;
        }
    }

    /// The problems of a file once the server has reported them more than
    /// `seen` times; None when it did not within the wait.
    fn reported_after(&self, uri: &str, seen: u64) -> Option<Vec<Problem>> {
        let (lock, ready) = &*self.heard;
        let until = Instant::now() + WAIT;
        let mut state = lock.lock().expect("heard lock");
        loop {
            if let Some((count, problems)) = state.problems.get(uri) {
                if *count > seen {
                    return Some(problems.clone());
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            if state.gone || left.is_zero() {
                return None;
            }
            state = ready.wait_timeout(state, left).expect("heard lock").0;
        }
    }

    fn seen(&self, uri: &str) -> (u64, Vec<Problem>, Option<i64>) {
        let state = self.heard.0.lock().expect("heard lock");
        let (count, problems) = state.problems.get(uri).cloned().unwrap_or_default();
        (count, problems, state.open.get(uri).copied())
    }

    /// What changing `path` to `after` brought that was not there before.
    fn brought(
        &self,
        path: &Path,
        ext: &str,
        before: Option<&str>,
        after: &str,
    ) -> Result<Vec<Problem>> {
        let uri = uri_of(path)?;
        let (mut count, mut earlier, open) = self.seen(&uri);
        let version = match open {
            Some(version) => version,
            None => {
                // first seen as it was, so what it already had is not laid on this edit
                let text = before.unwrap_or("");
                self.notify(
                    "textDocument/didOpen",
                    json!({"textDocument": {"uri": uri, "languageId": language_of(ext), "version": 1, "text": text}}),
                )?;
                self.heard
                    .0
                    .lock()
                    .expect("heard lock")
                    .open
                    .insert(uri.clone(), 1);
                if let Some(problems) = self.reported_after(&uri, count) {
                    earlier = problems;
                }
                count = self.seen(&uri).0;
                1
            }
        };
        let next = version + 1;
        self.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri, "version": next}, "contentChanges": [{"text": after}]}),
        )?;
        self.heard
            .0
            .lock()
            .expect("heard lock")
            .open
            .insert(uri.clone(), next);
        let now = self
            .reported_after(&uri, count)
            .ok_or_else(|| anyhow!("the language server said nothing in time"))?;
        // what is there now and was not before; a problem that only moved is not new
        let mut left: HashMap<(u64, String), usize> = HashMap::new();
        for problem in earlier {
            *left.entry((problem.severity, problem.message)).or_default() += 1;
        }
        Ok(now
            .into_iter()
            .filter(
                |problem| match left.get_mut(&(problem.severity, problem.message.clone())) {
                    Some(n) if *n > 0 => {
                        *n -= 1;
                        false
                    }
                    _ => true,
                },
            )
            .collect())
    }

    fn end(&self) {
        let _ = self.request("shutdown", Value::Null);
        let _ = self.notify("exit", Value::Null);
        let _ = self.child.lock().expect("child lock").kill();
    }
}

fn problem_of(diagnostic: &Value) -> Option<Problem> {
    Some(Problem {
        line: diagnostic["range"]["start"]["line"].as_u64()? + 1,
        severity: diagnostic["severity"].as_u64().unwrap_or(1),
        message: diagnostic["message"]
            .as_str()?
            .lines()
            .next()?
            .trim()
            .to_string(),
    })
}

/// One message as the protocol frames it: headers, a blank line, and as
/// many bytes of JSON as the length header says.
fn read_message(reader: &mut impl BufRead) -> Result<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            bail!("the language server closed its output");
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let length = length.context("a message without a length")?;
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}
