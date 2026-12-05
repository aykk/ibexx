//! Model adapters: the kernel only knows the [`Model`] trait.
//!
//! Three adapters ship in this version:
//!
//! * [`ScriptedModel`] replays a fixed list of responses. It makes the loop
//!   testable and deterministic without a network.
//! * [`OpenAiCompat`] speaks the chat-completions wire format that most
//!   providers and local servers accept.
//! * [`Anthropic`] speaks Anthropic's own Messages API, which is the only way
//!   to its prompt cache: a long conversation is then mostly read from the
//!   cache instead of being paid for in full on every turn.
//! * [`ChatGpt`] speaks OpenAI's Responses API with the token of a person who
//!   signed in with ChatGPT, so requests run on their plan instead of a key.

use crate::auth;
use crate::tools::ToolCall;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    /// An assistant turn as its provider sent it, kept when the provider
    /// wants it back unchanged. Anthropic signs a model's reasoning and can
    /// refuse a conversation whose signed blocks were rebuilt or dropped
    /// from the middle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<Value>,
}

impl Message {
    pub fn system(text: impl Into<String>) -> Self {
        Self::plain(Role::System, text)
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::plain(Role::User, text)
    }

    pub fn assistant(text: Option<String>, tool_calls: Vec<ToolCall>) -> Self {
        Message {
            role: Role::Assistant,
            content: text.unwrap_or_default(),
            tool_calls,
            tool_call_id: None,
            raw: None,
        }
    }

    /// The assistant turn a model just produced.
    pub fn reply(completion: &Completion) -> Self {
        Message {
            raw: completion.raw.clone(),
            ..Self::assistant(completion.text.clone(), completion.tool_calls.clone())
        }
    }

    pub fn tool(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Message {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.into()),
            raw: None,
        }
    }

    fn plain(role: Role, text: impl Into<String>) -> Self {
        Message {
            role,
            content: text.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            raw: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Every token of the prompt, whether or not it came from a cache.
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    /// The part of `input_tokens` the provider read from its prompt cache.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_read_tokens: u64,
    /// The part of `input_tokens` the provider wrote to its prompt cache.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_write_tokens: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl Usage {
    pub fn total(self) -> u64 {
        self.input_tokens + self.output_tokens
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Completion {
    pub text: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    /// See [`Message::raw`].
    pub raw: Option<Value>,
}

/// A tool as the model sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

pub trait Model: Send + Sync {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> Result<Completion>;
}

#[derive(Debug, Deserialize)]
struct ScriptCall {
    name: String,
    #[serde(default)]
    args: Value,
}

#[derive(Debug, Deserialize)]
struct ScriptStep {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ScriptCall>,
    #[serde(default)]
    usage: Usage,
}

/// Replays a fixed list of responses, one per turn.
pub struct ScriptedModel {
    steps: Mutex<VecDeque<Completion>>,
}

impl ScriptedModel {
    pub fn new(steps: Vec<Completion>) -> Self {
        ScriptedModel {
            steps: Mutex::new(steps.into()),
        }
    }

    /// Parse a script: a JSON array of `{text?, tool_calls?: [{name, args}], usage?}`.
    pub fn from_json(json: &str) -> Result<Self> {
        let raw: Vec<ScriptStep> = serde_json::from_str(json).context("parsing model script")?;
        let mut next_id = 0usize;
        let steps = raw
            .into_iter()
            .map(|step| Completion {
                text: step.text,
                tool_calls: step
                    .tool_calls
                    .into_iter()
                    .map(|call| {
                        next_id += 1;
                        ToolCall {
                            id: format!("call_{next_id}"),
                            name: call.name,
                            args: if call.args.is_null() {
                                json!({})
                            } else {
                                call.args
                            },
                        }
                    })
                    .collect(),
                usage: step.usage,
                raw: None,
            })
            .collect();
        Ok(Self::new(steps))
    }

    pub fn from_file(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::from_json(&text)
    }
}

impl Model for ScriptedModel {
    fn complete(&self, _messages: &[Message], _tools: &[ToolSpec]) -> Result<Completion> {
        let mut steps = self.steps.lock().expect("script lock poisoned");
        Ok(steps.pop_front().unwrap_or(Completion {
            text: Some("(script finished)".to_string()),
            tool_calls: Vec::new(),
            usage: Usage::default(),
            raw: None,
        }))
    }
}

/// Any endpoint that accepts `POST {base_url}/chat/completions`.
pub struct OpenAiCompat {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
}

impl OpenAiCompat {
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        OpenAiCompat {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            api_key,
        }
    }

    /// The request body for one turn.
    pub fn request_body(&self, messages: &[Message], tools: &[ToolSpec]) -> Value {
        let wire_messages: Vec<Value> = messages.iter().map(wire_message).collect();
        let mut body = json!({
            "model": self.model,
            "messages": wire_messages,
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(
                tools
                    .iter()
                    .map(|t| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": t.name,
                                "description": t.description,
                                "parameters": t.schema,
                            }
                        })
                    })
                    .collect(),
            );
        }
        body
    }

    /// Turn a response body into a [`Completion`].
    pub fn parse_response(body: &Value) -> Result<Completion> {
        let message = body
            .pointer("/choices/0/message")
            .ok_or_else(|| anyhow!("response has no choices[0].message"))?;
        let text = message
            .get("content")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut tool_calls = Vec::new();
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for (n, call) in calls.iter().enumerate() {
                let name = call
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("tool call {n} has no function name"))?;
                let raw = call
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                let args =
                    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()));
                let id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("call_{n}"));
                tool_calls.push(ToolCall {
                    id,
                    name: name.to_string(),
                    args,
                });
            }
        }
        let usage = Usage {
            input_tokens: body
                .pointer("/usage/prompt_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            output_tokens: body
                .pointer("/usage/completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            ..Usage::default()
        };
        Ok(Completion {
            text,
            tool_calls,
            usage,
            raw: None,
        })
    }
}

