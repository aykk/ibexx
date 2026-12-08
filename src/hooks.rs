//! The person's own commands, run at fixed points of the agent's work: before
//! and after a tool call, when a message is sent, when a session starts, and
//! when the agent is about to stop. Written in the settings file, never in a
//! project: a folder cloned from somewhere must not be able to run commands
//! on the person's machine.
//!
//! The shape is Claude Code's, so the `hooks` block of a Claude Code settings
//! file can be pasted in as it is: the same event names, matchers, exit codes
//! and answers, and Claude Code's tool names match Ibexx's tools (`Bash` is
//! `shell`, `Edit` is `edit_file`, and so on). Only the parts listed here are
//! taken; anything else in a hook is refused rather than ignored, so that a
//! hook never runs more widely than it was written to.

use crate::tools::{shell, windowless};
use anyhow::{bail, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// The events a hook can be written for.
pub const EVENTS: [&str; 5] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Stop",
];

/// A hook's time limit when it gives none, as in Claude Code.
const DEFAULT_TIMEOUT: u64 = 600;
/// What a hook may hand back to the model, at most.
const MAX_SAID: usize = 10_000;

/// One `matcher` and the commands it starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    pub hooks: Vec<Handler>,
}

/// One command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handler {
    /// `command`, the one kind there is here.
    #[serde(rename = "type")]
    pub kind: String,
    pub command: String,
    /// Seconds. Left out, 600.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// Claude Code shows this while the hook runs. Taken and not used.
    #[serde(
        default,
        rename = "statusMessage",
        skip_serializing_if = "Option::is_none"
    )]
    pub status_message: Option<String>,
}

/// The hooks of the settings file, ready to run in one workspace.
pub struct Hooks {
    events: BTreeMap<String, Vec<(Matcher, Vec<Handler>)>>,
    workspace: PathBuf,
    session: String,
}

enum Matcher {
    All,
    Names(Vec<String>),
    Pattern(Regex),
}

impl Matcher {
    /// Claude Code's rule: nothing or `*` is every tool; letters, digits and
    /// `_ - , |` and spaces are names, one or several; anything else is a
    /// pattern, found anywhere in the name.
    fn new(given: Option<&str>) -> Result<Self> {
        let given = given.unwrap_or("").trim();
        if given.is_empty() || given == "*" {
            return Ok(Matcher::All);
        }
        let plain = given
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ',' | '|' | ' '));
        if plain {
            return Ok(Matcher::Names(
                given
                    .split([',', '|'])
                    .map(|name| name.trim().to_string())
                    .filter(|name| !name.is_empty())
                    .collect(),
            ));
        }
        Ok(Matcher::Pattern(Regex::new(given).map_err(|e| {
            anyhow::anyhow!("the hook matcher `{given}` is not a pattern: {e}")
        })?))
    }

    fn matches(&self, names: &[String]) -> bool {
        match self {
            Matcher::All => true,
            Matcher::Names(list) => names.iter().any(|n| list.contains(n)),
            Matcher::Pattern(re) => names.iter().any(|n| re.is_match(n)),
        }
    }
}

/// What Claude Code calls an Ibexx tool, so a hook written for it matches.
pub fn claude_name(tool: &str) -> Option<String> {
    Some(
        match tool {
            "shell" => "Bash",
            "read_file" => "Read",
            "write_file" => "Write",
            "edit_file" => "Edit",
            "list_dir" => "LS",
            "search" => "Grep",
            "web_search" => "WebSearch",
            "web_fetch" => "WebFetch",
            "skill" => "Skill",
            // an outside tool server's tool, `server__tool` here
            other if other.contains("__") => return Some(format!("mcp__{other}")),
            _ => return None,
        }
        .to_string(),
    )
}

/// What a hook said before a call.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Before {
    pub decision: Option<Verdict>,
    /// the call's input, as the hook changed it
    pub input: Option<Value>,
    /// words for the model, beside the call's result
    pub context: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// runs without asking
    Allow,
    /// asked about, even where it would run without asking
    Ask,
    /// not run; the reason goes to the model
    Deny(String),
}

/// What one command did.
struct Ran {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Ran {
    /// stdout as Claude Code reads it: one JSON object, or nothing
    fn answer(&self) -> Option<Value> {
        let text = self.stdout.trim();
        if !text.starts_with('{') {
            return None;
        }
        serde_json::from_str::<Value>(text)
            .ok()
            .filter(Value::is_object)
    }

