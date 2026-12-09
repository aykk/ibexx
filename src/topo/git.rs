//! What git's history says about the files: how often each changed, and
//! which change together.
//!
//! Read from the last commits with `git log`, run by Ibexx itself, never by
//! the agent. A pair of files counts as changing together when they change
//! in the same commit more often than chance would have them: pointwise
//! mutual information, the log of how many times more often than if the two
//! changed independently. A commit that changed many files at once says
//! little about any pair in it and is left out. Renames are followed, so a
//! file keeps its history under its present name.
//!
//! Kept in `.ibexx/topo/git.json` by the commit it was read at, and read
//! again only when that changes.

use crate::tools::windowless;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

/// How many commits back the history is read.
pub const COMMITS: usize = 2_500;
/// A commit that changed more files than this is left out: a release, a
/// rename across the project, a formatting pass.
const MAX_FILES_IN_COMMIT: usize = 50;
/// The fewest commits two files must share to count as changing together.
const MIN_TOGETHER: u32 = 2;
/// The most partners kept for each file.
const PARTNERS: usize = 10;

/// Raised when the shape of what is kept changes.
const VERSION: u32 = 2;

/// A file another changes together with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Partner {
    pub path: String,
    /// commits that changed both
    pub together: u32,
    /// how many times more often than chance, as a natural log
    pub pmi: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct History {
    /// the commits that were counted
    pub commits: usize,
    /// for each file, the commits that changed it
    pub changes: HashMap<String, u32>,
    /// for each file, the files it changes together with, most often first
    pub partners: HashMap<String, Vec<Partner>>,
}

#[derive(Serialize, Deserialize)]
struct Kept {
    version: u32,
    head: String,
    history: History,
}

/// The commit the workspace stands on, or none outside a repository.
pub fn head(workspace: &Path) -> Option<String> {
    git(workspace, &["rev-parse", "HEAD"]).map(|head| head.trim().to_string())
}

/// The history of the workspace, or none when it is not in a repository or
/// git cannot be run. Paths are relative to the workspace.
pub fn history(workspace: &Path) -> Option<History> {
    history_at(
        workspace,
        &workspace.join(crate::snapshot::STORE_DIR),
        head(workspace)?,
    )
}

/// [`history`], with the commit already looked up, kept in `data`.
pub(crate) fn history_at(workspace: &Path, data: &Path, head: String) -> Option<History> {
    let kept_at = data.join("topo").join("git.json");
    if let Some(kept) = fs::read(&kept_at)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok())
        .filter(|kept| kept.version == VERSION && kept.head == head)
    {
        return Some(kept.history);
    }
    let count = format!("-n{COMMITS}");
    // --relative: paths from the workspace, and only what is in it, when the
    // workspace is a folder inside a larger repository
    let log = git(
        workspace,
        &[
            "log",
            &count,
            "--no-merges",
            "-M",
            "--name-status",
            "--relative",
            "--no-ext-diff",
            "--no-textconv",
            "--format=%x1e",
        ],
    )?;
    let history = parse(&log);
    if let Some(dir) = kept_at.parent() {
        let kept = Kept {
            version: VERSION,
            head,
            history: history.clone(),
        };
        if fs::create_dir_all(dir).is_ok() {
            if let Ok(text) = serde_json::to_vec(&kept) {
                let temp = dir.join(format!("git.{}.tmp", std::process::id()));
                if fs::write(&temp, text).is_ok() && fs::rename(&temp, &kept_at).is_err() {
                    let _ = fs::remove_file(&temp);
                }
            }
        }
    }
    Some(history)
}

/// Run git in the workspace. The project's own settings that would start
/// another program are turned off: a cloned project must not run a command
/// because its map was read.
fn git(workspace: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(workspace)
        .args(["-c", "core.fsmonitor=false", "-c", "core.pager=cat"])
        // a folder's own settings can ask for every commit's signature to be
        // checked, by a program the same settings name
        .args(["-c", "log.showSignature=false"])
        // names as they are: quoted in octal, a name with letters past ASCII
        // matched no file, and that file had no history
        .args(["-c", "core.quotePath=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let out = windowless(&mut command).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// The history from `git log --name-status --format=%x1e`, newest commit first.
pub fn parse(log: &str) -> History {
    // an old name, to the name the file has now
    let mut renamed: HashMap<String, String> = HashMap::new();
    let present = |renamed: &HashMap<String, String>, path: &str| -> String {
        renamed
            .get(path)
            .cloned()
            .unwrap_or_else(|| path.to_string())
    };
    let mut commits: Vec<Vec<String>> = Vec::new();
    for record in log.split('\x1e') {
        let mut files: Vec<String> = Vec::new();
        for line in record.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            match parts.as_slice() {
                [status, old, new] if status.starts_with('R') => {
                    let now = present(&renamed, new);
                    renamed.insert(old.to_string(), now.clone());
                    files.push(now);
                }
                [status, _, new] if status.starts_with('C') => {
                    files.push(present(&renamed, new));
                }
                [_, path] => files.push(present(&renamed, path)),
                _ => {}
            }
        }
        files.sort();
        files.dedup();
        if !files.is_empty() && files.len() <= MAX_FILES_IN_COMMIT {
            commits.push(files);
        }
    }

    let mut changes: HashMap<String, u32> = HashMap::new();
    let mut together: HashMap<(String, String), u32> = HashMap::new();
    for files in &commits {
        for (i, a) in files.iter().enumerate() {
            *changes.entry(a.clone()).or_default() += 1;
            for b in &files[i + 1..] {
                *together.entry((a.clone(), b.clone())).or_default() += 1;
            }
        }
    }
    let n = commits.len() as f64;
    let mut partners: HashMap<String, Vec<Partner>> = HashMap::new();
    for ((a, b), both) in together {
        if both < MIN_TOGETHER {
            continue;
        }
        let pmi = (both as f64 * n / (changes[&a] as f64 * changes[&b] as f64)).ln();
        if pmi <= 0.0 {
            continue;
        }
        for (from, to) in [(&a, &b), (&b, &a)] {
            partners.entry(from.clone()).or_default().push(Partner {
                path: to.clone(),
                together: both,
                pmi,
            });
        }
    }
    for list in partners.values_mut() {
        list.sort_by(|x, y| {
            y.together
                .cmp(&x.together)
                .then(y.pmi.total_cmp(&x.pmi))
                .then(x.path.cmp(&y.path))
        });
        list.truncate(PARTNERS);
    }
    History {
        commits: commits.len(),
        changes,
        partners,
    }
}