/// Where the JSON object that opens at `start` closes, if it does.
fn object_end(bytes: &[u8], start: usize) -> Option<usize> {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// The JSON objects in `text` that open a line or follow a `<tool_call>` tag,
/// alone or in a list. An object in the middle of a sentence is left out: that
/// is a model talking about a call, not making one.
fn objects_at_line_starts(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at_start = true;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'{' && at_start {
            if let Some(end) = object_end(bytes, i) {
                found.push(&text[i..end]);
                i = end;
                continue;
            }
        }
        match b {
            b'\n' => at_start = true,
            b' ' | b'\t' | b'\r' | b'[' | b',' | b']' => {}
            b'>' if text[..=i].ends_with("<tool_call>") => at_start = true,
            _ => at_start = false,
        }
        i += 1;
    }
    found
}

/// Some models, notably local ones behind Ollama's OpenAI-compatible endpoint,
/// write their tool calls as JSON in `content` instead of in `tool_calls`:
/// bare, in a code fence, in `<tool_call>` tags, one or several, with or
/// without a sentence before them. Recover those that name a known tool, so a
/// model that just answers in JSON cannot hijack a turn.
fn extract_text_tool_calls(text: &str, tools: &[ToolSpec]) -> Vec<ToolCall> {
    let mut calls = Vec::new();
    for object in objects_at_line_starts(text) {
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(object) else {
            continue;
        };
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !tools.iter().any(|t| t.name == name) {
            continue;
        }
        let args = match obj.get("arguments").or_else(|| obj.get("parameters")) {
            Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
            Some(other) => other.clone(),
            None => json!({}),
        };
        calls.push(ToolCall {
            id: format!("call_text_{}", calls.len() + 1),
            name: name.to_string(),
            args,
        });
    }
    calls
}

fn wire_message(message: &Message) -> Value {
    match message.role {
        Role::System => json!({"role": "system", "content": message.content}),
        Role::User => json!({"role": "user", "content": message.content}),
        Role::Tool => json!({
            "role": "tool",
            "tool_call_id": message.tool_call_id.clone().unwrap_or_default(),
            "content": message.content,
        }),
        Role::Assistant => {
            let mut out = json!({"role": "assistant"});
            out["content"] = if message.content.is_empty() {
                Value::Null
            } else {
                Value::String(message.content.clone())
            };
            if !message.tool_calls.is_empty() {
                out["tool_calls"] = Value::Array(
                    message
                        .tool_calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": call.args.to_string(),
                                }
                            })
                        })
                        .collect(),
                );
            }
            out
        }
    }
}

