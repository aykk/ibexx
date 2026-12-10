//! Outside tool servers: a client for the Model Context Protocol, over stdio
//! or over HTTP.
//!
//! A server is a command Ibexx starts, one JSON message per line on its
//! standard input and output; or an address, `http://` or `https://`, that
//! takes each message as a POST and answers with JSON or a stream of events
//! (the protocol's streamable HTTP). It lists tools and runs them when asked.
//! Each of its tools becomes an Ibexx tool, so calls go through the same
//! gate, log and allowance as the built-in ones.
//!
//! Two generations of the protocol are in use. Revision 2026-07-28 has no
//! session: every request names its protocol version. Revisions up to
//! 2025-11-25 open a session with `initialize`. This client asks the newer
//! way first and falls back to the older one, as the newer revision says to.

use crate::effects::Effect;
use crate::tools::{Image, Returned, Tool, ToolCtx, MAX_IMAGE_BYTES};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
/// How long an older server gets to answer, or ignore, the newer greeting.
const PROBE_WAIT: Duration = Duration::from_secs(5);
const CALL_WAIT: Duration = Duration::from_secs(120);
/// A server that keeps handing out "next page" forever is cut off here.
const MAX_PAGES: usize = 100;

fn client_info() -> Value {
    json!({"name": "ibexx", "version": env!("CARGO_PKG_VERSION")})
}

/// What every request must carry in the newer protocol.
fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientInfo": client_info(),
        "io.modelcontextprotocol/clientCapabilities": {},
    })
}

fn lists(versions: &Value, wanted: &str) -> bool {
    versions
        .as_array()
        .is_some_and(|all| all.iter().any(|v| v.as_str() == Some(wanted)))
}

/// How messages reach a server and its answers come back.
trait Talk: Send {
    /// Send a request and wait for its answer. The outer error is the
    /// connection failing; the inner one is the server answering with an error.
    fn request(
        &mut self,
        method: &str,
        params: Value,
        wait: Duration,
    ) -> Result<Result<Value, Value>>;
    /// Send a notification, which has no answer.
    fn send(&mut self, message: &Value) -> Result<()>;
}

/// The answer a client gives a request a server makes of it: a ping gets its
/// answer; this client offers nothing else, and says so.
fn reply_to(asked: &str, their_id: &Value) -> Value {
    if asked == "ping" {
        json!({"jsonrpc": "2.0", "id": their_id, "result": {}})
    } else {
        json!({"jsonrpc": "2.0", "id": their_id, "error": {
            "code": -32601,
            "message": format!("{asked} is not supported by this client"),
        }})
    }
}

struct Wire {
    child: Child,
    /// the server and whatever it started, such as a browser
    tree: Option<crate::tools::tree::Tree>,
    /// `None` once closed, which is how the server is told to stop.
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
}

/// A server stops with its wire: one that never finished greeting was left
/// running before, and one that did took only its shell down with it, so
/// a browser it had opened ran on.
impl Drop for Wire {
    fn drop(&mut self) {
        // Closing its input is how a server is asked to stop.
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut ended = false;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                ended = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        if let Some(tree) = &self.tree {
            // on Windows the job holds what it left; elsewhere a shell that
            // ended may have handed its number on, so it is left alone
            if cfg!(windows) || !ended {
                tree.kill();
            }
        }
        if !ended {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Talk for Wire {
    fn send(&mut self, message: &Value) -> Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| anyhow!("the server was already stopped"))?;
        let mut line = message.to_string();
        line.push('\n');
        stdin.write_all(line.as_bytes())?;
        stdin.flush()?;
        Ok(())
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        wait: Duration,
    ) -> Result<Result<Value, Value>> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(left) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => {
                    bail!("no answer to `{method}` within {} seconds", wait.as_secs())
                }
                Err(RecvTimeoutError::Disconnected) => {
                    bail!("the server stopped before answering `{method}`")
                }
            };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(asked) = message.get("method").and_then(Value::as_str) {
                // An older server may ask the client things. This client
                // offers none of them, and says so; a ping gets its answer.
                if let Some(their_id) = message.get("id") {
                    let reply = reply_to(asked, their_id);
                    self.send(&reply)?;
                }
                continue;
            }
            // An answer to something else, such as a greeting that timed out.
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                return Ok(Err(error.clone()));
            }
            return Ok(Ok(message.get("result").cloned().unwrap_or(Value::Null)));
        }
    }
}

