//! The person's own slash commands. A command is a markdown file: `/name`
//! sends its text in place of the line, with what was typed after the name
//! put where the text says `$ARGUMENTS` (or `$1`, `$2` for single words).
//!
//! They are read from Ibexx's own folder and from where Claude Code and Codex
//! keep theirs, so a command written for one of those works here too. Every
//! skill is a command as well: `/name` asks the agent to use it.

use crate::skills::{self, Skill};
use std::fs;
use std::path::{Path, PathBuf};

/// The folder of commands in Ibexx's own folder.
pub const OWN_DIR: &str = "commands";

/// A command found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub name: String,
    /// What it does, on one line: its `description`, or its first line.
    pub description: String,
    pub file: PathBuf,
    /// Where it was found, as the person would write it.
    pub from: String,
}

/// The folders commands are read from, as the person would write each, in
/// the order they are read. The person's own come first: a command found
/// earlier keeps its name, so a project cannot put other words under the name
/// of one the person trusts.
pub fn places(
    workspace: &Path,
    home: Option<&Path>,
    person: Option<&Path>,
) -> Vec<(PathBuf, String)> {
    let mut places = Vec::new();
    if let Some(home) = home {
        places.push((home.join(OWN_DIR), "~/.ibexx/commands".to_string()));
    }
    if let Some(person) = person {
        let (claude, said) = skills::claude_home(person);
        places.push((claude.join("commands"), format!("{said}/commands")));
        places.push((
            person.join(".codex").join("prompts"),
            "~/.codex/prompts".to_string(),
        ));
    }
    places.push((
        workspace.join(".claude").join("commands"),
        ".claude/commands".to_string(),
    ));
    places
}

/// Every command in those folders, and in their folders one level down, the
/// way Claude Code groups them. A name the chat itself uses is left out.
pub fn find(
    workspace: &Path,
    home: Option<&Path>,
    person: Option<&Path>,
    taken: &[&str],
) -> Vec<Command> {
    let mut found: Vec<Command> = Vec::new();
    for (folder, said) in places(workspace, home, person) {
        let mut files = Vec::new();
        for entry in read_sorted(&folder) {
            if entry.is_dir() {
                files.extend(read_sorted(&entry).into_iter().filter(|p| p.is_file()));
            } else {
                files.push(entry);
            }
        }
        for file in files {
            if file.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(name) = file.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let fits = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if !fits || taken.contains(&name) || found.iter().any(|c| c.name == name) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            found.push(Command {
                name: name.to_string(),
                description: describe(&text),
                file: file.clone(),
                from: said.clone(),
            });
        }
    }
    found
}

fn read_sorted(folder: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(folder)
        .map(|read| read.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    entries.sort();
    entries
}

fn describe(text: &str) -> String {
    let (fields, body) = skills::front(text);
    fields
        .get("description")
        .cloned()
        .or_else(|| {
            body.lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(|line| line.trim_start_matches('#').trim().to_string())
        })
        .unwrap_or_default()
}

/// A command's text with what was typed after its name put in: in place of
/// `$ARGUMENTS`, and of `$1` to `$9` for single words. With no such place
/// in the text, what was typed follows it.
pub fn expand(text: &str, typed: &str) -> String {
    let (_, body) = skills::front(text);
    let body = body.trim();
    let words: Vec<&str> = typed.split_whitespace().collect();
    let mut out = body.replace("$ARGUMENTS", typed);
    let mut placed = out != body;
    for n in 1..=9 {
        let mark = format!("${n}");
        if out.contains(&mark) {
            out = out.replace(&mark, words.get(n - 1).copied().unwrap_or(""));
            placed = true;
        }
    }
    if !placed && !typed.is_empty() {
        out = format!("{out}\n\n{typed}");
    }
    out
}

/// What a line typed by the person stands for, when it names one of their
/// commands or skills: the message that goes to the agent in its place.
/// None for any other line.
pub fn message_for(line: &str, commands: &[Command], skills: &[Skill]) -> Option<String> {
    let rest = line.trim().strip_prefix('/')?;
    let (name, typed) = match rest.split_once(char::is_whitespace) {
        Some((name, typed)) => (name, typed.trim()),
        None => (rest, ""),
    };
    if let Some(command) = commands.iter().find(|c| c.name == name) {
        let text = fs::read_to_string(&command.file).ok()?;
        return Some(expand(&text, typed));
    }
    let skill = skills.iter().find(|s| s.name == name)?;
    let ask = format!("Use the skill `{}` for this.", skill.name);
    Some(if typed.is_empty() {
        ask
    } else {
        format!("{ask}\n\n{typed}")
    })
}