impl Model for OpenAiCompat {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> Result<Completion> {
        let url = format!("{}/chat/completions", self.base_url);
        // a server that never answers must not hold a run forever
        let mut request = ureq::post(&url)
            .timeout(std::time::Duration::from_secs(600))
            .set("content-type", "application/json");
        if let Some(key) = &self.api_key {
            request = request.set("authorization", &format!("Bearer {key}"));
        }
        let response = match request.send_json(self.request_body(messages, tools)) {
            Ok(response) => response,
            Err(ureq::Error::Status(code, response)) => {
                let detail = response.into_string().unwrap_or_default();
                bail!("model endpoint returned HTTP {code}: {detail}");
            }
            Err(other) => return Err(anyhow!(other)).context("calling model endpoint"),
        };
        let body: Value = response.into_json().context("reading model response")?;
        let mut completion = Self::parse_response(&body)?;
        // recover tool calls the model put in text instead of `tool_calls`.
        if completion.tool_calls.is_empty() {
            if let Some(text) = completion.text.clone() {
                let calls = extract_text_tool_calls(&text, tools);
                if !calls.is_empty() {
                    completion.tool_calls = calls;
                    completion.text = None;
                }
            }
        }
        Ok(completion)
    }
}

/// How long Anthropic keeps a cached prompt after its last use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cache {
    Off,
    /// Right when the next request follows within minutes, as in a run that
    /// works on its own.
    FiveMinutes,
    /// Costs more to write, but outlives a person's pause between messages.
    OneHour,
}

impl std::str::FromStr for Cache {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "off" => Ok(Cache::Off),
            "5m" => Ok(Cache::FiveMinutes),
            "1h" => Ok(Cache::OneHour),
            other => Err(format!(
                "unknown cache setting `{other}`: use 5m, 1h or off"
            )),
        }
    }
}

/// The version of the Messages API these requests are written for.
const ANTHROPIC_VERSION: &str = "2026-10-21";
/// The most one reply may hold. A reply is read whole, not streamed, so a
/// longer one could outlast the request timeout.
const MAX_REPLY_TOKENS: u64 = 16_000;
/// Rate limit, server fault, timeout, overload. 502 and 503 are not
/// Anthropic's own, but a gateway in between answers with them.
const RETRYABLE: [u16; 6] = [429, 500, 502, 503, 504, 529];
const MAX_TRIES: u32 = 4;

/// Anthropic's Messages API: `POST {base_url}/v1/messages`.
///
/// Every request repeats the one before it and adds to its end, never
/// changing what was already sent. Two things rest on that: the prompt cache
/// only matches an unchanged beginning, and the API signs a model's reasoning
/// against everything that came before it.
pub struct Anthropic {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub cache: Cache,
    /// Have the API refuse a request whose earlier turns changed after the
    /// model reasoned about them, where it might otherwise let it pass. For
    /// checking that conversations here are only ever added to.
    pub strict_history: bool,
    /// Set once the API took a conversation only without its reasoning. From
    /// then on the reasoning is left out, so the requests stay consistent.
    drop_reasoning: AtomicBool,
}

