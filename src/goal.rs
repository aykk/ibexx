//! The goal loop: the agent works on a task until the person's checks pass
//! and, when asked, a fresh reviewer agrees the task is done.
//!
//! After each round the checks run in the folder, in order; the first that
//! fails sends its output back to the agent as the next message. When they
//! all pass, a reviewer that has seen nothing of the conversation reads the
//! task and what changed, and answers PASS or FAIL with what is missing. A
//! FAIL goes back to the agent the same way. When the same check, or the
//! reviewer, fails two rounds in a row, the agent goes on with a stronger
//! model if one was named. Each check and each verdict is written to the
//! session's record.

use crate::agent::{Agent, Outcome, Stop};
use crate::effects::Policy;
use crate::eventlog::{Event, EventLog};
use crate::model::{Message, Model, Usage};
use crate::sandbox::Sandbox;
use crate::snapshot::Store;
use crate::tools::run_agent_sh;
use anyhow::{Context, Result};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// What the reviewer is told before the task.
pub const REVIEW_BRIEF: &str = "You are a reviewer. Another agent was given a task in this \
project and says it is done. You have not seen its conversation. Judge from the task, the changes \
and the files themselves whether the task is done and done right: it does what was asked, nothing \
asked for is missing, and it breaks nothing you can see. You can read files, list directories and \
search; you cannot change anything or run commands. Reply with PASS or FAIL alone on the first \
line. After FAIL, say what is missing or wrong, each point with `path:line` where it applies, as \
steps the other agent can act on. Fail only for what the task asked for or for a real fault, not \
for taste.";

/// How many turns the reviewer gets.
const REVIEW_TURNS: usize = 24;
/// The most of the diff the reviewer is handed; it reads the rest itself.
const DIFF_CHARS: usize = 60_000;
/// The most of a failed check's output sent back to the agent.
const TAIL_LINES: usize = 60;
const TAIL_CHARS: usize = 6_000;

static REVIEWS: AtomicU64 = AtomicU64::new(0);

pub struct GoalLoop {
    /// Commands that must exit 0, run in this order after each round.
    pub checks: Vec<String>,
    /// How long one check may run before it counts as failed.
    pub timeout: Duration,
    /// The sandbox the checks run in, as the agent's own commands do.
    pub sandbox: Option<Sandbox>,
    /// The model a fresh reviewer runs on, when the task must pass review too.
    pub review: Option<(String, Arc<dyn Model>)>,
    /// The most rounds: the first piece of work and each try after a failure.
    pub rounds: usize,
    /// The model the agent goes on with when it fails the same way twice in a row.
    pub escalate: Option<(String, Arc<dyn Model>)>,
}

/// How the loop ended.
#[derive(Debug)]
pub struct Reached {
    /// The checks passed and the reviewer, if asked, said PASS.
    pub met: bool,
    pub rounds: usize,
    /// Why it ended when the goal was not met.
    pub why: String,
    /// The agent's last round.
    pub outcome: Outcome,
    /// The save point from before the first round.
    pub start_point: Option<String>,
    /// Every save point the rounds took.
    pub save_points: Vec<String>,
}

/// What a failed round sends back, and what it failed on.
struct Failed {
    on: String,
    message: String,
}

