//! The agent loop: one replaceable policy built on the kernel.
//!
//! Each turn the model proposes tool calls. Consecutive calls that are pure
//! reads run in parallel. Anything else runs in order, passes the gate, and is
//! preceded by a save point so the turn can be undone.

use crate::budget::{Budget, Exceeded};
use crate::effects::{Effect, Policy};
use crate::eventlog::{Event, EventLog};
use crate::model::{Live, Message, Model, Role, ToolSpec};
use crate::snapshot::Store;
use crate::tools::{truncate, Registry, ToolCall, ToolCtx, ToolOutput};
use anyhow::Result;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

pub const SYSTEM_PROMPT: &str = "You are a coding agent working inside a project workspace. \
Use the tools to inspect and change files. Read before you edit. Reads are free and run in \
parallel, so ask for several at once. Actions that change things may be declined; if one is \
declined, say what you needed and stop. When the task is done, reply with a short summary and \
no tool calls. For work that will take more than about five tool calls, show the person where \
it stands with set_plan: the goal and the steps as you start, and again as steps are finished or \
the plan changes, always sent along with your other tool calls. When the work is finished, send \
the final plan, every step done, together with your closing words. A small job needs no plan. \
Note a choice you made on your own as `decided` on its step.";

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
    /// no turn starts after this moment. a model call or a tool already
    /// running is left to finish, so a run can pass it by one turn.
    pub deadline: Option<Instant>,
    /// set from outside to stop the agent: no turn starts once it is true.
    /// like the deadline, it lets a model call or a tool already running finish.
    pub stop: Option<Arc<AtomicBool>>,
    /// Given the visible reply piece by piece while the model writes it, so
    /// a screen can show it at once. The log still gets the whole reply.
    pub on_text: Option<LiveSink>,
}

/// Where the pieces of a reply go while it is being written.
pub type LiveSink = Arc<dyn for<'a> Fn(Live<'a>) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The model replied without asking for tools.
    Done,
    MaxTurns,
    Budget(String),
    /// Whoever started the agent told it to stop.
    Stopped,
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

/// How many tool calls a plan may fall behind before the agent is told.
/// At six, one run of three passed over the first reminder and was thirteen
/// calls behind before it sent its plan again.
pub const PLAN_NUDGE_AFTER: u32 = 5;
/// How the reminder starts, so that one already given can be found again.
const PLAN_NUDGE: &str = "[The plan on the person's screen is behind the work.";

fn step_is_open(step: &serde_json::Value) -> bool {
    step.get("state").and_then(serde_json::Value::as_str) != Some("done")
}