impl Anthropic {
    pub const DEFAULT_URL: &'static str = "https://api.anthropic.com";

    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
        cache: Cache,
    ) -> Self {
        let base_url = base_url.into();
        let base_url = base_url.trim_end_matches('/');
        Anthropic {
            // accept the address with or without the version segment
            base_url: base_url.strip_suffix("/v1").unwrap_or(base_url).to_string(),
            model: model.into(),
            api_key,
            cache,
            strict_history: false,
            drop_reasoning: AtomicBool::new(false),
        }
    }

    /// The request body for one turn.
    pub fn request_body(&self, messages: &[Message], tools: &[ToolSpec]) -> Value {
        self.body(messages, tools, self.drop_reasoning.load(Ordering::Relaxed))
    }

    fn body(&self, messages: &[Message], tools: &[ToolSpec], drop_reasoning: bool) -> Value {
        let marker = match self.cache {
            Cache::Off => None,
            Cache::FiveMinutes => Some(json!({"type": "ephemeral"})),
            Cache::OneHour => Some(json!({"type": "ephemeral", "ttl": "1h"})),
        };
        let lead = messages
            .iter()
            .take_while(|m| m.role == Role::System)
            .count();
        let system = messages[..lead]
            .iter()
            .map(|m| m.content.as_str())
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut body = json!({
            "model": self.model,
            "max_tokens": MAX_REPLY_TOKENS,
            "messages": anthropic_turns(&messages[lead..], drop_reasoning),
        });
        if !tools.is_empty() {
            body["tools"] = tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.schema,
                    })
                })
                .collect();
        }
        if !system.is_empty() {
            let mut block = json!({"type": "text", "text": system});
            if let Some(marker) = &marker {
                // the tools and the system prompt are the same in every
                // conversation, so they get a cache entry of their own that a
                // new conversation can read
                block["cache_control"] = marker.clone();
            }
            body["system"] = json!([block]);
        }
        if let Some(marker) = marker {
            // the API puts this one on the last block and moves it along as
            // the conversation grows
            body["cache_control"] = marker;
        }
        if self.strict_history {
            body["thinking"] = json!({
                "type": "adaptive",
                "block_binding": {"prefix_mismatch_behavior": "error"},
            });
        }
        body
    }

    /// Turn a response body into a [`Completion`].
    pub fn parse_response(body: &Value) -> Result<Completion> {
        let blocks = body
            .get("content")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("response has no content"))?;
        let stop = body.get("stop_reason").and_then(Value::as_str);
        if stop == Some("refusal") {
            let category = body
                .pointer("/stop_details/category")
                .and_then(Value::as_str)
                .unwrap_or("no category given");
            bail!("the model declined this request ({category})");
        }
        let mut text = Vec::new();
        let mut tool_calls = Vec::new();
        for (n, block) in blocks.iter().enumerate() {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                        if !t.trim().is_empty() {
                            text.push(t);
                        }
                    }
                }
                Some("tool_use") => {
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("tool call {n} has no name"))?;
                    tool_calls.push(ToolCall {
                        id: block
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("call_{n}")),
                        name: name.to_string(),
                        args: block.get("input").cloned().unwrap_or_else(|| json!({})),
                    });
                }
                // reasoning has nothing to show or run. it stays in `raw`.
                _ => {}
            }
        }
        if stop == Some("max_tokens") && (!tool_calls.is_empty() || text.is_empty()) {
            // a tool call that was cut off may be missing half its arguments,
            // and running it could write half a file
            bail!(
                "the model's reply was cut off at {MAX_REPLY_TOKENS} tokens before it was usable"
            );
        }
        let count = |name: &str| {
            body.pointer(&format!("/usage/{name}"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        // the API reports the uncached rest, the cache reads and the cache
        // writes apart. together they are the prompt.
        let (read, written) = (
            count("cache_read_input_tokens"),
            count("cache_creation_input_tokens"),
        );
        Ok(Completion {
            text: (!text.is_empty()).then(|| text.join("\n")),
            tool_calls,
            usage: Usage {
                input_tokens: count("input_tokens") + read + written,
                output_tokens: count("output_tokens"),
                cache_read_tokens: read,
                cache_write_tokens: written,
            },
            raw: Some(Value::Array(blocks.clone())),
        })
    }
}

fn is_reasoning(block: &Value) -> bool {
    matches!(
        block.get("type").and_then(Value::as_str),
        Some("thinking" | "redacted_thinking")
    )
}

fn is_blank_text(block: &Value) -> bool {
    block.get("type").and_then(Value::as_str) == Some("text")
        && block
            .get("text")
            .and_then(Value::as_str)
            .is_none_or(|t| t.trim().is_empty())
}

/// The blocks of an assistant turn: the ones the API sent, if they were kept,
/// and otherwise the same turn built from its text and tool calls.
fn assistant_blocks(message: &Message, drop_reasoning: bool) -> Vec<Value> {
    if let Some(Value::Array(blocks)) = &message.raw {
        if blocks
            .iter()
            .all(|b| b.get("type").is_some_and(Value::is_string))
        {
            return blocks
                .iter()
                // the API refuses an empty text block, even one of its own
                .filter(|b| !(is_blank_text(b) || drop_reasoning && is_reasoning(b)))
                .cloned()
                .collect();
        }
    }
    let mut blocks = Vec::new();
    if !message.content.trim().is_empty() {
        blocks.push(json!({"type": "text", "text": message.content}));
    }
    for call in &message.tool_calls {
        let input = match &call.args {
            Value::Object(_) => call.args.clone(),
            // a call from another provider whose arguments never parsed
            other => json!({"arguments": other}),
        };
        blocks.push(json!({
            "type": "tool_use",
            "id": call.id,
            "name": call.name,
            "input": input,
        }));
    }
    blocks
}

/// The conversation in the Messages API's form. What a tool returned travels
/// as a user turn there, and all results of one turn must share one message,
/// so neighbours of the same role are joined.
fn anthropic_turns(messages: &[Message], drop_reasoning: bool) -> Vec<Value> {
    let mut turns: Vec<Value> = Vec::new();
    for message in messages {
        let (role, blocks) = match message.role {
            Role::Assistant => ("assistant", assistant_blocks(message, drop_reasoning)),
            Role::Tool => (
                "user",
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
                    "content": if message.content.trim().is_empty() {
                        "(no output)"
                    } else {
                        message.content.as_str()
                    },
                })],
            ),
            // a system message after the start is rare, and not every model
            // takes one there. as a user turn it works everywhere.
            Role::User | Role::System => (
                "user",
                if message.content.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![json!({"type": "text", "text": message.content})]
                },
            ),
        };
        if blocks.is_empty() {
            continue;
        }
        match turns.last_mut() {
            Some(last) if last["role"] == role => last["content"]
                .as_array_mut()
                .expect("a turn's content is a list")
                .extend(blocks),
            _ => turns.push(json!({"role": role, "content": blocks})),
        }
    }
    turns
}