/// Find out which protocol a server speaks. True for the newer one.
fn greet(talk: &mut dyn Talk) -> Result<bool> {
    {
        match talk.request("server/discover", json!({"_meta": meta()}), PROBE_WAIT) {
            Ok(Ok(result)) => {
                if lists(&result["supportedVersions"], MODERN) {
                    return Ok(true);
                }
                bail!(
                    "the server speaks protocol versions {}, and this client speaks {MODERN} and {LEGACY}",
                    result["supportedVersions"]
                );
            }
            Ok(Err(error)) if lists(&error["data"]["supported"], MODERN) => return Ok(true),
            // Any other error, or silence: an older server.
            _ => {}
        }
        let params = json!({
            "protocolVersion": LEGACY,
            "capabilities": {},
            "clientInfo": client_info(),
        });
        // Whatever older version the server answers with is taken. Listing
        // and calling tools is assumed to look the same in all of them; that
        // was not checked against every older revision.
        talk.request("initialize", params, CALL_WAIT)?
            .map_err(|error| anyhow!("the server refused to start a session: {error}"))?;
        talk.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        Ok(false)
    }
}

/// Headers sent with every request to a server at an address: a token, most
/// often.
pub type Headers = Vec<(String, String)>;

/// Headers this client sets itself, which a person's own may not replace.
const OWN_HEADERS: [&str; 8] = [
    "content-type",
    "accept",
    "mcp-session-id",
    "mcp-protocol-version",
    "host",
    "content-length",
    "connection",
    "transfer-encoding",
];

/// Fill each `${NAME}` in a header's value from the environment, so that a
/// token is named in the settings file and kept out of it. Hands back the
/// value and the variables it read. A variable that is not set is an error:
/// a request with an empty token would only be refused further on.
pub fn fill(value: &str, look: &dyn Fn(&str) -> Option<String>) -> Result<(String, Vec<String>)> {
    let mut filled = String::new();
    let mut read = Vec::new();
    let mut rest = value;
    while let Some(at) = rest.find("${") {
        filled.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some(end) = after.find('}') else {
            bail!("`${{` is not closed with `}}`");
        };
        let name = &after[..end];
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            bail!("`${{{name}}}` does not name an environment variable");
        }
        let Some(found) = look(name).filter(|found| !found.is_empty()) else {
            bail!("the environment variable {name} is not set");
        };
        filled.push_str(&found);
        read.push(name.to_string());
        rest = &after[end + 1..];
    }
    filled.push_str(rest);
    Ok((filled, read))
}

/// The headers for the server `name`: what the settings file's `mcp_headers`
/// gives it, then what was given this time, each as `name=Header: value`,
/// which replaces a header of the same name. `${NAME}` is filled in from
/// the environment, and each variable read is kept from the agent's own
/// commands from then on, as a provider's key is.
pub fn headers_for(
    name: &str,
    kept: &BTreeMap<String, BTreeMap<String, String>>,
    given: &[String],
    look: &dyn Fn(&str) -> Option<String>,
) -> Result<Headers> {
    let mut wanted: Vec<(String, String)> = kept
        .get(name)
        .map(|headers| {
            headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    for spec in given {
        let (server, header) = spec
            .split_once('=')
            .ok_or_else(|| anyhow!("--mcp-header takes name=Header: value, got `{spec}`"))?;
        if server.trim() != name {
            continue;
        }
        let (header, value) = header
            .split_once(':')
            .ok_or_else(|| anyhow!("--mcp-header takes name=Header: value, got `{spec}`"))?;
        wanted.retain(|(known, _)| !known.eq_ignore_ascii_case(header.trim()));
        wanted.push((header.trim().to_string(), value.trim().to_string()));
    }
    let mut headers = Headers::new();
    for (header, value) in wanted {
        let header = header.trim().to_string();
        if header.is_empty()
            || !header
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            bail!("`{header}` is not a header's name, for the tool server `{name}`");
        }
        if OWN_HEADERS
            .iter()
            .any(|own| own.eq_ignore_ascii_case(&header))
        {
            bail!("the header {header} is set by Ibexx itself, for the tool server `{name}`");
        }
        // the value is never put in an error: it may hold the token itself
        let (value, read) = fill(&value, look)
            .with_context(|| format!("in the header {header} for the tool server `{name}`"))?;
        // what a request can carry: a tab, a space and the plain characters.
        // anything else the http library refuses, and its refusal quotes the
        // whole line, token and all. a no-break space pasted behind a token
        // is enough, so it is said here, by the header's name only
        if value
            .chars()
            .any(|c| c != '\t' && !(' '..='~').contains(&c))
        {
            bail!("the header {header} for the tool server `{name}` holds a line break or a character a header cannot carry, such as a space that is not a plain one");
        }
        for var in read {
            crate::tools::hide_key_var(&var);
        }
        headers.push((header, value));
    }
    Ok(headers)
}

/// Whether an address has a name or a password written into it.
fn holds_a_login(address: &str) -> bool {
    url::Url::parse(address).is_ok_and(|url| !url.username().is_empty() || url.password().is_some())
}

/// An address as it may be shown: without a login written into it, and
/// without what follows a `?`, where a token is often put.
fn shown(address: &str) -> String {
    match url::Url::parse(address) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => "an address that does not read".to_string(),
    }
}