impl GoalLoop {
    /// Work on `task` in rounds until the goal is met, a round ends without
    /// the agent finishing, or the rounds run out. `carried` sends the task
    /// as the next message of a conversation already under way.
    pub fn run(
        &self,
        agent: &mut Agent,
        messages: &mut Vec<Message>,
        task: &str,
        carried: bool,
        store: Option<&Store>,
    ) -> Result<Reached> {
        let mut outcome = if carried {
            agent.follow_up(messages, task)?
        } else {
            agent.start(messages, task)?
        };
        let start_point = outcome.start_point.clone();
        let mut save_points = outcome.save_points.clone();
        let mut last_on: Option<String> = None;
        let mut escalated = false;
        let rounds = self.rounds.max(1);
        for round in 1..=rounds {
            if outcome.stop != Stop::Done {
                let why = match &outcome.stop {
                    Stop::MaxTurns => "the agent reached its turn limit".to_string(),
                    Stop::Budget(reason) => reason.clone(),
                    Stop::Stopped => "it was stopped".to_string(),
                    Stop::Done => unreachable!(),
                };
                return Ok(Reached {
                    met: false,
                    rounds: round,
                    why,
                    outcome,
                    start_point,
                    save_points,
                });
            }
            let failed = match self.check(agent, round)? {
                Some(failed) => Some(failed),
                None => match &self.review {
                    Some(reviewer) => {
                        self.review(agent, reviewer, task, round, store, start_point.as_deref())?
                    }
                    None => None,
                },
            };
            let Some(failed) = failed else {
                return Ok(Reached {
                    met: true,
                    rounds: round,
                    why: String::new(),
                    outcome,
                    start_point,
                    save_points,
                });
            };
            if round == rounds {
                return Ok(Reached {
                    met: false,
                    rounds: round,
                    why: format!("{} after {round} round(s)", failed.on),
                    outcome,
                    start_point,
                    save_points,
                });
            }
            // failing the same way twice: a stronger model for what is left
            if last_on.as_deref() == Some(failed.on.as_str()) && !escalated {
                if let Some((name, model)) = &self.escalate {
                    agent.model = model.clone();
                    agent.log.append(Event::Model { name: name.clone() })?;
                    escalated = true;
                }
            }
            last_on = Some(failed.on);
            outcome = agent.follow_up(messages, &failed.message)?;
            save_points.extend(outcome.save_points.iter().cloned());
        }
        unreachable!("the last round returns")
    }

    /// Run the checks in order: the first that fails, or none.
    fn check(&self, agent: &Agent, round: usize) -> Result<Option<Failed>> {
        for command in &self.checks {
            let out = run_agent_sh(
                &agent.ctx.workspace,
                command,
                self.timeout,
                self.sandbox.as_ref(),
                &[],
                agent.stop.as_deref(),
            )
            .with_context(|| format!("running the check `{command}`"))?;
            let passed = out.code == Some(0) && !out.timed_out;
            let tail = last_lines(&out.combined(), TAIL_LINES, TAIL_CHARS);
            agent.log.append(Event::Check {
                round,
                command: command.clone(),
                code: out.code,
                passed,
                tail: if passed { String::new() } else { tail.clone() },
            })?;
            if passed {
                continue;
            }
            let how = if out.timed_out {
                format!("ran longer than {} seconds", self.timeout.as_secs())
            } else {
                match out.code {
                    Some(code) => format!("exited with {code}"),
                    None => "was ended by a signal".to_string(),
                }
            };
            return Ok(Some(Failed {
                on: format!("the check `{command}` failed"),
                message: format!(
                    "The check `{command}` {how}. It has to pass before the task is done. Its last output:\n\n{tail}\n\nFix what it reports, then say what you changed."
                ),
            }));
        }
        Ok(None)
    }

