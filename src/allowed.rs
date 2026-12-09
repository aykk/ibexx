//! What the person allowed for good, in one project.
//!
//! Asked whether a command may run, a person can say "always, in this
//! project". That answer is kept here and the gate looks here before it asks
//! again. It is kept in the person's Ibexx folder, never in the project: a
//! project cloned from somewhere must not arrive with its own permissions.
//!
//! What is remembered is narrow on purpose. For a command it is how the line
//! starts, such as `cargo test`, and that covers only lines of plain words
//! that stay inside the project: no `;`, pipe or redirect, nothing the shell
//! would expand or unquote, no path that leads out of the folder or into the
//! harness's own. For a program whose arguments decide what it destroys,
//! sends or runs, such as `rm`, `git` or `timeout`, it is that one line and
//! no other.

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
const WARY: &[&str] = &[
    // destroy, move or write over
    "rm",
    "rmdir",
    "del",
    "erase",
    "mv",
    "move",
    "cp",
    "copy",
    "ln",
    "install",
    "rsync",
    "dd",
    "truncate",
    "shred",
    "tee",
    "mkfs",
    "format",
    "chmod",
    "chown",
    // act as someone else, or on other programs and the machine
    "sudo",
    "su",
    "doas",
    "runas",
    "kill",
    "pkill",
    "killall",
    "shutdown",
    "reboot",
    // send and fetch
    "curl",
    "wget",
    "ssh",
    "scp",
    "sftp",
    "ftp",
    "nc",
    "ncat",
    "telnet",
    // shells
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "cmd",
    "powershell",
    "pwsh",
    // run whatever they are handed. a rule that read "starts with `timeout
    // 60`" covered every command there is.
    "xargs",
    "env",
    "timeout",
    "time",
    "nice",
    "nohup",
    "command",
    "exec",
    "eval",
    "builtin",
    "busybox",
    "watch",
    "find",
    "parallel",
    "strace",
    "setsid",
    "stdbuf",
    "chroot",
    "script",
    "docker",
    "podman",
    "kubectl",
    "wsl",
    "npx",
    "bunx",
    "uvx",
    "pipx",
    "nix",
    "start",
    "open",
    "osascript",
    // write files and run programs on the word of a flag: `git log --output=`
    "git",
    "gh",
    "hg",
    "svn",
    "sed",
    "awk",
    "perl",
    "tar",
];

/// The tools that write files. No rule speaks for them.
const FILE_TOOLS: [&str; 2] = ["write_file", "edit_file"];

/// Subcommands that run the word after them: `uv run pytest`, `npm exec
/// tsc`. A rule for such a line takes that word in.
const RUNS_NEXT: [&str; 4] = ["run", "exec", "x", "dlx"];

/// Whether a command line holds anything that lets a second command ride
/// along or sends output somewhere: `;`, `&`, a pipe, a redirect, a
/// substitution, a subshell, a line break. Looked for anywhere in the line,
/// inside quotes too. Telling a quoted `;` from a real one would need the
/// shell's own grammar, and being wrong the other way is the dangerous way.
pub fn has_operators(command: &str) -> bool {
    command.chars().any(|c| ";&|`<>()\n\r".contains(c)) || command.contains("${")
}

fn command_of(args: &Value) -> &str {
    // what the shell takes for the blank around a line, and no more: to it
    // `build` and `build` with a no-break space after it are two folders
    args.get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_matches(|c: char| c.is_ascii_whitespace())
}

fn words(command: &str) -> impl Iterator<Item = &str> {
    command.split([' ', '\t']).filter(|word| !word.is_empty())
}

/// The harness's own folder or git's, however the name is spelt.
fn is_own_folder(name: &str) -> bool {
    let name = name.to_lowercase();
    // windows reads `.git.` and `.git ` as `.git`
    let name = name.trim_end_matches(['.', ' ']);
    name == ".ibexx" || name == ".git"
}

/// Whether one word of a command names nothing outside the project: no path
/// from the root, none that climbs out with `..`, none into the harness's
/// own folder or git's.
fn stays_inside(word: &str, home: Option<&str>) -> bool {
    // `@file` has a program read its arguments from a file, anywhere
    if word.starts_with('@') {
        return false;
    }
    // a letter alone before a colon is a drive: `C:x` is a folder on it,
    // with no slash to give it away
    let mut since = 0;
    for (at, c) in word.char_indices() {
        if c == ':' && at - since == 1 && word.as_bytes()[since].is_ascii_alphabetic() {
            return false;
        }
        if matches!(c, '=' | ':' | ',') {
            since = at + 1;
        }
    }
    let mut pieces = word.split(['=', ':', ',']);
    if word.starts_with('-') {
        // a flag. with a path stuck straight onto it, as in `-o/tmp/x` or
        // `-C..`, only the program knows where the path begins. the same for
        // a colon: `-pC:x` may end in a drive.
        if word.contains(':')
            || pieces
                .next()
                .is_some_and(|flag| flag.contains('/') || flag.contains(".."))
        {
            return false;
        }
    }
    pieces.all(|piece| {
        !piece.starts_with('/')
            && piece.split('/').all(|part| {
                part != ".."
                    && !is_own_folder(part)
                    && home.is_none_or(|home| !part.eq_ignore_ascii_case(home))
            })
    })
}

