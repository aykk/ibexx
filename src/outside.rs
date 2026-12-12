//! Whether a shell command names a path outside the project folder.
//!
//! A shell command can read anything the person can. Asked which program it
//! ran in, a model read the settings of the person's other tools and another
//! tool's session logs through the shell, and all of it went to the model's
//! provider. The gate let it: the shell ran without asking, and nothing told
//! a command in the project from one in the person's home folder.
//!
//! This reads the command's words, and no more. It follows `cd` from one
//! part of a command line to the next and places each word that is written
//! as a path. It does not run or expand anything, so a path put together by
//! the command itself (a variable, a `$(...)`, a script that names it) is
//! not seen. It is a reason to ask the person, not a wall.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// The path a call of the shell names outside `workspace`, as it is written
/// in the command. None for every other tool and for a command that stays
/// inside.
pub fn of_call(workspace: &Path, tool: &str, args: &Value) -> Option<String> {
    if tool != "shell" {
        return None;
    }
    let command = args.get("command")?.as_str()?;
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    of_command(workspace, home.as_deref(), command)
}

/// The first word of `command` that is a path outside `workspace`.
pub fn of_command(workspace: &Path, home: Option<&Path>, command: &str) -> Option<String> {
    let workspace = parts(&crate::tools::plain_path(workspace));
    // where the next part of the line runs: a `cd` before it moves it
    let mut here = workspace.clone();
    for part in command.split(['\n', ';', '|', '&']) {
        let words = words(part);
        let mut words = words
            .iter()
            .map(String::as_str)
            // `NAME=value` before a command is not a word of it
            .skip_while(|word| assignment(word));
        let Some(program) = words.next() else {
            continue;
        };
        if program == "cd" || program == "pushd" {
            let Some(to) = words.next() else {
                continue;
            };
            match place(to, &here, home) {
                Placed::At(path) if path.starts_with(&workspace) => here = path,
                Placed::At(_) | Placed::Away => return Some(to.to_string()),
                // down into the project: each folder of the way, so a later `..` steps back one
                Placed::NoPath => here.extend(
                    to.split(['/', '\\'])
                        .filter(|piece| !piece.is_empty() && *piece != ".")
                        .map(fold),
                ),
            }
            continue;
        }
        // the program itself may live anywhere: what it is given is looked at
        for word in words {
            let named = named_in(word);
            match place(named, &here, home) {
                Placed::At(path) if path.starts_with(&workspace) => {}
                Placed::At(_) | Placed::Away => return Some(named.to_string()),
                Placed::NoPath => {}
            }
        }
    }
    None
}

enum Placed {
    /// A path, made whole.
    At(Vec<String>),
    /// A path that is outside wherever the folder is.
    Away,
    /// Not written as a path that leaves: a plain word, or a file here.
    NoPath,
}

/// Where `word` points, read as it is written. `here` is the folder the
/// command runs in.
fn place(word: &str, here: &[String], home: Option<&Path>) -> Placed {
    let at_home = |rest: &str| match home {
        Some(home) => Placed::At(parts(&home.join(rest.trim_start_matches(['/', '\\'])))),
        // where the home folder is not known, it cannot be shown to be inside
        None => Placed::Away,
    };
    for name in ["~", "$HOME", "${HOME}", "$USERPROFILE", "%USERPROFILE%"] {
        if let Some(rest) = word.strip_prefix(name) {
            if rest.is_empty() || rest.starts_with(['/', '\\']) {
                return at_home(rest);
            }
        }
    }
    // the folders programs keep a person's own settings in
    const KEPT: [&str; 6] = [
        "$APPDATA",
        "%APPDATA%",
        "$LOCALAPPDATA",
        "%LOCALAPPDATA%",
        "$XDG_CONFIG_HOME",
        "$XDG_DATA_HOME",
    ];
    if KEPT.iter().any(|name| word.starts_with(name)) {
        return Placed::Away;
    }
    let bytes = word.as_bytes();
    // C:\x and C:/x
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
    {
        return Placed::At(parts(Path::new(word)));
    }
    if let Some(rest) = word.strip_prefix('/') {
        if rest.is_empty() {
            return Placed::Away;
        }
        let first = rest.split('/').next().unwrap_or_default();
        // /dev/null and its like take nothing out of the person's files
        if first == "dev" {
            return Placed::NoPath;
        }
        // /c/Users/x, as a shell on Windows writes C:\Users\x
        if cfg!(windows) && first.len() == 1 && first.as_bytes()[0].is_ascii_alphabetic() {
            let drive = format!("{}:/{}", first, rest[1..].trim_start_matches('/'));
            return Placed::At(parts(Path::new(&drive)));
        }
        // a pattern for grep or sed begins with a slash too: a path only
        // where its first folder is one a system has
        const ROOTS: [&str; 16] = [
            "home",
            "Users",
            "root",
            "etc",
            "var",
            "tmp",
            "mnt",
            "usr",
            "opt",
            "proc",
            "private",
            "Volumes",
            "Library",
            "Applications",
            "srv",
            "media",
        ];
        if !ROOTS.contains(&first) {
            return Placed::NoPath;
        }
        if cfg!(windows) {
            // a shell's own folders on Windows: nowhere in the project
            return Placed::Away;
        }
        return Placed::At(parts(Path::new(word)));
    }
    // a path from here that steps up: where it ends is worked out
    let steps_up = word.split(['/', '\\']).any(|piece| piece == "..");
    if !steps_up {
        return Placed::NoPath;
    }
    let mut at = here.to_vec();
    for piece in word.split(['/', '\\']) {
        match piece {
            "" | "." => {}
            ".." => {
                // above the top of the drive there is nothing: outside all the same
                if at.pop().is_none() {
                    return Placed::Away;
                }
            }
            piece => at.push(fold(piece)),
        }
    }
    Placed::At(at)
}

/// The path a word carries: after `>` of a redirect, or after `=` of an
/// option that takes one.
fn named_in(word: &str) -> &str {
    let word = word.trim_start_matches(|c: char| c.is_ascii_digit());
    let word = word.trim_start_matches(['>', '<']);
    match word.split_once('=') {
        Some((option, value)) if option.starts_with('-') => value,
        _ => word,
    }
}

fn assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The words of one part of a command line, quotes taken off.
fn words(part: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    for c in part.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c.is_whitespace() => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
            }
            None => word.push(c),
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// A path as its folders, top first, `.` and `..` worked out, in one case
/// where the system tells no case apart.
fn parts(path: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(fold(&prefix.as_os_str().to_string_lossy())),
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => out.push(fold(&name.to_string_lossy())),
        }
    }
    out
}

fn fold(name: &str) -> String {
    if cfg!(windows) {
        name.to_lowercase()
    } else {
        name.to_string()
    }
}