impl Model for Anthropic {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> Result<Completion> {
        let url = format!("{}/v1/messages", self.base_url);
        let mut drop_reasoning = self.drop_reasoning.load(Ordering::Relaxed);
        // the first refusal, kept while the same request is tried without
        // its reasoning
        let mut refused: Option<String> = None;
        let mut tries = 0;
        loop {
            tries += 1;
            let mut request = ureq::post(&url)
                .timeout(Duration::from_secs(600))
                .set("content-type", "application/json")
                .set("anthropic-version", ANTHROPIC_VERSION);
            if let Some(key) = &self.api_key {
                request = request.set("x-api-key", key);
            }
            if self.strict_history {
                request = request.set("anthropic-beta", "thinking-binding-controls-2026-08-01");
            }
            let (code, wait, detail) = match request.send_json(self.body(
                messages,
                tools,
                drop_reasoning,
            )) {
                Ok(response) => {
                    let body: Value = response.into_json().context("reading model response")?;
                    if refused.is_some() {
                        self.drop_reasoning.store(true, Ordering::Relaxed);
                        eprintln!(
                                "ibexx: Anthropic refused this conversation with its earlier reasoning and took it without. Going on without it."
                            );
                    }
                    return Self::parse_response(&body);
                }
                Err(ureq::Error::Status(code, response)) => {
                    let wait = response
                        .header("retry-after")
                        .and_then(|s| s.trim().parse::<u64>().ok());
                    (code, wait, response.into_string().unwrap_or_default())
                }
                Err(_) if tries < 2 => {
                    // a dropped connection is worth one more try
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
                Err(other) => return Err(anyhow!(other)).context("calling Anthropic"),
            };
            if code == 400 {
                if let Some(first) = refused.take() {
                    // leaving the reasoning out did not help, so it was not the cause
                    bail!("Anthropic returned HTTP 400: {first}");
                }
                let carries_reasoning = messages.iter().any(|m| match &m.raw {
                    Some(Value::Array(blocks)) => blocks.iter().any(is_reasoning),
                    _ => false,
                });
                if !drop_reasoning && !self.strict_history && carries_reasoning {
                    // a 400 has many causes and no code that names this one:
                    // the API no longer accepts the signed reasoning, as when
                    // a saved conversation is carried on under another
                    // account. the same request without its reasoning tells
                    // the two apart.
                    refused = Some(detail);
                    drop_reasoning = true;
                    continue;
                }
            }
            // a spending cap answers 429 as well, and waiting does not lift it
            let capped = serde_json::from_str::<Value>(&detail).is_ok_and(|error| {
                error
                    .pointer("/error/details/error_code")
                    .and_then(Value::as_str)
                    == Some("enforced_spend_limit_reached")
            });
            if RETRYABLE.contains(&code) && !capped && tries < MAX_TRIES {
                let seconds = wait.unwrap_or(1 << tries).min(60);
                std::thread::sleep(Duration::from_secs(seconds));
                continue;
            }
            bail!("Anthropic returned HTTP {code}: {detail}");
        }
    }
}

/// The key under which an assistant turn from the Responses API is kept in
/// [`Message::raw`], so another adapter does not take it for its own.
const RESPONSES_RAW: &str = "openai_responses";
/// The one group all tools are offered in. On a ChatGPT plan the API takes
/// function tools only inside a group.
const TOOL_GROUP: &str = "ibexx";

/// OpenAI's Responses API on the ChatGPT plan of a person who signed in:
/// `POST {api}/responses`, streamed, with nothing stored on OpenAI's side.
///
/// As with [`Anthropic`], every request repeats the one before it and adds
/// to its end: the model's reasoning comes back sealed, and the API drops it
/// when what came before it has changed.
pub struct ChatGpt {
    pub endpoints: auth::Endpoints,
    /// Where the sign-in is kept. Read on every request, so a token renewed
    /// by another process is picked up.
    pub auth_file: PathBuf,
    pub model: String,
}

impl ChatGpt {
    pub fn new(model: impl Into<String>, auth_file: PathBuf) -> Self {
        ChatGpt {
            endpoints: auth::Endpoints::chatgpt(),
            auth_file,
            model: model.into(),
        }
    }

