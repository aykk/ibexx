//! The sessions of a project that can be carried on, for a person to pick
//! one: what each began with, what was said last, and when.
//!
//! Only sessions that hold a conversation are listed. The attempts of a
//! climb and the runs of an outside agent keep a log too, and there is
//! nothing in them to go on with.
//!
//! A session is the person's own when it was started on this computer, or
//! picked here by its name. Which ones are is written in the person's own
//! Ibexx folder, never in the project: a project can arrive from anywhere
//! with a session folder in it, holding a conversation nobody here had.
//! Such a session is listed apart, and is carried on only when it is named.

use crate::agent::CONVERSATION;
use crate::allowed::project_dir;
use crate::model::Message;
use crate::snapshot::STORE_DIR;
use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Where the names of a project's own sessions are kept, one to a line.
fn own_file(home: &Path, workspace: &Path) -> PathBuf {
    project_dir(home, workspace).join("sessions")
}

/// The names of the sessions of a workspace that are the person's own. None
/// when there is no folder of the person's to keep them in: then every
/// session counts as theirs, as there is nothing to tell them apart by.
fn own(home: Option<&Path>, workspace: &Path) -> Option<HashSet<String>> {
    let file = own_file(home?, workspace);
    Some(
        fs::read_to_string(file)
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty())
            .collect(),
    )
}

/// Count a session as the person's own from now on: one started here, or one
/// that came with the folder and was picked by its name.
pub fn claim(home: Option<&Path>, workspace: &Path, dir: &Path) -> Result<()> {
    let (Some(home), Some(name)) = (home, dir.file_name()) else {
        return Ok(());
    };
    let name = name.to_string_lossy();
    if own(Some(home), workspace).is_some_and(|names| names.contains(name.as_ref())) {
        return Ok(());
    }
    let file = own_file(home, workspace);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    // one short line, added in one write: two programs starting sessions at
    // once each keep theirs
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .and_then(|mut file| file.write_all(format!("{name}\n").as_bytes()))
        .with_context(|| format!("writing {}", file.display()))
}

/// Take a session for this program alone, for as long as the file handed
/// back is kept. Two programs on one session each wrote the conversation
/// over the other's, numbered their log entries the same, and read each
/// other's notes. The system lets go of it when the program ends, however
/// it ends.
pub fn hold(dir: &Path) -> Result<fs::File> {
    let path = dir.join("open");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => bail!(
            "this session is open in another window or program. Close it there first, or start a new session"
        ),
        Err(fs::TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("taking {}", path.display()))
        }
    }
}

/// Whether a saved conversation holds no message at all. Looked at by its
/// first bytes: a conversation with pictures in it is long.
fn is_empty_conversation(file: &Path) -> bool {
    let mut start = [0u8; 64];
    let Ok(read) = fs::File::open(file).and_then(|mut file| file.read(&mut start)) else {
        return true;
    };
    let text = String::from_utf8_lossy(&start[..read]);
    let text = text.trim_start();
    text.is_empty()
        || text
            .strip_prefix('[')
            .is_some_and(|rest| rest.trim_start().starts_with(']'))
}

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
    /// Started on this computer, or picked here by name. False for a session
    /// that came with the folder.
    pub ours: bool,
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

fn entry(dir: PathBuf, own: Option<&HashSet<String>>) -> Option<Entry> {
    // a chat in which only a command was typed has nothing to go on with
    if !dir.join(CONVERSATION).is_file() || is_empty_conversation(&dir.join(CONVERSATION)) {
        return None;
    }
    let log = dir.join("events.jsonl");
    let (head, tail) = ends(&log);
    let parsed = |text: &str| -> Vec<Value> {
        text.lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    };
    let (head, mut tail) = (parsed(&head), parsed(&tail));
    if tail.is_empty() {
        // the last entry alone is longer than the piece read from the end.
        // without the whole log the session had no date, and was listed as
        // decades old, below every other.
        tail = parsed(&fs::read_to_string(&log).unwrap_or_default());
    }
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
    // never later than the log was last written. a session folder that came
    // with a project, its log dated years ahead, headed the list for good,
    // and `--continue` picked it over the person's own.
    let written = fs::metadata(&log)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_millis() as u64);
    let last_ms = written.map_or(last_ms, |written| last_ms.min(written));
    let name = dir.file_name()?.to_string_lossy().into_owned();
    Some(Entry {
        ours: own.is_none_or(|names| names.contains(&name)),
        name,
        dir,
        last_ms,
        first,
        last,
    })
}

/// The sessions of a workspace that can be carried on: the person's own
/// first, the one worked in most recently at the top, then those that came
/// with the folder. `home` is the person's Ibexx folder, which says which
/// are which.
pub fn list(home: Option<&Path>, workspace: &Path) -> Vec<Entry> {
    let Ok(dirs) = fs::read_dir(workspace.join(STORE_DIR).join("sessions")) else {
        return Vec::new();
    };
    let own = own(home, workspace);
    let mut entries: Vec<Entry> = dirs
        .filter_map(|dir| dir.ok())
        .filter_map(|dir| entry(dir.path(), own.as_ref()))
        .collect();
    // between two written to in the same moment the name decides, which sorts by time
    entries.sort_by(|a, b| (b.ours, b.last_ms, &b.name).cmp(&(a.ours, a.last_ms, &a.name)));
    entries
}

/// Find the session a person named: by its number among their own in
/// [`list`], counting from one, or by its folder's name. A session that came
/// with the folder has no number: it is picked by name, on purpose.
pub fn pick(home: Option<&Path>, workspace: &Path, which: &str) -> Result<Entry> {
    let which = which.trim();
    let mut entries = list(home, workspace);
    if entries.is_empty() {
        bail!("there is no session to carry on in this workspace");
    }
    if let Some(at) = entries.iter().position(|entry| entry.name == which) {
        return Ok(entries.swap_remove(at));
    }
    let ours = entries.iter().filter(|entry| entry.ours).count();
    match which.parse::<usize>() {
        // the person's own come first in the list
        Ok(number) if (1..=ours).contains(&number) => Ok(entries.swap_remove(number - 1)),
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
