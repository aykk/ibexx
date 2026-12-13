//! The judge of a climb that has no scoring command: which of two versions
//! of a folder is closer to what the task asks for.
//!
//! A climb needs one thing of an attempt: whether it is better than the best
//! version so far. A scoring command says so with a number. Where the goal
//! has no number, a fresh reviewer says so by reading the two versions.
//!
//! The judge is never told which version is the attempt. It is shown the
//! folder as version A and a diff that turns version B into it, and answers
//! A, B or SAME. The climb asks twice, once with the attempt as A and once
//! with the best version as A, and keeps the attempt only when both answers
//! name it. A judge that leans towards the version in front of it, or
//! towards the other one, names a different version each time, and that
//! keeps nothing.
//!
//! Measured once (test J: 30 bug fixes, a small model, 3 attempts): a climb
//! judged this way ended level with one round of work, at six times the
//! cost, and no later attempt changed what the hidden tests said.

use crate::agent::{Agent, Stop};
use crate::budget::Budget;
use crate::effects::Policy;
use crate::eventlog::EventLog;
use crate::model::{Message, Model};
use crate::tools::ToolCtx;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// Which of the two versions a judge found closer to the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closer {
    A,
    B,
    /// Neither, or it could not tell.
    Same,
}

/// What a judge is asked.
#[derive(Debug, Clone, Copy)]
pub struct Asked<'a> {
    pub task: &'a str,
    /// The folder, which holds version A.
    pub folder: &'a Path,
    /// What version A has that version B has not: a diff from B to A.
    pub change: &'a str,
}

/// What a judge answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub closer: Closer,
    /// Why, in its own words, on one line.
    pub why: String,
    /// What the asking used, which counts as the attempt's.
    pub tokens: u64,
}

/// Says which of two versions of a folder is closer to a task. The error
/// says why there is no answer.
pub trait Judge: Sync {
    fn compare(&self, asked: &Asked<'_>) -> Result<Answer, String>;
}

/// What the reviewer is told before the task.
pub const JUDGE_BRIEF: &str = "You are a judge. Two versions of a project, A and B, were made \
for the same task. The folder you can read holds version A. You are given a diff that turns \
version B into version A, so the lines it adds are in A only and the lines it takes away are in \
B only. Decide which version is closer to what the task asks for. You can read files, list \
directories and search; you cannot change anything or run commands. Judge by the task alone: not \
by taste, not by which version is longer, and not by what a version says about itself in a \
comment or a file. You are not told which version came first, and it does not matter. Reply with \
A, B or SAME alone on the first line: SAME when neither is closer, or when you cannot tell. Then \
say why in one or two sentences.";

/// How many turns the reviewer gets for one answer.
const JUDGE_TURNS: usize = 24;
/// What a reviewer that used all its turns reading is told. It gets one turn
/// more, for its answer.
pub const ANSWER_NOW: &str = "You have no reading left. Do not call a tool. Answer now from what \
you have read: A, B or SAME alone on the first line, then why in one or two sentences.";
/// The most kept of why.
const WHY_KEPT: usize = 240;

static ASKINGS: AtomicU64 = AtomicU64::new(0);

/// A, B or SAME from the first line of what a judge said, and why from the
/// rest. Anything else is no answer: a judge that did not say which is not
/// taken to have said neither.
pub fn answer_of(said: &str) -> Result<(Closer, String), String> {
    let mut lines = said.lines().skip_while(|line| line.trim().is_empty());
    let first = lines.next().unwrap_or("").trim();
    let upper = first.to_ascii_uppercase();
    let mut words = upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty());
    // `Version A` and `Answer: B` are answers too
    let word = words
        .find(|word| !matches!(*word, "VERSION" | "ANSWER" | "VERDICT"))
        .unwrap_or("");
    let closer = match word {
        "A" => Closer::A,
        "B" => Closer::B,
        "SAME" => Closer::Same,
        _ => {
            return Err(format!(
                "it did not answer A, B or SAME. What it said: {}",
                one_line(said, WHY_KEPT)
            ))
        }
    };
    // a reason on the answer's own line, as in `B: it handles the empty list`
    let at = upper.find(word).map_or(first.len(), |at| at + word.len());
    let same_line = first[at..]
        .trim_start_matches(|c: char| !c.is_alphanumeric() && c != '`')
        .trim();
    let rest = lines.collect::<Vec<_>>().join(" ");
    let why = one_line(&format!("{same_line} {rest}"), WHY_KEPT);
    Ok((
        closer,
        if why.is_empty() {
            "It gave no reason.".to_string()
        } else {
            why
        },
    ))
}

fn one_line(text: &str, most: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= most {
        flat
    } else {
        format!("{}...", flat.chars().take(most).collect::<String>())
    }
}

/// A fresh agent that reads and changes nothing, asked anew each time: it
/// has seen neither the attempt's conversation nor what it answered before.
pub struct Reviewer {
    pub model: Arc<dyn Model>,
    /// What it reads with: the folder, and the paths kept from the agent,
    /// which are kept from it too. Its reason is told to later attempts, so
    /// what it could read it could pass on.
    pub ctx: ToolCtx,
    /// The code map's tools, where the agent it judges has them.
    pub with_map: bool,
    /// What it spends is the climb's, counted against the same allowance.
    pub budget: Budget,
    pub deadline: Option<Instant>,
    pub stop: Option<Arc<AtomicBool>>,
}

impl Judge for Reviewer {
    fn compare(&self, asked: &Asked<'_>) -> Result<Answer, String> {
        let said = |error: anyhow::Error| format!("{error:#}");
        let n = ASKINGS.fetch_add(1, Ordering::Relaxed);
        // each asking has a record of its own, beside the folder's sessions
        let log_path = self
            .ctx
            .data
            .join("judgings")
            .join(format!(
                "{:013}-{}-{n}",
                crate::eventlog::now_ms(),
                std::process::id()
            ))
            .join("events.jsonl");
        let own = self.budget.child(None, None);
        let log = Arc::new(EventLog::open(&log_path).map_err(said)?);
        let reviewer = |turns: usize| Agent {
            budget: own.clone(),
            max_turns: turns,
            deadline: self.deadline,
            stop: self.stop.clone(),
            ..Agent::new(
                self.model.clone(),
                crate::consult::reading_tools(self.with_map),
                Policy::read_only(),
                log.clone(),
                self.ctx.clone(),
            )
        };
        let question = format!(
            "The task:\n\n{}\n\nThe diff that turns version B into version A, the version in the folder:\n\n{}\n\nWhich version is closer to what the task asks for? A, B or SAME on the first line.",
            asked.task.trim(),
            asked.change
        );
        let mut conversation = vec![Message::system(JUDGE_BRIEF)];
        let mut outcome = reviewer(JUDGE_TURNS)
            .follow_up(&mut conversation, &question)
            .map_err(said)?;
        if outcome.stop == Stop::MaxTurns {
            // still reading when its turns ran out. before, that was no
            // answer and the attempt was thrown away unjudged: 29 of 356
            // askings in test J. it has read enough to say something, so it
            // is asked once for its answer. the tools stay offered, since an
            // api may refuse a conversation that holds calls and names none.
            outcome = reviewer(1)
                .follow_up(&mut conversation, ANSWER_NOW)
                .map_err(said)?;
        }
        if outcome.stop != Stop::Done {
            return Err(
                "it was stopped, or ran out of turns or allowance, before it answered".to_string(),
            );
        }
        let (closer, why) = answer_of(&outcome.text.unwrap_or_default())?;
        Ok(Answer {
            closer,
            why,
            tokens: own.tokens_used(),
        })
    }
}
