//! The web: search it, and read a page.
//!
//! Both tools hand the work to the model's provider, in a request of its own
//! that holds nothing of the conversation, and bring back the answer with the
//! pages it rests on. So a page's whole text never sits in the conversation,
//! and the gate asks before anything goes out, as for any call that reaches
//! the network.

use crate::effects::Effect;
use crate::model::{Found, Lookup, Model};
use crate::tools::{Registry, Returned, Spent, Tool, ToolCtx};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::sync::Arc;

/// Offer the web tools, when the model's provider can look things up.
pub fn register(tools: &mut Registry, model: &Arc<dyn Model>) {
    if !model.can_look_up() {
        return;
    }
    tools.register(Arc::new(WebSearch {
        model: model.clone(),
    }));
    tools.register(Arc::new(WebFetch {
        model: model.clone(),
    }));
}

pub struct WebSearch {
    pub model: Arc<dyn Model>,
}

pub struct WebFetch {
    pub model: Arc<dyn Model>,
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    let text = args
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if text.is_empty() {
        bail!("`{key}` is missing");
    }
    Ok(text)
}

/// The answer, then the pages it rests on.
fn returned(found: Found) -> Returned {
    let mut text = found.text;
    if !found.sources.is_empty() {
        text.push_str("\n\nSources:");
        for (url, title) in &found.sources {
            if title.is_empty() {
                text.push_str(&format!("\n- {url}"));
            } else {
                text.push_str(&format!("\n- {title}: {url}"));
            }
        }
    }
    Returned {
        text,
        image: None,
        spent: Some(Spent {
            usage: found.usage,
            searches: found.searches,
        }),
    }
}

impl Tool for WebSearch {
    fn name(&self) -> &str {
        "web_search"
    }
    fn description(&self) -> &str {
        "Search the web and get back what the pages say, with their addresses. Use it for what you do not know or what may have changed since you were trained: versions, prices, news, documentation. Ask one clear question per call, in full words. In your reply to the person, give the addresses you relied on."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "What to find out, as a question or a few clear words."}
            },
            "required": ["query"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Network
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        self.run_full(ctx, args).map(|returned| returned.text)
    }
    fn run_full(&self, _ctx: &ToolCtx, args: &Value) -> Result<Returned> {
        let query = text_arg(args, "query")?;
        self.model
            .look_up(Lookup::Search { query })?
            .map(returned)
            .ok_or_else(|| anyhow!("this model's provider cannot search the web"))
    }
}

impl Tool for WebFetch {
    fn name(&self) -> &str {
        "web_fetch"
    }
    fn description(&self) -> &str {
        "Read one web page or PDF and get the answer to a question about it. Give the full address and say what you want to know from the page. A page that is drawn by JavaScript may come back empty. In your reply to the person, give the address."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "The full address, starting with https:// or http://."},
                "question": {"type": "string", "description": "What you want to know from the page."}
            },
            "required": ["url", "question"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Network
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        self.run_full(ctx, args).map(|returned| returned.text)
    }
    fn run_full(&self, _ctx: &ToolCtx, args: &Value) -> Result<Returned> {
        let url = text_arg(args, "url")?;
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            bail!("`url` has to start with https:// or http://");
        }
        let question = text_arg(args, "question")?;
        self.model
            .look_up(Lookup::Read { url, question })?
            .map(returned)
            .ok_or_else(|| anyhow!("this model's provider cannot read web pages"))
    }
}
