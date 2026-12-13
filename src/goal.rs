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
//!
//! The reviewer is new each round, but it is told what the rounds before
//! came to: one that knew nothing of them asked for a thing, saw it done,
//! and in the next round's place another asked for it to be taken out. And
//! when a round breaks a check that passed before it, that round's changes
//! are undone, so the work goes on from files the checks pass on and not
//! from the breakage.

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
/// How many files that are not text are named below the changed lines.
const NOT_TEXT_NAMED: usize = 20;
/// How many places that hold ignored files are named.
const IGNORED_PLACES: usize = 20;
/// Begins what a change holds besides the lines shown. Whoever reads a
/// change file by file goes by it: nothing below it is one file's change.
pub(crate) const ALSO_CHANGED: &str = "Also changed, and not shown line by line:";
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
    how: How,
}

/// What a round's reviewer is asked about: the task, which round this is,
/// and what the rounds before it came to.
struct Asked<'a> {
    task: &'a str,
    round: usize,
    history: &'a [String],
}

/// How a round failed.
enum How {
    /// this check, in this way, with these last lines of its output
    Check {
        command: String,
        ended: String,
        tail: String,
    },
    /// what the reviewer said was missing or wrong
    Review { said: String },
    /// nothing was judged: the person stopped the work, or the reviewer
    /// came back without a verdict. the loop ends here, with this as why
    Ended(String),
}

/// Whether the person has asked for the work to stop.
fn stopped(agent: &Agent) -> bool {
    agent
        .stop
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
}

/// The end of what a check wrote, of each of its two outputs. Taken as one
/// text, sixty lines of warnings on the second hid every failed test on
/// the first: the agent was told a check failed and shown nothing of why.
fn tails(out: &crate::tools::ShOutput) -> String {
    let written = last_lines(
        &String::from_utf8_lossy(&out.stdout),
        TAIL_LINES,
        TAIL_CHARS,
    );
    let warned = last_lines(
        &String::from_utf8_lossy(&out.stderr),
        TAIL_LINES / 2,
        TAIL_CHARS / 2,
    );
    match (written.trim().is_empty(), warned.trim().is_empty()) {
        (false, false) => format!("{written}\n[stderr]\n{warned}"),
        (false, true) => written,
        (true, false) => warned,
        (true, true) => String::new(),
    }
}

/// The most of one earlier round that the next reviewer is told.
const HISTORY_CHARS: usize = 600;

fn short(text: &str, most: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= most {
        one_line
    } else {
        format!("{}...", one_line.chars().take(most).collect::<String>())
    }
}

