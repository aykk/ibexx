//! Where the work stands, worked out from the event log alone.
//!
//! The agent says what its plan is with the `set_plan` tool. That is its own
//! account, and an account can run ahead of the facts: in the first live run
//! of this an agent ticked a step as done in the same reply that carried the
//! edit for it, and the edit then failed. So what a screen shows is not the
//! plan as sent but the plan held against what the log says happened:
//!
//! * a step ticked in the same reply that carried its work, when that work
//!   then failed or was declined, is marked unconfirmed. The mark goes when
//!   the same call later goes through (the same file changed, the same
//!   command run), or when the agent calls the step done again in a later
//!   reply, having seen the failure;
//! * a step still in hand when the agent ends its turn normally is taken as
//!   done, and marked as taken so, not as said so. A step it never took in
//!   hand and never spoke of again is neither: once the agent has finished it
//!   is shown as not reported. In a live run the agent set its plan once,
//!   did all eight attempts and the report, and the screen ended up saying
//!   seven attempts were still to do;
//! * the time on a step runs while the agent has it in hand;
//! * a plan with nothing left on it is put away when the person's next
//!   message comes, so finished work is never shown as the work in hand;
//! * the plan is as old as the agent's last word on it. An agent keeps it up
//!   to date when it sees fit, and in a live run the screen still said
//!   "attempt 1" while the work was on attempt 4. So the status counts the
//!   steps taken since the plan was last sent, and a screen can say so.
//!
//! Whose work a failed call was is not in the log, so it is worked out. The
//! agent is told to tick a step only after seeing its results, and to keep a
//! step in hand while its calls are being sent. So the calls of a reply
//! belong to the steps in hand after it, and a failure among them says
//! nothing against a tick given in that reply for work done before: a file
//! not found while starting step two is no reason to doubt step one. What
//! does speak against a tick:
//!
//! * the failed call names a file that the ticked step names;
//! * failing that, the step went straight to done without ever being in
//!   hand, so its work can only have been in this reply;
//! * or nothing is in hand and nothing was skipped, so the calls of the
//!   reply can only belong to the steps just ticked.
//!
//! This leaves one early tick unseen: a step in hand ticked beside its own
//! last call, with the next step taken in hand in the same reply, when
//! neither names the file. The first rule, doubting every tick in a reply
//! with a failure, saw that one too, and in a live run marked four steps
//! for one failed edit, three of them wrongly. An alarm that is mostly false
//! stops being read.
//!
//! One reducer, fed one event at a time, so the command line and the app show
//! the same thing and the rules above can be tested without a screen.

use crate::eventlog::{Event, Record};
use crate::tools::ToolCall;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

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
    /// Ticked in the same reply that carried its work, and that work failed
    /// or was declined; neither has the same call gone through since nor has
    /// the agent called the step done again.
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
    /// Tool calls made since the agent last sent its plan. The plan can be
    /// that many steps behind the work.
    pub calls_since: u32,
    /// The agent has ended its turn in the normal way. A step still open
    /// then is one it did not report on, which is not the same as left.
    pub finished: bool,
}

