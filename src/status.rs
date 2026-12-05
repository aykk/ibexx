//! Where the work stands, worked out from the event log alone.
//!
//! The agent says what its plan is with the `set_plan` tool. That is its own
//! account, and an account can run ahead of the facts: in the first live run
//! of this an agent ticked a step as done in the same reply that carried the
//! edit for it, and the edit then failed. So what a screen shows is not the
//! plan as sent but the plan held against what the log says happened:
//!
//! * a step called done in the same reply as a call that then failed or was
//!   declined is marked unconfirmed. The mark goes when the same call later
//!   goes through (the same file changed, the same command run), or when the
//!   agent calls the step done again in a later reply, having seen the
//!   failure;
//! * a step still in hand when the agent ends its turn normally is taken as
//!   done, and marked as taken so, not as said so;
//! * the time on a step runs while the agent has it in hand;
//! * a plan with nothing left on it is put away when the person's next
//!   message comes, so finished work is never shown as the work in hand.
//!
//! One reducer, fed one event at a time, so the command line and the app show
//! the same thing and the rules above can be tested without a screen.

use crate::eventlog::{Event, Record};
use crate::tools::ToolCall;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Done,
    Doing,
    Todo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    pub text: String,
    pub state: State,
    /// A choice the agent says it made on its own at this step.
    pub decided: Option<String>,
    /// Called done in the same reply as a call that failed or was declined,
    /// and neither has that call gone through since nor has the agent called
    /// the step done again.
    pub unconfirmed: bool,
    /// Never called done by the agent: it ended its turn with the step in hand.
    pub assumed: bool,
    /// How long the agent had the step in hand, in milliseconds, up to the
    /// last time it was put down.
    pub ms: u64,
    /// When the step was taken in hand, while its clock is running: a screen
    /// adds the time since then to `ms`.
    pub since: Option<u64>,
}

/// What a screen shows about where the work stands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Status {
    pub goal: String,
    pub steps: Vec<Step>,
}

impl Status {
    /// The status as lines of plain text, for a terminal. Empty when the
    /// agent set no plan.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.goal.is_empty() && self.steps.is_empty() {
            return lines;
        }
        lines.push(self.goal.clone());
        for step in &self.steps {
            let (mark, note) = match step.state {
                State::Done if step.unconfirmed => ("[!]", "a call sent with it failed"),
                State::Done if step.assumed => ("[x]", "taken as done, the agent did not say so"),
                State::Done => ("[x]", ""),
                State::Doing => ("[>]", ""),
                State::Todo => ("[ ]", ""),
            };
            let mut line = format!("{mark} {}", step.text);
            if step.ms >= 1000 {
                line.push_str(&format!("  {}", span(step.ms / 1000)));
            }
            if !note.is_empty() {
                line.push_str(&format!("  ({note})"));
            }
            lines.push(line);
            if let Some(decided) = &step.decided {
                lines.push(format!("    chose: {decided}"));
            }
        }
        lines
    }
}

/// A length of time in the two largest units that say something.
fn span(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
    }
}

/// A call that failed, and the steps that were called done alongside it.
#[derive(Debug)]
struct Doubt {
    /// What the call was for, so the same thing going through later lifts it.
    about: String,
    steps: Vec<String>,
}

/// Follows a session's events and keeps its [`Status`].
#[derive(Debug, Default)]
pub struct Tracker {
    status: Status,
    /// When each step in hand was taken in hand.
    since: HashMap<String, u64>,
    /// What each call was for.
    about: HashMap<String, String>,
    /// For every call still to be answered: the steps called done in the
    /// reply that made the call.
    riding: HashMap<String, Vec<String>>,
    doubts: Vec<Doubt>,
}

