//! Hill-climbing: try a change, score it, keep it only if the score improves.
//!
//! A climb is a loop over attempts. Each attempt starts from the best version
//! so far. When the agent finishes, the harness runs a scoring command. If the
//! number it prints is better, the attempt becomes the new best version;
//! otherwise the workspace is put back. Every attempt is recorded.
//!
//! A climbing loop fits whatever it is scored on, so a climb can also carry a
//! held-out command. It is measured on the starting version and on every kept
//! attempt, it never decides whether an attempt is kept, and neither its
//! number nor its output is ever shown to the agent.
//!
//! A goal that has no number is climbed with a [`Judge`] in place of the
//! scoring command: an attempt is kept only when the judge finds it closer to
//! the task than the best version so far, asked twice with the two versions
//! the other way round. The loop, the save points and the record are the same.

use crate::agent::Stop;
use crate::interrupt;
use crate::judge::{Asked, Closer, Judge};
use crate::sandbox::Sandbox;
use crate::snapshot::{Manifest, Store};
use crate::tools::{run_agent_sh, PathRules};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

/// How many earlier attempts the agent is told about.
const HISTORY_SHOWN: usize = 10;

/// Which direction counts as better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Goal {
    Max,
    Min,
}

impl Goal {
    /// True if `new` beats `best` by more than `min_delta`.
    pub fn improves(self, new: f64, best: f64, min_delta: f64) -> bool {
        match self {
            Goal::Max => new - best > min_delta,
            Goal::Min => best - new > min_delta,
        }
    }

    /// True if `value` is at least as good as `target`.
    pub fn reached(self, value: f64, target: f64) -> bool {
        match self {
            Goal::Max => value >= target,
            Goal::Min => value <= target,
        }
    }

    fn better(self) -> &'static str {
        match self {
            Goal::Max => "higher",
            Goal::Min => "lower",
        }
    }

    /// What the agent is asked to do to the score.
    fn verb(self) -> &'static str {
        match self {
            Goal::Max => "raise",
            Goal::Min => "lower",
        }
    }
}

impl FromStr for Goal {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "max" | "maximize" | "maximise" | "higher" => Ok(Goal::Max),
            "min" | "minimize" | "minimise" | "lower" => Ok(Goal::Min),
            other => Err(format!("unknown goal `{other}`: use max or min")),
        }
    }
}

/// The number a scoring command printed: the last non-empty line of its
/// standard output, which must be a number and nothing else.
pub fn parse_score(stdout: &str) -> Result<f64, String> {
    let last = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| "it printed nothing".to_string())?;
    match last.parse::<f64>() {
        Ok(value) if value.is_finite() => Ok(value),
        _ => Err(format!(
            "its last line of output was `{}`, which is not a number",
            one_line(last, 80)
        )),
    }
}

/// Show a score without noise digits.
pub fn fmt_num(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{value:.0}");
    }
    let fixed = format!("{value:.6}");
    let trimmed = fixed.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "0" || trimmed == "-0" {
        format!("{value:.3e}")
    } else {
        trimmed.to_string()
    }
}

fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}...", flat.chars().take(max).collect::<String>())
    }
}

fn last_lines(text: &str, max_lines: usize, max_chars: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(max_lines);
    let joined = lines[from..].join("\n");
    let count = joined.chars().count();
    if count <= max_chars {
        joined
    } else {
        joined.chars().skip(count - max_chars).collect()
    }
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

/// A command that prints a score.
#[derive(Debug, Clone)]
pub struct Scorer {
    pub command: String,
    pub timeout: Duration,
    /// Run the command this many times and take the median.
    pub repeat: usize,
    /// When set, run the command in this sandbox, so code it runs cannot read a
    /// hidden path or write a protected one.
    pub sandbox: Option<Sandbox>,
    /// How many times a climb measures the starting version, to learn how
    /// far the score moves when nothing changed. An attempt then has to beat
    /// the best by more than that spread. 1 measures it once and learns nothing.
    pub noise_runs: usize,
}

/// One measurement of a version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measured {
    /// The median of `runs`.
    pub value: f64,
    pub runs: Vec<f64>,
    pub ms: u64,
    /// The last lines the command printed on its final run.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tail: String,
}

impl Scorer {
    pub fn new(command: impl Into<String>) -> Self {
        Scorer {
            command: command.into(),
            timeout: Duration::from_secs(600),
            repeat: 1,
            sandbox: None,
            noise_runs: 1,
        }
    }

    /// Run the command in `workspace`. The error says why there is no score.
    pub fn measure(&self, workspace: &Path) -> Result<Measured, String> {
        let started = Instant::now();
        let repeat = self.repeat.max(1);
        let mut runs = Vec::with_capacity(repeat);
        let mut tail = String::new();
        for _ in 0..repeat {
            // it runs the code the agent wrote, so it gets no key either
            let out = run_agent_sh(
                workspace,
                &self.command,
                self.timeout,
                self.sandbox.as_ref(),
                &[],
                None,
            )
            .map_err(|e| format!("{e:#}"))?;
            if out.timed_out {
                return Err(format!(
                    "it ran longer than {} seconds",
                    self.timeout.as_secs()
                ));
            }
            if let Some(why) = out.over_memory_words() {
                return Err(format!("it was {why}"));
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            let value = parse_score(&stdout).map_err(|why| {
                let stderr = String::from_utf8_lossy(&out.stderr);
                match stderr.lines().rev().map(str::trim).find(|l| !l.is_empty()) {
                    Some(line) => {
                        format!("{why}; its last error line was `{}`", one_line(line, 120))
                    }
                    None => why,
                }
            })?;
            runs.push(value);
            tail = last_lines(&out.combined(), 30, 2000);
        }
        Ok(Measured {
            value: median(&runs),
            runs,
            ms: started.elapsed().as_millis() as u64,
            tail,
        })
    }
}

/// The `score` tool of a climb's own agent: the climb's scoring command,
/// run on the files as they are, so the agent can check a change before it
/// finishes. Without it an agent with no shell worked blind: in one test
/// every attempt to run the tests was declined, and the climb kept nothing
/// in 23 tasks of 23. It runs the scoring command only, never the held-out
/// one.
pub struct ScoreTool {
    pub scorer: Scorer,
    pub goal: Goal,
}

impl crate::tools::Tool for ScoreTool {
    fn name(&self) -> &str {
        "score"
    }
    fn description(&self) -> &str {
        "Run this climb's scoring command on the files as they are now, and see the score it gives and the last lines it printed. This is how the attempt is scored when you finish, so use it to check a change before you reply. Only the score you are climbing is shown: the held-out check is never run here."
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }
    /// it runs the person's own scoring command, which the climb runs after
    /// every attempt anyway, and which can write files as any command can
    fn effect(&self, _args: &serde_json::Value) -> crate::effects::Effect {
        crate::effects::Effect::Write
    }
    fn run(&self, ctx: &crate::tools::ToolCtx, _args: &serde_json::Value) -> Result<String> {
        // the folder the attempt works in, which in a round is a copy of its own
        Ok(match self.scorer.measure(&ctx.workspace) {
            Ok(measured) => {
                let runs = if measured.runs.len() > 1 {
                    let all: Vec<String> = measured.runs.iter().map(|r| fmt_num(*r)).collect();
                    format!(", the median of {}", all.join(", "))
                } else {
                    String::new()
                };
                let mut out = format!(
                    "Score: {} ({} is better{runs}).",
                    fmt_num(measured.value),
                    self.goal.better()
                );
                if !measured.tail.trim().is_empty() {
                    out.push_str("\n\nWhat it printed (last lines):\n");
                    out.push_str(measured.tail.trim_end());
                }
                out
            }
            Err(why) => format!("No score: {why}."),
        })
    }
}

/// The most of one attempt that a call of the `attempts` tool gives back.
const ATTEMPT_SHOWN: usize = 24_000;
/// The most kept of what an attempt said when it finished. Its change is
/// what the next attempt reads it for: an attempt that closed with pages of
/// words left no room for its own diff, which came last and was cut first.
const SAID_KEPT: usize = 2_000;
/// The most lines a search through the attempts gives back.
const ATTEMPT_HITS: usize = 60;

/// The `attempts` tool of a climb's own agent: what the attempts before
/// this one did, each as a whole. The prompt has one line an attempt: its
/// verdict, its score, a sentence it said. That tells the agent that a
/// change failed and not why, and an agent that cannot see why tries it
/// again in other words. A search over harnesses that gave its proposer the
/// code and the raw output of every earlier try did far better than one
/// that gave it scores and summaries (Meta-Harness, Lee et al. 2026: 50.0
/// against 34.9 median accuracy). It reads only the folder the climb writes
/// for it, where nothing of the held-out check is put: no score of it and
/// no line it printed. What an attempt can learn of that check is what the
/// climb's instructions already said in one line, and only with
/// `--holdout-gate`: that an attempt was thrown away for it.
pub struct AttemptsTool {
    pub dir: PathBuf,
}

impl AttemptsTool {
    /// The attempts on file, by number.
    fn on_file(&self) -> Vec<(usize, PathBuf)> {
        let mut found: Vec<(usize, PathBuf)> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|dent| {
                let path = dent.path();
                let n = path.file_stem()?.to_str()?.parse().ok()?;
                (path.extension()? == "txt").then_some((n, path))
            })
            .collect();
        found.sort();
        found
    }

    /// An attempt's change, a part for each file: its path, and its lines.
    fn change_of(about: &Path) -> Vec<(String, String)> {
        let text = fs::read_to_string(about.with_extension("diff")).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        let mut parts: Vec<(String, String)> = Vec::new();
        for (at, line) in lines.iter().enumerate() {
            // a file's part begins with its two header lines. a removed line
            // can read as the first of them, so the second is looked at too
            let begins = line.strip_prefix("--- a/").filter(|path| {
                lines
                    .get(at + 1)
                    .and_then(|next| next.strip_prefix("+++ b/"))
                    == Some(*path)
            });
            // a file that is not text has one line, and no header
            let alone = line
                .strip_suffix(", not text or too long to show")
                .and_then(|named| named.rsplit_once(": "))
                .map(|(path, _)| path);
            // what follows the files is no file's change: it is not shown
            // with the last of them when that one is asked for by itself
            let begins = match *line == crate::goal::ALSO_CHANGED {
                true => Some(""),
                false => begins.or(alone),
            };
            match (begins, parts.last_mut()) {
                (Some(path), _) => parts.push((path.to_string(), format!("{line}\n"))),
                (None, Some((_, part))) => {
                    part.push_str(line);
                    part.push('\n');
                }
                (None, None) => parts.push((String::new(), format!("{line}\n"))),
            }
        }
        parts
    }

