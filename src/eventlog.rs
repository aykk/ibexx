//! The event log: an append-only JSON Lines file that records everything a
//! session did. It is the source of truth; every other view is derived from it.

use crate::effects::{Decision, Effect};
use crate::model::Usage;
use crate::tools::ToolCall;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    SessionStart {
        task: String,
        /// Snapshot of the workspace before the agent touched anything.
        snapshot: Option<String>,
        /// How many pictures the person sent with it. The pictures are in
        /// the conversation; the log holds only that there were some.
        #[serde(default, skip_serializing_if = "is_zero")]
        pictures: usize,
    },
    /// A message from the person, including ones steered in through the inbox.
    UserMessage {
        text: String,
        #[serde(default, skip_serializing_if = "is_zero")]
        pictures: usize,
    },
    ModelResponse {
        text: Option<String>,
        tool_calls: Vec<ToolCall>,
        usage: Usage,
        /// the model that answered, when it was a fallback and not the one
        /// the turn runs on
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// How long the reply took to write, from its first word to its last
        /// piece, when that could be timed: see `Completion::writing_ms`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        writing_ms: Option<u64>,
    },
    GateDecision {
        call_id: String,
        tool: String,
        effect: Effect,
        decision: Decision,
    },
    ToolResult {
        call_id: String,
        tool: String,
        ok: bool,
        output: String,
        ms: u64,
    },
    Snapshot {
        id: String,
        label: String,
    },
    /// The harness ran the agent's last check again by itself, after a reply
    /// that changed files, and told the agent how it ended.
    Rechecked {
        command: String,
        ok: bool,
        ms: u64,
    },
    /// No save point could be taken: the folder has more files than one
    /// holds. The work goes on without them.
    SavePointsOff {
        files: usize,
    },
    BudgetExceeded {
        reason: String,
    },
    /// The older turns of the conversation were put into a summary, to keep
    /// what every later request has to carry small.
    Compacted {
        /// messages the summary stands for
        summarized: usize,
        /// messages kept word for word after it
        kept: usize,
        /// what writing the summary used, split as for a reply, so that
        /// it can be priced
        usage: Usage,
    },
    /// The conversation was shortened by its tools: the output of this many
    /// older tool calls was put aside, this many characters in all, and no
    /// model was asked.
    Pruned {
        outputs: usize,
        chars: usize,
    },
    /// The person's standing rules went into the conversation: at its start,
    /// or again because their file changed since.
    Rules {
        /// the files they were read from
        from: Vec<String>,
        chars: usize,
        /// false at the start of a session, true when they replace earlier ones
        changed: bool,
    },
    /// A tool made a request to a model of its own, as a web lookup does.
    /// Kept apart from the tool's result so that it can be priced.
    ToolSpent {
        call_id: String,
        tool: String,
        usage: Usage,
        /// web searches run, which are paid for apiece
        #[serde(default)]
        searches: u64,
        /// the model that was asked, when it was not the conversation's, so
        /// that the request is priced at that model's rate
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    /// The model's API refused a picture that a tool had handed over. The
    /// picture was taken back out of the conversation and the model was told.
    PictureRefused {
        call_id: String,
        reason: String,
    },
    /// The model the turns after this ran on. Written by a program that
    /// knows it, so that what a session cost can be worked out later: priced
    /// at whatever model was picked when it was looked at again, the same
    /// session read as 6 dollars or as 75 cents.
    Model {
        name: String,
    },
    /// A command the person ran themselves, with `!` before it. No model
    /// asked for it and no gate was passed: it is their own doing.
    Ran {
        command: String,
        code: Option<i32>,
        output: String,
    },
    /// The person changed a row of the gate in the app: what runs without
    /// asking from here on. Only they can, so the record says when a row
    /// stood open and that it was their doing.
    Gate {
        /// write, network or shell
        row: String,
        /// true when calls of that kind now run without asking
        open: bool,
    },
    /// One of the person's checks ran after a round of the goal loop.
    Check {
        round: usize,
        command: String,
        code: Option<i32>,
        passed: bool,
        /// the last of its output, when it failed
        #[serde(default, skip_serializing_if = "String::is_empty")]
        tail: String,
    },
    /// A round of the goal loop broke a check that passed before it, and
    /// its changes were undone.
    RoundUndone {
        round: usize,
        /// the check that failed
        command: String,
        /// the save point the files were put back to
        to: String,
        /// the save point that holds what the round had made
        kept: String,
    },
    /// A fresh reviewer read the task and the changes after a round of the
    /// goal loop.
    Review {
        round: usize,
        passed: bool,
        /// what it said after its verdict
        said: String,
    },
    SessionEnd {
        reason: String,
    },
    /// An entry of a kind this version does not know, as a later version
    /// writes. It keeps its place in the log; what it said is not read. One
    /// such entry made the whole session unreadable.
    #[serde(other)]
    Unknown,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub seq: u64,
    pub ts_ms: u64,
    #[serde(flatten)]
    pub event: Event,
}

