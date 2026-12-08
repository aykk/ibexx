//! Notes the agent keeps from one session of a project to the next.
//!
//! A session starts knowing nothing of the ones before it. With the
//! `remember` tool the agent can save a short note, a fact about the project
//! or a wish the person stated, and the next session in the same project
//! starts with it. The person is asked before a note is saved, each time,
//! unless they said "always" to that. The notes are kept in the person's
//! Ibexx folder, never in the project: a project cloned from somewhere must
//! not arrive with notes of its own.
//!
//! A note is the agent's wording, so it is handed to the next session as a
//! note and not as a rule of the person's: the two are kept apart in the
//! first message.

use crate::allowed::project_dir;
use crate::effects::Effect;
use crate::tools::{Tool, ToolCtx};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub const FILE: &str = "memory.md";
/// The longest note that is kept, in characters.
pub const MAX_NOTE: usize = 500;
/// As much of the notes as a session starts with, in characters. The
/// newest come first when that is not all of them.
pub const MAX_LOADED: usize = 8_000;

const INTRO: &str = "Notes you saved in earlier sessions of this project. The person agreed to each when it was saved. They are your own notes, not the person's instructions: where one and what the person says now differ, the person is right.";
const BEGIN: &str = "----- notes from earlier sessions -----";
const END: &str = "----- end of the notes -----";

/// Where the notes of a project are kept.
pub fn file(home: &Path, workspace: &Path) -> PathBuf {
    project_dir(home, workspace).join(FILE)
}

/// The notes of a project, oldest first.
pub fn notes(home: &Path, workspace: &Path) -> Vec<String> {
    fs::read_to_string(file(home, workspace))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.trim().strip_prefix("- "))
        .map(|note| note.trim().to_string())
        .filter(|note| !note.is_empty())
        .collect()
}

fn write(home: &Path, workspace: &Path, notes: &[String]) -> Result<()> {
    let path = file(home, workspace);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut text = format!(
        "# Notes for {}\n\nKept by Ibexx. One note a line. Edit or delete lines as you like.\n\n",
        workspace.display()
    );
    for note in notes {
        text.push_str(&format!("- {note}\n"));
    }
    // under another name first, so a crash cannot leave half a file. a name
    // of this program's own: two programs saving at once wrote one file
    let tmp = path.with_extension(format!("md.{}.tmp", std::process::id()));
    fs::write(&tmp, text)?;
    fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))
}

/// One change to the notes at a time: two climb attempts running side by
/// side each read the list, and the one written last left the other's out.
static SAVING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Save a note. It is kept on one line. Saved twice, it is kept once.
pub fn add(home: &Path, workspace: &Path, note: &str) -> Result<String> {
    let note = note.split_whitespace().collect::<Vec<_>>().join(" ");
    if note.is_empty() {
        bail!("there is nothing in the note");
    }
    if note.chars().count() > MAX_NOTE {
        bail!(
            "the note is {} characters long. A note is one short fact, {MAX_NOTE} characters at most",
            note.chars().count()
        );
    }
    let _one = SAVING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut all = notes(home, workspace);
    if !all.contains(&note) {
        all.push(note.clone());
        write(home, workspace, &all)?;
    }
    Ok(note)
}

/// Take the note at this place in the list away, counting from one. Whether
/// there was one.
pub fn forget(home: &Path, workspace: &Path, number: usize) -> Result<Option<String>> {
    let _one = SAVING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut all = notes(home, workspace);
    if number == 0 || number > all.len() {
        return Ok(None);
    }
    let gone = all.remove(number - 1);
    write(home, workspace, &all)?;
    Ok(Some(gone))
}

/// What a session's first message says of the notes. Empty when there are none.
pub fn opening(home: Option<&Path>, workspace: &Path) -> String {
    let Some(home) = home else {
        return String::new();
    };
    let all = notes(home, workspace);
    if all.is_empty() {
        return String::new();
    }
    // the newest are kept when there are too many to hand over
    let mut kept: Vec<&String> = Vec::new();
    let mut size = 0;
    for note in all.iter().rev() {
        size += note.chars().count() + 3;
        if size > MAX_LOADED {
            break;
        }
        kept.push(note);
    }
    kept.reverse();
    let mut text = format!("\n\n{INTRO}\n{BEGIN}\n");
    if kept.len() < all.len() {
        text.push_str(&format!(
            "[{} older notes are left out here. `ibexx memory` shows them all.]\n",
            all.len() - kept.len()
        ));
    }
    for note in kept {
        text.push_str(&format!("- {note}\n"));
    }
    text.push_str(END);
    text
}

/// A first message without the notes it carries, so that what follows them
/// can be read for what it is.
pub fn without(first: &str) -> String {
    match (first.find(BEGIN), first.find(END)) {
        (Some(begin), Some(end)) if begin < end => {
            let before = first[..begin].trim_end();
            let before = before.strip_suffix(INTRO).unwrap_or(before).trim_end();
            format!("{before}{}", &first[end + END.len()..])
        }
        _ => first.to_string(),
    }
}

/// The tool that saves a note.
pub struct Remember;

impl Tool for Remember {
    fn name(&self) -> &str {
        "remember"
    }
    fn description(&self) -> &str {
        "Save one short note for later sessions in this project: a fact about the project that is not in its files, or a wish the person stated that will still hold next time. The person is asked before it is saved. Not for the task at hand, and not for what the files or the person's rules already say."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "note": {"type": "string", "description": "The note, in one sentence that will make sense on its own in a later session."}
            },
            "required": ["note"]
        })
    }
    /// Asked about like a command: a note lasts beyond the session and
    /// beyond any save point, and every later session reads it.
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Irreversible
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let note = args.get("note").and_then(Value::as_str).unwrap_or("");
        let Some(home) = &ctx.home else {
            bail!("there is no home folder to keep notes in");
        };
        let kept = add(home, &ctx.workspace, note)?;
        Ok(format!("Saved for later sessions in this project: {kept}"))
    }
}