fn steps_of(call: &ToolCall) -> &[serde_json::Value] {
    call.args
        .get("steps")
        .and_then(serde_json::Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// A reply that asks for nothing but to show a plan on which every step is
/// done. With words, it is the agent's closing reply.
fn closes_the_plan(calls: &[ToolCall]) -> bool {
    !calls.is_empty()
        && calls.iter().all(|call| call.name == "set_plan")
        && calls.last().is_some_and(|plan| {
            !steps_of(plan).is_empty() && !steps_of(plan).iter().any(step_is_open)
        })
}

/// The tool calls made since the agent last sent its plan, or since it was
/// last told the plan is behind, when that plan still has an open step.
/// Read from the conversation itself, so it holds across messages and after
/// a conversation is picked up again.
fn plan_behind(messages: &[Message]) -> Option<u32> {
    let mut calls = 0u32;
    let mut counting = true;
    for message in messages.iter().rev() {
        if message.role == Role::Tool && message.content.contains(PLAN_NUDGE) {
            counting = false;
        }
        if message.role != Role::Assistant || message.tool_calls.is_empty() {
            continue;
        }
        if let Some(plan) = message
            .tool_calls
            .iter()
            .rev()
            .find(|c| c.name == "set_plan")
        {
            return steps_of(plan).iter().any(step_is_open).then_some(calls);
        }
        if counting {
            calls += message.tool_calls.len() as u32;
        }
    }
    None
}

/// Read and clear a note file. The file is moved aside before it is read, so
/// a line written while this runs lands in a fresh file and is read next time
/// instead of being wiped.
pub fn take_note(path: &Path) -> Result<Option<String>> {
    match fs::metadata(path) {
        Ok(meta) if meta.len() > 0 => {}
        _ => return Ok(None),
    }
    let taken = path.with_extension("taken");
    // on Windows another program, such as a virus scanner looking at the file
    // that was just written, can hold it for a moment, and the move or the read
    // fails. that is not an error: the note stays where it is and is read on
    // the next look. failing here ended a turn and left the chat waiting.
    if fs::rename(path, &taken).is_err() {
        return Ok(None);
    }
    let Ok(text) = fs::read_to_string(&taken) else {
        let _ = fs::rename(&taken, path);
        return Ok(None);
    };
    let _ = fs::remove_file(&taken);
    // put an empty file back unless a writer already made a new one
    let _ = OpenOptions::new().create(true).append(true).open(path);
    let text = text.trim();
    Ok((!text.is_empty()).then(|| text.to_string()))
}

struct TurnSave<'a> {
    points: &'a mut Vec<String>,
    done: bool,
}

impl Agent {
    pub fn run(&self, task: &str) -> Result<Outcome> {
        self.start(&mut Vec::new(), task)
    }

    /// Run a task and leave the whole exchange in `messages`, so that
    /// [`Agent::follow_up`] can carry the conversation on.
    pub fn start(&self, messages: &mut Vec<Message>, task: &str) -> Result<Outcome> {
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
        messages.clear();
        messages.push(Message::system(SYSTEM_PROMPT));
        messages.push(Message::user(task));
        self.work(messages, start_point)
    }

    /// Carry a conversation on with another message from the person.
    /// `messages` is what [`Agent::start`] or an earlier follow-up left.
    pub fn follow_up(&self, messages: &mut Vec<Message>, text: &str) -> Result<Outcome> {
        self.log.append(Event::UserMessage {
            text: text.to_string(),
        })?;
        messages.push(Message::user(text));
        self.work(messages, None)
    }

    /// The loop: ask the model, run what it asks for, until it answers
    /// without asking for tools.
    fn work(&self, messages: &mut Vec<Message>, start_point: Option<String>) -> Result<Outcome> {
        let specs: Vec<ToolSpec> = self
            .tools
            .iter()
            .map(|tool| ToolSpec {
                name: tool.name().to_string(),
                description: tool.description().to_string(),
                schema: tool.schema(),
            })
            .collect();
        let mut save_points = Vec::new();
        let mut last_text = None;
        let mut turns = 0usize;

        let stop = loop {
            if turns >= self.max_turns {
                break Stop::MaxTurns;
            }
            if self
                .stop
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed))
            {
                break Stop::Stopped;
            }
            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                // without this a climb's time limit only held between attempts:
                // one attempt of a slow model ran 33 minutes past a 10-minute limit
                let reason = "the time limit was reached".to_string();
                self.log.append(Event::BudgetExceeded {
                    reason: reason.clone(),
                })?;
                break Stop::Budget(reason);
            }
            turns += 1;

            if let Some(text) = self.take_inbox()? {
                self.log.append(Event::UserMessage { text: text.clone() })?;
                messages.push(Message::user(text));
            }

            let completion = match &self.on_text {
                Some(sink) => self
                    .model
                    .complete_live(messages, &specs, &|piece| sink(piece))?,
                None => self.model.complete(messages, &specs)?,
            };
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
                if completion.text.is_some() {
                    messages.push(Message::reply(&completion));
                }
                // A note that arrived while the model was writing its closing
                // reply would otherwise be lost: the run would end unread.
                if let Some(text) = self.take_inbox()? {
                    self.log.append(Event::UserMessage { text: text.clone() })?;
                    messages.push(Message::user(text));
                    continue;
                }
                break Stop::Done;
            }

            // closing words that carry the final plan and ask for nothing
            // else are the end of the turn: answering the plan with another
            // request would buy a second closing reply and nothing more.
            // measured, that turn cost about a third of a session of small jobs.
            let closing = completion.text.is_some() && closes_the_plan(&completion.tool_calls);
            messages.push(Message::reply(&completion));
            let (mut outputs, exceeded) = self.execute(&completion.tool_calls, &mut save_points)?;
            // a plan the agent last sent some steps ago is behind the work,
            // and the person is looking at it. say so where the agent reads.
            let behind = plan_behind(messages).filter(|steps| *steps >= PLAN_NUDGE_AFTER);
            if let (Some(steps), Some(last)) = (behind, outputs.last_mut()) {
                last.content.push_str(&format!(
                    "\n\n{PLAN_NUDGE} It was last updated {steps} steps ago. Send set_plan together with your next calls, unless nothing on it has changed.]"
                ));
            }
            for (call, output) in completion.tool_calls.iter().zip(outputs) {
                messages.push(Message::tool(call.id.clone(), output.content));
            }
            if let Some(exceeded) = exceeded {
                break self.over_budget(exceeded)?;
            }
            if closing {
                if let Some(text) = self.take_inbox()? {
                    self.log.append(Event::UserMessage { text: text.clone() })?;
                    messages.push(Message::user(text));
                    continue;
                }
                break Stop::Done;
            }
        };

        self.log.append(Event::SessionEnd {
            reason: match &stop {
                Stop::Done => "done".to_string(),
                Stop::MaxTurns => "max_turns".to_string(),
                Stop::Budget(reason) => format!("budget: {reason}"),
                Stop::Stopped => "stopped".to_string(),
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
    pub fn take_inbox(&self) -> Result<Option<String>> {
        let Some(path) = &self.inbox else {
            return Ok(None);
        };
        take_note(path)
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