/// Whether a line is plain words that stay inside the project, so that a
/// rule for how a command starts can speak for it: what is typed is what
/// runs. Nothing the shell would chain, expand, unquote or escape, no blank
/// but a space or a tab, and no program among the words that destroys, sends
/// or runs what it is handed.
fn is_tame(command: &str, home: Option<&str>) -> bool {
    !has_operators(command)
        && command
            .chars()
            .all(|c| c.is_alphanumeric() || " \t_-.:/=,+@".contains(c))
        && words(command)
            .next()
            .is_some_and(|program| !program.contains('='))
        && words(command).enumerate().all(|(n, word)| {
            // `exec` right after the program is a subcommand, as in `npm exec`
            let subcommand = n == 1 && RUNS_NEXT.contains(&word);
            stays_inside(word, home) && (subcommand || !WARY.contains(&program_name(word).as_str()))
        })
}

/// The parts of a flag's name that hand the program another program, file of
/// code or settings to run with: `--script-shell=./x.sh` had a remembered
/// `npm run build` run a script the agent wrote, with package.json protected.
const SWAPS: [&str; 16] = [
    "shell",
    "exec",
    "toolexec",
    "eval",
    "require",
    "import",
    "loader",
    "config",
    "rcfile",
    "file",
    "makefile",
    "wrapper",
    "runner",
    "plugin",
    "preload",
    "interpreter",
];

/// Whether the words after a remembered start hand the program something else
/// to run: such a flag, `-f` for another makefile, or a variable set on the
/// line, as `make test SHELL=./x.sh` does. A rule for how a line starts
/// speaks for the program it names, not for one swapped in by its arguments.
fn swaps_program(rest: &str) -> bool {
    words(rest).any(|word| {
        if !word.starts_with('-') {
            return word.contains('=');
        }
        let flag = word.split('=').next().unwrap_or(word);
        if !flag.starts_with("--") && flag.len() > 1 && flag.as_bytes()[1] == b'f' {
            return true;
        }
        let name = flag.trim_start_matches('-').to_ascii_lowercase();
        name == "node-options" || name.split(['-', '_']).any(|part| SWAPS.contains(&part))
    })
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
    /// say "always". None when nothing can be remembered for it.
    pub fn for_call(tool: &str, args: &Value) -> Option<Rule> {
        // a file write is asked about only when it is to a rules file. the
        // rule would read "the tool write_file", which is every file.
        (!FILE_TOOLS.contains(&tool)).then(|| Self::of_call(tool, args))
    }

    fn of_call(tool: &str, args: &Value) -> Rule {
        if tool != "shell" {
            return Rule::Tool(tool.to_string());
        }
        let command = command_of(args);
        if !is_tame(command, None) {
            return Rule::Exactly(command.to_string());
        }
        let mut words = words(command);
        let program = words.next().unwrap_or("");
        match (words.next(), words.next()) {
            (None, _) => Rule::Starts(program.to_string()),
            (Some(runs), third) if RUNS_NEXT.contains(&runs) => match third {
                Some(word) if is_plain_word(word) => {
                    Rule::Starts(format!("{program} {runs} {word}"))
                }
                _ => Rule::Exactly(command.to_string()),
            },
            (Some(word), _) if is_plain_word(word) => Rule::Starts(format!("{program} {word}")),
            // a flag or a path right after the program: what the line does
            // hangs on it, so only this line is remembered
            (Some(_), _) => Rule::Exactly(command.to_string()),
        }
    }

    /// Whether this rule covers a call.
    pub fn covers(&self, tool: &str, args: &Value) -> bool {
        self.covers_outside(tool, args, None)
    }

    /// [`Rule::covers`], with the name of the person's own Ibexx folder: a
    /// line that names it is never covered by how it starts.
    fn covers_outside(&self, tool: &str, args: &Value, home: Option<&str>) -> bool {
        match self {
            Rule::Tool(name) => tool != "shell" && !FILE_TOOLS.contains(&tool) && tool == name,
            Rule::Exactly(line) => tool == "shell" && command_of(args) == line,
            Rule::Starts(start) => {
                let command = command_of(args);
                tool == "shell"
                    && is_tame(command, home)
                    && (command == start
                        || command.strip_prefix(start.as_str()).is_some_and(|rest| {
                            rest.starts_with([' ', '\t']) && !swaps_program(rest)
                        }))
            }
        }
    }

    /// How the rule reads in a question to the person.
    pub fn label(&self) -> String {
        match self {
            Rule::Starts(start) => format!("commands that start with `{}`", printable(start)),
            Rule::Exactly(line) => format!("exactly `{}`", printable(line)),
            Rule::Tool(name) => match name.strip_prefix(crate::lsp::GATE_NAME) {
                Some(program) => format!("the language server `{}`", printable(program.trim())),
                None => format!("the tool `{}`", printable(name)),
            },
        }
    }
}

