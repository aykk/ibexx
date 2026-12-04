//! The agent loop: one replaceable policy built on the kernel.
//!
//! Each turn the model proposes tool calls. Consecutive calls that are pure
//! reads run in parallel. Anything else runs in order, passes the gate, and is
//! preceded by a save point so the turn can be undone.

use crate::budget::{Budget, Exceeded};
use crate::effects::{Effect, Policy};
use crate::eventlog::{Event, EventLog};
use crate::model::{Message, Model, ToolSpec};
use crate::snapshot::Store;
use crate::tools::{truncate, Registry, ToolCall, ToolCtx, ToolOutput};
use anyhow::Result;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

pub const SYSTEM_PROMPT: &str = "You are a coding agent working inside a project workspace. \
Use the tools to inspect and change files. Read before you edit. Reads are free and run in \
parallel, so ask for several at once. Actions that change things may be declined; if one is \
declined, say what you needed and stop. When the task is done, reply with a short summary and \
no tool calls.";

/// Label of the snapshot taken before the first change in a turn.
pub const SAVE_POINT: &str = "savepoint";
/// Label of the snapshot taken when a session starts.
pub const START_POINT: &str = "start";

pub struct Agent {
    pub model: Arc<dyn Model>,
    pub tools: Registry,
    pub policy: Policy,
    pub log: Arc<EventLog>,
    pub budget: Budget,
    pub ctx: ToolCtx,
    /// When present, a save point is taken before the first change of each turn.
    pub store: Option<Arc<Store>>,
    /// A file the person can write to mid-run to steer the agent.
    pub inbox: Option<PathBuf>,
    pub max_turns: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The model replied without asking for tools.
    Done,
    MaxTurns,
    Budget(String),
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub text: Option<String>,
    pub turns: usize,
    pub stop: Stop,
    /// Snapshot taken before the agent touched anything, if a store is set.
    pub start_point: Option<String>,
    /// Save points taken before each turn that changed something.
    pub save_points: Vec<String>,
}

struct TurnSave<'a> {
    points: &'a mut Vec<String>,
    done: bool,
}

impl Agent {
    pub fn run(&self, task: &str) -> Result<Outcome> {
        let start_point = match &self.store {
            Some(store) => {
                let id = store.snapshot(&self.ctx.workspace)?;
                self.log.append(Event::Snapshot {
                    id: id.clone(),
                    label: START_POINT.to_string(),
                })?;
                Some(id)
            }
            None => None,
        };
        self.log.append(Event::SessionStart {
            task: task.to_string(),
            snapshot: start_point.clone(),
        })?;

        let specs: Vec<ToolSpec> = self
            .tools
            .iter()
            .map(|tool| ToolSpec {
                name: tool.name().to_string(),
                description: tool.description().to_string(),
                schema: tool.schema(),
            })
            .collect();
        let mut messages = vec![Message::system(SYSTEM_PROMPT), Message::user(task)];
        let mut save_points = Vec::new();
        let mut last_text = None;
        let mut turns = 0usize;

        let stop = loop {
            if turns >= self.max_turns {
                break Stop::MaxTurns;
            }
            turns += 1;

            if let Some(text) = self.take_inbox()? {
                self.log.append(Event::UserMessage { text: text.clone() })?;
                messages.push(Message::user(text));
            }

            let completion = self.model.complete(&messages, &specs)?;
            self.log.append(Event::ModelResponse {
                text: completion.text.clone(),
                tool_calls: completion.tool_calls.clone(),
                usage: completion.usage,
            })?;
            if completion.text.is_some() {
                last_text = completion.text.clone();
            }
            if let Err(exceeded) = self.budget.charge_tokens(completion.usage.total()) {
                break self.over_budget(exceeded)?;
            }
            if completion.tool_calls.is_empty() {
                break Stop::Done;
            }

            messages.push(Message::assistant(
                completion.text.clone(),
                completion.tool_calls.clone(),
            ));
            let (outputs, exceeded) = self.execute(&completion.tool_calls, &mut save_points)?;
            for (call, output) in completion.tool_calls.iter().zip(outputs) {
                messages.push(Message::tool(call.id.clone(), output.content));
            }
            if let Some(exceeded) = exceeded {
                break self.over_budget(exceeded)?;
            }
        };

        self.log.append(Event::SessionEnd {
            reason: match &stop {
                Stop::Done => "done".to_string(),
                Stop::MaxTurns => "max_turns".to_string(),
                Stop::Budget(reason) => format!("budget: {reason}"),
            },
        })?;
        Ok(Outcome {
            text: last_text,
            turns,
            stop,
            start_point,
            save_points,
        })
    }

    fn over_budget(&self, exceeded: Exceeded) -> Result<Stop> {
        let reason = exceeded.to_string();
        self.log.append(Event::BudgetExceeded {
            reason: reason.clone(),
        })?;
        Ok(Stop::Budget(reason))
    }