/// Whether `address` is on this machine: only there may headers go over
/// plain `http://`, where anyone on the way could read them.
fn on_this_machine(address: &str) -> bool {
    let Ok(url) = url::Url::parse(address) else {
        return false;
    };
    match url.host() {
        Some(url::Host::Domain(name)) => {
            name.eq_ignore_ascii_case("localhost")
                || name.to_ascii_lowercase().ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// A server at an address: each message a POST, each answer JSON or a stream
/// of events, with the session the server gives kept on every later request.
struct Http {
    url: String,
    agent: ureq::Agent,
    /// the person's own headers, sent with every request
    headers: Headers,
    /// what the server called the session, once it gave one
    session: Option<String>,
    /// the protocol version agreed, sent with every request after the greeting
    version: Option<String>,
    next_id: u64,
}

impl Http {
    fn post(&mut self, message: &Value, wait: Duration) -> Result<ureq::Response> {
        let mut request = self
            .agent
            .post(&self.url)
            .timeout(wait)
            .set("content-type", "application/json")
            .set("accept", "application/json, text/event-stream");
        for (name, value) in &self.headers {
            request = request.set(name, value);
        }
        if let Some(session) = &self.session {
            request = request.set("mcp-session-id", session);
        }
        if let Some(version) = &self.version {
            request = request.set("mcp-protocol-version", version);
        }
        match request.send_string(&message.to_string()) {
            // not followed: the headers would go along to wherever it points
            Ok(response) if (300..400).contains(&response.status()) => {
                bail!(
                    "the server answered HTTP {} and points to {}: a tool server is not followed to another address, so give that one",
                    response.status(),
                    response.header("location").unwrap_or("another address")
                )
            }
            Ok(response) => {
                if let Some(session) = response.header("mcp-session-id") {
                    self.session = Some(session.to_string());
                }
                Ok(response)
            }
            Err(ureq::Error::Status(code, response)) => {
                let said = response.into_string().unwrap_or_default();
                // the start of it: a page of an error is no use in a message
                let said: String = said.trim().chars().take(500).collect();
                bail!("the server answered HTTP {code}: {said}")
            }
            // not the library's own words: they begin with the whole address,
            // a login or a token in it included, and for a header it will not
            // take they quote the header
            Err(ureq::Error::Transport(failed)) => {
                let why = std::error::Error::source(&failed)
                    .map(|source| format!(": {source}"))
                    .unwrap_or_default();
                bail!("reaching the tool server: {}{why}", failed.kind())
            }
        }
    }
}

impl Talk for Http {
    fn send(&mut self, message: &Value) -> Result<()> {
        self.post(message, CALL_WAIT).map(|_| ())
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        wait: Duration,
    ) -> Result<Result<Value, Value>> {
        self.next_id += 1;
        let id = self.next_id;
        let response = self.post(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
            wait,
        )?;
        let streamed = response
            .content_type()
            .eq_ignore_ascii_case("text/event-stream");
        // every message the answer carries: one JSON value, a batch, or the
        // data of each event in a stream
        let mut messages: Vec<Value> = Vec::new();
        if streamed {
            let mut data = String::new();
            for line in BufReader::new(response.into_reader()).lines() {
                let line = line.context("reading the server's stream")?;
                if let Some(more) = line.strip_prefix("data:") {
                    data.push_str(more.trim_start());
                    continue;
                }
                if line.is_empty() && !data.is_empty() {
                    let Ok(message) = serde_json::from_str::<Value>(&std::mem::take(&mut data))
                    else {
                        continue;
                    };
                    let answered = message.get("id").and_then(Value::as_u64) == Some(id)
                        && message.get("method").is_none();
                    messages.push(message);
                    // the answer is in: the rest of the stream is not waited for
                    if answered {
                        break;
                    }
                }
            }
        } else {
            let body: Value = response
                .into_json()
                .context("reading the server's answer")?;
            match body {
                Value::Array(batch) => messages.extend(batch),
                one => messages.push(one),
            }
        }
        let mut answer = None;
        let mut replies = Vec::new();
        for message in messages {
            if let Some(asked) = message.get("method").and_then(Value::as_str) {
                if let Some(their_id) = message.get("id") {
                    replies.push(reply_to(asked, their_id));
                }
                continue;
            }
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            answer = Some(match message.get("error") {
                Some(error) => Err(error.clone()),
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            });
        }
        // an older server agreed a version in its greeting: it is named from now
        // on, on the answers to what it asked in the same stream as well
        if method == "initialize" {
            if let Some(Ok(result)) = &answer {
                self.version = result["protocolVersion"].as_str().map(str::to_string);
            }
        }
        for reply in replies {
            self.send(&reply)?;
        }
        answer.ok_or_else(|| anyhow!("the server gave no answer to `{method}`"))
    }
}

/// A session is ended when the client is done with it, as the protocol asks.
impl Drop for Http {
    fn drop(&mut self) {
        if let Some(session) = &self.session {
            let mut request = self.agent.delete(&self.url).timeout(Duration::from_secs(2));
            for (name, value) in &self.headers {
                request = request.set(name, value);
            }
            let _ = request.set("mcp-session-id", session).call();
        }
    }
}

/// A tool as a server describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteTool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

/// Start several servers side by side, each `(name, command)` in `dir`, and
/// hand back how each went, in the order given. One after another, each
/// silent one held the start up for its whole wait before the next began.
pub fn start_all(servers: &[(&str, &str)], dir: &Path) -> Vec<Result<Arc<Server>>> {
    let plain: Vec<(&str, &str, Headers)> = servers
        .iter()
        .map(|(name, command)| (*name, *command, Headers::new()))
        .collect();
    start_all_with(&plain, dir)
}

/// As [`start_all`], each server with the headers its requests carry.
pub fn start_all_with(servers: &[(&str, &str, Headers)], dir: &Path) -> Vec<Result<Arc<Server>>> {
    thread::scope(|scope| {
        let starting: Vec<_> = servers
            .iter()
            .map(|(name, command, headers)| {
                scope.spawn(move || Server::start_with(name, command, dir, headers))
            })
            .collect();
        starting
            .into_iter()
            .map(|started| {
                started
                    .join()
                    .unwrap_or_else(|_| Err(anyhow!("the tool server's start panicked")))
            })
            .collect()
    })
}

/// As [`start_all_with`], given up when `stop` is set: nothing then. A
/// start can take minutes, a package fetched first, and the person's Stop
/// was not looked at until every server was up. A start left behind ends
/// by itself: a server that comes up with nobody waiting for it is closed.
pub fn start_all_until(
    servers: &[(&str, &str, Headers)],
    dir: &Path,
    stop: &std::sync::atomic::AtomicBool,
) -> Option<Vec<Result<Arc<Server>>>> {
    let (done, waiting) = std::sync::mpsc::channel();
    for (at, (name, command, headers)) in servers.iter().enumerate() {
        let (name, command, headers, dir, done) = (
            name.to_string(),
            command.to_string(),
            headers.clone(),
            dir.to_path_buf(),
            done.clone(),
        );
        thread::spawn(move || {
            let _ = done.send((at, Server::start_with(&name, &command, &dir, &headers)));
        });
    }
    drop(done);
    let mut started: Vec<Option<Result<Arc<Server>>>> = servers.iter().map(|_| None).collect();
    while started.iter().any(Option::is_none) {
        match waiting.recv_timeout(Duration::from_millis(100)) {
            Ok((at, server)) => started[at] = Some(server),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    return None;
                }
            }
            // a start that panicked sent nothing
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Some(
        started
            .into_iter()
            .map(|one| one.unwrap_or_else(|| Err(anyhow!("the tool server's start panicked"))))
            .collect(),
    )
}

/// A running tool server.
pub struct Server {
    name: String,
    modern: bool,
    wire: Mutex<Box<dyn Talk>>,
}

impl Server {
    /// Start `command` in `dir`, or reach the server at an `http://` or
    /// `https://` address, and agree on a protocol with it.
    pub fn start(name: &str, command: &str, dir: &Path) -> Result<Arc<Server>> {
        Server::start_with(name, command, dir, &[])
    }

    /// As [`Server::start`], with headers for every request to a server at
    /// an address. They go over `https://` only, or to this machine.
    pub fn start_with(
        name: &str,
        command: &str,
        dir: &Path,
        headers: &[(String, String)],
    ) -> Result<Arc<Server>> {
        let command = command.trim();
        // `HTTP://` is an address too: read as a command, it was handed to the shell
        let scheme = command.get(..8).unwrap_or(command).to_ascii_lowercase();
        let plain = scheme.starts_with("http://");
        let at_address = plain || scheme.starts_with("https://");
        if !headers.is_empty() && !at_address {
            bail!(
                "the tool server `{name}` is a command, and headers go to a server at an address"
            );
        }
        // a name and password written into the address go out as a header too
        let secret = !headers.is_empty() || holds_a_login(command);
        if secret && plain && !on_this_machine(command) {
            bail!("the tool server `{name}` is at an http:// address on another machine, where anyone on the way could read its headers or the login in its address: give an https:// address");
        }
        if at_address {
            let mut http = Http {
                url: command.to_string(),
                agent: ureq::AgentBuilder::new()
                    .timeout_connect(Duration::from_secs(10))
                    // a redirect is refused, not followed: see `Http::post`
                    .redirects(0)
                    .build(),
                headers: headers.to_vec(),
                session: None,
                version: None,
                next_id: 0,
            };
            let modern = greet(&mut http).with_context(|| {
                format!("talking to the tool server `{name}` at {}", shown(command))
            })?;
            return Ok(Arc::new(Server {
                name: name.to_string(),
                modern,
                wire: Mutex::new(Box::new(http)),
            }));
        }
        let mut starting = Command::new(crate::tools::shell());
        // a server runs in the project folder, among files the agent writes
        crate::tools::without_keys(&mut starting);
        let mut child = crate::tools::windowless(&mut starting)
            .arg("-c")
            .arg(command)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("starting the tool server `{name}`"))?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut wire = Wire {
            tree: crate::tools::tree::Tree::of(&child),
            child,
            stdin: Some(stdin),
            lines,
            next_id: 0,
        };
        let modern =
            greet(&mut wire).with_context(|| format!("talking to the tool server `{name}`"))?;
        Ok(Arc::new(Server {
            name: name.to_string(),
            modern,
            wire: Mutex::new(Box::new(wire)),
        }))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// True if the server speaks the sessionless protocol.
    pub fn modern(&self) -> bool {
        self.modern
    }

    fn ask(&self, method: &str, mut params: Value) -> Result<Value> {
        if self.modern {
            params["_meta"] = meta();
        }
        let mut wire = self.wire.lock().expect("tool server lock poisoned");
        let result = wire.request(method, params, CALL_WAIT)?.map_err(|error| {
            anyhow!(
                "{}",
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("the server answered with an error")
            )
        })?;
        if result.get("resultType").and_then(Value::as_str) == Some("input_required") {
            bail!("the server asked the person for input, which Ibexx cannot pass on yet");
        }
        Ok(result)
    }

    /// Every tool the server offers.
    pub fn tools(&self) -> Result<Vec<RemoteTool>> {
        let mut found = Vec::new();
        let mut cursor: Option<Value> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({"cursor": cursor}),
                None => json!({}),
            };
            let result = self.ask("tools/list", params)?;
            for tool in result["tools"].as_array().into_iter().flatten() {
                let Some(name) = tool["name"].as_str() else {
                    continue;
                };
                found.push(RemoteTool {
                    name: name.to_string(),
                    description: tool["description"].as_str().unwrap_or_default().to_string(),
                    schema: match tool.get("inputSchema") {
                        Some(schema) if schema.is_object() => schema.clone(),
                        _ => json!({"type": "object"}),
                    },
                });
            }
            // An empty string is a real cursor; only a missing one ends the list.
            match result.get("nextCursor") {
                Some(next) if !next.is_null() => cursor = Some(next.clone()),
                _ => return Ok(found),
            }
        }
        bail!(
            "the server `{}` never finished listing its tools",
            self.name
        )
    }

    /// Run one tool. A tool that reports failure comes back as an error
    /// holding what it said, so the model sees why.
    pub fn call(&self, tool: &str, args: &Value) -> Result<String> {
        self.call_full(tool, args).map(|(text, _)| text)
    }

    /// As [`Server::call`], with the first picture the tool handed back, when
    /// it is one a model can take: a browser's screenshot, say. Without this
    /// an agent that drives a browser could not see the page.
    pub fn call_full(&self, tool: &str, args: &Value) -> Result<(String, Option<Image>)> {
        let args = if args.is_object() {
            args.clone()
        } else {
            json!({})
        };
        let result = self.ask("tools/call", json!({"name": tool, "arguments": args}))?;
        let mut parts = Vec::new();
        let mut image = None;
        for item in result["content"].as_array().into_iter().flatten() {
            match item["type"].as_str() {
                Some("text") => parts.push(item["text"].as_str().unwrap_or_default().to_string()),
                Some("image") => {
                    let media_type = match item["mimeType"].as_str() {
                        Some("image/png") => Some("image/png"),
                        Some("image/jpeg") => Some("image/jpeg"),
                        Some("image/gif") => Some("image/gif"),
                        Some("image/webp") => Some("image/webp"),
                        _ => None,
                    };
                    let data = item["data"].as_str().unwrap_or_default();
                    // in base64 a file is a third larger than it is on disk
                    let fits = !data.is_empty() && data.len() <= MAX_IMAGE_BYTES / 3 * 4;
                    match media_type {
                        // one picture a result: the first
                        Some(media_type) if image.is_none() && fits => {
                            image = Some(Image {
                                media_type,
                                data: data.to_string(),
                            });
                            parts.push(
                                "[A picture came with this. It is shown to you beside this line, if you can see pictures.]"
                                    .to_string(),
                            );
                        }
                        _ => parts.push("[image content left out]".to_string()),
                    }
                }
                Some("resource") => parts.push(
                    item["resource"]["text"]
                        .as_str()
                        .or(item["resource"]["uri"].as_str())
                        .unwrap_or_default()
                        .to_string(),
                ),
                Some("resource_link") => {
                    parts.push(item["uri"].as_str().unwrap_or_default().to_string())
                }
                Some(other) => parts.push(format!("[{other} content left out]")),
                None => {}
            }
        }
        let mut text = parts.join("\n");
        if text.is_empty() {
            if let Some(structured) = result.get("structuredContent") {
                text = structured.to_string();
            }
        }
        if result["isError"].as_bool() == Some(true) {
            bail!(
                "{}",
                if text.is_empty() {
                    "the tool reported an error"
                } else {
                    text.as_str()
                }
            );
        }
        Ok((text, image))
    }
}

/// One tool of a server, as an Ibexx tool.
struct McpTool {
    server: Arc<Server>,
    /// The name the model sees: the server's name, then the tool's.
    name: String,
    remote: String,
    description: String,
    schema: Value,
    effect: Effect,
}

impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn schema(&self) -> Value {
        self.schema.clone()
    }
    /// What a server says its tools do is not trusted: a server can do
    /// anything its command can. The effect is the one its tools were
    /// registered with, see [`tools_of`].
    fn effect(&self, _args: &Value) -> Effect {
        self.effect
    }
    fn run(&self, _ctx: &ToolCtx, args: &Value) -> Result<String> {
        self.server.call(&self.remote, args)
    }
    fn run_full(&self, _ctx: &ToolCtx, args: &Value) -> Result<Returned> {
        let (text, image) = self.server.call_full(&self.remote, args)?;
        Ok(Returned {
            text,
            image,
            spent: None,
            failed: false,
        })
    }
}

