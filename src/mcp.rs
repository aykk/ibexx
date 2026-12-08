//! Outside tool servers: a client for the Model Context Protocol over stdio.
//!
//! A server is a command Ibexx starts. It lists tools and runs them when
//! asked, one JSON message per line on its standard input and output. Each of
//! its tools becomes an Ibexx tool, so calls go through the same gate, log
//! and allowance as the built-in ones.
//!
//! Two generations of the protocol are in use. Revision 2026-07-28 has no
//! session: every request names its protocol version. Revisions up to
//! 2025-11-25 open a session with `initialize`. This client asks the newer
//! way first and falls back to the older one, as the newer revision says to.

use crate::effects::Effect;
use crate::tools::{Image, Returned, Tool, ToolCtx, MAX_IMAGE_BYTES};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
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

impl Wire {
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

    /// Send a request and wait for its answer. The outer error is the
    /// connection failing; the inner one is the server answering with an error.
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
                    let reply = if asked == "ping" {
                        json!({"jsonrpc": "2.0", "id": their_id, "result": {}})
                    } else {
                        json!({"jsonrpc": "2.0", "id": their_id, "error": {
                            "code": -32601,
                            "message": format!("{asked} is not supported by this client"),
                        }})
                    };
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

    /// Find out which protocol the server speaks. True for the newer one.
    fn greet(&mut self) -> Result<bool> {
        match self.request("server/discover", json!({"_meta": meta()}), PROBE_WAIT) {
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
        self.request("initialize", params, CALL_WAIT)?
            .map_err(|error| anyhow!("the server refused to start a session: {error}"))?;
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        Ok(false)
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
    thread::scope(|scope| {
        let starting: Vec<_> = servers
            .iter()
            .map(|(name, command)| scope.spawn(move || Server::start(name, command, dir)))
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

/// A running tool server.
pub struct Server {
    name: String,
    modern: bool,
    wire: Mutex<Wire>,
}

impl Server {
    /// Start `command` in `dir` and agree on a protocol with it.
    pub fn start(name: &str, command: &str, dir: &Path) -> Result<Arc<Server>> {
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
        let modern = wire
            .greet()
            .with_context(|| format!("talking to the tool server `{name}`"))?;
        Ok(Arc::new(Server {
            name: name.to_string(),
            modern,
            wire: Mutex::new(wire),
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