    /// The request body for one turn.
    pub fn request_body(&self, messages: &[Message], tools: &[ToolSpec]) -> Value {
        let lead = messages
            .iter()
            .take_while(|m| m.role == Role::System)
            .count();
        let instructions = messages[..lead]
            .iter()
            .map(|m| m.content.as_str())
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut input: Vec<Value> = Vec::new();
        for message in &messages[lead..] {
            match message.role {
                Role::User if !message.content.trim().is_empty() => {
                    input.push(json!({"role": "user", "content": message.content}));
                }
                // an explicit system message is refused on this route
                Role::System if !message.content.trim().is_empty() => {
                    input.push(json!({"role": "developer", "content": message.content}));
                }
                Role::User | Role::System => {}
                Role::Tool => input.push(json!({
                    "type": "function_call_output",
                    "call_id": message.tool_call_id.clone().unwrap_or_default(),
                    "output": message.content,
                })),
                Role::Assistant => {
                    match message.raw.as_ref().and_then(|raw| raw.get(RESPONSES_RAW)) {
                        // the items as the API sent them, sealed reasoning included
                        Some(Value::Array(items)) => input.extend(items.iter().cloned()),
                        _ => {
                            if !message.content.trim().is_empty() {
                                input
                                    .push(json!({"role": "assistant", "content": message.content}));
                            }
                            for call in &message.tool_calls {
                                input.push(json!({
                                    "type": "function_call",
                                    "call_id": call.id,
                                    "name": call.name,
                                    "namespace": TOOL_GROUP,
                                    "arguments": call.args.to_string(),
                                }));
                            }
                        }
                    }
                }
            }
        }
        let mut body = json!({
            "model": self.model,
            "input": input,
            // both are required on this route: nothing is kept on OpenAI's
            // side, and the answer arrives as a stream
            "store": false,
            "stream": true,
        });
        if !instructions.is_empty() {
            body["instructions"] = Value::String(instructions);
        }
        if !tools.is_empty() {
            let functions: Vec<Value> = tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.schema,
                    })
                })
                .collect();
            body["tools"] = json!([{
                "type": "namespace",
                "name": TOOL_GROUP,
                "description": "Tools for reading and changing the files of the project and running commands in it.",
                "tools": functions,
            }]);
        }
        body
    }

    /// Read a streamed answer to its end and turn it into a [`Completion`].
    /// Only the event that says the response completed counts as success.
    pub fn parse_stream(stream: impl Read) -> Result<Completion> {
        let mut items: Vec<Value> = Vec::new();
        let mut usage = Usage::default();
        let mut completed = false;
        let mut cut_off: Option<String> = None;
        let mut data = String::new();
        let mut handle = |data: &str| -> Result<()> {
            let Ok(event) = serde_json::from_str::<Value>(data) else {
                return Ok(());
            };
            match event.get("type").and_then(Value::as_str) {
                // the finished form of a message, a tool call or sealed
                // reasoning. the pieces that came before it are not needed.
                Some("response.output_item.done") => {
                    if let Some(item) = event.get("item") {
                        items.push(item.clone());
                    }
                }
                Some("response.completed") => {
                    completed = true;
                    let count =
                        |pointer: &str| event.pointer(pointer).and_then(Value::as_u64).unwrap_or(0);
                    usage = Usage {
                        input_tokens: count("/response/usage/input_tokens"),
                        output_tokens: count("/response/usage/output_tokens"),
                        cache_read_tokens: count(
                            "/response/usage/input_tokens_details/cached_tokens",
                        ),
                        cache_write_tokens: 0,
                    };
                }
                Some("response.incomplete") => {
                    cut_off = Some(
                        event
                            .pointer("/response/incomplete_details/reason")
                            .and_then(Value::as_str)
                            .unwrap_or("no reason given")
                            .to_string(),
                    );
                }
                Some("response.failed") => {
                    let error = event.pointer("/response/error").unwrap_or(&Value::Null);
                    bail!("{}", plan_error(error));
                }
                Some("error") => bail!("{}", plan_error(&event)),
                _ => {}
            }
            Ok(())
        };
        // server-sent events: `data:` lines, one event per blank line
        for line in BufReader::new(stream).lines() {
            let line = line.context("reading the answer")?;
            if let Some(rest) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(rest.trim_start());
            } else if line.is_empty() && !data.is_empty() {
                handle(&data)?;
                data.clear();
            }
        }
        if !data.is_empty() {
            handle(&data)?;
        }

        let mut text = Vec::new();
        let mut tool_calls = Vec::new();
        for item in &items {
            match item.get("type").and_then(Value::as_str) {
                Some("message") => {
                    for part in item
                        .get("content")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        if part.get("type").and_then(Value::as_str) == Some("output_text") {
                            if let Some(t) = part.get("text").and_then(Value::as_str) {
                                if !t.trim().is_empty() {
                                    text.push(t.to_string());
                                }
                            }
                        }
                    }
                }
                Some("function_call") => {
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("a tool call has no name"))?;
                    let raw = item
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    tool_calls.push(ToolCall {
                        id: item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        name: name.to_string(),
                        args: serde_json::from_str(raw)
                            .unwrap_or_else(|_| Value::String(raw.to_string())),
                    });
                }
                _ => {}
            }
        }
        if let Some(reason) = cut_off {
            if !tool_calls.is_empty() || text.is_empty() {
                bail!("the model's reply was cut off before it was usable ({reason})");
            }
        } else if !completed {
            bail!("the answer stopped before it was complete");
        }
        Ok(Completion {
            text: (!text.is_empty()).then(|| text.join("\n")),
            tool_calls,
            usage,
            raw: Some(json!({ RESPONSES_RAW: items })),
        })
    }
}

