//! The sessions of a project that can be carried on, for a person to pick
//! one: what each began with, what was said last, and when.
//!
//! Only sessions that hold a conversation are listed. The attempts of a
//! climb and the runs of an outside agent keep a log too, and there is
//! nothing in them to go on with.

use crate::agent::CONVERSATION;
use crate::model::Message;
use crate::snapshot::STORE_DIR;
use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// One session that can be carried on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    /// Its folder's name, which is how it is told apart for good.
    pub name: String,
    pub dir: PathBuf,
    /// When its log was last written to, in milliseconds.
    pub last_ms: u64,
    /// What the person first asked, on one line.
    pub first: String,
    /// What the person said last, when that is not the same thing.
    pub last: Option<String>,
}

/// As much of a log as is read from each end. A session's first entry holds
/// what it began with, and its last ones what was said most recently.
const END: u64 = 256 * 1024;

fn ends(log: &Path) -> (String, String) {
    let read = |from_end: bool| -> Option<String> {
        let mut file = fs::File::open(log).ok()?;
        let size = file.metadata().ok()?.len();
        let mut bytes = Vec::new();
        if from_end {
            file.seek(SeekFrom::Start(size.saturating_sub(END))).ok()?;
            file.read_to_end(&mut bytes).ok()?;
        } else {
            file.take(END).read_to_end(&mut bytes).ok()?;
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    (
        read(false).unwrap_or_default(),
        read(true).unwrap_or_default(),
    )
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What the person said in a log entry, if it is one of theirs.
fn said(entry: &Value) -> Option<String> {
    let text = match entry.get("type").and_then(Value::as_str)? {
        "session_start" => entry.get("task"),
        "user_message" => entry.get("text"),
        _ => None,
    }?;
    Some(one_line(text.as_str()?))
}

fn entry(dir: PathBuf) -> Option<Entry> {
    if !dir.join(CONVERSATION).is_file() {
        return None;
    }
    let (head, tail) = ends(&dir.join("events.jsonl"));
    let parsed = |text: &str| -> Vec<Value> {
        text.lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    };
    let (head, tail) = (parsed(&head), parsed(&tail));
    let first = head.iter().find_map(said).unwrap_or_default();
    let last = tail
        .iter()
        .rev()
        .find_map(said)
        .filter(|text| *text != first);
    let last_ms = tail
        .iter()
        .rev()
        .find_map(|entry| entry.get("ts_ms").and_then(Value::as_u64))
        .unwrap_or(0);
    Some(Entry {
        name: dir.file_name()?.to_string_lossy().into_owned(),
        dir,
        last_ms,
        first,
        last,
    })
}

/// The sessions of a workspace that can be carried on, the one worked in
/// most recently first.
pub fn list(workspace: &Path) -> Vec<Entry> {
    let Ok(dirs) = fs::read_dir(workspace.join(STORE_DIR).join("sessions")) else {
        return Vec::new();
    };
    let mut entries: Vec<Entry> = dirs
        .filter_map(|dir| dir.ok())
        .filter_map(|dir| entry(dir.path()))
        .collect();
    // between two written to in the same moment the name decides, which sorts by time
    entries.sort_by(|a, b| (b.last_ms, &b.name).cmp(&(a.last_ms, &a.name)));
    entries
}

/// Find the session a person named: by its place in [`list`], counting from
/// one, or by its folder's name.
pub fn pick(workspace: &Path, which: &str) -> Result<Entry> {
    let which = which.trim();
    let mut entries = list(workspace);
    if entries.is_empty() {
        bail!("there is no session to carry on in this workspace");
    }
    if let Some(at) = entries.iter().position(|entry| entry.name == which) {
        return Ok(entries.swap_remove(at));
    }
    match which.parse::<usize>() {
        Ok(number) if (1..=entries.len()).contains(&number) => Ok(entries.swap_remove(number - 1)),
        _ => Err(anyhow!(
            "there is no session `{which}` here. `ibexx sessions` lists the {} that can be carried on",
            entries.len()
        )),
    }
}

/// What was said in a session, to carry it on.
pub fn conversation(entry: &Entry) -> Result<Vec<Message>> {
    let file = entry.dir.join(CONVERSATION);
    serde_json::from_slice(&fs::read(&file).with_context(|| format!("reading {}", file.display()))?)
        .with_context(|| format!("{} is not a saved conversation", file.display()))
}

/// How long ago a moment was, in the words a person would use.
pub fn ago(now_ms: u64, then_ms: u64) -> String {
    let minutes = now_ms.saturating_sub(then_ms) / 60_000;
    match minutes {
        0 => "just now".to_string(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}