/// The checks a folder's kind of project comes with, for `--until auto`:
/// its tests, and its type check where that is a command of its own. By
/// the files at the folder's top, in a fixed order. Empty when nothing
/// there says how the project is checked.
pub fn detect_checks(workspace: &Path) -> Vec<String> {
    let has = |name: &str| workspace.join(name).is_file();
    let mut found = Vec::new();
    if has("Cargo.toml") {
        found.push("cargo test".to_string());
    }
    if has("go.mod") {
        found.push("go test ./...".to_string());
    }
    if has("package.json") {
        let scripts = std::fs::read_to_string(workspace.join("package.json"))
            .ok()
            .and_then(|text| {
                serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}')).ok()
            })
            .and_then(|json| json.get("scripts").cloned())
            .unwrap_or_default();
        let script = |name: &str| scripts.get(name).and_then(serde_json::Value::as_str);
        let runner = if has("pnpm-lock.yaml") {
            "pnpm"
        } else if has("yarn.lock") {
            "yarn"
        } else if has("bun.lock") || has("bun.lockb") {
            "bun"
        } else {
            "npm"
        };
        if script("typecheck").is_some() {
            found.push(format!("{runner} run typecheck"));
        } else if has("tsconfig.json") {
            // not fetched when it is not installed: with nobody at a
            // terminal npx would download and run whatever is called `tsc`
            found.push("npx --no-install tsc --noEmit".to_string());
        }
        // the line npm writes into a new project is no test
        if script("test").is_some_and(|line| !line.contains("no test specified")) {
            found.push(format!("{runner} run test"));
        }
    }
    let pytest = has("pytest.ini")
        || std::fs::read_to_string(workspace.join("pyproject.toml"))
            .is_ok_and(|text| text.contains("[tool.pytest"))
        || ((has("pyproject.toml") || has("setup.py") || has("setup.cfg"))
            && (workspace.join("tests").is_dir() || workspace.join("test").is_dir()));
    if pytest {
        found.push("python -m pytest -q".to_string());
    }
    if found.is_empty() {
        let makes_test = std::fs::read_to_string(workspace.join("Makefile"))
            .is_ok_and(|text| text.lines().any(|line| line.starts_with("test:")));
        if makes_test {
            found.push("make test".to_string());
        }
    }
    found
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
        self.run_with(agent, messages, task, Vec::new(), carried, store)
    }

    /// As [`GoalLoop::run`], with the pictures the person sent beside the
    /// task. They go with the first round's message, as they go with any
    /// other: the app handed the loop the words alone, and a screenshot
    /// pasted with "Until done" switched on never reached the model.
    pub fn run_with(
        &self,
        agent: &mut Agent,
        messages: &mut Vec<Message>,
        task: &str,
        pictures: Vec<crate::tools::Image>,
        carried: bool,
        store: Option<&Store>,
    ) -> Result<Reached> {
        // a message that carries a conversation on is not handed a start
        // point. the folder as this message found it is taken here, so the
        // reviewer is shown what changed since, and not "nothing to show"
        let found = match (carried, store) {
            (true, Some(store)) => store.snapshot(&agent.ctx.workspace).ok(),
            _ => None,
        };
        let mut outcome = if carried {
            agent.follow_up_with(messages, task, pictures)?
        } else {
            agent.start_with(messages, task, pictures)?
        };
        let start_point = outcome.start_point.clone().or(found);
        let mut save_points = outcome.save_points.clone();
        let mut last_on: Option<String> = None;
        let mut escalated = false;
        // what each round so far came to, for the next round's reviewer
        let mut history: Vec<String> = Vec::new();
        // the files as they were when the checks last passed
        let mut good: Option<String> = None;
        // what the reviewer last asked for
        let mut points: Option<String> = None;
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
            let checked = self.check(agent, round)?;
            // the person pressed Stop while a check ran. the command was cut
            // off, which is no failure of the work: nothing is undone for it
            if matches!(
                checked.as_ref().map(|failed| &failed.how),
                Some(How::Ended(_))
            ) {
                return Ok(Reached {
                    met: false,
                    rounds: round,
                    why: "it was stopped".to_string(),
                    outcome,
                    start_point,
                    save_points,
                });
            }
            let failed = match checked {
                Some(mut failed) => {
                    let How::Check {
                        command,
                        ended,
                        tail,
                    } = &failed.how
                    else {
                        unreachable!("a check fails as a check")
                    };
                    // the checks passed before this round and one fails now:
                    // the round's changes are undone, and kept as a save point
                    let undone = match (store, &good) {
                        (Some(store), Some(to)) => {
                            let undone = store.restore_keeping(to, &agent.ctx.workspace)?;
                            agent.log.append(Event::RoundUndone {
                                round,
                                command: command.clone(),
                                to: to.clone(),
                                kept: undone.kept.clone(),
                            })?;
                            Some(undone.kept)
                        }
                        _ => None,
                    };
                    history.push(match &undone {
                        Some(_) => format!(
                            "Round {round}: the check `{command}` failed, having passed before, and that round's changes were undone."
                        ),
                        None => format!("Round {round}: the check `{command}` failed."),
                    });
                    if let Some(kept) = undone {
                        let asked = match &points {
                            Some(said) => format!(
                                " What the reviewer asked for before still stands:\n\n{said}\n\n"
                            ),
                            None => " ".to_string(),
                        };
                        failed.message = format!(
                            "The check `{command}` {ended}, and it passed before your last changes. Its last output:\n\n{tail}\n\nThose changes were undone: the files are as they were when the checks last passed. What you had is kept as save point {kept}.{asked}Make the change again without breaking the check, then say what you changed."
                        );
                    }
                    Some(failed)
                }
                None => {
                    // every check passes on these files: the place to come back to
                    // where the folder is too large for save points there
                    // is none: the work goes on, as the agent's own does
                    if let (Some(store), false) = (store, self.checks.is_empty()) {
                        good = store.snapshot(&agent.ctx.workspace).ok();
                    }
                    match &self.review {
                        Some(reviewer) => {
                            let failed = self.review(
                                agent,
                                reviewer,
                                Asked {
                                    task,
                                    round,
                                    history: &history,
                                },
                                store,
                                start_point.as_deref(),
                            )?;
                            if let Some(How::Review { said }) = failed.as_ref().map(|f| &f.how) {
                                history.push(format!(
                                    "Round {round}: the checks passed and the reviewer said FAIL: {}",
                                    short(said, HISTORY_CHARS)
                                ));
                                points = Some(said.clone());
                            }
                            failed
                        }
                        None => None,
                    }
                }
            };
            // the reviewer was cut off or ran out of turns: there is no
            // verdict to act on, and a round spent on none would be wasted
            if let Some(How::Ended(why)) = failed.as_ref().map(|failed| &failed.how) {
                return Ok(Reached {
                    met: false,
                    rounds: round,
                    why: why.clone(),
                    outcome,
                    start_point,
                    save_points,
                });
            }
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
            if stopped(agent) {
                return Ok(Some(Failed {
                    on: "it was stopped".to_string(),
                    message: String::new(),
                    how: How::Ended("it was stopped".to_string()),
                }));
            }
            let passed = out.code == Some(0) && !out.timed_out;
            let tail = tails(&out);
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
            let ended = if out.timed_out {
                format!("ran longer than {} seconds", self.timeout.as_secs())
            } else if let Some(why) = out.over_memory_words() {
                format!("was {why}")
            } else {
                match out.code {
                    Some(code) => format!("exited with {code}"),
                    None => "was ended by a signal".to_string(),
                }
            };
            return Ok(Some(Failed {
                on: format!("the check `{command}` failed"),
                message: format!(
                    "The check `{command}` {ended}. It has to pass before the task is done. Its last output:\n\n{tail}\n\nFix what it reports, then say what you changed."
                ),
                how: How::Check {
                    command: command.clone(),
                    ended,
                    tail,
                },
            }));
        }
        Ok(None)
    }

    /// A fresh reviewer reads the task and what changed: `None` for PASS.
    fn review(
        &self,
        agent: &Agent,
        (name, model): &(String, Arc<dyn Model>),
        Asked {
            task,
            round,
            history,
        }: Asked<'_>,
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
                // the code map too, when the agent it reviews has it
                crate::consult::reading_tools(agent.tools.get("topo").is_some()),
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
        let earlier = if history.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nThis is round {round}. What the rounds before it came to, so that you can see whether what was asked for then is done now, and that nothing asked for then is asked to be taken back:\n\n{}",
                history
                    .iter()
                    .map(|line| format!("- {line}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };
        let asked = format!(
            "The task:\n\n{task}\n\nWhat changed since the work began:\n\n{changes}{checks}{earlier}\n\nIs the task done? PASS or FAIL on the first line."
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
        // no verdict: stopped by the person, or out of turns or allowance.
        // it is not a FAIL, and the agent is not sent off to mend nothing
        if stopped(agent) || outcome.stop != Stop::Done {
            let why = if stopped(agent) {
                "it was stopped".to_string()
            } else {
                "the reviewer gave no verdict: it ran out of turns or allowance".to_string()
            };
            return Ok(Some(Failed {
                on: why.clone(),
                message: String::new(),
                how: How::Ended(why),
            }));
        }
        let said = outcome.text.unwrap_or_default();
        let (passed, said) = verdict(&said);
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
            how: How::Review { said },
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
///
/// The lines shown are the work: text files that no ignore file leaves out.
/// A climb's save points hold ignored files too, so that an attempt cannot
/// hide state in one, and a project's tests leave hundreds behind. In the
/// first judged climbs on Python projects up to 645 of a diff's 657 lines
/// named `.pyc` files, and pytest's cache filled the room there is before
/// the change itself was reached: the reviewer was asked about a change it
/// was not shown. So those are counted after the work, by where they are,
/// and files that are not text are named after it.
pub(crate) fn changes_since(store: &Store, start: &str, workspace: &Path) -> Result<String> {
    let diff = store.changed_since(start, workspace)?;
    let mut paths: Vec<&str> = diff
        .changed
        .iter()
        .chain(&diff.added)
        .chain(&diff.removed)
        .map(String::as_str)
        .collect();
    paths.sort();
    if paths.is_empty() {
        return Ok("Nothing changed.".to_string());
    }
    let ignored = store.left_out(start, workspace, &paths)?;
    let mut text = String::new();
    let mut not_text: Vec<String> = Vec::new();
    for file in paths.iter().filter(|file| !ignored.contains(**file)) {
        let change = store.file_change(start, workspace, file)?;
        if change.binary {
            not_text.push(format!(
                "{file}: {}, not text or too long to show\n",
                change.state
            ));
            continue;
        }
        text.push_str(&crate::diff::unified(file, &change.hunks));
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
    if text.is_empty() && not_text.is_empty() {
        // said, or a change of caches alone reads as a change of the work
        text.push_str("No file that the project keeps was changed.\n");
    }
    for line in not_text.iter().take(NOT_TEXT_NAMED) {
        text.push_str(line);
    }
    let more = not_text.len().saturating_sub(NOT_TEXT_NAMED);
    if more == 0 && ignored.is_empty() {
        return Ok(text);
    }
    let files = |n: usize| if n == 1 { "file" } else { "files" };
    text.push_str(ALSO_CHANGED);
    text.push('\n');
    if more > 0 {
        text.push_str(&format!("{more} more {} that are not text.\n", files(more)));
    }
    if !ignored.is_empty() {
        text.push_str(&format!(
            "{} {} that an ignore file leaves out, as it does caches and build output:\n",
            ignored.len(),
            files(ignored.len())
        ));
        // by the folder at the top that holds them: a line for each of
        // hundreds of files is what took the room of the work. a file of
        // the folder itself has its own line.
        let mut places: std::collections::BTreeMap<&str, (usize, &str)> = Default::default();
        for file in paths.iter().filter(|file| ignored.contains(**file)) {
            let place = file.split_once('/').map_or(*file, |(top, _)| top);
            places.entry(place).or_insert((0, *file)).0 += 1;
        }
        for (place, (count, one)) in places.iter().take(IGNORED_PLACES) {
            match count {
                1 => text.push_str(&format!("{one}\n")),
                n => text.push_str(&format!("{place}/: {n} files, {one} among them\n")),
            }
        }
        let unnamed = places.len().saturating_sub(IGNORED_PLACES);
        if unnamed > 0 {
            text.push_str(&format!("and what is in {unnamed} more places\n"));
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
