//! What the person allowed for good, in one project.
//!
//! Asked whether a command may run, a person can say "always, in this
//! project". That answer is kept here and the gate looks here before it asks
//! again. It is kept in the person's Ibexx folder, never in the project: a
//! project cloned from somewhere must not arrive with its own permissions.
//!
//! What is remembered is narrow on purpose. For a command it is how the line
//! starts, such as `cargo test`, and a line with a `;`, a `&&`, a pipe or a
//! redirect in it is never covered by that, since what follows could be
//! anything. For a command whose arguments decide what it destroys, such as
//! `rm`, it is that one line and no other.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One thing the person allowed for good.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// A command line that is this, or goes on after it with more arguments.
    Starts(String),
    /// This command line and no other.
    Exactly(String),
    /// Any call of this tool. Not for the shell, which goes by its command.
    Tool(String),
}

/// Programs whose arguments decide what is destroyed, sent or run. For
/// these only the exact line is remembered, never how it starts.
const WARY: [&str; 30] = [
    "rm",
    "rmdir",
    "del",
    "erase",
    "mv",
    "move",
    "dd",
    "mkfs",
    "format",
    "chmod",
    "chown",
    "sudo",
    "su",
    "doas",
    "kill",
    "pkill",
    "killall",
    "shutdown",
    "reboot",
    "curl",
    "wget",
    "ssh",
    "scp",
    "sh",
    "bash",
    "zsh",
    "cmd",
    "powershell",
    "pwsh",
    "xargs",
];

/// Whether a command line holds anything that lets a second command ride
/// along or sends output somewhere: `;`, `&`, a pipe, a redirect, a
/// substitution, a subshell, a line break. Looked for anywhere in the line,
/// inside quotes too. Telling a quoted `;` from a real one would need the
/// shell's own grammar, and being wrong the other way is the dangerous way.
pub fn has_operators(command: &str) -> bool {
    command.chars().any(|c| ";&|`<>()\n\r".contains(c)) || command.contains("${")
}

fn command_of(args: &Value) -> &str {
    args.get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
}

/// The last part of a program's path, without `.exe`, in lower case.
fn program_name(word: &str) -> String {
    let name = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// Whether a word reads as a subcommand or a script's name: `test`, `run`,
/// `score.py`. Not a flag, not a path with a folder in it, not an assignment.
fn is_plain_word(word: &str) -> bool {
    word.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-.:".contains(c))
}

impl Rule {
    /// The rule that would be remembered for this call, were the person to
    /// say "always".
    pub fn for_call(tool: &str, args: &Value) -> Rule {
        if tool != "shell" {
            return Rule::Tool(tool.to_string());
        }
        let command = command_of(args);
        let mut words = command.split_whitespace();
        let (program, second) = (words.next().unwrap_or(""), words.next());
        if has_operators(command) || WARY.contains(&program_name(program).as_str()) {
            return Rule::Exactly(command.to_string());
        }
        match second {
            None => Rule::Starts(program.to_string()),
            Some(word) if is_plain_word(word) => Rule::Starts(format!("{program} {word}")),
            // a flag or a path right after the program: what the line does
            // hangs on it, so only this line is remembered
            Some(_) => Rule::Exactly(command.to_string()),
        }
    }

    /// Whether this rule covers a call.
    pub fn covers(&self, tool: &str, args: &Value) -> bool {
        match self {
            Rule::Tool(name) => tool != "shell" && tool == name,
            Rule::Exactly(line) => tool == "shell" && command_of(args) == line,
            Rule::Starts(start) => {
                let command = command_of(args);
                tool == "shell"
                    && !has_operators(command)
                    && (command == start
                        || command
                            .strip_prefix(start.as_str())
                            .is_some_and(|rest| rest.starts_with(char::is_whitespace)))
            }
        }
    }

    /// How the rule reads in a question to the person.
    pub fn label(&self) -> String {
        match self {
            Rule::Starts(start) => format!("commands that start with `{start}`"),
            Rule::Exactly(line) => format!("exactly `{line}`"),
            Rule::Tool(name) => format!("the tool `{name}`"),
        }
    }
}

/// What is kept on disk for one project.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    /// the project folder, for a person who opens the file
    #[serde(default)]
    workspace: String,
    #[serde(default)]
    rules: Vec<Rule>,
}

/// The rules for one project, and where they are kept.
pub struct Allowed {
    file: Option<PathBuf>,
    workspace: String,
    rules: Mutex<Vec<Rule>>,
}

/// A folder name for a project: the start of the hash of its path.
fn key(workspace: &Path) -> String {
    let mut text = workspace.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        // the same folder, however its letters were typed
        text = text.trim_start_matches("//?/").to_ascii_lowercase();
    }
    let hash = Sha256::digest(text.as_bytes());
    hash.iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl Allowed {
    /// The rules kept for `workspace` under the person's Ibexx folder. With
    /// no such folder there are none, and none can be added.
    pub fn for_workspace(home: Option<&Path>, workspace: &Path) -> Result<Allowed> {
        let file = home.map(|home| {
            home.join("projects")
                .join(key(workspace))
                .join("allowed.json")
        });
        let mut rules = Vec::new();
        if let Some(text) = file.as_ref().and_then(|file| fs::read_to_string(file).ok()) {
            // a file that cannot be read as rules allows nothing. it is
            // named, so the person can mend it instead of being asked forever.
            let kept: Kept = serde_json::from_str(&text).with_context(|| {
                format!(
                    "{} is not a valid list of what you allowed",
                    file.as_ref().expect("read above").display()
                )
            })?;
            rules = kept.rules;
        }
        Ok(Allowed {
            file,
            workspace: workspace.to_string_lossy().into_owned(),
            rules: Mutex::new(rules),
        })
    }

    /// Nothing allowed, and nowhere to keep anything.
    pub fn none() -> Allowed {
        Allowed {
            file: None,
            workspace: String::new(),
            rules: Mutex::new(Vec::new()),
        }
    }

    /// The file the rules are kept in, when there is a place for one.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    pub fn rules(&self) -> Vec<Rule> {
        self.rules.lock().expect("rules lock").clone()
    }

    /// Whether the person already allowed this call for good.
    pub fn covers(&self, tool: &str, args: &Value) -> bool {
        self.rules
            .lock()
            .expect("rules lock")
            .iter()
            .any(|rule| rule.covers(tool, args))
    }

    fn save(&self, rules: &[Rule]) -> Result<()> {
        let Some(file) = &self.file else {
            anyhow::bail!("there is no home folder to keep this in");
        };
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let kept = Kept {
            workspace: self.workspace.clone(),
            rules: rules.to_vec(),
        };
        // under another name first, so a crash cannot leave half a file
        let tmp = file.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&kept)?)?;
        fs::rename(&tmp, file).with_context(|| format!("writing {}", file.display()))
    }

    /// Remember a rule. Kept on disk before it counts.
    pub fn add(&self, rule: Rule) -> Result<()> {
        let mut rules = self.rules.lock().expect("rules lock");
        if rules.contains(&rule) {
            return Ok(());
        }
        let mut next = rules.clone();
        next.push(rule);
        self.save(&next)?;
        *rules = next;
        Ok(())
    }

    /// Forget the rule at this place in the list, counting from one. Whether
    /// there was one.
    pub fn forget(&self, number: usize) -> Result<Option<Rule>> {
        let mut rules = self.rules.lock().expect("rules lock");
        if number == 0 || number > rules.len() {
            return Ok(None);
        }
        let mut next = rules.clone();
        let gone = next.remove(number - 1);
        self.save(&next)?;
        *rules = next;
        Ok(Some(gone))
    }
}