/// What to tell a person about an error on the plan route. The codes are
/// OpenAI's; an unknown one is shown as it came.
fn plan_error(error: &Value) -> String {
    let code = error.get("code").and_then(Value::as_str).unwrap_or("");
    let message = error.get("message").and_then(Value::as_str).unwrap_or("");
    match code {
        "subscription_sharing_usage_limit_exceeded" => {
            "the usage limit of the ChatGPT plan is reached. See https://chatgpt.com/settings/usage"
                .to_string()
        }
        "subscription_sharing_user_not_eligible" => {
            "this ChatGPT account cannot be used for requests from other apps".to_string()
        }
        "subscription_sharing_invalid_user" => {
            "OpenAI no longer accepts this sign-in: run `ibexx login chatgpt` again".to_string()
        }
        "" if message.is_empty() => format!("OpenAI reported an error: {error}"),
        "" => format!("OpenAI reported an error: {message}"),
        _ if message.is_empty() => format!("OpenAI reported an error: {code}"),
        _ => format!("OpenAI reported an error: {code}: {message}"),
    }
}

impl Model for ChatGpt {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> Result<Completion> {
        let url = format!("{}/responses", self.endpoints.api);
        let body = self.request_body(messages, tools);
        let mut tries = 0;
        loop {
            tries += 1;
            let token = auth::access_token(&self.endpoints, &self.auth_file)?;
            let sent = ureq::post(&url)
                .timeout(Duration::from_secs(600))
                .set("content-type", "application/json")
                .set("accept", "text/event-stream")
                .set("authorization", &format!("Bearer {token}"))
                .send_json(&body);
            let (code, wait, detail) = match sent {
                Ok(response) => match Self::parse_stream(response.into_reader()) {
                    Ok(completion) => return Ok(completion),
                    // a stream that broke off is worth one more try. an
                    // error the API named is not.
                    Err(e) if tries < 2 && e.to_string().contains("stopped before") => continue,
                    Err(e) => return Err(e),
                },
                Err(ureq::Error::Status(code, response)) => {
                    let wait = response
                        .header("retry-after")
                        .and_then(|s| s.trim().parse::<u64>().ok());
                    (code, wait, response.into_string().unwrap_or_default())
                }
                Err(_) if tries < 2 => {
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
                Err(other) => return Err(anyhow!(other)).context("calling OpenAI"),
            };
            // before the stream opens an error is `{"error": {...}}` or `{"detail": "..."}`
            let parsed: Value = serde_json::from_str(&detail).unwrap_or(Value::Null);
            let error = parsed.get("error").cloned().unwrap_or(Value::Null);
            let named = error.get("code").and_then(Value::as_str).unwrap_or("");
            // a plan at its limit answers 429 too, and waiting does not lift it
            let limit = named == "subscription_sharing_usage_limit_exceeded";
            if RETRYABLE.contains(&code) && !limit && tries < MAX_TRIES {
                let seconds = wait.unwrap_or(1 << tries).min(60);
                std::thread::sleep(Duration::from_secs(seconds));
                continue;
            }
            if !named.is_empty() {
                bail!("{} (HTTP {code})", plan_error(&error));
            }
            let shown = parsed
                .get("detail")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or(detail);
            if code == 401 {
                bail!("OpenAI did not accept the sign-in (HTTP 401): {shown}. If this keeps happening, run `ibexx login chatgpt` again");
            }
            bail!("OpenAI returned HTTP {code}: {shown}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "write_file".into(),
            description: String::new(),
            schema: json!({}),
        }]
    }