impl Status {
    /// The status as lines of plain text, for a terminal. Empty when the
    /// agent set no plan. A tick marked "assumed" is one the agent never
    /// gave: it finished with the step in hand.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.goal.is_empty() && self.steps.is_empty() {
            return lines;
        }
        lines.push(self.goal.clone());
        for step in &self.steps {
            let (mark, note) = match step.state {
                State::Done if step.unconfirmed => ("[!]", "a call sent with it failed"),
                State::Done if step.assumed => ("[x]", "assumed"),
                State::Done => ("[x]", ""),
                State::Doing => ("[>]", ""),
                State::Todo if self.finished => ("[?]", "not reported"),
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

/// A call that failed, and the ticks it speaks against.
#[derive(Debug)]
struct Doubt {
    /// What the call was for, so the same thing going through later lifts it.
    about: String,
    steps: Vec<String>,
}

/// What a reply's plan said, kept for each call sent with it until the
/// call's result is in.
#[derive(Debug, Clone, Default)]
struct Sent {
    /// Ticked without ever having been in hand, or ticked again after a doubt.
    skipped: Vec<String>,
    /// Ticked after being in hand in an earlier reply.
    earlier: Vec<String>,
    /// In hand after this reply's plan.
    in_hand: Vec<String>,
}

impl Sent {
    /// The ticks a failed call speaks against. `file` is the name of the
    /// file the call was for, in lower case, when it was for one.
    fn doubted(&self, file: Option<&str>) -> Vec<String> {
        let names = |step: &&String| file.is_some_and(|file| step.to_lowercase().contains(file));
        let ticked = || self.skipped.iter().chain(&self.earlier);
        if ticked().chain(&self.in_hand).any(|step| names(&step)) {
            return ticked().filter(names).cloned().collect();
        }
        if self.skipped.is_empty() && self.in_hand.is_empty() {
            return self.earlier.clone();
        }
        self.skipped.clone()
    }
}

/// Follows a session's events and keeps its [`Status`].
#[derive(Debug, Default)]
pub struct Tracker {
    status: Status,
    /// When each step in hand was taken in hand.
    since: HashMap<String, u64>,
    /// What each call was for.
    about: HashMap<String, String>,
    /// For every call still to be answered: what the plan of its reply said.
    riding: HashMap<String, Sent>,
    /// The steps that have been in hand at some time.
    handled: HashSet<String>,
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
                let mut sent = Sent::default();
                for call in tool_calls.iter().filter(|c| c.name == "set_plan") {
                    sent = self.plan(&call.args, at);
                }
                let ticked = !(sent.skipped.is_empty() && sent.earlier.is_empty());
                let planned = tool_calls.iter().any(|c| c.name == "set_plan");
                let others = tool_calls.iter().filter(|c| c.name != "set_plan").count() as u32;
                if planned {
                    // the calls sent with a plan are the ones it speaks of
                    self.status.calls_since = 0;
                } else if !self.status.steps.is_empty() {
                    self.status.calls_since += others;
                }
                for call in tool_calls.iter().filter(|c| c.name != "set_plan") {
                    self.about.insert(call.id.clone(), about(call));
                    if ticked {
                        self.riding.insert(call.id.clone(), sent.clone());
                    }
                }
                // from the next reply on, these have been in hand before
                self.handled.extend(sent.in_hand);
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
                self.status.finished = finished && !self.status.steps.is_empty();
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
                self.about.clear();
            }
            Event::UserMessage { .. } | Event::SessionStart { .. } => {
                let all_done = self.status.steps.iter().all(|s| s.state == State::Done);
                if matches!(event, Event::UserMessage { .. }) && all_done {
                    // that plan was for the message before
                    self.status = Status::default();
                    self.doubts.clear();
                    self.riding.clear();
                    self.handled.clear();
                }
                self.status.finished = false;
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

    /// A call failed or was declined: the ticks it speaks against are not to
    /// be trusted yet.
    fn failed(&mut self, call_id: &str) {
        let about = self.about.remove(call_id).unwrap_or_default();
        let Some(sent) = self.riding.remove(call_id) else {
            return;
        };
        // "change:src/a.py" is for the file a.py. a command names no file.
        let file = about
            .strip_prefix("change:")
            .or_else(|| about.strip_prefix("read_file:"))
            .map(|path| {
                path.rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(path)
                    .to_lowercase()
            })
            .filter(|name| name.len() >= 3);
        let steps = sent.doubted(file.as_deref());
        if !steps.is_empty() {
            self.doubts.push(Doubt { about, steps });
        }
    }

    /// Take a plan as the agent sent it. Returns what it ticked for the
    /// first time, or again after a doubt, and what it has in hand.
    fn plan(&mut self, args: &Value, at: u64) -> Sent {
        let old: HashMap<String, Step> = self
            .status
            .steps
            .drain(..)
            .map(|step| (step.text.clone(), step))
            .collect();
        let mut said = Sent::default();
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
                // seen what failed. what was held against it is dropped.
                for doubt in &mut self.doubts {
                    doubt.steps.retain(|step| step != &text);
                }
                let doubted = was.is_some_and(|s| s.unconfirmed);
                if self.handled.contains(&text) && !doubted {
                    said.earlier.push(text.clone());
                } else {
                    said.skipped.push(text.clone());
                }
            }
            if state == State::Doing {
                said.in_hand.push(text.clone());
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
        said
    }
}