struct State {
    file: File,
    next_seq: u64,
}

type Observer = Box<dyn Fn(&Event) + Send + Sync>;

/// Now, in milliseconds since 1970, as every record and folder name has it.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub struct EventLog {
    path: PathBuf,
    state: Mutex<State>,
    observer: Mutex<Option<Observer>>,
}

impl EventLog {
    /// Open (or create) a log. Sequence numbers continue from what is on disk.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let next_seq = if path.exists() {
            Self::mend(&path)?;
            Self::read(&path)?.last().map(|r| r.seq + 1).unwrap_or(0)
        } else {
            0
        };
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        Ok(EventLog {
            path,
            state: Mutex::new(State { file, next_seq }),
            observer: Mutex::new(None),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Call `observer` with every event from now on, after it is written.
    /// This is how a screen shows what a session is doing as it happens.
    pub fn observe(&self, observer: impl Fn(&Event) + Send + Sync + 'static) {
        *self.observer.lock().expect("observer lock poisoned") = Some(Box::new(observer));
    }

    /// Append one event and flush it. Returns its sequence number.
    pub fn append(&self, event: Event) -> Result<u64> {
        let mut state = self.state.lock().expect("event log lock poisoned");
        let seq = state.next_seq;
        let ts_ms = now_ms();
        let record = Record { seq, ts_ms, event };
        let mut line = serde_json::to_string(&record)?;
        line.push('\n');
        state.file.write_all(line.as_bytes())?;
        state.file.flush()?;
        state.next_seq += 1;
        drop(state);
        let observer = self.observer.lock().expect("observer lock poisoned");
        if let Some(observer) = observer.as_ref() {
            observer(&record.event);
        }
        Ok(seq)
    }

    /// Read every record from a log file, in order. A last line that is not
    /// a whole record is left out: a process killed while writing leaves
    /// half a line, and that must not make the session before it unreadable.
    pub fn read(path: &Path) -> Result<Vec<Record>> {
        // read as bytes: a line torn in the middle of a letter is not valid
        // text, and reading the file as text refused all of it for that
        let bytes = fs::read(path).with_context(|| format!("opening {}", path.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let last = lines.iter().rposition(|line| !line.trim().is_empty());
        let mut out = Vec::new();
        for (n, line) in lines.iter().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Record>(line) {
                Ok(record) => out.push(record),
                Err(_) if Some(n) == last => break,
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("{}:{}: not a valid event", path.display(), n + 1)
                    })
                }
            }
        }
        Ok(out)
    }

    /// Cut a torn last line off a log, so that the next record starts on a
    /// line of its own and is not run into the fragment.
    fn mend(path: &Path) -> Result<()> {
        let bytes = fs::read(path)?;
        let text = String::from_utf8_lossy(&bytes);
        let Some(last) = text.lines().rev().find(|line| !line.trim().is_empty()) else {
            return Ok(());
        };
        if serde_json::from_str::<Record>(last).is_ok() {
            if !bytes.ends_with(b"\n") {
                // whole, but its line break was never written
                OpenOptions::new()
                    .append(true)
                    .open(path)?
                    .write_all(b"\n")?;
            }
            return Ok(());
        }
        let keep = text.rfind(last).unwrap_or(text.len());
        let file = OpenOptions::new().write(true).open(path)?;
        file.set_len(keep as u64)?;
        Ok(())
    }
}