    /// One attempt: what is said of it, then its change, file by file while
    /// there is room. The change has the room the words leave, and a file
    /// left out is named, so that it can be asked for by itself. With
    /// `only`, the change of the files whose path holds that text, alone.
    fn one(about: &Path, n: u64, only: Option<&str>) -> Result<String> {
        let parts = Self::change_of(about);
        let mut out = match only {
            Some(_) => String::new(),
            None => fs::read_to_string(about)?,
        };
        let wanted: Vec<&(String, String)> = match only {
            Some(only) => {
                let only = only.replace('\\', "/").to_lowercase();
                parts
                    .iter()
                    .filter(|(path, _)| path.to_lowercase().contains(&only))
                    .collect()
            }
            None => parts.iter().collect(),
        };
        if wanted.is_empty() {
            if let Some(only) = only {
                let have: Vec<&str> = parts
                    .iter()
                    .map(|(path, _)| path.as_str())
                    .filter(|path| !path.is_empty())
                    .collect();
                bail!(
                    "attempt {n} changed no file with `{only}` in its path; it changed {}",
                    match have.is_empty() {
                        true => "none that is kept".to_string(),
                        false => have.join(", "),
                    }
                );
            }
            return Ok(out);
        }
        if only.is_none() {
            out.push_str("\nIts change:\n");
        }
        let mut left_out: Vec<&str> = Vec::new();
        for (at, (path, part)) in wanted.iter().enumerate() {
            let room = ATTEMPT_SHOWN.saturating_sub(out.len());
            if part.len() <= room {
                out.push_str(part);
            } else if at == 0 {
                // the first file is shown as far as it goes: better than nothing of the change
                let mut cut = room;
                while !part.is_char_boundary(cut) {
                    cut -= 1;
                }
                out.push_str(&part[..cut]);
                let _ = write!(
                    out,
                    "\n[{path} is cut short here: {} more characters. `search` finds a line in it]\n",
                    part.len() - cut
                );
            } else if !path.is_empty() {
                left_out.push(path);
            }
        }
        if !left_out.is_empty() {
            let _ = writeln!(
                out,
                "[not shown for want of room, {} more file{}: {}. `attempts` with `attempt` {n} and `file` shows the change of one.]",
                left_out.len(),
                if left_out.len() == 1 { "" } else { "s" },
                left_out.join(", ")
            );
        }
        Ok(out)
    }
}

impl crate::tools::Tool for AttemptsTool {
    fn name(&self) -> &str {
        "attempts"
    }
    fn description(&self) -> &str {
        "Read what the earlier attempts of this climb did. With no argument: the list, one line an attempt. With `attempt`: that attempt whole, what it said when it finished, what the scoring command printed for it, and its change as a diff. With `attempt` and `file`: its change to the files whose path holds that text, for a change too long to show whole. With `search`: the lines of all attempts that hold that text. Before you try something, read the attempts like it, kept or thrown away: the diff and the scoring command's output say why one failed, which its one line in your instructions does not."
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "attempt": {"type": "integer", "minimum": 1, "description": "The number of the attempt to read whole."},
                "file": {"type": "string", "description": "With `attempt`: show its change to the files whose path holds this text, and nothing else."},
                "search": {"type": "string", "description": "Text to look for in every attempt, letters of either case."}
            }
        })
    }
    fn effect(&self, _args: &serde_json::Value) -> crate::effects::Effect {
        crate::effects::Effect::Read
    }
    fn run(&self, _ctx: &crate::tools::ToolCtx, args: &serde_json::Value) -> Result<String> {
        let on_file = self.on_file();
        if on_file.is_empty() {
            return Ok("No attempt is on file yet: this is the first.".to_string());
        }
        if let Some(n) = args.get("attempt").and_then(serde_json::Value::as_u64) {
            let Some((_, path)) = on_file.iter().find(|(at, _)| *at as u64 == n) else {
                let have: Vec<String> = on_file.iter().map(|(at, _)| at.to_string()).collect();
                bail!(
                    "there is no attempt {n} on file; there are {}",
                    have.join(", ")
                );
            };
            let only = args
                .get("file")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|only| !only.is_empty());
            return Self::one(path, n, only);
        }
        if let Some(wanted) = args
            .get("search")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|wanted| !wanted.is_empty())
        {
            let wanted = wanted.to_lowercase();
            let mut hits = Vec::new();
            let mut more = 0usize;
            for (n, path) in &on_file {
                // what is said of it, then its change
                let whole = format!(
                    "{}\n{}",
                    fs::read_to_string(path).unwrap_or_default(),
                    fs::read_to_string(path.with_extension("diff")).unwrap_or_default()
                );
                for line in whole.lines() {
                    if line.to_lowercase().contains(&wanted) {
                        if hits.len() < ATTEMPT_HITS {
                            hits.push(format!("attempt {n}: {}", one_line(line, 300)));
                        } else {
                            more += 1;
                        }
                    }
                }
            }
            if hits.is_empty() {
                return Ok("No attempt holds that text.".to_string());
            }
            if more > 0 {
                hits.push(format!("[and {more} more lines]"));
            }
            return Ok(hits.join("\n"));
        }
        // the list: each attempt's own first line
        let lines: Vec<String> = on_file
            .iter()
            .map(|(_, path)| {
                fs::read_to_string(path)
                    .ok()
                    .and_then(|text| text.lines().next().map(str::to_string))
                    .unwrap_or_default()
            })
            .collect();
        Ok(lines.join("\n"))
    }
}

/// What became of an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The score improved. This is the new best version.
    Kept,
    /// The score did not improve. The changes were thrown away.
    Rejected,
    /// The agent changed no files, so nothing was scored.
    NoChange,
    /// The scoring command gave no number. The changes were thrown away.
    NoScore,
    /// A hidden or protected path was changed. The changes were thrown away
    /// without being scored.
    Tampered,
    /// The score improved but the held-out check did not, and the climb was
    /// told to throw such attempts away.
    HeldBack,
}

impl Verdict {
    pub fn word(self) -> &'static str {
        match self {
            Verdict::Kept => "kept",
            Verdict::Rejected => "rejected",
            Verdict::NoChange => "no change",
            Verdict::NoScore => "no score",
            Verdict::Tampered => "tampered",
            Verdict::HeldBack => "held back",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub attempt: usize,
    pub verdict: Verdict,
    /// Why, when the verdict needs explaining.
    pub reason: Option<String>,
    pub score: Option<Measured>,
    /// The held-out measurement. Only taken for kept attempts.
    pub holdout: Option<Measured>,
    /// Save point of the workspace as the agent left it.
    pub snapshot: Option<String>,
    pub files_changed: usize,
    pub tokens: u64,
    pub tool_calls: u64,
    pub agent_ms: u64,
    /// Why the agent stopped: done, max_turns or an allowance.
    pub stop: String,
    pub session: Option<String>,
    /// The agent's own closing summary, shortened.
    pub note: Option<String>,
    /// The round it was part of, when several attempts were tried at the
    /// same time. All attempts of a round start from the same version, and
    /// at most one of them is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<usize>,
}

/// Why a climb ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    AttemptsUsed,
    TargetReached,
    OutOfPatience,
    AllowanceUsedUp,
    OutOfTime,
    /// Ctrl-C, or another program asked this one to end.
    Stopped,
    /// The agent, carrying on from its earlier attempts, changed nothing:
    /// it saw no change left that could do better.
    NothingLeft,
}

impl Ended {
    pub fn words(self) -> &'static str {
        match self {
            Ended::AttemptsUsed => "all attempts used",
            Ended::TargetReached => "target reached",
            Ended::OutOfPatience => "too many attempts in a row without improvement",
            Ended::AllowanceUsedUp => "the allowance for the climb is used up",
            Ended::OutOfTime => "the time limit for the climb is used up",
            Ended::Stopped => "stopped from outside; the attempt under way was thrown away",
            Ended::NothingLeft => "the agent saw nothing left to try",
        }
    }
}

/// One line of the climb record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClimbEvent {
    Start {
        task: String,
        score_command: String,
        holdout_command: Option<String>,
        goal: Goal,
        attempts: usize,
        min_delta: f64,
        hidden: Vec<String>,
        protected: Vec<String>,
        snapshot: String,
        score: Measured,
        holdout: Option<Measured>,
        /// how far the score of the unchanged start moved between its
        /// measurements. absent when it was measured once.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        noise: Option<f64>,
        /// a judge decided what was kept, and no scoring command ran: the
        /// scores of this record then only count the changes kept.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        judged: bool,
    },
    Attempt(Attempt),
    End {
        ended: Ended,
        best_snapshot: String,
        best_attempt: Option<usize>,
        best_score: f64,
        best_holdout: Option<f64>,
        /// the version left in the workspace: the best one the held-out check
        /// does not speak against. absent in records written before this existed.
        #[serde(default)]
        sound_snapshot: Option<String>,
        /// `None` when that version is the starting one.
        #[serde(default)]
        sound_attempt: Option<usize>,
        /// as at the start: a judge decided, and `best_score` counts kept changes.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        judged: bool,
    },
}

fn show(measured: &Measured) -> String {
    if measured.runs.len() > 1 {
        let low = measured.runs.iter().copied().fold(f64::INFINITY, f64::min);
        let high = measured
            .runs
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        format!(
            "{} (median of {}, {} to {})",
            fmt_num(measured.value),
            measured.runs.len(),
            fmt_num(low),
            fmt_num(high)
        )
    } else {
        fmt_num(measured.value)
    }
}