    fn blocked(&self) -> bool {
        self.code == Some(2)
    }
}

fn clipped(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(MAX_SAID) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

impl Hooks {
    /// The hooks of the settings, checked: every event one there is here,
    /// every matcher a matcher, every handler a command. `session` names the
    /// session for the hooks' input.
    pub fn new(
        given: &BTreeMap<String, Vec<Group>>,
        workspace: &Path,
        session: &str,
    ) -> Result<Option<Hooks>> {
        if given.is_empty() {
            return Ok(None);
        }
        let mut events = BTreeMap::new();
        for (event, groups) in given {
            if !EVENTS.contains(&event.as_str()) {
                bail!(
                    "the settings file has hooks for `{event}`, which is not an event here. There are: {}",
                    EVENTS.join(", ")
                );
            }
            let mut ready = Vec::new();
            for group in groups {
                for handler in &group.hooks {
                    if handler.kind != "command" {
                        bail!(
                            "a hook for {event} is of type `{}`; only `command` hooks run here",
                            handler.kind
                        );
                    }
                }
                ready.push((Matcher::new(group.matcher.as_deref())?, group.hooks.clone()));
            }
            events.insert(event.clone(), ready);
        }
        Ok(Some(Hooks {
            events,
            // hooks are written for paths as people type them
            workspace: crate::tools::plain_path(workspace),
            session: session.to_string(),
        }))
    }

    /// Whether any hook is written for this event.
    pub fn has(&self, event: &str) -> bool {
        self.events
            .get(event)
            .is_some_and(|groups| !groups.is_empty())
    }

    /// Run the commands of `event` whose matcher fits `names`, all at once,
    /// each given `input` on standard input. Matchers are only looked at for
    /// the tool events, as in Claude Code.
    fn run(&self, event: &str, names: &[String], mut input: Value) -> Vec<Ran> {
        let Some(groups) = self.events.get(event) else {
            return Vec::new();
        };
        let tool_event = matches!(event, "PreToolUse" | "PostToolUse");
        let handlers: Vec<&Handler> = groups
            .iter()
            .filter(|(matcher, _)| !tool_event || matcher.matches(names))
            .flat_map(|(_, handlers)| handlers.iter())
            .collect();
        if handlers.is_empty() {
            return Vec::new();
        }
        input["session_id"] = json!(self.session);
        input["cwd"] = json!(self.workspace.to_string_lossy());
        input["hook_event_name"] = json!(event);
        let text = input.to_string();
        thread::scope(|scope| {
            let running: Vec<_> = handlers
                .iter()
                .map(|handler| {
                    let text = &text;
                    scope.spawn(move || self.one(handler, text))
                })
                .collect();
            running
                .into_iter()
                .map(|h| h.join().expect("hook thread panicked"))
                .collect()
        })
    }

    /// One command, in the project folder, with the hook's input on stdin.
    fn one(&self, handler: &Handler, input: &str) -> Ran {
        let limit = Duration::from_secs(handler.timeout.unwrap_or(DEFAULT_TIMEOUT).max(1));
        let failed = |why: String| Ran {
            code: None,
            stdout: String::new(),
            stderr: why,
        };
        let mut command = Command::new(shell());
        // what a hook reads, the call's input, comes from the agent, and so may its code
        crate::tools::without_keys(&mut command)
            .arg("-c")
            .arg(&handler.command)
            .current_dir(&self.workspace)
            // where Claude Code's hooks look for the project
            .env("IBEXX_PROJECT_DIR", &self.workspace)
            .env("CLAUDE_PROJECT_DIR", &self.workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match windowless(&mut command).spawn() {
            Ok(child) => child,
            Err(e) => return failed(format!("the hook did not start: {e}")),
        };
        if let Some(mut stdin) = child.stdin.take() {
            // a hook that does not read its input must not hold the agent up:
            // past the pipe's buffer the write waits for the reader, so it gets
            // a thread of its own and the time limit below still runs
            let input = input.to_owned();
            thread::spawn(move || {
                let _ = stdin.write_all(input.as_bytes());
            });
        }
        let id = child.id();
        let (done, waited) = mpsc::channel();
        thread::spawn(move || {
            let _ = done.send(child.wait_with_output());
        });
        match waited.recv_timeout(limit) {
            Ok(Ok(out)) => Ran {
                code: out.status.code(),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            },
            Ok(Err(e)) => failed(format!("the hook failed: {e}")),
            Err(_) => {
                end_process(id);
                failed(format!("the hook ran past its {}s limit", limit.as_secs()))
            }
        }
    }

    /// Before a tool call. With several hooks, a no wins over a question,
    /// and a question over a yes, as in Claude Code.
    pub fn before(&self, tool: &str, args: &Value) -> Before {
        if !self.has("PreToolUse") {
            return Before::default();
        }
        let names = names_of(tool);
        let input = json!({
            "tool_name": tool,
            "tool_input": with_file_path(args, &self.workspace),
        });
        let mut before = Before::default();
        let mut denied: Option<String> = None;
        let mut asked = false;
        let mut allowed = false;
        for ran in self.run("PreToolUse", &names, input) {
            if ran.blocked() {
                denied.get_or_insert(clipped(&ran.stderr));
                continue;
            }
            let Some(answer) = ran.answer() else { continue };
            let said = &answer["hookSpecificOutput"];
            match said["permissionDecision"].as_str() {
                Some("deny") => {
                    denied.get_or_insert(
                        said["permissionDecisionReason"]
                            .as_str()
                            .map(clipped)
                            .unwrap_or_default(),
                    );
                }
                Some("ask") => asked = true,
                Some("allow") => allowed = true,
                _ => {}
            }
            if let Some(input) = said.get("updatedInput").filter(|v| v.is_object()) {
                let mut input = input.clone();
                // the copy of the path that was put in for Claude Code's hooks
                if args.get("file_path").is_none() {
                    if let Some(map) = input.as_object_mut() {
                        map.remove("file_path");
                    }
                }
                before.input = Some(input);
            }
            if let Some(more) = said["additionalContext"].as_str() {
                before.context.push(clipped(more));
            }
        }
        before.decision = match (denied, asked, allowed) {
            (Some(reason), ..) => Some(Verdict::Deny(if reason.is_empty() {
                "a hook said no".to_string()
            } else {
                reason
            })),
            (None, true, _) => Some(Verdict::Ask),
            (None, false, true) => Some(Verdict::Allow),
            _ => None,
        };
        before
    }

    /// After a tool call: what the hooks have to tell the model about it.
    pub fn after(&self, tool: &str, args: &Value, ok: bool, output: &str) -> Vec<String> {
        if !self.has("PostToolUse") {
            return Vec::new();
        }
        let input = json!({
            "tool_name": tool,
            "tool_input": with_file_path(args, &self.workspace),
            "tool_response": {"ok": ok, "output": output},
        });
        let mut said = Vec::new();
        for ran in self.run("PostToolUse", &names_of(tool), input) {
            if ran.blocked() && !ran.stderr.trim().is_empty() {
                said.push(clipped(&ran.stderr));
                continue;
            }
            if let Some(answer) = ran.answer() {
                if answer["decision"] == "block" {
                    if let Some(reason) = answer["reason"].as_str() {
                        said.push(clipped(reason));
                    }
                }
                if let Some(more) = answer["hookSpecificOutput"]["additionalContext"].as_str() {
                    said.push(clipped(more));
                }
            }
        }
        said
    }

    /// When the person sends a message: `Err` with the reason when a hook
    /// stops it, else what the hooks add for the model.
    pub fn prompt(&self, text: &str) -> std::result::Result<Vec<String>, String> {
        self.plain("UserPromptSubmit", json!({ "prompt": text }))
    }

    /// When a session starts: what the hooks add for the model.
    pub fn session_start(&self) -> Vec<String> {
        self.plain("SessionStart", json!({ "source": "startup" }))
            .unwrap_or_default()
    }

    /// When the agent is about to stop: a reason to go on, when a hook gives
    /// one. `again` is true once a hook has already sent it on in this turn.
    pub fn stop(&self, again: bool) -> Option<String> {
        if !self.has("Stop") {
            return None;
        }
        for ran in self.run("Stop", &[], json!({ "stop_hook_active": again })) {
            if ran.blocked() && !ran.stderr.trim().is_empty() {
                return Some(clipped(&ran.stderr));
            }
            if let Some(answer) = ran.answer() {
                if answer["decision"] == "block" {
                    return Some(
                        answer["reason"]
                            .as_str()
                            .map(clipped)
                            .unwrap_or_else(|| "A hook asked you to go on.".to_string()),
                    );
                }
            }
        }
        None
    }

    /// For the events whose plain output is context: a block with its
    /// reason, or the words to add.
    fn plain(&self, event: &str, input: Value) -> std::result::Result<Vec<String>, String> {
        if !self.has(event) {
            return Ok(Vec::new());
        }
        let mut added = Vec::new();
        for ran in self.run(event, &[], input) {
            if ran.blocked() {
                return Err(clipped(&ran.stderr));
            }
            match ran.answer() {
                Some(answer) => {
                    if answer["decision"] == "block" {
                        return Err(answer["reason"].as_str().map(clipped).unwrap_or_default());
                    }
                    if let Some(more) = answer["hookSpecificOutput"]["additionalContext"].as_str() {
                        added.push(clipped(more));
                    }
                }
                None if ran.code == Some(0) && !ran.stdout.trim().is_empty() => {
                    added.push(clipped(&ran.stdout));
                }
                None => {}
            }
        }
        Ok(added)
    }
}

/// A tool's name here and in Claude Code.
fn names_of(tool: &str) -> Vec<String> {
    let mut names = vec![tool.to_string()];
    names.extend(claude_name(tool));
    names
}

/// The call's input, with Claude Code's `file_path` beside a `path`, as a
/// full path: hooks written for Claude Code read that field.
fn with_file_path(args: &Value, workspace: &Path) -> Value {
    let mut input = args.clone();
    if let (Some(map), Some(path)) = (input.as_object_mut(), args["path"].as_str()) {
        if !map.contains_key("file_path") {
            map.insert(
                "file_path".to_string(),
                json!(workspace.join(path).to_string_lossy()),
            );
        }
    }
    input
}

/// End a hook that ran past its limit.
fn end_process(id: u32) {
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-KILL", &id.to_string()])
        .status();
    #[cfg(windows)]
    let _ = windowless(Command::new("taskkill").args(["/F", "/T", "/PID", &id.to_string()]))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}
