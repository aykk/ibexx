//! Model adapters: the kernel only knows the [`Model`] trait.
//!
//! Two adapters ship in this version:
//!
//! * [`ScriptedModel`] replays a fixed list of responses. It makes the loop
//!   testable and deterministic without a network.
//! * [`OpenAiCompat`] speaks the chat-completions wire format that most
//!   providers and local servers accept.

use crate::tools::ToolCall;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;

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
        }
    }

    pub fn tool(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Message {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.into()),
        }
    }

    fn plain(role: Role, text: impl Into<String>) -> Self {
        Message {
            role,
            content: text.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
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
        };
        Ok(Completion {
            text,
            tool_calls,
            usage,
        })
    }
}

/// Strip a ```lang ... ``` fence if the whole text is wrapped in one; otherwise
/// return the text unchanged.
fn strip_code_fence(text: &str) -> &str {
    let t = text.trim();
    let Some(rest) = t.strip_prefix("```") else {
        return t;
    };
    let rest = match rest.split_once('\n') {
        Some((_lang, body)) => body,
        None => rest,
    };
    rest.strip_suffix("```").unwrap_or(rest).trim()
}

/// Some models, notably local ones behind ollama's openai-compat endpoint,
/// return a tool call as json in `content` instead of in `tool_calls`. Recover
/// one when the content is a single json object naming a known tool, so a
/// name collision with a model that just answers in json cannot hijack a turn.
fn extract_text_tool_call(text: &str, tools: &[ToolSpec]) -> Option<ToolCall> {
    let value: Value = serde_json::from_str(strip_code_fence(text)).ok()?;
    let obj = value.as_object()?;
    let name = obj.get("name")?.as_str()?;
    if !tools.iter().any(|t| t.name == name) {
        return None;
    }
    let args = match obj.get("arguments").or_else(|| obj.get("parameters")) {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
        Some(other) => other.clone(),
        None => json!({}),
    };
    Some(ToolCall {
        id: "call_text_1".to_string(),
        name: name.to_string(),
        args,
    })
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
        let mut request = ureq::post(&url).set("content-type", "application/json");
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
        // recover a tool call the model put in text instead of `tool_calls`.
        if completion.tool_calls.is_empty() {
            if let Some(text) = completion.text.clone() {
                if let Some(call) = extract_text_tool_call(&text, tools) {
                    completion.tool_calls.push(call);
                    completion.text = None;
                }
            }
        }
        Ok(completion)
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
        // the exact shape ollama returns for qwen2.5-coder
        let text = r#"{"name": "write_file", "arguments": {"path": "calc.py", "content": "x"}}"#;
        let call = extract_text_tool_call(text, &tools()).expect("should recover a call");
        assert_eq!(call.name, "write_file");
        assert_eq!(call.args["path"], "calc.py");
    }

    #[test]
    fn fenced_text_embedded_tool_call_is_recovered() {
        let text = "```json\n{\"name\": \"write_file\", \"arguments\": {\"path\": \"a\", \"content\": \"\"}}\n```";
        assert!(extract_text_tool_call(text, &tools()).is_some());
    }

    #[test]
    fn arguments_given_as_a_json_string_are_parsed() {
        let text = r#"{"name": "write_file", "arguments": "{\"path\": \"a\", \"content\": \"\"}"}"#;
        let call = extract_text_tool_call(text, &tools()).expect("should recover a call");
        assert_eq!(call.args["path"], "a");
    }

    #[test]
    fn plain_prose_is_not_a_tool_call() {
        assert!(extract_text_tool_call("I wrote the file for you.", &tools()).is_none());
    }

    #[test]
    fn json_answer_with_an_unknown_name_is_not_a_tool_call() {
        // a model legitimately answering in json must not be hijacked
        let text = r#"{"name": "Alice", "age": 30}"#;
        assert!(extract_text_tool_call(text, &tools()).is_none());
    }
}