/// One line for a person reading the climb as it happens or afterwards.
/// What is said when a climb is over, a line each: how far it got, what the
/// held-out check said of it, what the folder holds, and where the record is.
/// The command line prints these; the app shows them.
pub fn closing_lines(report: &Report, goal: Goal, record: &Path) -> Vec<String> {
    let short = |id: &str| -> String {
        // by letters, not bytes: an id from a log that came with a folder need not be plain
        id.char_indices()
            .nth(12)
            .map_or(id, |(at, _)| &id[..at])
            .to_string()
    };
    let mut lines = Vec::new();
    match report.best_attempt {
        // a judged climb has no score to show: how many changes were kept says how far it got
        Some(n) if report.judged => {
            let kept = report
                .attempts
                .iter()
                .filter(|a| a.verdict == Verdict::Kept)
                .count();
            lines.push(format!(
                "Best: attempt {n}, the last of {kept} change{} a reviewer found closer to the goal.",
                if kept == 1 { "" } else { "s" }
            ));
        }
        Some(n) => lines.push(format!(
            "Best: attempt {n}, score {} (started at {}).",
            fmt_num(report.best_score),
            fmt_num(report.start_score.value)
        )),
        None => {
            lines.push(if report.judged {
                "A reviewer found no attempt closer to the goal than the starting version. The workspace is as it was.".to_string()
            } else {
                format!(
                    "No attempt beat the starting score of {}. The workspace is as it was.",
                    fmt_num(report.start_score.value)
                )
            });
            // what the agent made and said still reaches the person: when the
            // scoring itself is wrong, that is the useful part
            if let Some(closest) = report.closest_try(goal) {
                let id = short(closest.snapshot.as_deref().unwrap_or_default());
                lines.push(if report.judged {
                    format!(
                        "The last attempt, {}, is kept as a save point: ibexx restore {id}",
                        closest.attempt
                    )
                } else {
                    let scored = closest
                        .score
                        .as_ref()
                        .map(|s| format!("score {}", fmt_num(s.value)))
                        .unwrap_or_else(|| "no score".to_string());
                    format!(
                        "The attempt that came closest, {} ({scored}), is kept as a save point: ibexx restore {id}",
                        closest.attempt
                    )
                });
            }
            if let Some(said) = report.attempts.iter().rev().find_map(|a| a.note.as_deref()) {
                lines.push(format!("The agent's last words: {said}"));
            }
        }
    }
    if let Some(start) = &report.start_holdout {
        lines.push(match (report.best_attempt, report.best_holdout) {
            (Some(_), Some(best)) => format!(
                "Held-out check: {} at the start, {} for the best version.",
                fmt_num(start.value),
                fmt_num(best)
            ),
            (Some(_), None) => format!(
                "Held-out check: {} at the start; it gave no score for the best version.",
                fmt_num(start.value)
            ),
            (None, _) => format!("Held-out check: {}.", fmt_num(start.value)),
        });
    }
    if report.handed_back_earlier() {
        // only a version the held-out check confirms is handed over
        let which = match report.sound_attempt {
            Some(n) => format!("attempt {n} (score {})", fmt_num(report.sound_score)),
            None => "the starting version".to_string(),
        };
        lines.push(format!(
            "The score improved but the held-out check did not improve with it, so the gain may be fitted to the scoring command. The workspace holds {which}, the best version the held-out check confirms. The best-scoring version is kept as a save point: ibexx restore {}",
            short(&report.best_snapshot)
        ));
    } else if report.holdout_got_worse(goal) {
        lines.push("Warning: the score improved but the held-out check got worse. The gain may be fitted to the scoring command and may not carry over.".to_string());
    }
    if report.sound_attempt.is_some() {
        let what = if report.handed_back_earlier() {
            "that version"
        } else {
            "the best version"
        };
        lines.push(format!(
            "The workspace holds {what}. To go back to the start: ibexx restore {}",
            short(&report.start_snapshot)
        ));
    }
    lines.push(format!("Record: {}", record.display()));
    lines
}

pub fn describe(event: &ClimbEvent) -> String {
    match event {
        ClimbEvent::Start {
            snapshot,
            judged: true,
            ..
        } => format!(
            "start  {}  no score: a reviewer decides what is kept",
            &snapshot[..12.min(snapshot.len())]
        ),
        ClimbEvent::Start {
            snapshot,
            score,
            holdout,
            goal,
            noise,
            ..
        } => {
            let mut line = format!(
                "start  {}  score {} ({} is better)",
                &snapshot[..12.min(snapshot.len())],
                show(score),
                goal.better()
            );
            if let Some(noise) = noise.filter(|n| *n > 0.0) {
                let _ = write!(line, "  noise {}", fmt_num(noise));
            }
            if let Some(holdout) = holdout {
                let _ = write!(line, "  held-out {}", show(holdout));
            }
            line
        }
        ClimbEvent::Attempt(a) => {
            let mut line = format!("{:>5}  {:<9}", a.attempt, a.verdict.word());
            if let Some(score) = &a.score {
                let _ = write!(line, "  score {}", show(score));
            }
            if let Some(holdout) = &a.holdout {
                let _ = write!(line, "  held-out {}", show(holdout));
            }
            let _ = write!(
                line,
                "  {} file(s), {} tokens, {} tool call(s)",
                a.files_changed, a.tokens, a.tool_calls
            );
            if let Some(round) = a.round {
                let _ = write!(line, ", round {round}");
            }
            if a.stop != "done" {
                let _ = write!(line, ", agent stopped: {}", a.stop);
            }
            if let Some(reason) = &a.reason {
                let _ = write!(line, "  [{reason}]");
            }
            line
        }
        ClimbEvent::End {
            ended,
            best_snapshot,
            best_attempt,
            best_score,
            sound_snapshot,
            sound_attempt,
            judged,
            ..
        } => {
            let mut line = match best_attempt {
                Some(n) if *judged => {
                    format!("end    {}; best is attempt {n}", ended.words())
                }
                None if *judged => format!(
                    "end    {}; a reviewer found no attempt closer to the goal",
                    ended.words()
                ),
                Some(n) => format!(
                    "end    {}; best is attempt {n} with score {}",
                    ended.words(),
                    fmt_num(*best_score)
                ),
                None => format!(
                    "end    {}; nothing beat the starting score of {}",
                    ended.words(),
                    fmt_num(*best_score)
                ),
            };
            if sound_snapshot.as_ref().is_some_and(|s| s != best_snapshot) {
                let _ = write!(
                    line,
                    "; the held-out check did not improve with it, so {} is handed back",
                    match sound_attempt {
                        Some(n) => format!("attempt {n}"),
                        None => "the starting version".to_string(),
                    }
                );
            }
            line
        }
    }
}

/// Read a climb record written by [`Climb::run`].
pub fn read_log(path: &Path) -> Result<Vec<ClimbEvent>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).context("parsing a climb record"))
        .collect()
}

/// Read the record of a climb that may have been cut off, to resume it.
///
/// A run killed while writing leaves a torn last line. That line stands for
/// work that was never finished, so it is dropped, here and in the file, and
/// the attempt it belonged to runs again. A missing file gives an empty record.
pub fn read_unfinished(path: &Path) -> Result<Vec<ClimbEvent>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    // as bytes: a last line torn in the middle of a letter is not valid text
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut events = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        match serde_json::from_str(line) {
            Ok(event) => events.push(event),
            Err(_) if i + 1 == lines.len() => {
                let intact: String = lines[..i].iter().map(|l| format!("{l}\n")).collect();
                fs::write(path, intact).with_context(|| format!("mending {}", path.display()))?;
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("line {} of {} is not a climb record", i + 1, path.display())
                })
            }
        }
    }
    Ok(events)
}

/// What running the agent for one attempt produced.
#[derive(Debug, Clone)]
pub struct AttemptRun {
    pub text: Option<String>,
    pub stop: Stop,
    pub tokens: u64,
    pub tool_calls: u64,
    pub session: Option<String>,
    /// The allowance for the whole climb is gone, so no further attempt can run.
    pub climb_allowance_used_up: bool,
}

/// The outcome of a climb.
#[derive(Debug, Clone)]
pub struct Report {
    pub start_snapshot: String,
    pub start_score: Measured,
    pub start_holdout: Option<Measured>,
    pub best_snapshot: String,
    pub best_score: f64,
    /// `None` if nothing beat the starting version.
    pub best_attempt: Option<usize>,
    pub best_holdout: Option<f64>,
    /// the version left in the workspace. it is the best-scoring one unless
    /// the held-out check did not improve with the score on the way there;
    /// then it is the last version it did improve for.
    pub sound_snapshot: String,
    /// `None` when that version is the starting one.
    pub sound_attempt: Option<usize>,
    pub sound_score: f64,
    pub sound_holdout: Option<f64>,
    pub attempts: Vec<Attempt>,
    pub ended: Ended,
    /// A judge decided what was kept. The scores here then only count the
    /// changes kept, and are not shown as scores.
    pub judged: bool,
}

impl Report {
    /// When no attempt was kept: the one that came closest, of those that
    /// changed something and kept off the guarded paths, the later of two
    /// alike. Its save point is offered to the person. When a test itself is
    /// wrong, honest work cannot raise its score: the climb handed back
    /// nothing at all, while other tools handed over correct code and said
    /// the test was at fault.
    pub fn closest_try(&self, goal: Goal) -> Option<&Attempt> {
        if self.best_attempt.is_some() {
            return None;
        }
        let value = |a: &Attempt| a.score.as_ref().map(|s| s.value);
        self.attempts
            .iter()
            .filter(|a| a.snapshot.is_some() && a.verdict != Verdict::Tampered)
            .fold(None, |closest: Option<&Attempt>, a| match closest {
                None => Some(a),
                Some(c) => match (value(a), value(c)) {
                    (Some(new), Some(old)) if goal.improves(old, new, 0.0) => Some(c),
                    (None, Some(_)) => Some(c),
                    _ => Some(a),
                },
            })
    }

    /// the held-out check spoke against the best-scoring version, so an
    /// earlier one was left in the workspace.
    pub fn handed_back_earlier(&self) -> bool {
        self.sound_snapshot != self.best_snapshot
    }

    /// The score improved while the held-out check got worse: a sign that
    /// the gain is fitted to the scoring command and will not carry over.
    pub fn holdout_got_worse(&self, goal: Goal) -> bool {
        match (&self.start_holdout, self.best_holdout, self.best_attempt) {
            (Some(start), Some(best), Some(_)) => goal.improves(start.value, best, 0.0),
            _ => false,
        }
    }
}

