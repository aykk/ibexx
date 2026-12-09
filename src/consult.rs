//! Consult agents: helpers that look and report, and cannot change anything.
//!
//! The agent sends one off with a question. The consult agent reads and
//! searches the project in a conversation of its own and hands back only its
//! answer, so what it read never fills up the conversation that sent it. It
//! has the tools that read and nothing else: no writing, no commands, no
//! network, no consult agents of its own. Several sent in one reply work at
//! the same time, as reads do.

use crate::agent::{Agent, Stop};
use crate::budget::Budget;
use crate::effects::{Effect, Policy};
use crate::eventlog::{Event, EventLog};
use crate::model::{Message, Model, Usage};
use crate::tools::{Registry, Returned, Spent, Tool, ToolCtx};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// What a consult agent is told before its question.
pub const CONSULT_BRIEF: &str = "You are a consult agent. Another agent sent you to find \
something out in this project and report back. You can read files, list directories and search. \
You cannot change anything and you cannot run commands. Work the answer out from the files \
themselves, not from what such a project usually looks like. Then reply once, with the answer \
first in plain words; then the places it rests on, each as `path:line`; then anything you could \
not find or are not sure of, said plainly. Give exact names, and short snippets where the wording \
matters. Be brief: your reply is all the other agent will see, and it has to act on it.";

/// How many turns a consult agent gets to find its answer.
const MAX_TURNS: usize = 24;
/// The tools a consult agent has: the ones that only read.
const READING: [&str; 3] = ["read_file", "list_dir", "search"];

static SENT: AtomicU64 = AtomicU64::new(0);

pub struct Consult {
    pub model: Arc<dyn Model>,
    /// The model's name, when it is not the conversation's own, so that what
    /// a consult agent used is priced at the right rate.
    pub model_name: Option<String>,
    /// The code map's tools too, when the agent that sends it has them: they
    /// only read, and a consult agent without them read file after file to
    /// find what one look at the map gives.
    pub topo: bool,
    /// The code map itself: at the top of its prompt, and beside its
    /// question a note on what the question names. A consult agent is a
    /// small model sent to find something, and in the test of exactly that
    /// (test F2, 32 tasks in four projects) it named the same files with a
    /// sixth fewer requests.
    pub map: bool,
}

/// Offer consult agents, run by `model`: with the code map's tools when
/// `topo`, and with the map itself when `map`.
pub fn register(
    tools: &mut Registry,
    model: &Arc<dyn Model>,
    model_name: Option<String>,
    topo: bool,
    map: bool,
) {
    tools.register(Arc::new(Consult {
        model: model.clone(),
        model_name,
        topo,
        map,
    }));
}

/// The tools that only read, out of the built-in ones, and the code map's.
pub fn reading_tools(topo: bool) -> Registry {
    let all = Registry::builtin();
    let mut reading = Registry::new();
    for name in READING {
        if let Some(tool) = all.get(name) {
            reading.register(tool);
        }
    }
    if topo {
        crate::topo::register(&mut reading);
    }
    reading
}

impl Tool for Consult {
    fn name(&self) -> &str {
        "consult"
    }
    fn description(&self) -> &str {
        "Send a consult agent to find something out in the project and report back. It reads and searches the files on its own, in a conversation of its own, and returns only its answer, so what it read does not fill up yours. It cannot change anything or run commands. Use it for a question that takes reading several files: where something is defined and used, how a part works, what a change would touch. Put the whole question in `task`, with what you already know: it has seen nothing of this conversation. Several sent in one reply work at the same time. For one file you already know, read it yourself."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task": {"type": "string", "description": "What to find out, in full, with what is already known."}
            },
            "required": ["task"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        self.run_full(ctx, args).map(|returned| returned.text)
    }
    fn run_full(&self, ctx: &ToolCtx, args: &Value) -> Result<Returned> {
        let task = args
            .get("task")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if task.is_empty() {
            bail!("`task` is missing: say what the consult agent should find out");
        }
        // its record is kept beside the sessions, under a name of its own
        let log_path = consult_dir(ctx).join("events.jsonl");
        let agent = Agent {
            // what is left of the task's allowance is all it may use. with
            // none of its own, a consult agent on a task allowed a thousand
            // tokens made four requests of fifty thousand. its spending is
            // counted against the task when it comes back, so this is an
            // allowance beside the task's, not a share of it.
            budget: match ctx.allowance.as_ref().and_then(Budget::tokens_left) {
                Some(left) => Budget::new(Some(left), None),
                None => Budget::unlimited(),
            },
            max_turns: MAX_TURNS,
            // the time limit of the work it is part of. with none of its
            // own it ran on for up to its turn limit, past a climb's limit.
            deadline: ctx.deadline,
            // the person's stop reaches the consult agent too: it ends at its next step
            stop: ctx.stop.clone(),
            // the map's note on what the question names goes beside it
            code_map: self.map,
            ..Agent::new(
                self.model.clone(),
                reading_tools(self.topo),
                Policy::read_only(),
                Arc::new(EventLog::open(&log_path)?),
                // the same folder and the same paths kept out of reach
                ctx.clone(),
            )
        };
        let mut brief = CONSULT_BRIEF.to_string();
        if self.map {
            // made once for the session and kept: a second consult agent finds it there
            brief.push_str(&crate::topo::prompt_map(ctx));
        }
        let mut messages = vec![Message::system(brief)];
        let outcome = agent.follow_up(&mut messages, task);

        // what it used, read from its own record. also when it failed part
        // way: the requests before that were paid for.
        let mut usage = Usage::default();
        for record in EventLog::read(&log_path)? {
            if let Event::ModelResponse { usage: used, .. } = record.event {
                usage.input_tokens += used.input_tokens;
                usage.output_tokens += used.output_tokens;
                usage.cache_read_tokens += used.cache_read_tokens;
                usage.cache_write_tokens += used.cache_write_tokens;
            }
        }
        let spent = Some(Spent {
            usage,
            searches: 0,
            model: self.model_name.clone(),
        });
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                return Ok(Returned {
                    text: format!("the consult agent failed: {error:#}"),
                    image: None,
                    spent,
                    failed: true,
                })
            }
        };
        let said = outcome.text.unwrap_or_default();
        let text = match outcome.stop {
            Stop::Done if !said.trim().is_empty() => said,
            Stop::Done => "The consult agent came back with no answer.".to_string(),
            Stop::Stopped => "The consult agent was stopped before it had an answer.".to_string(),
            Stop::Budget(reason) => {
                format!("The consult agent stopped before it had an answer: {reason}.")
            }
            _ => format!(
                "The consult agent ran out of turns before it had an answer. What it had last said: {}",
                if said.trim().is_empty() {
                    "nothing"
                } else {
                    said.trim()
                }
            ),
        };
        Ok(Returned {
            text,
            image: None,
            spent,
            failed: false,
        })
    }
}

/// A folder of its own for one consult agent's record.
fn consult_dir(ctx: &ToolCtx) -> PathBuf {
    let millis = crate::eventlog::now_ms();
    let n = SENT.fetch_add(1, Ordering::Relaxed);
    ctx.data
        .join("consults")
        .join(format!("{millis:013}-{}-{n}", std::process::id()))
}
