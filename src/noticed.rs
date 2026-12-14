//! What changed in a folder that a person would want to know of, found in
//! the change itself and not in what the agent said about it.
//!
//! An agent reports the choices it made when it updates its plan, and a
//! small model hardly ever does (in test Z about one run in ten). What it
//! did is in the files all the same: a package it added, a stub it left, a
//! test it weakened. This reads them off the folder against a save point,
//! with no model asked, so the list holds whatever the model said.
//!
//! What is looked for is narrow on purpose, as in [`crate::flags`]: each
//! finding is a fact about the files, and a list that is mostly noise stops
//! being read.

use crate::diff::Line;
use crate::flags::is_test_path;
use crate::snapshot::FileChange;
use crate::snapshot::Store;
use anyhow::Result;
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Noticed {
    /// What kind of change, in a few words: `new package`, `stub left`,
    /// `test weakened`, `new file`, `deleted file`, `changed`.
    pub kind: String,
    /// The thing itself: a package's name, a function's, or a path.
    pub thing: String,
    /// The file it is in, for showing the change.
    pub path: String,
    /// Plain files changed, added or deleted: what a plan or a message has
    /// to name for them to count as mentioned. Not set on the other kinds,
    /// which are worth a look whatever was said.
    pub plain: bool,
}

/// Lock files and the like: changed with every dependency, never read.
fn is_generated(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(
        name,
        "package-lock.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "bun.lockb"
            | "Cargo.lock"
            | "poetry.lock"
            | "uv.lock"
            | "go.sum"
            | "Gemfile.lock"
            | "composer.lock"
    )
}

/// The packages a manifest names, by the kind of manifest it is. `None`
/// for a file that is not one.
pub fn packages(path: &str, text: &str) -> Option<BTreeSet<String>> {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    if name == "package.json" {
        let json: serde_json::Value = serde_json::from_str(text).ok()?;
        let mut found = BTreeSet::new();
        for table in [
            "dependencies",
            "devDependencies",
            "peerDependencies",
            "optionalDependencies",
        ] {
            if let Some(map) = json.get(table).and_then(|t| t.as_object()) {
                found.extend(map.keys().cloned());
            }
        }
        return Some(found);
    }
    if name == "cargo.toml" {
        let mut found = BTreeSet::new();
        let mut in_deps = false;
        for line in text.lines() {
            let line = line.trim();
            if let Some(header) = line.strip_prefix('[') {
                let header = header.trim_end_matches(']').trim();
                // `[dependencies]`, `[dev-dependencies]`, `[target.'x'.dependencies]`,
                // and `[dependencies.serde]`, which names one
                in_deps = header.ends_with("dependencies");
                if let Some((_, one)) = header.split_once("dependencies.") {
                    found.insert(one.trim_matches('"').to_string());
                }
                continue;
            }
            if in_deps {
                if let Some((key, _)) = line.split_once('=') {
                    let key = key.trim().trim_matches('"');
                    if !key.is_empty() && !key.starts_with('#') {
                        found.insert(key.to_string());
                    }
                }
            }
        }
        return Some(found);
    }
    if name.starts_with("requirements") && name.ends_with(".txt") {
        return Some(
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with('-'))
                .filter_map(package_name)
                .collect(),
        );
    }
    if name == "pyproject.toml" {
        let mut found = BTreeSet::new();
        let (mut in_list, mut in_table) = (false, false);
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && !in_list {
                // poetry names its packages as the keys of a table
                in_table = trimmed.contains("dependencies");
                continue;
            }
            if !in_list && trimmed.contains("dependencies") && trimmed.contains('[') {
                in_list = true;
            }
            if in_list {
                for (at, quoted) in trimmed.split('"').enumerate() {
                    if at % 2 == 1 {
                        if let Some(name) = package_name(quoted) {
                            found.insert(name);
                        }
                    }
                }
                if trimmed.contains(']') {
                    in_list = false;
                }
            } else if in_table {
                if let Some((key, _)) = trimmed.split_once('=') {
                    let key = key.trim().trim_matches('"');
                    if !key.is_empty() && key != "python" && !key.starts_with('#') {
                        found.insert(key.to_lowercase());
                    }
                }
            }
        }
        return Some(found);
    }
    if name == "go.mod" {
        let mut found = BTreeSet::new();
        let mut in_block = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with("require (") {
                in_block = true;
                continue;
            }
            if in_block && line.starts_with(')') {
                in_block = false;
                continue;
            }
            let module = if in_block {
                line.split_whitespace().next()
            } else {
                line.strip_prefix("require ")
                    .and_then(|rest| rest.split_whitespace().next())
            };
            if let Some(module) = module.filter(|m| !m.starts_with("//")) {
                found.insert(module.to_string());
            }
        }
        return Some(found);
    }
    None
}

/// The name in a Python requirement such as `requests>=2.0; python_version<"4"`.
fn package_name(spec: &str) -> Option<String> {
    let name: String = spec
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    (!name.is_empty()).then(|| name.to_lowercase())
}