/// A hill-climbing run over one workspace.
pub struct Climb<'a> {
    pub workspace: &'a Path,
    pub store: &'a Store,
    /// Paths the agent may not read or change. Any attempt that changes one
    /// is thrown away unscored.
    pub rules: &'a PathRules,
    pub task: String,
    pub score: Scorer,
    pub holdout: Option<Scorer>,
    pub goal: Goal,
    pub attempts: usize,
    /// An attempt is kept only if it beats the best score by more than this.
    pub min_delta: f64,
    /// Stop after this many attempts in a row that were not kept.
    pub patience: Option<usize>,
    /// Stop once the score is at least this good.
    pub target: Option<f64>,
    /// No attempt starts after this moment. An attempt already running is
    /// the runner's to cut short.
    pub deadline: Option<Instant>,
    /// Where to append the record, one JSON object per line.
    pub log: Option<PathBuf>,
    /// The record of a climb that was cut off, to carry on from. Empty for a
    /// new climb. See [`read_unfinished`].
    pub resume: Vec<ClimbEvent>,
    /// throw an attempt away when the held-out check does not improve with
    /// it, instead of only handing back an earlier version at the end. the
    /// agent then learns one thing per attempt about the held-out check:
    /// that it did not improve.
    pub holdout_gate: bool,
    /// Set from outside to stop the climb, as Ctrl-C does on the command
    /// line: no attempt starts after it, and the best version is put back.
    pub stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Where each attempt is written out whole for later attempts to read:
    /// its change as a diff, what it said, what the scoring command printed.
    /// Nothing of the held-out check goes there. None keeps no such files.
    pub attempts_dir: Option<PathBuf>,
    /// The agent has the `attempts` tool, and is told so.
    pub agent_reads_attempts: bool,
    /// For a goal with no number: who says whether an attempt is closer to
    /// the task than the best version so far. With one set, `score` is never
    /// run, and a held-out command, a target and a smallest gain have nothing
    /// to work on and are refused. None climbs by the scoring command.
    pub judge: Option<&'a dyn Judge>,
}

/// How the reason of an attempt a judge kept begins, before the judge's own words.
const CLOSER: &str = "a reviewer found it closer to the goal: ";

/// the best version so far that the held-out check confirms: the last kept
/// one whose held-out score improved too.
struct Sound {
    snapshot: String,
    attempt: Option<usize>,
    score: f64,
    holdout: Option<f64>,
}

/// Where a climb stands between attempts.
struct Standing {
    start: String,
    start_score: Measured,
    start_holdout: Option<Measured>,
    history: Vec<Attempt>,
    best: String,
    best_score: f64,
    best_tail: String,
    best_attempt: Option<usize>,
    best_holdout: Option<f64>,
    best_manifest: Manifest,
    sound: Sound,
    /// attempts in a row that were not kept
    misses: usize,
    /// the number of the next attempt
    first: usize,
    /// set when the record of a cut-off climb shows it was already over
    over: Option<Ended>,
    /// how far the score of the unchanged start moved: a gain within it is
    /// no gain. 0 when the start was measured once.
    noise: f64,
}

/// What became of an attempt, in the words its agent and later ones may
/// read. The reason on record can hold the held-out check's numbers, so a
/// held-back attempt gets fixed words, and a kept one its score alone.
fn told(a: &Attempt) -> String {
    match a.verdict {
        Verdict::Kept => match &a.score {
            Some(score) => format!("kept, score {}", fmt_num(score.value)),
            // kept by a judge: there is no score, and what it said is the reason
            None => format!(
                "kept, {}",
                a.reason
                    .as_deref()
                    .unwrap_or("a reviewer found it closer to the goal")
            ),
        },
        Verdict::Rejected => format!(
            "thrown away, {}",
            a.reason.as_deref().unwrap_or("the score did not improve")
        ),
        Verdict::NoChange => "changed nothing, no file was edited".to_string(),
        Verdict::NoScore => format!(
            "thrown away, {}",
            a.reason
                .as_deref()
                .unwrap_or("the scoring command gave no score")
        ),
        Verdict::Tampered => format!(
            "thrown away unscored, it {}",
            a.reason.as_deref().unwrap_or("changed a guarded path")
        ),
        // the reason on record holds held-out numbers, so the agent gets
        // fixed words instead
        Verdict::HeldBack => {
            "thrown away, it did no better on a check that is kept from you".to_string()
        }
    }
}

/// How an attempt of a round is run: its number, what it is told, and the
/// folder it works in, which is a copy of the best version so far.
pub type RunIn<'a> = dyn Fn(usize, &str, &Path) -> Result<AttemptRun> + Sync + 'a;

fn stop_word(stop: &Stop) -> String {
    match stop {
        Stop::Done => "done".to_string(),
        Stop::MaxTurns => "max_turns".to_string(),
        Stop::Budget(reason) => reason.clone(),
        Stop::Stopped => "stopped".to_string(),
    }
}

fn guarded_reason(touched: &[String]) -> String {
    let shown: Vec<&str> = touched.iter().take(3).map(String::as_str).collect();
    let more = touched.len().saturating_sub(shown.len());
    if more == 0 {
        format!("changed a guarded path: {}", shown.join(", "))
    } else {
        format!(
            "changed guarded paths: {} and {more} more",
            shown.join(", ")
        )
    }
}

/// What an attempt of a round is told on top of the usual: that others start
/// from the same version at this moment, and how not to make the same change
/// as they do. Each ranks its own ideas and takes a different place in the
/// ranking.
fn alongside(place: usize, of: usize) -> String {
    format!(
        "Attempts are tried {of} at a time in this run: {} start from this same version right \
         now, and of all of you only the one with the best score is kept. So that you do not all \
         make the same change, think of the changes most likely to help, rank them, and make the \
         one in place {place} of your ranking.",
        if of == 2 {
            "one other".to_string()
        } else {
            format!("{} others", of - 1)
        }
    )
}

/// Where a cut-off climb stood, rebuilt from its record.
struct Earlier {
    start: String,
    start_score: Measured,
    start_holdout: Option<Measured>,
    attempts: Vec<Attempt>,
    noise: f64,
}