/// What a call is for: the file it changes, or else the tool and its target.
/// A failed edit of a file is made good by a later write to it.
fn about(call: &ToolCall) -> String {
    let target = ["path", "command", "pattern"]
        .iter()
        .find_map(|key| call.args.get(key).and_then(Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| call.args.to_string());
    match call.name.as_str() {
        "write_file" | "edit_file" => format!("change:{target}"),
        name => format!("{name}:{target}"),
    }
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// The status a whole log leaves behind.
    pub fn of(records: &[Record]) -> Status {
        let mut tracker = Tracker::new();
        for record in records {
            tracker.take(&record.event, record.ts_ms);
        }
        tracker.status
    }

    /// Take the next event, which happened at `at` (milliseconds). Says
    /// whether the status changed.
    pub fn take(&mut self, event: &Event, at: u64) -> bool {
        let before = self.status.clone();
        match event {
            Event::ModelResponse { tool_calls, .. } => {
                let mut called_done = Vec::new();
                for call in tool_calls.iter().filter(|c| c.name == "set_plan") {
                    called_done = self.plan(&call.args, at);
                }
                for call in tool_calls.iter().filter(|c| c.name != "set_plan") {
                    self.about.insert(call.id.clone(), about(call));
                    if !called_done.is_empty() {
                        self.riding.insert(call.id.clone(), called_done.clone());
                    }
                }
            }
            Event::GateDecision {
                call_id, decision, ..
            } if !decision.allowed() => self.failed(call_id),
            Event::ToolResult { call_id, ok, .. } => {
                if *ok {
                    self.riding.remove(call_id);
                    // what failed before has now gone through
                    if let Some(about) = self.about.remove(call_id) {
                        self.doubts.retain(|doubt| doubt.about != about);
                    }
                } else {
                    self.failed(call_id);
                }
            }
            Event::SessionEnd { reason } => {
                let finished = reason == "done";
                for step in &mut self.status.steps {
                    if step.state == State::Doing {
                        if let Some(since) = self.since.remove(&step.text) {
                            step.ms += at.saturating_sub(since);
                        }
                        if finished {
                            step.state = State::Done;
                            step.assumed = true;
                        }
                    }
                }
                self.since.clear();
                self.riding.clear();
            }
            Event::UserMessage { .. } | Event::SessionStart { .. } => {
                let all_done = self.status.steps.iter().all(|s| s.state == State::Done);
                if matches!(event, Event::UserMessage { .. }) && all_done {
                    // that plan was for the message before
                    self.status = Status::default();
                    self.doubts.clear();
                    self.riding.clear();
                }
                // work goes on: a step left in hand is in hand again
                for step in &self.status.steps {
                    if step.state == State::Doing {
                        self.since.entry(step.text.clone()).or_insert(at);
                    }
                }
            }
            _ => {}
        }
        for step in &mut self.status.steps {
            step.since = self.since.get(&step.text).copied();
            step.unconfirmed = step.state == State::Done
                && self
                    .doubts
                    .iter()
                    .any(|doubt| doubt.steps.contains(&step.text));
        }
        self.status != before
    }

    /// A call failed or was declined: the steps called done alongside it are
    /// not to be trusted yet.
    fn failed(&mut self, call_id: &str) {
        let about = self.about.get(call_id).cloned().unwrap_or_default();
        if let Some(steps) = self.riding.remove(call_id) {
            self.doubts.push(Doubt { about, steps });
        }
    }

    /// Take a plan as the agent sent it. Returns the steps whose "done" is
    /// new with this plan, or said again after a failure.
    fn plan(&mut self, args: &Value, at: u64) -> Vec<String> {
        let old: HashMap<String, Step> = self
            .status
            .steps
            .drain(..)
            .map(|step| (step.text.clone(), step))
            .collect();
        let mut called_done = Vec::new();
        let text_of = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|t| !t.is_empty())
        };
        self.status.goal = text_of(args.get("goal")).unwrap_or_default();
        let empty = Vec::new();
        for sent in args
            .get("steps")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
        {
            let Some(text) = text_of(sent.get("text")) else {
                continue;
            };
            let state = match sent.get("state").and_then(Value::as_str) {
                Some("done") => State::Done,
                Some("doing") => State::Doing,
                _ => State::Todo,
            };
            let was = old.get(&text);
            let mut ms = was.map_or(0, |s| s.ms);
            match (state, self.since.get(&text).copied()) {
                (State::Doing, None) => {
                    self.since.insert(text.clone(), at);
                }
                (State::Doing, Some(_)) => {}
                (_, Some(since)) => {
                    ms += at.saturating_sub(since);
                    self.since.remove(&text);
                }
                (_, None) => {}
            }
            let settled = was.is_some_and(|s| s.state == State::Done && !s.unconfirmed);
            if state == State::Done && !settled {
                // said for the first time, or said again by an agent that has
                // seen what failed. what was held against it is dropped, and
                // it rides on the calls sent with this plan.
                for doubt in &mut self.doubts {
                    doubt.steps.retain(|step| step != &text);
                }
                called_done.push(text.clone());
            }
            self.status.steps.push(Step {
                text,
                state,
                decided: text_of(sent.get("decided")),
                unconfirmed: false,
                // the agent has spoken about this step now
                assumed: false,
                ms,
                since: None,
            });
        }
        self.doubts.retain(|doubt| !doubt.steps.is_empty());
        // a step the new plan dropped stops its clock
        let kept: Vec<&String> = self.status.steps.iter().map(|s| &s.text).collect();
        self.since.retain(|text, _| kept.contains(&text));
        called_done
    }
}