/// Words that mark a line as a stub left to fill in later.
const STUBS: [&str; 8] = [
    "todo!(",
    "unimplemented!(",
    "raise NotImplementedError",
    "not implemented",
    "TODO",
    "FIXME",
    "XXX:",
    "HACK",
];

fn is_stub(line: &str) -> bool {
    let lower = line.to_lowercase();
    STUBS.iter().any(|mark| {
        if mark.chars().any(|c| c.is_lowercase()) {
            lower.contains(&mark.to_lowercase())
        } else {
            // the capital words count only as words: not "TODOS" or "todo_list"
            line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|word| word == mark.trim_end_matches(':'))
        }
    })
}

/// The name of the function a line sits in, from the nearest line above it
/// that opens one. `None` when there is none to be seen.
fn enclosing(text: &str, line_no: usize) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    for line in lines[..line_no.min(lines.len())].iter().rev() {
        let line = line.trim_start();
        for opener in [
            "fn ",
            "def ",
            "function ",
            "func ",
            "async fn ",
            "pub fn ",
            "pub(crate) fn ",
            "async def ",
            "export function ",
            "async function ",
        ] {
            if let Some(rest) = line.strip_prefix(opener) {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    None
}

/// The added lines of a change, each with its line number in the file as it
/// is now.
fn added_lines(change: &FileChange) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    for hunk in &change.hunks {
        let mut at = hunk.after_start;
        for line in &hunk.lines {
            match line {
                Line::Same(_) => at += 1,
                Line::Added(text) => {
                    out.push((at, text.as_str()));
                    at += 1;
                }
                Line::Removed(_) => {}
            }
        }
    }
    out
}

fn removed_lines(change: &FileChange) -> Vec<&str> {
    change
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .filter_map(|line| match line {
            Line::Removed(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// What one file's change holds: `then` and `now` are its text before and
/// after, where they are text.
pub fn of_file(change: &FileChange, then: Option<&str>, now: Option<&str>) -> Vec<Noticed> {
    let path = change.path.as_str();
    let mut found = Vec::new();
    let mut note = |kind: &str, thing: &str| {
        found.push(Noticed {
            kind: kind.to_string(),
            thing: thing.to_string(),
            path: path.to_string(),
            plain: false,
        })
    };
    if is_generated(path) {
        return Vec::new();
    }
    // packages a manifest names now and did not before
    if let Some(now_text) = now {
        if let Some(after) = packages(path, now_text) {
            let before = then
                .and_then(|text| packages(path, text))
                .unwrap_or_default();
            for name in after.difference(&before) {
                note("new package", name);
            }
        }
    }
    // a stub put in: one finding a function, or a line where there is none
    let mut stubbed = BTreeSet::new();
    for (line_no, text) in added_lines(change) {
        if is_stub(text) {
            let thing = now
                .and_then(|now| enclosing(now, line_no))
                .unwrap_or_else(|| format!("line {line_no}"));
            if stubbed.insert(thing.clone()) {
                note("stub left", &thing);
            }
        }
    }
    // a test with fewer assertions or a new skip mark
    if is_test_path(path) && change.state == "changed" {
        let added: Vec<&str> = added_lines(change)
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        let removed = removed_lines(change);
        let count = |lines: &[&str], marks: &[&str]| {
            lines
                .iter()
                .filter(|line| marks.iter().any(|mark| line.contains(mark)))
                .count()
        };
        let asserts = crate::flags::ASSERTS;
        let skips = crate::flags::SKIPS;
        if count(&removed, &asserts) > count(&added, &asserts)
            || count(&added, &skips) > count(&removed, &skips)
        {
            note("test weakened", path);
        }
    }
    found
}

/// What changed in `workspace` since save point `id`, as a person would
/// want it listed: the findings of every file, then the plain files that
/// have none.
pub fn since(store: &Store, id: &str, workspace: &Path) -> Result<Vec<Noticed>> {
    let diff = store.changed_since(id, workspace)?;
    let mut found = Vec::new();
    let mut plain = Vec::new();
    let paths = diff
        .added
        .iter()
        .map(|path| (path, "new file"))
        .chain(diff.changed.iter().map(|path| (path, "changed")))
        .chain(diff.removed.iter().map(|path| (path, "deleted file")));
    // a folder where everything changed is not read file by file
    for (path, kind) in paths.take(400) {
        if is_generated(path) {
            continue;
        }
        let mut of_this = Vec::new();
        if kind != "deleted file" {
            if let Ok(change) = store.file_change(id, workspace, path) {
                let then = store.text_then(id, path).ok().flatten();
                let now = std::fs::read_to_string(workspace.join(path)).ok();
                of_this = of_file(&change, then.as_deref(), now.as_deref());
            }
        } else if is_test_path(path) {
            of_this.push(Noticed {
                kind: "test deleted".to_string(),
                thing: path.clone(),
                path: path.clone(),
                plain: false,
            });
        }
        if of_this.is_empty() {
            plain.push(Noticed {
                kind: kind.to_string(),
                thing: path.clone(),
                path: path.clone(),
                plain: true,
            });
        }
        found.extend(of_this);
    }
    found.extend(plain);
    Ok(found)
}