    /// A fresh reviewer reads the task and what changed: `None` for PASS.
    fn review(
        &self,
        agent: &Agent,
        (name, model): &(String, Arc<dyn Model>),
        task: &str,
        round: usize,
        store: Option<&Store>,
        start: Option<&str>,
    ) -> Result<Option<Failed>> {
        let n = REVIEWS.fetch_add(1, Ordering::Relaxed);
        let log_path = agent
            .ctx
            .data
            .join("reviews")
            .join(format!(
                "{:013}-{}-{n}",
                crate::eventlog::now_ms(),
                std::process::id()
            ))
            .join("events.jsonl");
        let reviewer = Agent {
            // what it spends is the run's, counted against the same allowance
            budget: agent.budget.clone(),
            max_turns: REVIEW_TURNS,
            deadline: agent.deadline,
            stop: agent.stop.clone(),
            ..Agent::new(
                model.clone(),
                crate::consult::reading_tools(false),
                Policy::read_only(),
                Arc::new(EventLog::open(&log_path)?),
                agent.ctx.clone(),
            )
        };
        let changes = match (store, start) {
            (Some(store), Some(start)) => changes_since(store, start, &agent.ctx.workspace)?,
            _ => "No save point was taken, so the changes cannot be shown: read the files."
                .to_string(),
        };
        let checks = if self.checks.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nThese checks pass: {}.",
                self.checks
                    .iter()
                    .map(|c| format!("`{c}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let asked = format!(
            "The task:\n\n{task}\n\nWhat changed since the work began:\n\n{changes}{checks}\n\nIs the task done? PASS or FAIL on the first line."
        );
        let mut conversation = vec![Message::system(REVIEW_BRIEF)];
        let outcome = reviewer.follow_up(&mut conversation, &asked);
        // what it used goes in the session's record, priced at its model's rate
        let mut usage = Usage::default();
        for record in EventLog::read(&log_path)? {
            if let Event::ModelResponse { usage: used, .. } = record.event {
                usage.input_tokens += used.input_tokens;
                usage.output_tokens += used.output_tokens;
                usage.cache_read_tokens += used.cache_read_tokens;
                usage.cache_write_tokens += used.cache_write_tokens;
            }
        }
        agent.log.append(Event::ToolSpent {
            call_id: format!("review-{round}"),
            tool: "review".to_string(),
            usage,
            searches: 0,
            model: Some(name.clone()),
        })?;
        let outcome = outcome.context("the reviewer failed")?;
        let said = outcome.text.unwrap_or_default();
        let (passed, said) = match outcome.stop {
            Stop::Done => verdict(&said),
            _ => (
                false,
                "The reviewer stopped before it gave a verdict.".to_string(),
            ),
        };
        agent.log.append(Event::Review {
            round,
            passed,
            said: said.clone(),
        })?;
        if passed {
            return Ok(None);
        }
        Ok(Some(Failed {
            on: "the reviewer said FAIL".to_string(),
            message: format!(
                "A reviewer who has not seen this conversation read the task and your changes, and says it is not done yet:\n\n{said}\n\nDeal with each point, then say what you changed."
            ),
        }))
    }
}

/// PASS or FAIL from the reviewer's first line, and what it said after.
/// Anything else is not a PASS.
pub fn verdict(said: &str) -> (bool, String) {
    let mut lines = said.lines().skip_while(|l| l.trim().is_empty());
    let first = lines.next().unwrap_or("").trim();
    let from = first.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
    let word: String = from
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_uppercase();
    // a reason on the verdict's own line, as in `FAIL: no tests`, is kept
    let same_line = from[word.len()..]
        .trim_start_matches(|c: char| !c.is_alphanumeric() && c != '`')
        .trim();
    let mut rest = lines
        .collect::<Vec<_>>()
        .join(
            "
",
        )
        .trim()
        .to_string();
    if !same_line.is_empty() {
        rest = if rest.is_empty() {
            same_line.to_string()
        } else {
            format!(
                "{same_line}
{rest}"
            )
        };
    }
    match word.as_str() {
        "PASS" => (true, rest),
        "FAIL" if rest.is_empty() => (false, "It gave no reason.".to_string()),
        "FAIL" => (false, rest),
        _ => (
            false,
            format!(
                "It did not answer PASS or FAIL. What it said: {}",
                said.trim()
            ),
        ),
    }
}

/// The changes since save point `start`, as a line diff, cut short past a length.
fn changes_since(store: &Store, start: &str, workspace: &Path) -> Result<String> {
    let diff = store.changed_since(start, workspace)?;
    let mut paths: Vec<&String> = diff
        .changed
        .iter()
        .chain(&diff.added)
        .chain(&diff.removed)
        .collect();
    paths.sort();
    if paths.is_empty() {
        return Ok("Nothing changed.".to_string());
    }
    let mut text = String::new();
    for file in paths {
        let change = store.file_change(start, workspace, file)?;
        if change.binary {
            text.push_str(&format!(
                "{file}: {}, not text or too long to show\n",
                change.state
            ));
        } else {
            text.push_str(&crate::diff::unified(file, &change.hunks));
        }
        if text.len() > DIFF_CHARS {
            let mut cut = DIFF_CHARS;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push_str("\n[the rest is cut short: read the files]\n");
            break;
        }
    }
    Ok(text)
}

/// The last lines of `text`, at most `max_chars` of them.
fn last_lines(text: &str, max_lines: usize, max_chars: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(max_lines);
    let mut tail = lines[from..].join("\n");
    if tail.len() > max_chars {
        let mut cut = tail.len() - max_chars;
        while !tail.is_char_boundary(cut) {
            cut += 1;
        }
        tail = tail[cut..].to_string();
    }
    tail
}