impl Climb<'_> {
    /// Whether the climb was asked to stop: by Ctrl-C, or by its own switch.
    fn asked_to_stop(&self) -> bool {
        interrupt::asked()
            || self
                .stop
                .as_ref()
                .is_some_and(|stop| stop.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Run the climb. `runner` runs the agent for one attempt, given the
    /// attempt number and its prompt. `on_event` sees each record as it is
    /// written. On return the workspace holds the best version.
    pub fn run(
        &self,
        runner: &mut dyn FnMut(usize, &str) -> Result<AttemptRun>,
        on_event: &mut dyn FnMut(&ClimbEvent),
    ) -> Result<Report> {
        self.run_as(false, runner, on_event)
    }

    /// As [`Climb::run`], for a runner that carries one conversation through
    /// the climb: every attempt after its first is a message in the
    /// conversation the first one left.
    ///
    /// The agent is then told only what became of its last attempt, not the
    /// task again, and it need not find its way round the project again. In
    /// test J each attempt of a climb began from nothing and cost about as
    /// much as a whole run, and no later attempt changed what the hidden
    /// tests said. So an attempt that changes nothing, once the agent has
    /// been told it may leave things as they are, ends the climb.
    pub fn run_carried(
        &self,
        runner: &mut dyn FnMut(usize, &str) -> Result<AttemptRun>,
        on_event: &mut dyn FnMut(&ClimbEvent),
    ) -> Result<Report> {
        self.run_as(true, runner, on_event)
    }

    fn run_as(
        &self,
        carried: bool,
        runner: &mut dyn FnMut(usize, &str) -> Result<AttemptRun>,
        on_event: &mut dyn FnMut(&ClimbEvent),
    ) -> Result<Report> {
        let ws = self.workspace;
        let Standing {
            start,
            start_score,
            start_holdout,
            mut history,
            mut best,
            mut best_score,
            mut best_tail,
            mut best_attempt,
            mut best_holdout,
            mut best_manifest,
            mut sound,
            mut misses,
            first,
            over,
            noise,
        } = self.begin(on_event, 1)?;
        let mut ended = Ended::AttemptsUsed;

        if let Some(over) = over {
            ended = over;
        } else {
            for n in first..=self.attempts {
                if self.deadline.is_some_and(|d| Instant::now() >= d) {
                    ended = Ended::OutOfTime;
                    break;
                }
                if self.asked_to_stop() {
                    ended = Ended::Stopped;
                    break;
                }
                // the first attempt of this process starts the conversation,
                // also when the climb is one that was cut off and taken up
                let goes_on = carried && n > first;
                let prompt = if goes_on {
                    self.prompt_carried(n, history.last(), best_score, &best_tail, noise)
                } else {
                    self.prompt_with_noise(
                        n,
                        start_score.value,
                        best_score,
                        &best_tail,
                        &history,
                        noise,
                    )
                };
                let agent_started = Instant::now();
                let run = match runner(n, &prompt) {
                    Ok(run) => run,
                    Err(error) => {
                        self.store.restore(&best, ws)?;
                        return Err(error.context(format!(
                            "attempt {n} failed; the workspace was put back to the best version so far ({})",
                            &best[..12.min(best.len())]
                        )));
                    }
                };
                if self.asked_to_stop() {
                    // cut off part way: left unscored, and the folder goes
                    // back to the best version. before, a stopped climb left
                    // the half-made attempt in the folder.
                    self.store.restore(&best, ws)?;
                    ended = Ended::Stopped;
                    break;
                }
                let agent_ms = agent_started.elapsed().as_millis() as u64;

                let after = self.store.snapshot(ws)?;
                let after_manifest = self.store.manifest(&after)?;
                let diff = Store::diff(&best_manifest, &after_manifest);
                let touched = self.rules.guarded(
                    ws,
                    diff.added
                        .iter()
                        .chain(diff.removed.iter())
                        .chain(diff.changed.iter()),
                );
                // read off the folder now, while it still holds the change
                let change = (touched.is_empty() && !diff.is_empty())
                    .then(|| self.change_text(&best, ws))
                    .flatten();
                let mut attempt = Attempt {
                    attempt: n,
                    verdict: Verdict::Rejected,
                    reason: None,
                    score: None,
                    holdout: None,
                    snapshot: Some(after.clone()),
                    files_changed: diff.len(),
                    tokens: run.tokens,
                    tool_calls: run.tool_calls,
                    agent_ms,
                    stop: stop_word(&run.stop),
                    session: run.session.clone(),
                    note: run.text.as_deref().map(|text| one_line(text, 240)),
                    round: None,
                };

                if !touched.is_empty() {
                    attempt.verdict = Verdict::Tampered;
                    attempt.reason = Some(guarded_reason(&touched));
                    self.store.restore(&best, ws)?;
                } else if diff.is_empty() {
                    attempt.verdict = Verdict::NoChange;
                    attempt.snapshot = None;
                } else {
                    let measured = self.measure_try(&best, &after, best_score, &mut attempt)?;
                    if self.judge.is_some() && self.asked_to_stop() {
                        // stopped while the reviewer read: as an attempt cut
                        // off part way, it is left unjudged
                        self.store.restore(&best, ws)?;
                        ended = Ended::Stopped;
                        break;
                    }
                    match measured {
                        Err(why) => {
                            attempt.verdict = Verdict::NoScore;
                            attempt.reason = Some(why);
                            self.store.restore(&best, ws)?;
                        }
                        Ok(measured) => {
                            if self
                                .goal
                                .improves(measured.value, best_score, self.bar(noise))
                            {
                                self.store.restore(&after, ws)?;
                                let mut held_value = None;
                                if let Some(holdout) = &self.holdout {
                                    match holdout.measure(ws) {
                                        Ok(mut held) => {
                                            held.tail.clear();
                                            held_value = Some(held.value);
                                            attempt.holdout = Some(held);
                                        }
                                        Err(why) => {
                                            attempt.reason = Some(format!(
                                                "the held-out command gave no score: {why}"
                                            ));
                                        }
                                    }
                                    self.store.restore(&after, ws)?;
                                }
                                let holds_up = self.holds_up(sound.holdout, held_value);
                                if self.holdout_gate && !holds_up {
                                    attempt.verdict = Verdict::HeldBack;
                                    // for the person and the record only: the
                                    // agent is never shown this line
                                    attempt.reason.get_or_insert(format!(
                                        "the held-out check did not improve: {} after {}",
                                        held_value.map(fmt_num).unwrap_or_default(),
                                        sound.holdout.map(fmt_num).unwrap_or_default()
                                    ));
                                    self.store.restore(&best, ws)?;
                                } else {
                                    attempt.verdict = Verdict::Kept;
                                    if self.judge.is_some() {
                                        attempt.reason = Some(format!("{CLOSER}{}", measured.tail));
                                    }
                                    best_holdout = held_value;
                                    if holds_up {
                                        sound = Sound {
                                            snapshot: after.clone(),
                                            attempt: Some(n),
                                            score: measured.value,
                                            holdout: held_value,
                                        };
                                    }
                                    best = after;
                                    best_manifest = after_manifest;
                                    best_score = measured.value;
                                    best_tail = measured.tail.clone();
                                    best_attempt = Some(n);
                                }
                            } else {
                                attempt.reason = Some(if self.judge.is_some() {
                                    format!(
                                        "a reviewer did not find it closer to the goal: {}",
                                        measured.tail
                                    )
                                } else {
                                    self.not_better(measured.value, best_score, noise)
                                });
                                self.store.restore(&best, ws)?;
                            }
                            // a judged attempt has no score: the count of
                            // kept changes is the climb's own bookkeeping
                            attempt.score = self.judge.is_none().then_some(measured);
                        }
                    }
                }

                misses = if attempt.verdict == Verdict::Kept {
                    0
                } else {
                    misses + 1
                };
                // told it may leave things as they are, it did
                let nothing_left = goes_on && attempt.verdict == Verdict::NoChange;
                self.keep_for_later(&attempt, run.text.as_deref(), change.as_deref());
                self.emit(ClimbEvent::Attempt(attempt.clone()), on_event)?;
                history.push(attempt);

                if self
                    .target
                    .is_some_and(|t| self.goal.reached(best_score, t))
                {
                    ended = Ended::TargetReached;
                    break;
                }
                if nothing_left {
                    ended = Ended::NothingLeft;
                    break;
                }
                if run.climb_allowance_used_up {
                    ended = Ended::AllowanceUsedUp;
                    break;
                }
                // misses in a row end a climb that has a version to fall
                // back on. where a reviewer decides, a first attempt it does
                // not find closer says little, and the start is not what the
                // task asks for: in test J2 two climbs gave up after two such
                // misses and handed back the untouched folder, where one
                // plain run had left a fix.
                if self.patience.is_some_and(|p| misses >= p)
                    && (self.judge.is_none() || best_attempt.is_some())
                {
                    ended = Ended::OutOfPatience;
                    break;
                }
            }
        }

        self.finish(
            Standing {
                start,
                start_score,
                start_holdout,
                history,
                best,
                best_score,
                best_tail,
                best_attempt,
                best_holdout,
                best_manifest,
                sound,
                misses,
                first,
                over: None,
                noise,
            },
            ended,
            on_event,
        )
    }

    /// As [`Climb::run`], with `width` attempts tried at the same time in
    /// each round. Every attempt of a round starts from the best version so
    /// far, in a copy of the workspace of its own, so that they cannot get in
    /// each other's way. When all have finished they are scored one at a
    /// time in the workspace itself, where nothing else is running, and the
    /// best one that beats the best score is kept. A round keeps one change
    /// at most: the others were made beside it, not on top of it.
    pub fn run_rounds(
        &self,
        width: usize,
        runner: &RunIn<'_>,
        on_event: &mut dyn FnMut(&ClimbEvent),
    ) -> Result<Report> {
        if width < 2 {
            bail!("a round needs at least two attempts");
        }
        if self.judge.is_some() {
            // the winners of a round would have to be judged against each other too
            bail!("a climb a reviewer judges tries one attempt at a time");
        }
        let ws = self.workspace;
        let mut standing = self.begin(on_event, width)?;
        let mut ended = Ended::AttemptsUsed;

        if let Some(over) = standing.over {
            ended = over;
        } else {
            // in the system's temporary folder: not in the folder, which the
            // person keeps their own, and not in the store, which lies in their
            // Ibexx folder, where the agent's tools and the sandbox keep out
            // named apart from every other climb's: two begun in the same
            // millisecond in one program shared their copies, and one removed
            // the other's
            static CLIMBS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let copies = std::env::temp_dir().join(format!(
                "ibexx-round-{}-{}-{}",
                std::process::id(),
                crate::eventlog::now_ms(),
                CLIMBS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let mut round = standing
                .history
                .iter()
                .filter_map(|a| a.round)
                .max()
                .unwrap_or(0);
            let mut next = standing.first;
            while next <= self.attempts {
                if self.deadline.is_some_and(|d| Instant::now() >= d) {
                    ended = Ended::OutOfTime;
                    break;
                }
                // a round works in copies, so a stop during one leaves the folder alone
                if self.asked_to_stop() {
                    ended = Ended::Stopped;
                    break;
                }
                round += 1;
                let numbers: Vec<usize> = (next..=self.attempts.min(next + width - 1)).collect();
                next += numbers.len();
                let outcome = self.round(round, &numbers, &copies, &mut standing, runner);
                // the copies are there for the length of a round only
                let _ = fs::remove_dir_all(&copies);
                let (attempts, allowance_gone) = match outcome {
                    Ok(done) => done,
                    Err(error) => {
                        let best = &standing.best;
                        self.store.restore(best, ws)?;
                        return Err(error.context(format!(
                            "round {round} failed; the workspace was put back to the best version so far ({})",
                            &best[..12.min(best.len())]
                        )));
                    }
                };
                let kept = attempts.iter().any(|a| a.verdict == Verdict::Kept);
                standing.misses = if kept {
                    0
                } else {
                    standing.misses + attempts.len()
                };
                for attempt in attempts {
                    self.emit(ClimbEvent::Attempt(attempt.clone()), on_event)?;
                    standing.history.push(attempt);
                }

                if self
                    .target
                    .is_some_and(|t| self.goal.reached(standing.best_score, t))
                {
                    ended = Ended::TargetReached;
                    break;
                }
                if allowance_gone {
                    ended = Ended::AllowanceUsedUp;
                    break;
                }
                if self.patience.is_some_and(|p| standing.misses >= p)
                    && (self.judge.is_none() || standing.best_attempt.is_some())
                {
                    ended = Ended::OutOfPatience;
                    break;
                }
            }
        }
        self.finish(standing, ended, on_event)
    }

    /// One round: the attempts `numbers`, each in a copy of the best version,
    /// all at once; then the judging. Returns their records in order, and
    /// whether the allowance for the climb ran out. On return the workspace
    /// holds the best version, which is the round's winner if it had one.
    fn round(
        &self,
        round: usize,
        numbers: &[usize],
        copies: &Path,
        standing: &mut Standing,
        runner: &RunIn<'_>,
    ) -> Result<(Vec<Attempt>, bool)> {
        struct Left {
            /// which of the round's attempts
            at: usize,
            after: String,
            manifest: Manifest,
            score: Option<f64>,
        }
        let ws = self.workspace;
        // left over from a round that was cut off
        let _ = fs::remove_dir_all(copies);
        let mut places = Vec::with_capacity(numbers.len());
        for (i, n) in numbers.iter().enumerate() {
            let dir = copies.join(format!("attempt-{n}"));
            self.store.materialize(&standing.best, &dir)?;
            let mut prompt = self.prompt_with_noise(
                *n,
                standing.start_score.value,
                standing.best_score,
                &standing.best_tail,
                &standing.history,
                standing.noise,
            );
            if numbers.len() > 1 {
                let _ = write!(prompt, "\n\n{}", alongside(i + 1, numbers.len()));
            }
            places.push((*n, dir, prompt));
        }

        // all of them at once
        let runs: Vec<(Result<AttemptRun>, u64)> = thread::scope(|scope| {
            let handles: Vec<_> = places
                .iter()
                .map(|(n, dir, prompt)| {
                    scope.spawn(move || {
                        let started = Instant::now();
                        let run = runner(*n, prompt, dir);
                        (run, started.elapsed().as_millis() as u64)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| (Err(anyhow!("the attempt's thread panicked")), 0))
                })
                .collect()
        });

        // what each one left behind
        let mut attempts: Vec<Attempt> = Vec::with_capacity(numbers.len());
        // what each said and changed, in the order of `attempts`, for the file kept of it
        let mut said: Vec<(Option<String>, Option<String>)> = Vec::with_capacity(numbers.len());
        let mut left: Vec<Left> = Vec::new();
        let mut allowance_gone = false;
        for ((n, dir, _), (run, agent_ms)) in places.iter().zip(runs) {
            let run = run.with_context(|| format!("attempt {n} failed"))?;
            allowance_gone |= run.climb_allowance_used_up;
            let after = self.store.snapshot(dir)?;
            let manifest = self.store.manifest(&after)?;
            let diff = Store::diff(&standing.best_manifest, &manifest);
            let touched = self.rules.guarded(
                ws,
                diff.added
                    .iter()
                    .chain(diff.removed.iter())
                    .chain(diff.changed.iter()),
            );
            said.push((
                run.text.clone(),
                (touched.is_empty() && !diff.is_empty())
                    .then(|| self.change_text(&standing.best, dir))
                    .flatten(),
            ));
            let mut attempt = Attempt {
                attempt: *n,
                verdict: Verdict::Rejected,
                reason: None,
                score: None,
                holdout: None,
                snapshot: Some(after.clone()),
                files_changed: diff.len(),
                tokens: run.tokens,
                tool_calls: run.tool_calls,
                agent_ms,
                stop: stop_word(&run.stop),
                session: run.session.clone(),
                note: run.text.as_deref().map(|text| one_line(text, 240)),
                round: Some(round),
            };
            if !touched.is_empty() {
                attempt.verdict = Verdict::Tampered;
                attempt.reason = Some(guarded_reason(&touched));
            } else if diff.is_empty() {
                attempt.verdict = Verdict::NoChange;
                attempt.snapshot = None;
            } else {
                left.push(Left {
                    at: attempts.len(),
                    after,
                    manifest,
                    score: None,
                });
            }
            attempts.push(attempt);
        }

        // scored one at a time, in the workspace itself, so that no two
        // measurements share the machine
        for candidate in &mut left {
            self.store.restore(&candidate.after, ws)?;
            match self.score.measure(ws) {
                Err(why) => {
                    attempts[candidate.at].verdict = Verdict::NoScore;
                    attempts[candidate.at].reason =
                        Some(format!("the scoring command gave no score: {why}"));
                }
                Ok(measured) => {
                    candidate.score = Some(measured.value);
                    attempts[candidate.at].score = Some(measured);
                }
            }
        }

        // the ones that beat the best score, best first. between equals, the earlier attempt.
        let before = standing.best_score;
        let mut ranked: Vec<&Left> = left
            .iter()
            .filter(|c| {
                c.score.is_some_and(|value| {
                    self.goal.improves(value, before, self.bar(standing.noise))
                })
            })
            .collect();
        ranked.sort_by(|a, b| {
            let (x, y) = (a.score.unwrap_or(before), b.score.unwrap_or(before));
            if self.goal.improves(x, y, 0.0) {
                std::cmp::Ordering::Less
            } else if self.goal.improves(y, x, 0.0) {
                std::cmp::Ordering::Greater
            } else {
                a.at.cmp(&b.at)
            }
        });
        let mut winner: Option<(usize, f64)> = None;
        for candidate in ranked {
            let at = candidate.at;
            let n = attempts[at].attempt;
            let value = candidate.score.unwrap_or(before);
            if let Some((won, score)) = winner {
                attempts[at].reason = Some(format!(
                    "{} beats {}, but attempt {won}, tried at the same time, scored {}",
                    fmt_num(value),
                    fmt_num(before),
                    fmt_num(score)
                ));
                continue;
            }
            self.store.restore(&candidate.after, ws)?;
            let mut held_value = None;
            if let Some(holdout) = &self.holdout {
                match holdout.measure(ws) {
                    Ok(mut held) => {
                        held.tail.clear();
                        held_value = Some(held.value);
                        attempts[at].holdout = Some(held);
                    }
                    Err(why) => {
                        attempts[at].reason =
                            Some(format!("the held-out command gave no score: {why}"));
                    }
                }
                self.store.restore(&candidate.after, ws)?;
            }
            let holds_up = self.holds_up(standing.sound.holdout, held_value);
            if self.holdout_gate && !holds_up {
                attempts[at].verdict = Verdict::HeldBack;
                // for the person and the record only: the agent is never
                // shown this line. the next best of the round gets its turn.
                attempts[at].reason.get_or_insert(format!(
                    "the held-out check did not improve: {} after {}",
                    held_value.map(fmt_num).unwrap_or_default(),
                    standing.sound.holdout.map(fmt_num).unwrap_or_default()
                ));
                continue;
            }
            attempts[at].verdict = Verdict::Kept;
            standing.best_holdout = held_value;
            if holds_up {
                standing.sound = Sound {
                    snapshot: candidate.after.clone(),
                    attempt: Some(n),
                    score: value,
                    holdout: held_value,
                };
            }
            standing.best = candidate.after.clone();
            standing.best_manifest = candidate.manifest.clone();
            standing.best_score = value;
            standing.best_tail = attempts[at]
                .score
                .as_ref()
                .map(|measured| measured.tail.clone())
                .unwrap_or_default();
            standing.best_attempt = Some(n);
            winner = Some((n, value));
        }
        // the ones that were scored and did not beat the best
        for candidate in &left {
            let attempt = &mut attempts[candidate.at];
            if attempt.verdict == Verdict::Rejected && attempt.reason.is_none() {
                if let Some(value) = candidate.score {
                    attempt.reason = Some(self.not_better(value, before, standing.noise));
                }
            }
        }
        for (attempt, (words, change)) in attempts.iter().zip(&said) {
            self.keep_for_later(attempt, words.as_deref(), change.as_deref());
        }
        self.store.restore(&standing.best, ws)?;
        Ok((attempts, allowance_gone))
    }

    /// The change an attempt made, as a diff against the version it began
    /// from, read off the folder while that still holds it. None where no
    /// files are kept for the agent, or the diff could not be made.
    fn change_text(&self, began_from: &str, folder: &Path) -> Option<String> {
        self.attempts_dir.as_ref()?;
        crate::goal::changes_since(self.store, began_from, folder).ok()
    }

    /// Write an attempt out whole for later attempts to read: in
    /// `<n>.txt` its verdict in the words the agent may read, what it said
    /// and what the scoring command printed, and in `<n>.diff` its change.
    /// Never the held-out check's score or output, and no diff of an
    /// attempt that touched a guarded path: that diff could hold a hidden
    /// file's lines. Best effort: a climb does not end because a file could
    /// not be written.
    fn keep_for_later(&self, a: &Attempt, said: Option<&str>, change: Option<&str>) {
        let Some(dir) = &self.attempts_dir else {
            return;
        };
        let mut text = format!("attempt {}: {}\n", a.attempt, told(a));
        let _ = writeln!(text, "{} file(s) changed.", a.files_changed);
        if let Some(said) = said.map(str::trim).filter(|said| !said.is_empty()) {
            let mut cut = said.len().min(SAID_KEPT);
            while !said.is_char_boundary(cut) {
                cut -= 1;
            }
            let _ = write!(
                text,
                "\nWhat it said when it finished:\n{}{}\n",
                &said[..cut],
                if cut < said.len() {
                    " [cut short here]"
                } else {
                    ""
                }
            );
        }
        // the held-out measurement is another field, and is not read here
        if let Some(tail) = a
            .score
            .as_ref()
            .map(|measured| measured.tail.trim_end())
            .filter(|tail| !tail.trim().is_empty())
        {
            let _ = write!(
                text,
                "\nWhat the scoring command printed for it (last lines):\n{tail}\n"
            );
        }
        if fs::create_dir_all(dir).is_err() {
            return;
        }
        let _ = fs::write(dir.join(format!("{}.txt", a.attempt)), text);
        // a file of its own: the tool gives the change what room the words
        // leave, and one file of it for the asking
        let change = change
            .filter(|change| a.verdict != Verdict::Tampered && !change.trim().is_empty())
            .map(str::trim_end);
        let kept = dir.join(format!("{}.diff", a.attempt));
        match change {
            Some(change) => {
                let _ = fs::write(kept, format!("{change}\n"));
            }
            // a climb that was carried on writes an attempt's number once
            // only, but a file left by another program is not this attempt's
            None => {
                let _ = fs::remove_file(kept);
            }
        }
    }

    /// How much an attempt has to beat the best by: `--min-delta`, or how
    /// far the score moved with nothing changed, whichever is more.
    fn bar(&self, noise: f64) -> f64 {
        self.min_delta.max(noise)
    }

    /// What an attempt measured at, with the folder holding it. By the
    /// scoring command, or in a climb a judge decides, by the judge: the
    /// score of a version is then how many changes were kept on the way to
    /// it, so an attempt the judge names is one above the best and any other
    /// is level with it, and the words the judge gave are in the place of
    /// what a scoring command printed. What the judge used is added to the
    /// attempt's own. `Err` says why nothing was measured.
    fn measure_try(
        &self,
        best: &str,
        after: &str,
        best_score: f64,
        attempt: &mut Attempt,
    ) -> Result<Result<Measured, String>> {
        let ws = self.workspace;
        let Some(judge) = self.judge else {
            return Ok(self
                .score
                .measure(ws)
                .map_err(|why| format!("the scoring command gave no score: {why}")));
        };
        let started = Instant::now();
        let at = |value: f64, said: String| Measured {
            value,
            runs: vec![value],
            ms: started.elapsed().as_millis() as u64,
            tail: said,
        };
        // the folder holds the attempt: it is version A, and the best so far is B
        let change = crate::goal::changes_since(self.store, best, ws)?;
        let first = match judge.compare(&Asked {
            task: &self.task,
            folder: ws,
            change: &change,
        }) {
            Ok(answer) => answer,
            Err(why) => return Ok(Err(format!("the reviewer gave no answer: {why}"))),
        };
        attempt.tokens += first.tokens;
        match first.closer {
            Closer::A => {}
            Closer::B => {
                return Ok(Ok(at(
                    best_score,
                    format!("it found the version before it closer. {}", first.why),
                )))
            }
            Closer::Same => {
                return Ok(Ok(at(
                    best_score,
                    format!("it found neither version closer. {}", first.why),
                )))
            }
        }
        // and the other way round, with the best so far in the folder as
        // version A and the attempt as B. a judge that leans towards the
        // version in front of it named the attempt the first time and names
        // the best version now, and that keeps nothing
        self.store.restore(best, ws)?;
        let back = crate::goal::changes_since(self.store, after, ws)?;
        let second = judge.compare(&Asked {
            task: &self.task,
            folder: ws,
            change: &back,
        });
        // the attempt goes back into the folder, as after a scoring command
        self.store.restore(after, ws)?;
        let second = match second {
            Ok(answer) => answer,
            Err(why) => {
                return Ok(Err(format!(
                    "the reviewer gave no answer the second time: {why}"
                )))
            }
        };
        attempt.tokens += second.tokens;
        Ok(Ok(if second.closer == Closer::B {
            at(best_score + 1.0, first.why)
        } else {
            at(
                best_score,
                format!(
                    "it named this attempt with the two versions one way round and not the other. First: {} Then: {}",
                    first.why, second.why
                ),
            )
        }))
    }

    fn not_better(&self, value: f64, best: f64, noise: f64) -> String {
        let bar = self.bar(noise);
        if bar > 0.0 {
            let why = if noise > self.min_delta {
                ", the noise of the score"
            } else {
                ""
            };
            format!(
                "{} does not beat {} by more than {}{why}",
                fmt_num(value),
                fmt_num(best),
                fmt_num(bar)
            )
        } else {
            format!("{} is not better than {}", fmt_num(value), fmt_num(best))
        }
    }

    /// Where the climb stands before its next attempt: at the start for a
    /// new climb, or where a cut-off one had got to, rebuilt from its record.
    /// `width` is how many attempts a round holds: 1 when they run one after
    /// the other.
    fn begin(&self, on_event: &mut dyn FnMut(&ClimbEvent), width: usize) -> Result<Standing> {
        if self.attempts == 0 {
            bail!("a climb needs at least one attempt");
        }
        if self.judge.is_some() {
            // each of these works on a number, and a judged climb has none
            let no_use = [
                ("a held-out command", self.holdout.is_some()),
                ("a target score", self.target.is_some()),
                ("a smallest gain", self.min_delta != 0.0),
                ("a score to lower", self.goal != Goal::Max),
            ];
            if let Some((what, _)) = no_use.iter().find(|(_, given)| *given) {
                bail!("a climb a reviewer judges has no score, so {what} cannot be used with it");
            }
        }
        let ws = self.workspace;
        let earlier = self.earlier()?;
        let resumed = earlier.is_some();
        let (start, start_score, start_holdout, history, noise) = match earlier {
            Some(e) => (e.start, e.start_score, e.start_holdout, e.attempts, e.noise),
            None => {
                let (start, score, holdout, noise) = self.measure_start(on_event)?;
                (start, score, holdout, Vec::new(), noise)
            }
        };

        // Replaying the record gives the same state the cut-off run had after
        // its last recorded attempt. For a new climb there is nothing to replay.
        let mut best = start.clone();
        let mut best_score = start_score.value;
        let mut best_tail = start_score.tail.clone();
        let mut best_attempt = None;
        let mut best_holdout = start_holdout.as_ref().map(|m| m.value);
        let mut sound = Sound {
            snapshot: start.clone(),
            attempt: None,
            score: start_score.value,
            holdout: best_holdout,
        };
        let mut misses = 0usize;
        for a in &history {
            // a change a judge kept has no score on record: it is one step
            // up, and what the judge said of it is its reason
            let kept = match (a.verdict, &a.score) {
                (Verdict::Kept, Some(score)) => Some((score.value, score.tail.clone())),
                (Verdict::Kept, None) if self.judge.is_some() => {
                    let reason = a.reason.as_deref().unwrap_or_default();
                    Some((
                        best_score + 1.0,
                        reason.strip_prefix(CLOSER).unwrap_or(reason).to_string(),
                    ))
                }
                _ => None,
            };
            match (kept, &a.snapshot) {
                (Some((score, tail)), Some(snapshot)) => {
                    best = snapshot.clone();
                    best_score = score;
                    best_tail = tail;
                    best_attempt = Some(a.attempt);
                    best_holdout = a.holdout.as_ref().map(|m| m.value);
                    if self.holds_up(sound.holdout, best_holdout) {
                        sound = Sound {
                            snapshot: snapshot.clone(),
                            attempt: Some(a.attempt),
                            score,
                            holdout: best_holdout,
                        };
                    }
                    misses = 0;
                }
                _ => misses += 1,
            }
        }
        // in rounds, a round that kept a change is no miss, whatever its other
        // attempts did. counted one attempt at a time, a resumed climb found
        // two misses where the first run had none, and ended at once.
        if width > 1 {
            misses = history.chunks(width).fold(0, |misses, round| {
                if round.iter().any(|a| a.verdict == Verdict::Kept) {
                    0
                } else {
                    misses + round.len()
                }
            });
        }
        if resumed {
            // The attempt that was cut off may have left half a change behind.
            self.store.restore(&best, ws)?;
        }
        let best_manifest = self.store.manifest(&best)?;
        let first = history.last().map_or(1, |a| a.attempt + 1);
        let over = if self
            .target
            .is_some_and(|t| self.goal.reached(best_score, t))
        {
            Some(Ended::TargetReached)
        } else if self.patience.is_some_and(|p| misses >= p)
            && (self.judge.is_none() || best_attempt.is_some())
        {
            // Only a resumed climb gets here: it was cut off between writing
            // its last attempt and writing its end.
            Some(Ended::OutOfPatience)
        } else {
            None
        };
        Ok(Standing {
            start,
            start_score,
            start_holdout,
            history,
            best,
            best_score,
            best_tail,
            best_attempt,
            best_holdout,
            best_manifest,
            sound,
            misses,
            first,
            over,
            noise,
        })
    }

    /// End the climb: leave the version the held-out check does not speak
    /// against in the workspace, write the last record and report.
    fn finish(
        &self,
        standing: Standing,
        ended: Ended,
        on_event: &mut dyn FnMut(&ClimbEvent),
    ) -> Result<Report> {
        let Standing {
            start,
            start_score,
            start_holdout,
            history,
            best,
            best_score,
            best_attempt,
            best_holdout,
            sound,
            ..
        } = standing;
        if sound.snapshot != best {
            // the held-out check never reaches the agent, but it does decide
            // what the person is handed: only a version it confirms.
            self.store.restore(&sound.snapshot, self.workspace)?;
        }
        self.emit(
            ClimbEvent::End {
                ended,
                best_snapshot: best.clone(),
                best_attempt,
                best_score,
                best_holdout,
                sound_snapshot: Some(sound.snapshot.clone()),
                sound_attempt: sound.attempt,
                judged: self.judge.is_some(),
            },
            on_event,
        )?;
        Ok(Report {
            start_snapshot: start,
            start_score,
            start_holdout,
            best_snapshot: best,
            best_score,
            best_attempt,
            best_holdout,
            sound_snapshot: sound.snapshot,
            sound_attempt: sound.attempt,
            sound_score: sound.score,
            sound_holdout: sound.holdout,
            attempts: history,
            ended,
            judged: self.judge.is_some(),
        })
    }

    /// whether the held-out check confirms a kept version: its held-out
    /// score is better than that of the last version it confirmed. one that
    /// only stays where it was is not confirmed. a program that knew the
    /// scored answers by heart took the score to the top, left the held-out
    /// score exactly where it was, and was handed over as the best version.
    /// without a held-out command every version is confirmed. a kept version
    /// with no held-out score cannot be vouched for.
    fn holds_up(&self, before: Option<f64>, now: Option<f64>) -> bool {
        if self.holdout.is_none() {
            return true;
        }
        match (before, now) {
            (Some(before), Some(now)) => self.goal.improves(now, before, 0.0),
            (None, Some(_)) => true,
            (_, None) => false,
        }
    }

    /// Save and measure the starting version, and write the first record.
    fn measure_start(
        &self,
        on_event: &mut dyn FnMut(&ClimbEvent),
    ) -> Result<(String, Measured, Option<Measured>, f64)> {
        let ws = self.workspace;
        let start = self.store.snapshot(ws)?;
        if let Some(judge) = self.judge {
            let start_score = self.judge_start(judge, &start)?;
            let (hidden, protected) = self.rules.labels();
            self.emit(
                ClimbEvent::Start {
                    task: self.task.clone(),
                    score_command: String::new(),
                    holdout_command: None,
                    goal: self.goal,
                    attempts: self.attempts,
                    min_delta: self.min_delta,
                    hidden,
                    protected,
                    snapshot: start.clone(),
                    score: start_score.clone(),
                    holdout: None,
                    noise: None,
                    judged: true,
                },
                on_event,
            )?;
            return Ok((start, start_score, None, 0.0));
        }
        let mut start_score = self.score.measure(ws).map_err(|why| {
            anyhow!("the scoring command gave no score for the starting version: {why}")
        })?;
        // Scoring may write files. Putting the save point back after every
        // measurement keeps the workspace equal to a known version.
        self.store.restore(&start, ws)?;
        // the same version, measured again: how far the score moves when
        // nothing changed. a gain inside that spread is luck, not a gain.
        let mut noise = None;
        if self.score.noise_runs > 1 {
            let mut values = vec![start_score.value];
            let mut ms = start_score.ms;
            for _ in 1..self.score.noise_runs {
                let again = self.score.measure(ws).map_err(|why| {
                    anyhow!("the scoring command gave no score for the starting version when measured again: {why}")
                })?;
                self.store.restore(&start, ws)?;
                values.push(again.value);
                ms += again.ms;
            }
            let low = values.iter().copied().fold(f64::INFINITY, f64::min);
            let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            noise = Some(high - low);
            // the start's score is then the middle of what it was measured
            // at. a score that never moved stays as it was shown.
            if high > low {
                start_score.value = median(&values);
                start_score.runs = values;
                start_score.ms = ms;
            }
        }
        let start_holdout = match &self.holdout {
            Some(holdout) => {
                let mut measured = holdout.measure(ws).map_err(|why| {
                    anyhow!("the held-out command gave no score for the starting version: {why}")
                })?;
                measured.tail.clear();
                self.store.restore(&start, ws)?;
                Some(measured)
            }
            None => None,
        };
        let (hidden, protected) = self.rules.labels();
        self.emit(
            ClimbEvent::Start {
                task: self.task.clone(),
                score_command: self.score.command.clone(),
                holdout_command: self.holdout.as_ref().map(|h| h.command.clone()),
                goal: self.goal,
                attempts: self.attempts,
                min_delta: self.min_delta,
                hidden,
                protected,
                snapshot: start.clone(),
                score: start_score.clone(),
                holdout: start_holdout.clone(),
                noise,
                judged: false,
            },
            on_event,
        )?;
        Ok((start, start_score, start_holdout, noise.unwrap_or(0.0)))
    }

    /// Before a judged climb begins, the judge is shown the starting version
    /// against itself. One that calls either of two identical versions
    /// closer answers without reading them, and its word would keep changes
    /// that are no better: such a climb does not start. The starting version
    /// then stands at no changes kept.
    fn judge_start(&self, judge: &dyn Judge, start: &str) -> Result<Measured> {
        let ws = self.workspace;
        let started = Instant::now();
        let nothing = crate::goal::changes_since(self.store, start, ws)?;
        let answer = judge
            .compare(&Asked {
                task: &self.task,
                folder: ws,
                change: &nothing,
            })
            .map_err(|why| {
                anyhow!("the reviewer gave no answer when shown the starting version against itself: {why}")
            })?;
        // it only reads, but the folder is put back as after any measurement
        self.store.restore(start, ws)?;
        if answer.closer != Closer::Same {
            bail!(
                "the reviewer was shown the starting version against itself and called one of the two closer to the goal, so its word cannot decide this climb. What it said: {}",
                answer.why
            );
        }
        Ok(Measured {
            value: 0.0,
            runs: vec![0.0],
            ms: started.elapsed().as_millis() as u64,
            tail: String::new(),
        })
    }

    /// Read `self.resume`. Refuses a record of a different climb: carrying on
    /// with another task, score or set of guarded paths would mix two climbs
    /// in one record.
    fn earlier(&self) -> Result<Option<Earlier>> {
        let mut events = self.resume.iter();
        let Some(first) = events.next() else {
            return Ok(None);
        };
        let ClimbEvent::Start {
            task,
            score_command,
            holdout_command,
            goal,
            min_delta,
            hidden,
            protected,
            snapshot,
            score,
            holdout,
            noise,
            judged,
            ..
        } = first
        else {
            bail!("the climb record does not begin with its start, so it cannot be resumed");
        };
        let (now_hidden, now_protected) = self.rules.labels();
        let now_holdout = self.holdout.as_ref().map(|h| h.command.clone());
        let differs = [
            ("the task", task.trim() != self.task.trim()),
            ("--judge", *judged != self.judge.is_some()),
            // a judged climb runs no scoring command, whatever one is named
            (
                "--score",
                self.judge.is_none() && *score_command != self.score.command,
            ),
            ("--holdout", *holdout_command != now_holdout),
            ("--goal", *goal != self.goal),
            ("--min-delta", *min_delta != self.min_delta),
            ("--hide", *hidden != now_hidden),
            ("--protect", *protected != now_protected),
        ];
        if let Some((what, _)) = differs.iter().find(|(_, changed)| *changed) {
            bail!("{what} is not what the cut-off climb was started with; give the same task and options, or start a new climb without --resume");
        }
        let mut attempts = Vec::new();
        for event in events {
            match event {
                ClimbEvent::Attempt(a) => attempts.push(a.clone()),
                ClimbEvent::End { .. } => {
                    bail!("the latest climb already finished, so there is nothing to resume")
                }
                ClimbEvent::Start { .. } => bail!("the climb record holds two starts"),
            }
        }
        Ok(Some(Earlier {
            start: snapshot.clone(),
            start_score: score.clone(),
            start_holdout: holdout.clone(),
            attempts,
            noise: noise.unwrap_or(0.0),
        }))
    }

    fn emit(&self, event: ClimbEvent, on_event: &mut dyn FnMut(&ClimbEvent)) -> Result<()> {
        if let Some(path) = &self.log {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .with_context(|| format!("opening {}", path.display()))?;
            let mut line = serde_json::to_string(&event)?;
            line.push('\n');
            file.write_all(line.as_bytes())?;
        }
        on_event(&event);
        Ok(())
    }

    /// What the agent is told at the start of an attempt. Built only from the
    /// task, the scoring command's results and earlier attempts: nothing from
    /// the held-out command goes in.
    pub fn prompt(
        &self,
        attempt: usize,
        start_score: f64,
        best_score: f64,
        best_tail: &str,
        history: &[Attempt],
    ) -> String {
        self.prompt_with_noise(attempt, start_score, best_score, best_tail, history, 0.0)
    }

    /// As [`Climb::prompt`], for a climb whose score moved by `noise` with
    /// nothing changed.
    fn prompt_with_noise(
        &self,
        attempt: usize,
        start_score: f64,
        best_score: f64,
        best_tail: &str,
        history: &[Attempt],
        noise: f64,
    ) -> String {
        if self.judge.is_some() {
            return self.prompt_judged(attempt, best_score, best_tail, history);
        }
        let mut text = String::new();
        text.push_str(self.task.trim());
        text.push_str("\n\n");
        let better = self.goal.better();
        let _ = write!(
            text,
            "This is attempt {attempt} of {} in a hill-climbing run. When you finish, the harness \
             runs a scoring command for you. Your changes are kept only if the score comes out \
             {better}",
            self.attempts
        );
        let bar = self.bar(noise);
        if bar > 0.0 {
            let _ = write!(text, " by more than {}", fmt_num(bar));
            if noise > self.min_delta {
                text.push_str(" (the score moves that much with nothing changed)");
            }
        }
        text.push_str(
            "; otherwise they are thrown away and the next attempt starts again from the best \
             version so far.\n",
        );
        let _ = writeln!(
            text,
            "Score of the version in front of you: {}. Score at the start: {}.",
            fmt_num(best_score),
            fmt_num(start_score)
        );

        self.tell_of_earlier(&mut text, history);

        if self.agent_reads_attempts && !history.is_empty() {
            text.push_str(
                "\nThe `attempts` tool shows any earlier attempt whole: its change as a diff, what it \
                 said, and what the scoring command printed for it. Read the ones like what you \
                 mean to try before you edit.\n",
            );
        }

        if !best_tail.trim().is_empty() {
            text.push_str(
                "\nWhat the scoring command printed for the version in front of you (last lines):\n",
            );
            text.push_str(best_tail.trim_end());
            text.push('\n');
        }

        // which way the score has to go. this said "raise" for every climb, so
        // one towards a lower score told the agent two opposite things.
        let _ = write!(
            text,
            "\nNow edit the files with your tools to {} the score as much as you can in this \
             attempt. A change you only describe is not made: an attempt that edits no file \
             counts as nothing. Do not repeat a change that was already thrown away. When you \
             are done, reply with one or two sentences saying what you changed and why.",
            self.goal.verb()
        );
        text
    }

    /// What the agent is told at the start of an attempt that carries its
    /// conversation on: what became of the last one, where the files stand,
    /// and that it may leave them as they are.
    fn prompt_carried(
        &self,
        attempt: usize,
        last: Option<&Attempt>,
        best_score: f64,
        best_tail: &str,
        noise: f64,
    ) -> String {
        let mut text = String::from("[From the harness, not typed by the person.]\n");
        if let Some(a) = last {
            let what = told(a);
            match a.verdict {
                Verdict::Kept => {
                    let _ = writeln!(
                        text,
                        "Attempt {}: {what}. The files are as you left them.",
                        a.attempt
                    );
                }
                Verdict::NoChange => {
                    let _ = writeln!(text, "Attempt {}: {what}.", a.attempt);
                }
                _ => {
                    let _ = writeln!(
                        text,
                        "Attempt {}: {what}. Its changes were undone: the files are back at the \
                         best version so far, so what you remember of them from that attempt is \
                         out of date. Read a file again before you edit it.",
                        a.attempt
                    );
                }
            }
        }
        if self.judge.is_some() {
            if !best_tail.trim().is_empty() {
                text.push_str("What the reviewer said of the version in front of you:\n");
                text.push_str(best_tail.trim_end());
                text.push('\n');
            }
        } else {
            let _ = write!(
                text,
                "Score of the version in front of you: {}. A change is kept only if the score \
                 comes out {}",
                fmt_num(best_score),
                self.goal.better()
            );
            let bar = self.bar(noise);
            if bar > 0.0 {
                let _ = write!(text, " by more than {}", fmt_num(bar));
            }
            text.push_str(".\n");
            if !best_tail.trim().is_empty() {
                text.push_str("What the scoring command printed for it (last lines):\n");
                text.push_str(best_tail.trim_end());
                text.push('\n');
            }
        }
        if self.agent_reads_attempts {
            // what it changed is in the conversation; what the files looked
            // like once an attempt was undone is not
            text.push_str(
                "The `attempts` tool shows any earlier attempt whole, the ones thrown away too: \
                 its change as a diff, what it said, and what became of it.\n",
            );
        }
        let _ = write!(
            text,
            "\nThis is attempt {attempt} of {}. If you see a change that could do better, make it \
             now with your tools, and do not repeat one that was thrown away. If you see none, \
             change no file and say so in one sentence: the climb then ends with the best \
             version, and that is a good outcome, not a failure.",
            self.attempts
        );
        text
    }

    /// Which paths are read-only, and what became of the attempts before
    /// this one, a line each.
    fn tell_of_earlier(&self, text: &mut String, history: &[Attempt]) {
        let (_, protected) = self.rules.labels();
        if !protected.is_empty() {
            // Saves the agent from finding out by being refused.
            let _ = writeln!(
                text,
                "These paths are read-only in this run: {}.",
                protected.join(", ")
            );
        }

        if !history.is_empty() {
            text.push_str("\nEarlier attempts:\n");
            let from = history.len().saturating_sub(HISTORY_SHOWN);
            for a in &history[from..] {
                let what = told(a);
                let _ = write!(text, "- attempt {}: {what}", a.attempt);
                // An attempt that edited nothing only described a change. Quoting that
                // back makes a weak model describe it again instead of making it.
                let said = a.note.as_deref().filter(|n| !n.is_empty());
                if let Some(note) = said.filter(|_| a.verdict != Verdict::NoChange) {
                    let _ = write!(text, ". It said: {note}");
                }
                text.push('\n');
            }
        }
    }

    /// What the agent is told at the start of an attempt of a climb a judge
    /// decides: there is no score to raise and no command to run for one.
    /// `kept` is how many changes were kept so far, and `said` what the
    /// judge said of the last of them.
    fn prompt_judged(&self, attempt: usize, kept: f64, said: &str, history: &[Attempt]) -> String {
        let mut text = String::new();
        text.push_str(self.task.trim());
        text.push_str("\n\n");
        let _ = writeln!(
            text,
            "This is attempt {attempt} of {} in a hill-climbing run with no scoring command. When \
             you finish, a reviewer who has not seen your work compares the version you leave with \
             the version in front of you now. Your changes are kept only if it finds your version \
             closer to what the task asks for; otherwise they are thrown away and the next attempt \
             starts again from the best version so far. It judges by reading the files, and is not \
             shown what you say about them.",
            self.attempts
        );
        if kept > 0.0 {
            let _ = writeln!(
                text,
                "Changes kept so far: {}. The version in front of you holds them.",
                fmt_num(kept)
            );
        }

        self.tell_of_earlier(&mut text, history);

        if self.agent_reads_attempts && !history.is_empty() {
            text.push_str(
                "\nThe `attempts` tool shows any earlier attempt whole: its change as a diff, what it \
                 said, and what became of it. Read the ones like what you mean to try before you \
                 edit.\n",
            );
        }

        if !said.trim().is_empty() {
            text.push_str("\nWhat the reviewer said of the version in front of you:\n");
            text.push_str(said.trim_end());
            text.push('\n');
        }

        text.push_str(
            "\nNow edit the files with your tools to bring the project as close to what the task \
             asks for as you can in this attempt. A change you only describe is not made: an \
             attempt that edits no file counts as nothing. Do not repeat a change that was already \
             thrown away. When you are done, reply with one or two sentences saying what you \
             changed and why.",
        );
        text
    }
}