    /// Read and clear the inbox, if someone wrote to it.
    fn take_inbox(&self) -> Result<Option<String>> {
        let Some(path) = &self.inbox else {
            return Ok(None);
        };
        let Ok(text) = fs::read_to_string(path) else {
            return Ok(None);
        };
        if text.trim().is_empty() {
            return Ok(None);
        }
        fs::write(path, "")?;
        Ok(Some(text.trim().to_string()))
    }

    /// A call that can run without asking and without ordering constraints.
    fn parallel_safe(&self, call: &ToolCall) -> bool {
        match self.tools.get(&call.name) {
            Some(tool) => {
                tool.effect(&call.args) == Effect::Read && self.policy.auto_allows(Effect::Read)
            }
            None => false,
        }
    }

    /// Run one turn's tool calls. Returns one output per call, in order, and
    /// the allowance error if one stopped the turn early.
    fn execute(
        &self,
        calls: &[ToolCall],
        save_points: &mut Vec<String>,
    ) -> Result<(Vec<ToolOutput>, Option<Exceeded>)> {
        let mut outputs = Vec::with_capacity(calls.len());
        let mut save = TurnSave {
            points: save_points,
            done: false,
        };
        let mut exceeded = None;
        let mut i = 0;
        while i < calls.len() {
            if exceeded.is_some() {
                outputs.push(ToolOutput {
                    ok: false,
                    content: "Not run: the allowance for this task is used up.".to_string(),
                });
                i += 1;
                continue;
            }

            let mut j = i;
            while j < calls.len() && self.parallel_safe(&calls[j]) {
                j += 1;
            }
            let results: Vec<Result<Result<ToolOutput, Exceeded>>> = if j - i >= 2 {
                let batch = &calls[i..j];
                i = j;
                thread::scope(|scope| {
                    let handles: Vec<_> = batch
                        .iter()
                        .map(|call| scope.spawn(move || self.run_call(call, None)))
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| h.join().expect("tool thread panicked"))
                        .collect()
                })
            } else {
                let call = &calls[i];
                i += 1;
                vec![self.run_call(call, Some(&mut save))]
            };

            for result in results {
                match result? {
                    Ok(output) => outputs.push(output),
                    Err(e) => {
                        outputs.push(ToolOutput {
                            ok: false,
                            content: "Not run: the allowance for this task is used up.".to_string(),
                        });
                        exceeded.get_or_insert(e);
                    }
                }
            }
        }
        Ok((outputs, exceeded))
    }

    /// Gate and run one call. The outer error is a harness failure; the inner
    /// one means the allowance ran out and the call was not run.
    fn run_call(
        &self,
        call: &ToolCall,
        save: Option<&mut TurnSave<'_>>,
    ) -> Result<Result<ToolOutput, Exceeded>> {
        if let Err(exceeded) = self.budget.charge_tool_call() {
            return Ok(Err(exceeded));
        }

        let Some(tool) = self.tools.get(&call.name) else {
            return Ok(Ok(self.finish(
                call,
                false,
                format!("Unknown tool `{}`.", call.name),
                0,
            )?));
        };

        let effect = tool.effect(&call.args);
        let decision = self.policy.decide(&call.name, &call.args, effect);
        self.log.append(Event::GateDecision {
            call_id: call.id.clone(),
            tool: call.name.clone(),
            effect,
            decision,
        })?;
        if !decision.allowed() {
            let text = format!(
                "Declined: `{}` has effect `{effect}`, which was not approved.",
                call.name
            );
            return Ok(Ok(self.finish(call, false, text, 0)?));
        }

        if effect != Effect::Read {
            if let (Some(store), Some(save)) = (&self.store, save) {
                if !save.done {
                    let id = store.snapshot(&self.ctx.workspace)?;
                    self.log.append(Event::Snapshot {
                        id: id.clone(),
                        label: SAVE_POINT.to_string(),
                    })?;
                    save.points.push(id);
                    save.done = true;
                }
            }
        }

        let started = Instant::now();
        let (ok, content) = match tool.run(&self.ctx, &call.args) {
            Ok(text) => (true, truncate(text)),
            Err(error) => (false, truncate(format!("Error: {error:#}"))),
        };
        let ms = started.elapsed().as_millis() as u64;
        Ok(Ok(self.finish(call, ok, content, ms)?))
    }

    fn finish(&self, call: &ToolCall, ok: bool, content: String, ms: u64) -> Result<ToolOutput> {
        self.log.append(Event::ToolResult {
            call_id: call.id.clone(),
            tool: call.name.clone(),
            ok,
            output: content.clone(),
            ms,
        })?;
        Ok(ToolOutput { ok, content })
    }
}