/// Text that came from a call, made safe to show to the person: a control
/// character, or one that hides or reorders what is drawn, is written out
/// as `\u{..}`. A command could otherwise redraw the very question that
/// asks whether it may run.
pub fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let hidden = c.is_control()
            || matches!(
                c,
                '\u{ad}'
                    | '\u{61c}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}'
                    | '\u{feff}'
                    | '\u{fff9}'..='\u{fffb}'
            );
        if hidden {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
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

/// The rules for one project, and where they are kept. They are read from
/// the file every time they are looked at: a rule taken back in another
/// window stops counting in this one, and is not written back by it.
pub struct Allowed {
    file: Option<PathBuf>,
    workspace: String,
    /// the name of the person's Ibexx folder
    home: Option<String>,
    /// one change at a time from this process
    writing: Mutex<()>,
}

/// What a rules file holds. No file is no rules.
fn read(file: &Path) -> Result<Vec<Rule>> {
    let Ok(text) = fs::read_to_string(file) else {
        return Ok(Vec::new());
    };
    // a file that cannot be read as rules allows nothing. it is named, so
    // the person can mend it instead of being asked forever.
    let kept: Kept = serde_json::from_str(&text)
        .with_context(|| format!("{} is not a valid list of what you allowed", file.display()))?;
    Ok(kept.rules)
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

/// Where the person's Ibexx folder keeps what belongs to one project: what
/// they allowed there for good, and the notes kept from session to session.
pub fn project_dir(home: &Path, workspace: &Path) -> PathBuf {
    home.join("projects").join(key(workspace))
}

impl Allowed {
    /// The rules kept for `workspace` under the person's Ibexx folder. With
    /// no such folder there are none, and none can be added.
    pub fn for_workspace(home: Option<&Path>, workspace: &Path) -> Result<Allowed> {
        let file = home.map(|home| project_dir(home, workspace).join("allowed.json"));
        if let Some(file) = &file {
            // said at the start, not at the first question
            read(file)?;
        }
        Ok(Allowed {
            file,
            workspace: workspace.to_string_lossy().into_owned(),
            home: home
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned()),
            writing: Mutex::new(()),
        })
    }

    /// Nothing allowed, and nowhere to keep anything.
    pub fn none() -> Allowed {
        Allowed {
            file: None,
            workspace: String::new(),
            home: None,
            writing: Mutex::new(()),
        }
    }

    /// The file the rules are kept in, when there is a place for one.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// The rules as the file holds them now. A file that has become
    /// unreadable allows nothing.
    pub fn rules(&self) -> Vec<Rule> {
        self.file
            .as_deref()
            .and_then(|file| read(file).ok())
            .unwrap_or_default()
    }

    /// Whether the person already allowed this call for good.
    pub fn covers(&self, tool: &str, args: &Value) -> bool {
        self.rules()
            .iter()
            .any(|rule| rule.covers_outside(tool, args, self.home.as_deref()))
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
        let _one = self.writing.lock().expect("rules lock");
        let Some(file) = &self.file else {
            anyhow::bail!("there is no home folder to keep this in");
        };
        let mut rules = read(file)?;
        if !rules.contains(&rule) {
            rules.push(rule);
            self.save(&rules)?;
        }
        Ok(())
    }

    /// Forget the rule at this place in the list, counting from one. Whether
    /// there was one.
    pub fn forget(&self, number: usize) -> Result<Option<Rule>> {
        let _one = self.writing.lock().expect("rules lock");
        let Some(file) = &self.file else {
            return Ok(None);
        };
        let mut rules = read(file)?;
        if number == 0 || number > rules.len() {
            return Ok(None);
        }
        let gone = rules.remove(number - 1);
        self.save(&rules)?;
        Ok(Some(gone))
    }
}