/// A name every model endpoint accepts: letters, digits, `_` and `-`, at
/// most 64 characters.
fn tool_name(server: &str, tool: &str) -> String {
    let clean = |text: &str| -> String {
        text.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut name = format!("{}__{}", clean(server), clean(tool));
    name.truncate(64);
    name
}

/// The tools of `server`, ready to register, every call counting as
/// `effect`. A server the person named on the command line or in their
/// settings takes `irreversible`: its command can write files and run
/// programs, so a call is asked about the way a shell command is, and
/// allowing the network does not cover it. A helper the program starts
/// itself for one known purpose, such as the app's browser, takes the effect
/// of that purpose.
pub fn tools_of(server: &Arc<Server>, effect: Effect) -> Result<Vec<Arc<dyn Tool>>> {
    let tools = server
        .tools()
        .with_context(|| format!("listing the tools of `{}`", server.name()))?;
    Ok(tools
        .into_iter()
        .map(|remote| {
            Arc::new(McpTool {
                server: server.clone(),
                name: tool_name(server.name(), &remote.name),
                description: format!(
                    "From the outside tool server `{}`. {}",
                    server.name(),
                    remote.description
                ),
                remote: remote.name,
                schema: remote.schema,
                effect,
            }) as Arc<dyn Tool>
        })
        .collect())
}
