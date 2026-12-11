//! Standing rules: what the person wrote down once, for every session.
//!
//! A project keeps them in `IBEXX.md`, or in `AGENTS.md` or `CLAUDE.md` where
//! one of those is already there. The person's own, for every project, are
//! `rules.md` in their Ibexx folder. A session starts with both. When a file
//! changes while a session is going on, the new wording is handed to the
//! agent with the person's next message, as a message of its own that says
//! where it comes from. Nothing that was already said is rewritten.

use crate::model::{Message, Role};
use std::fs;
use std::io::Read;
use std::path::Path;

/// Where a project's rules are looked for. The first one found is read.
pub const PROJECT_FILES: [&str; 3] = ["IBEXX.md", "AGENTS.md", "CLAUDE.md"];
/// The person's own rules, in their Ibexx folder.
pub const OWN_FILE: &str = "rules.md";
/// The most of one file that is read. A longer one is cut, and says so.
pub const MAX_CHARS: usize = 20_000;

/// The line after which the rules stand word for word, in the session's
/// first message and in every later one that replaces them.
const BEGIN: &str = "----- the rules, word for word -----";
const OPENING: &str = "The person has written down standing rules. They hold for this whole \
session and come before your own habits. Where a later message from the person says otherwise, \
the later message wins.";
const CHANGED: &str = "[From the harness, not typed by the person: the person's standing rules \
changed on disk. This version replaces every earlier one.]";
const GONE: &str = "[From the harness, not typed by the person: the person's standing rules were \
removed from disk. The earlier ones no longer hold, unless the person says them again.]";

/// The rules in force, and the files they were read from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Standing {
    /// Word for word, with a heading over each file's part. Empty when the
    /// person has written none.
    pub text: String,
    /// The names of the files, for saying where the rules come from.
    pub from: Vec<String>,
}

/// A file's words, whatever it was saved as. Windows PowerShell writes two
/// bytes a letter with a mark in front, and a rules file saved that way was
/// taken for no rules at all, without a word.
pub(crate) fn decoded(bytes: &[u8]) -> String {
    let wide = |bytes: &[u8], little: bool| {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if little {
                    u16::from_le_bytes(*pair)
                } else {
                    u16::from_be_bytes(*pair)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => wide(rest, true),
        [0xFE, 0xFF, rest @ ..] => wide(rest, false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// A rules file of the project, as the file it really is: a file inside the
/// project. A link under that name that leads out of the project is no rules
/// file: followed, it put a private file of the person's into the first
/// message of every session, and so in front of the model's provider.
fn of_the_project(workspace: &Path, name: &str) -> Option<std::path::PathBuf> {
    let real = fs::canonicalize(workspace.join(name)).ok()?;
    let top = fs::canonicalize(workspace).ok()?;
    real.starts_with(top).then_some(real)
}

/// Whether a write to `path`, given from the top of the project, lands in
/// the file the project's rules are read from: by its name, or because the
/// rules file is a link to it.
pub fn is_rules_file(workspace: &Path, path: &str) -> bool {
    let Ok(written) = fs::canonicalize(workspace.join(path)) else {
        return false;
    };
    PROJECT_FILES
        .iter()
        .any(|name| of_the_project(workspace, name).is_some_and(|rules| rules == written))
}

fn read(path: &Path) -> Option<String> {
    // a file, and no more of it than is used: a link to a device never ended
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_CHARS as u64 * 4 + 4)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = decoded(&bytes);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= MAX_CHARS {
        return Some(text.to_string());
    }
    let kept: String = text.chars().take(MAX_CHARS).collect();
    Some(format!(
        "{kept}\n\n[This file goes on. It was cut here, after {MAX_CHARS} characters.]"
    ))
}

/// Read the rules for a workspace: the person's own first, then the project's.
pub fn load(workspace: &Path, home: Option<&Path>) -> Standing {
    let mut standing = Standing::default();
    let mut add = |heading: &str, name: &str, text: String| {
        if !standing.text.is_empty() {
            standing.text.push_str("\n\n");
        }
        standing
            .text
            .push_str(&format!("## {heading} ({name})\n\n{text}"));
        standing.from.push(name.to_string());
    };
    if let Some(text) = home.and_then(|home| read(&home.join(OWN_FILE))) {
        add("The person's own, for every project", OWN_FILE, text);
    }
    if let Some((name, text)) = PROJECT_FILES.iter().find_map(|name| {
        let file = of_the_project(workspace, name)?;
        // a rules file the person's ignore file lists is kept from the
        // agent like any other file: not read into its first message
        if crate::tools::ignored_in(workspace, &file) {
            return None;
        }
        read(&file).map(|text| (*name, text))
    }) {
        add("This project's", name, text);
    }
    standing
}

impl Standing {
    /// What a session's first message carries after the agent's own brief.
    /// Nothing when there are no rules, so a session without them starts
    /// exactly as it always did.
    pub fn opening(&self) -> String {
        if self.text.is_empty() {
            return String::new();
        }
        format!("\n\n{OPENING}\n{BEGIN}\n{}", self.text)
    }

    /// The message that replaces the rules a conversation is carrying, when
    /// they are no longer what is on disk. `None` when nothing changed.
    pub fn update(&self, messages: &[Message]) -> Option<Message> {
        let carried = in_force(messages).unwrap_or_default();
        if carried.trim() == self.text.trim() {
            return None;
        }
        let said = if self.text.is_empty() { GONE } else { CHANGED };
        Some(Message::user(format!("{said}\n{BEGIN}\n{}", self.text)))
    }
}

/// The part of a conversation's first message that carries the rules, in
/// the harness's own wording around them. Empty when it carries none.
pub fn opening_of(first: &str) -> String {
    match first.find(BEGIN) {
        Some(at) => format!("\n\n{OPENING}\n{BEGIN}{}", &first[at + BEGIN.len()..]),
        None => String::new(),
    }
}

/// The rules a conversation is carrying: the wording after the last marker,
/// in its first message or in a later one that replaced it.
pub fn in_force(messages: &[Message]) -> Option<String> {
    messages
        .iter()
        .rev()
        .filter(|message| matches!(message.role, Role::System | Role::User))
        .find_map(|message| {
            let at = message.content.rfind(BEGIN)?;
            Some(message.content[at + BEGIN.len()..].trim().to_string())
        })
}