    #[test]
    fn text_embedded_tool_call_is_recovered() {
        // the exact shape Ollama returns for qwen2.5-coder
        let text = r#"{"name": "write_file", "arguments": {"path": "calc.py", "content": "x"}}"#;
        let calls = extract_text_tool_calls(text, &tools());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "write_file");
        assert_eq!(calls[0].args["path"], "calc.py");
    }

    #[test]
    fn fenced_text_embedded_tool_call_is_recovered() {
        let text = "```json\n{\"name\": \"write_file\", \"arguments\": {\"path\": \"a\", \"content\": \"\"}}\n```";
        assert_eq!(extract_text_tool_calls(text, &tools()).len(), 1);
    }

    #[test]
    fn arguments_given_as_a_json_string_are_parsed() {
        let text = r#"{"name": "write_file", "arguments": "{\"path\": \"a\", \"content\": \"\"}"}"#;
        let calls = extract_text_tool_calls(text, &tools());
        assert_eq!(calls[0].args["path"], "a");
    }

    #[test]
    fn plain_prose_is_not_a_tool_call() {
        assert!(extract_text_tool_calls("I wrote the file for you.", &tools()).is_empty());
    }

    #[test]
    fn json_answer_with_an_unknown_name_is_not_a_tool_call() {
        // a model legitimately answering in JSON must not be hijacked
        let text = r#"{"name": "Alice", "age": 30}"#;
        assert!(extract_text_tool_calls(text, &tools()).is_empty());
    }

    #[test]
    fn several_calls_after_a_sentence_are_all_recovered_in_order() {
        // the shape qwen2.5:7b fell into mid-session under another harness
        let text = "Let's write this and run the tests.\n```ilda\n{\"name\": \"write_file\", \"arguments\": {\"path\": \"a.py\", \"content\": \"x = 1\"}}\n{\"name\": \"write_file\", \"arguments\": {\"path\": \"b.py\", \"content\": \"y = 2\"}}\n```";
        let calls = extract_text_tool_calls(text, &tools());
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].args["path"], "a.py");
        assert_eq!(calls[1].args["path"], "b.py");
        assert_ne!(calls[0].id, calls[1].id);
    }

    #[test]
    fn calls_in_tool_call_tags_or_a_list_are_recovered() {
        let tagged =
            "<tool_call>{\"name\": \"write_file\", \"arguments\": {\"path\": \"a\"}}</tool_call>";
        assert_eq!(extract_text_tool_calls(tagged, &tools()).len(), 1);
        let list = "[{\"name\": \"write_file\", \"arguments\": {\"path\": \"a\"}}, {\"name\": \"write_file\", \"arguments\": {\"path\": \"b\"}}]";
        assert_eq!(extract_text_tool_calls(list, &tools()).len(), 2);
    }

    #[test]
    fn a_call_mentioned_in_the_middle_of_a_sentence_is_not_made() {
        let text = "You could send {\"name\": \"write_file\", \"arguments\": {\"path\": \"a\"}} to save it.";
        assert!(extract_text_tool_calls(text, &tools()).is_empty());
    }

    #[test]
    fn braces_inside_strings_do_not_end_a_call_early() {
        let text = "{\"name\": \"write_file\", \"arguments\": {\"path\": \"a.rs\", \"content\": \"fn main() { println!(\\\"}\\\"); }\"}}";
        let calls = extract_text_tool_calls(text, &tools());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].args["content"], "fn main() { println!(\"}\"); }");
    }

    #[test]
    fn an_object_that_never_closes_is_ignored() {
        let text = "{\"name\": \"write_file\", \"arguments\": {\"path\": \"a\"";
        assert!(extract_text_tool_calls(text, &tools()).is_empty());
    }
}
