//! Problems a language server finds after an edit: the edit tool's answer
//! says which ones the edit brought, in the file and in the files that use
//! it, so the agent mends them at once instead of finding them several
//! steps later when a build fails.
//!
//! One server runs for each folder and server command, whichever of these
//! is on the PATH: rust-analyzer; basedpyright, pyright or ruff; the
//! TypeScript server or vtsls; gopls; clangd. It is started behind the work
//! when a session opens a folder that has its kind of project in it, or
//! when a file of its language is first changed. An edit never waits for a
//! start longer than it waits for a report, and a server that would not
//! start is tried again later. With no server there, edits say nothing more
//! than before.
//!
//! Some servers run the project's own code. rust-analyzer says of itself
//! that it "assumes that all code is trusted": it runs build scripts and
//! proc macros, and a file in the project can name the compiler it starts.
//! basedpyright runs the Python of a project's `.venv`. An agent that may
//! only write files could have such a server run what it wrote. So one of
//! those is started only through the gate, as a command is: when commands
//! run without asking, when the person allowed it for good in the project,
//! or when they say yes. ruff and clangd run nothing of the project's as
//! they are started here, and need no yes. Of pyright, the TypeScript
//! servers and gopls their own pages say neither, so they are asked about.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// How long an edit waits: for a server still starting, for the first look
/// at a file, and for the look after the change. Past it the edit is
/// answered without a report.
const WAIT: Duration = Duration::from_secs(4);
/// How long a server may take to answer its start before it is given up
/// on. It starts behind the work, so no edit waits this long.
const START: Duration = Duration::from_secs(60);
/// How long after a start failed, or a server died, before it is tried again.
const RETRY: Duration = Duration::from_secs(60);
/// After the changed file's report, how long with nothing more said before
/// what the server says of other files is read.
const QUIET: Duration = Duration::from_millis(250);
/// Problems listed under an edit; the rest are counted.
const SHOWN: usize = 8;
/// Files that use the changed one which are shown to the server, and
/// problems in other files listed under an edit.
const OTHERS: usize = 6;
/// The most one message from a server may hold.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;
/// How long a lookup waits for a server that is still starting. An edit
/// goes on without a server's word; a lookup was asked for.
const LOOKUP_START: Duration = Duration::from_secs(20);
/// How long a lookup waits for its answer.
const LOOKUP_ANSWER: Duration = Duration::from_secs(15);
/// A server this new may not have found every file of the project yet. A
/// real one, asked where a name is used in its first second, answered
/// "nowhere", and a second later named four places.
const YOUNG: Duration = Duration::from_secs(30);
/// From such a server a list of places is asked for again until it comes
/// back the same this many times in a row, each this long after the last,
/// and for no longer than this in all.
const SAME_TIMES: usize = 3;
const AGAIN: Duration = Duration::from_millis(400);
const SETTLE: Duration = Duration::from_secs(6);
/// A larger file is not shown to the server on another file's account.
const OPEN_BYTES: u64 = 512 * 1024;

/// The name the gate knows the start of a server by. No tool of a tool
/// server can have it: theirs have no space.
pub fn gate_name(program: &str) -> String {
    format!("{GATE_NAME} {program}")
}
pub const GATE_NAME: &str = "language server";

/// What the gate is shown of a server's start.
pub fn gate_args(program: &str) -> Value {
    json!({"start": program, "note": GATE_NOTE})
}
pub const GATE_NOTE: &str = "It builds and runs this project's own code to check edits.";

/// Whether a server that runs the project's own code may start: `program`
/// is its name, and the second argument says whether the person may be
/// asked. Without it only what needs no asking counts.
#[derive(Clone)]
pub struct Permit(pub Arc<MayStart>);

/// See [`Permit`].
pub type MayStart = dyn Fn(&str, bool) -> bool + Send + Sync;

impl std::fmt::Debug for Permit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Permit")
    }
}

/// What stands between an edit and a server that runs the project's code:
/// the gate it has to pass, and the person's Stop, which takes a question
/// away without answering it.
#[derive(Default, Clone, Copy)]
pub struct Gate<'a> {
    pub permit: Option<&'a Permit>,
    pub stop: Option<&'a std::sync::atomic::AtomicBool>,
}

/// What a lookup asks about the name at a place in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Definition,
    References,
    Hover,
}

/// A place a server named: a file, and a line counted from 1.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub path: PathBuf,
    pub line: usize,
}

/// What a server answered to a lookup.
#[derive(Debug, PartialEq)]
pub enum Found {
    Places(Vec<Place>),
    Text(String),
}

/// A lookup's answer, and whether the server can be taken at its word.
#[derive(Debug, PartialEq)]
pub struct Looked {
    pub found: Found,
    /// false when the server was still reading the project as it
    /// answered: a list of places may then be short
    pub whole: bool,
}

/// The servers of one kind of project.
struct Known {
    /// the file extensions they are for
    exts: &'static [&'static str],
    /// the program on the PATH, the command that starts it, and whether it
    /// runs the project's own code; the one taken first when several are there
    servers: &'static [(&'static str, &'static str, bool)],
    /// files at the top of a folder that say one will be wanted
    markers: &'static [&'static str],
}

const KNOWN: &[Known] = &[
    Known {
        exts: &["rs"],
        servers: &[("rust-analyzer", "rust-analyzer", true)],
        markers: &["Cargo.toml"],
    },
    Known {
        exts: &["py", "pyi"],
        // ruff is no type checker: it finds what will not parse and what its
        // rules catch, which is still more than nothing
        servers: &[
            (
                "basedpyright-langserver",
                "basedpyright-langserver --stdio",
                true,
            ),
            ("pyright-langserver", "pyright-langserver --stdio", true),
            ("ruff", "ruff server", false),
        ],
        markers: &["pyproject.toml", "setup.py", "requirements.txt"],
    },
    Known {
        exts: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        servers: &[
            (
                "typescript-language-server",
                "typescript-language-server --stdio",
                true,
            ),
            ("vtsls", "vtsls --stdio", true),
        ],
        markers: &["tsconfig.json", "jsconfig.json", "package.json"],
    },
    Known {
        exts: &["go"],
        servers: &[("gopls", "gopls", true)],
        markers: &["go.mod"],
    },
    Known {
        exts: &["c", "h", "cc", "cpp", "hpp", "cxx"],
        servers: &[("clangd", "clangd", false)],
        markers: &["compile_commands.json", "CMakeLists.txt"],
    },
];

/// What a language server reported of one line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Problem {
    /// counted from one
    pub line: u64,
    /// 1 error, 2 warning, 3 information, 4 hint
    pub severity: u64,
    pub message: String,
}

/// What a change brought: in the changed file, and errors in other files.
#[derive(Debug, Default, PartialEq)]
struct Brought {
    here: Vec<Problem>,
    elsewhere: Vec<(PathBuf, Problem)>,
}

/// The language servers of a run, kept between edits.
pub struct Lsp {
    /// the command for each file extension
    commands: HashMap<String, String>,
    /// for each command, the files at a folder's top that say it will be wanted
    markers: Vec<(String, &'static [&'static str])>,
    /// the commands that run the project's own code, with the program's name
    asked_about: HashMap<String, String>,
    retry: Duration,
    servers: Mutex<HashMap<(PathBuf, String), Arc<Slot>>>,
}

/// The server of one folder and command, and where its start stands.
#[derive(Default)]
struct Slot {
    state: Mutex<State>,
    changed: Condvar,
    /// the person said yes to it: a start that failed is tried again later
    /// without their being asked a second time
    allowed: std::sync::atomic::AtomicBool,
}

#[derive(Default)]
enum State {
    /// not asked for yet
    #[default]
    Idle,
    Starting,
    Ready(Arc<Server>),
    /// it would not start, or it died, at this moment
    Failed(Instant),
    /// the person is being asked whether it may start
    Asking,
    /// it runs the project's code, and it was not allowed to start
    Refused,
    /// the program is done with it: one still starting is ended when it is up
    Ended,
}

impl std::fmt::Debug for Lsp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lsp")
            .field("commands", &self.commands)
            .finish()
    }
}

/// The servers found on this machine's PATH, one set for the whole program,
/// so a server started for one message is still there for the next.
pub fn shared() -> Arc<Lsp> {
    SHARED.get_or_init(|| Arc::new(Lsp::found())).clone()
}
static SHARED: OnceLock<Arc<Lsp>> = OnceLock::new();

/// End every server this program started through [`shared`].
pub fn end_all() {
    if let Some(lsp) = SHARED.get() {
        lsp.end();
    }
}

fn in_dirs(dirs: &[PathBuf], program: &str) -> bool {
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|ext| format!("{program}.{ext}"))
            .collect()
    } else {
        vec![program.to_string()]
    };
    dirs.iter()
        .any(|dir| names.iter().any(|name| dir.join(name).is_file()))
}

impl Lsp {
    /// The servers on this machine's PATH.
    pub fn found() -> Lsp {
        let dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|paths| std::env::split_paths(&paths).collect())
            .unwrap_or_default();
        Lsp::found_in(&dirs)
    }

    /// The servers in these folders: for each kind of project, the first of
    /// its servers that is there.
    pub fn found_in(dirs: &[PathBuf]) -> Lsp {
        let mut commands = HashMap::new();
        let mut markers = Vec::new();
        let mut asked_about = HashMap::new();
        for known in KNOWN {
            let Some((program, command, runs_code)) = known
                .servers
                .iter()
                .find(|(program, _, _)| in_dirs(dirs, program))
            else {
                continue;
            };
            for ext in known.exts {
                commands.insert(ext.to_string(), command.to_string());
            }
            markers.push((command.to_string(), known.markers));
            if *runs_code {
                asked_about.insert(command.to_string(), program.to_string());
            }
        }
        Lsp {
            commands,
            markers,
            asked_about,
            retry: RETRY,
            servers: Mutex::default(),
        }
    }

    /// These servers and no others: a command for each file extension.
    pub fn with(commands: &[(&str, &str)]) -> Lsp {
        Lsp {
            commands: commands
                .iter()
                .map(|(ext, command)| (ext.to_string(), command.to_string()))
                .collect(),
            markers: Vec::new(),
            asked_about: HashMap::new(),
            retry: RETRY,
            servers: Mutex::default(),
        }
    }

    /// Try a server that would not start again after this long.
    pub fn retry_after(mut self, retry: Duration) -> Lsp {
        self.retry = retry;
        self
    }

    /// Take the server started by `command` for one that runs the project's
    /// own code, by the name `program`: it starts only through the gate.
    pub fn asked_about(mut self, command: &str, program: &str) -> Lsp {
        self.asked_about
            .insert(command.to_string(), program.to_string());
        self
    }

    /// Take a folder with one of these files at its top for one that will
    /// want the server started by `command`.
    pub fn marked_by(mut self, command: &str, markers: &'static [&'static str]) -> Lsp {
        self.markers.push((command.to_string(), markers));
        self
    }

    /// Whether the server for files of this extension is one that is asked
    /// about before it starts.
    pub fn is_asked_about(&self, ext: &str) -> bool {
        self.commands
            .get(ext)
            .is_some_and(|command| self.asked_about.contains_key(command))
    }

    /// The command of the server for files of this extension, if one is there.
    pub fn command_for(&self, ext: &str) -> Option<&str> {
        self.commands.get(ext).map(String::as_str)
    }

    /// Start, behind the work, the servers this folder's kind of project
    /// will want, so the first edit finds one up and its first look done.
    /// Called when a session opens a folder. Nobody is asked anything here:
    /// a server that runs the project's code starts only if `permit` says
    /// it may without asking.
    pub fn warm(&self, workspace: &Path, permit: Option<&Permit>) {
        for (command, markers) in &self.markers {
            if markers
                .iter()
                .any(|marker| workspace.join(marker).is_file())
            {
                self.server(workspace, command, Duration::ZERO, permit, false, None);
            }
        }
    }

    /// Start, behind the work, the server for files of this extension, if
    /// it is one that needs no asking.
    pub fn start_for(&self, workspace: &Path, ext: &str) {
        if let Some(command) = self.commands.get(ext) {
            self.server(workspace, command, Duration::ZERO, None, false, None);
        }
    }

    /// The server of this folder and command, waited for no longer than
    /// `wait`. One not asked for yet is started, and so is one whose start
    /// failed long enough ago, on a thread of their own: None for now, and
    /// there for a later edit. One that runs the project's own code goes
    /// through `permit` first, and the person is asked only when `ask`: a
    /// no is kept, and they are not asked again.
    fn server(
        &self,
        workspace: &Path,
        command: &str,
        wait: Duration,
        permit: Option<&Permit>,
        ask: bool,
        stop: Option<&std::sync::atomic::AtomicBool>,
    ) -> Option<Arc<Server>> {
        let slot = self
            .servers
            .lock()
            .expect("servers lock")
            .entry((workspace.to_path_buf(), command.to_string()))
            .or_default()
            .clone();
        let mut state = slot.state.lock().expect("slot lock");
        // one that died since is as one that would not start
        if matches!(&*state, State::Ready(server) if server.gone()) {
            *state = State::Failed(Instant::now());
        }
        let program = self.asked_about.get(command);
        let free = || match (program, permit) {
            (None, _) => true,
            _ if slot.allowed.load(Ordering::Relaxed) => true,
            (Some(program), Some(permit)) => (permit.0)(program, false),
            (Some(_), None) => false,
        };
        let mut begin = match &*state {
            State::Idle => true,
            State::Failed(at) => at.elapsed() >= self.retry,
            // refused before, and allowed since: by a switch of the gate, or for good
            State::Refused => free(),
            _ => false,
        };
        if begin && !free() {
            // not without a yes. with nobody to ask there is none
            let (true, Some(program), Some(permit)) = (ask, program, permit) else {
                return None;
            };
            // the lock is not held while the person thinks: another edit
            // meanwhile goes without a report, and does not ask a second time
            *state = State::Asking;
            drop(state);
            let yes = (permit.0)(program, true);
            state = slot.state.lock().expect("slot lock");
            if !matches!(*state, State::Asking) {
                return None;
            }
            if yes {
                slot.allowed.store(true, Ordering::Relaxed);
            } else {
                // a no is kept. a question that Stop took away was not
                // answered at all, and is asked again another time
                *state = if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    State::Idle
                } else {
                    State::Refused
                };
                begin = false;
            }
        }
        if begin {
            *state = State::Starting;
            let (slot, command, workspace) =
                (slot.clone(), command.to_string(), workspace.to_path_buf());
            thread::spawn(move || {
                let started = Server::start(&command, &workspace);
                let mut state = slot.state.lock().expect("slot lock");
                let ended = matches!(*state, State::Ended);
                match started {
                    Ok(server) if ended => server.end(),
                    Ok(server) => *state = State::Ready(server),
                    Err(_) if ended => {}
                    Err(_) => *state = State::Failed(Instant::now()),
                }
                slot.changed.notify_all();
            });
        }
        let until = Instant::now() + wait;
        loop {
            match &*state {
                State::Ready(server) => return Some(server.clone()),
                State::Starting => {}
                _ => return None,
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            state = slot.changed.wait_timeout(state, left).expect("slot lock").0;
        }
    }

    fn end(&self) {
        for (_, slot) in self.servers.lock().expect("servers lock").drain() {
            let mut state = slot.state.lock().expect("slot lock");
            if let State::Ready(server) = std::mem::replace(&mut *state, State::Ended) {
                server.end();
            }
            slot.changed.notify_all();
        }
    }

    /// What the edit of `path` from `before` to `after` brought, as lines
    /// for the edit's answer. None when no server is there for the file,
    /// when it did not answer in time, or when the edit brought nothing.
    pub fn problems_after(
        &self,
        workspace: &Path,
        path: &Path,
        before: Option<&str>,
        after: &str,
    ) -> Option<String> {
        self.problems_after_with(workspace, path, before, after, &[])
    }

    /// As [`Lsp::problems_after`], with `users`: files that use the changed
    /// one. They are shown to the server too, so that an error the change
    /// brings in one of them is said with the edit that brought it. Most
    /// servers report only on the files they were shown.
    pub fn problems_after_with(
        &self,
        workspace: &Path,
        path: &Path,
        before: Option<&str>,
        after: &str,
        users: &[PathBuf],
    ) -> Option<String> {
        self.problems_through(workspace, path, before, after, users, Gate::default())
    }

    /// As [`Lsp::problems_after_with`], with the gate a server that runs the
    /// project's own code has to pass before it is started.
    pub fn problems_through(
        &self,
        workspace: &Path,
        path: &Path,
        before: Option<&str>,
        after: &str,
        users: &[PathBuf],
        Gate { permit, stop }: Gate<'_>,
    ) -> Option<String> {
        let ext = path.extension()?.to_string_lossy().to_lowercase();
        let command = self.commands.get(&ext)?;
        // a file too large to be worth a server's while: sent whole twice,
        // it could also fill the pipe to a server that is slow to read
        if after.len() as u64 > OPEN_BYTES
            || before.is_some_and(|text| text.len() as u64 > OPEN_BYTES)
        {
            return None;
        }
        let server = self.server(workspace, command, WAIT, permit, true, stop)?;
        // only the files this same server is for
        let users: Vec<&PathBuf> = users
            .iter()
            .filter(|user| {
                user.extension()
                    .map(|ext| ext.to_string_lossy().to_lowercase())
                    .and_then(|ext| self.commands.get(&ext))
                    == Some(command)
            })
            .take(OTHERS)
            .collect();
        let brought = server.brought(path, &ext, before, after, &users).ok()?;
        say(workspace, &brought)
    }

    /// Ask the server for `path`'s kind of file about the name at `line`
    /// and `character` of it, both counted from 0, the second in UTF-16
    /// units as servers count. The file is shown to the server as it is on
    /// disk first. A server that runs the project's code passes the gate
    /// before it starts, as for an edit.
    pub fn look_up(
        &self,
        workspace: &Path,
        path: &Path,
        line: usize,
        character: usize,
        ask: Ask,
        Gate { permit, stop }: Gate<'_>,
    ) -> Result<Looked> {
        let ext = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let Some(command) = self.commands.get(&ext) else {
            bail!("no language server for `.{ext}` files was found on this machine");
        };
        if fs::metadata(path).is_ok_and(|meta| meta.len() > OPEN_BYTES) {
            bail!("the file is too large to show to a language server");
        }
        let text = fs::read_to_string(path)?;
        let Some(server) = self.server(workspace, command, LOOKUP_START, permit, true, stop) else {
            bail!("the language server for `.{ext}` files is not there to ask: it is still starting, did not start, or was not allowed to. `search` finds a name by its spelling meanwhile");
        };
        server.asked(path, &ext, &text, line, character, ask)
    }
}

/// The lines for an edit's answer: errors and warnings the edit brought in
/// the file, and errors it brought in other files.
fn say(workspace: &Path, brought: &Brought) -> Option<String> {
    let mut listed: Vec<&Problem> = brought.here.iter().filter(|p| p.severity <= 2).collect();
    listed.sort_by_key(|p| (p.severity, p.line));
    let mut text = String::new();
    if !listed.is_empty() {
        text.push_str("The language server finds this edit brought:");
        for problem in listed.iter().take(SHOWN) {
            let kind = if problem.severity == 1 {
                "error"
            } else {
                "warning"
            };
            text.push_str(&format!(
                "\n  line {}: {kind}: {}",
                problem.line, problem.message
            ));
        }
        if listed.len() > SHOWN {
            text.push_str(&format!("\n  and {} more", listed.len() - SHOWN));
        }
    }
    if !brought.elsewhere.is_empty() {
        text.push_str(if text.is_empty() {
            "The language server finds this edit broke other files:"
        } else {
            "\nand in other files:"
        });
        for (path, problem) in brought.elsewhere.iter().take(OTHERS) {
            let shown = path
                .strip_prefix(workspace)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            text.push_str(&format!(
                "\n  {shown}:{}: error: {}",
                problem.line, problem.message
            ));
        }
        if brought.elsewhere.len() > OTHERS {
            text.push_str(&format!(
                "\n  and {} more",
                brought.elsewhere.len() - OTHERS
            ));
        }
    }
    (!text.is_empty()).then_some(text)
}

/// What a server said of one file.
#[derive(Default, Clone)]
struct Said {
    /// how many times it reported on the file
    count: u64,
    /// what it reported last
    problems: Vec<Problem>,
    /// the file, as the server named it
    path: Option<PathBuf>,
}

/// A file the server was shown: its version there, and a hash of the text
/// it was last given.
#[derive(Clone, Copy)]
struct Doc {
    version: i64,
    text: u64,
}

/// What a server has said of each file, and its answers to requests.
#[derive(Default)]
struct Heard {
    /// by the file's address in one spelling, see [`key_of`]
    said: HashMap<String, Said>,
    answers: HashMap<u64, Value>,
    open: HashMap<String, Doc>,
    /// when it last reported on any file
    last: Option<Instant>,
    /// the work it has said it is in the middle of, by its own names for it
    busy: std::collections::HashSet<String>,
    gone: bool,
}

struct Server {
    child: Mutex<Child>,
    /// held while one edit is judged. two at once, from two tabs in one
    /// folder, each took what the other's change brought for its own
    judging: Mutex<()>,
    input: Mutex<ChildStdin>,
    heard: Arc<(Mutex<Heard>, Condvar)>,
    next: AtomicU64,
    started: Instant,
}

fn send(input: &mut ChildStdin, message: &Value) -> Result<()> {
    let body = message.to_string();
    write!(input, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    input.flush()?;
    Ok(())
}

fn uri_of(path: &Path) -> Result<String> {
    url::Url::from_file_path(path)
        .map(|url| url.to_string())
        .map_err(|_| anyhow!("{} is not a path a server can be told", path.display()))
}

/// The file an address names, if it names one.
fn path_of(uri: &str) -> Option<PathBuf> {
    url::Url::parse(uri).ok()?.to_file_path().ok()
}

/// One spelling for a file's address. Servers hand the same file back as
/// `file:///C:/a.rs`, `file:///c%3A/a.rs` and the like, and a report filed
/// under another spelling than the one asked about was never found.
fn key_of(uri: &str) -> String {
    match path_of(uri) {
        Some(path) => {
            let text = path.to_string_lossy().replace('\\', "/");
            if cfg!(windows) {
                text.to_lowercase()
            } else {
                text
            }
        }
        None => uri.to_string(),
    }
}

fn hash_of(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn language_of(ext: &str) -> &'static str {
    match ext {
        "rs" => "rust",
        "py" | "pyi" => "python",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "jsx" => "javascriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "go" => "go",
        "c" | "h" => "c",
        _ => "cpp",
    }
}

/// What is in `now` and was not in `earlier`. A problem that only moved to
/// another line is not new.
fn fresh(earlier: &[Problem], now: &[Problem]) -> Vec<Problem> {
    let mut left: HashMap<(u64, &str), usize> = HashMap::new();
    for problem in earlier {
        *left
            .entry((problem.severity, problem.message.as_str()))
            .or_default() += 1;
    }
    now.iter()
        .filter(
            |problem| match left.get_mut(&(problem.severity, problem.message.as_str())) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    false
                }
                _ => true,
            },
        )
        .cloned()
        .collect()
}

impl Server {
    fn start(command: &str, workspace: &Path) -> Result<Arc<Server>> {
        let mut starting = Command::new(crate::tools::shell());
        // a server runs in the project folder, among files the agent writes
        crate::tools::without_keys(&mut starting);
        let mut child = crate::tools::windowless(&mut starting)
            .arg("-c")
            .arg(command)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("starting the language server `{command}`"))?;
        let input = child.stdin.take().expect("stdin is piped");
        let output = child.stdout.take().expect("stdout is piped");
        let heard: Arc<(Mutex<Heard>, Condvar)> = Arc::default();
        let server = Arc::new(Server {
            child: Mutex::new(child),
            judging: Mutex::new(()),
            input: Mutex::new(input),
            heard: heard.clone(),
            next: AtomicU64::new(1),
            started: Instant::now(),
        });
        // what the server says is read on a thread of its own, and a request
        // it makes of the client is answered at once: one left unanswered can
        // hold the server up
        let answering = Arc::downgrade(&server);
        thread::spawn(move || {
            let mut reader = BufReader::new(output);
            while let Ok(message) = read_message(&mut reader) {
                let (lock, ready) = &*heard;
                if let (Some(id), Some(_)) = (message.get("id"), message.get("method")) {
                    if let Some(server) = answering.upgrade() {
                        let reply = json!({"jsonrpc": "2.0", "id": id, "result": null});
                        let _ = send(&mut server.input.lock().expect("input lock"), &reply);
                    }
                    continue;
                }
                let mut state = lock.lock().expect("heard lock");
                if let Some(id) = message.get("id").and_then(Value::as_u64) {
                    state.answers.insert(id, message);
                } else if message.get("method").and_then(Value::as_str)
                    == Some("textDocument/publishDiagnostics")
                {
                    let params = &message["params"];
                    let uri = params["uri"].as_str().unwrap_or_default();
                    let problems = params["diagnostics"]
                        .as_array()
                        .map(|list| list.iter().filter_map(problem_of).collect())
                        .unwrap_or_default();
                    let entry = state.said.entry(key_of(uri)).or_default();
                    entry.count += 1;
                    entry.problems = problems;
                    entry.path = path_of(uri);
                    state.last = Some(Instant::now());
                } else if message.get("method").and_then(Value::as_str) == Some("$/progress") {
                    // work the server says it has begun, until it says it ended
                    let token = message["params"]["token"].to_string();
                    match message["params"]["value"]["kind"].as_str() {
                        Some("begin") => {
                            state.busy.insert(token);
                        }
                        Some("end") => {
                            state.busy.remove(&token);
                        }
                        _ => {}
                    }
                }
                ready.notify_all();
            }
            let (lock, ready) = &*heard;
            lock.lock().expect("heard lock").gone = true;
            ready.notify_all();
        });
        let greeted = (|| {
            let root = uri_of(workspace)?;
            let id = server.request(
                "initialize",
                json!({
                    "processId": std::process::id(),
                    "rootUri": root,
                    "workspaceFolders": [{"uri": root, "name": "workspace"}],
                    "capabilities": {
                        // it says when it is reading the project, and when it is through
                        "window": {"workDoneProgress": true},
                        "textDocument": {
                            "publishDiagnostics": {},
                            "definition": {"linkSupport": true},
                            "references": {},
                            "hover": {"contentFormat": ["plaintext", "markdown"]},
                        },
                    },
                }),
            )?;
            server.answer(id, START)?;
            server.notify("initialized", json!({}))
        })();
        if let Err(error) = greeted {
            // not left running with nobody to talk to it
            let mut child = server.child.lock().expect("child lock");
            let _ = child.kill();
            let _ = child.wait();
            drop(child);
            return Err(error);
        }
        Ok(server)
    }

    /// Whether the server's output has closed: it ended or was killed.
    fn gone(&self) -> bool {
        self.heard.0.lock().expect("heard lock").gone
    }

    fn request(&self, method: &str, params: Value) -> Result<u64> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        send(&mut self.input.lock().expect("input lock"), &message)?;
        Ok(id)
    }

    fn notify(&self, method: &str, params: Value) -> Result<()> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        send(&mut self.input.lock().expect("input lock"), &message)
    }

    fn answer(&self, id: u64, within: Duration) -> Result<Value> {
        let (lock, ready) = &*self.heard;
        let until = Instant::now() + within;
        let mut state = lock.lock().expect("heard lock");
        loop {
            if let Some(answer) = state.answers.remove(&id) {
                return Ok(answer);
            }
            let left = until.saturating_duration_since(Instant::now());
            if state.gone || left.is_zero() {
                bail!("the language server did not answer");
            }
            state = ready.wait_timeout(state, left).expect("heard lock").0;
        }
    }

    /// Wait until the server has reported on a file more than `seen` times,
    /// or until `until`. Whether it did.
    fn reported_by(&self, key: &str, seen: u64, until: Instant) -> bool {
        let (lock, ready) = &*self.heard;
        let mut state = lock.lock().expect("heard lock");
        loop {
            if state.said.get(key).is_some_and(|said| said.count > seen) {
                return true;
            }
            let left = until.saturating_duration_since(Instant::now());
            if state.gone || left.is_zero() {
                return false;
            }
            state = ready.wait_timeout(state, left).expect("heard lock").0;
        }
    }

    /// Wait until the server has said nothing of any file for [`QUIET`], or
    /// until `until`: what a change does to other files comes after the
    /// changed file's own report.
    fn settled(&self, until: Instant) {
        let (lock, ready) = &*self.heard;
        let mut state = lock.lock().expect("heard lock");
        loop {
            let quiet_for = state.last.map_or(QUIET, |last| last.elapsed());
            let left = until.saturating_duration_since(Instant::now());
            if state.gone || quiet_for >= QUIET || left.is_zero() {
                return;
            }
            let wait = (QUIET - quiet_for).min(left);
            state = ready.wait_timeout(state, wait).expect("heard lock").0;
        }
    }

    /// Show the server a file as `text`, or tell it the file now reads
    /// `text`. Hands back how often it had reported on the file, when it
    /// was told anything: the report to wait for is the one after.
    fn show(&self, uri: &str, key: &str, ext: &str, text: &str) -> Result<Option<u64>> {
        let (seen, doc) = {
            let state = self.heard.0.lock().expect("heard lock");
            (
                state.said.get(key).map_or(0, |said| said.count),
                state.open.get(key).copied(),
            )
        };
        let hash = hash_of(text);
        let version = match doc {
            // the server has it as it is
            Some(doc) if doc.text == hash => return Ok(None),
            Some(doc) => {
                self.notify(
                    "textDocument/didChange",
                    json!({"textDocument": {"uri": uri, "version": doc.version + 1}, "contentChanges": [{"text": text}]}),
                )?;
                doc.version + 1
            }
            None => {
                self.notify(
                    "textDocument/didOpen",
                    json!({"textDocument": {"uri": uri, "languageId": language_of(ext), "version": 1, "text": text}}),
                )?;
                1
            }
        };
        self.heard.0.lock().expect("heard lock").open.insert(
            key.to_string(),
            Doc {
                version,
                text: hash,
            },
        );
        Ok(Some(seen))
    }

    /// What changing `path` to `after` brought that was not there before:
    /// in the file, and errors in other files. `users` are files that use
    /// it, shown to the server as they are on disk.
    fn brought(
        &self,
        path: &Path,
        ext: &str,
        before: Option<&str>,
        after: &str,
        users: &[&PathBuf],
    ) -> Result<Brought> {
        let _one = self.judging.lock().unwrap_or_else(|held| held.into_inner());
        let uri = uri_of(path)?;
        let key = key_of(&uri);
        // first as things were, so that what was already wrong is not laid
        // on this edit. a file the server has in another state, because a
        // command changed it, is brought up to date the same way
        let until = Instant::now() + WAIT;
        let mut awaited = Vec::new();
        if let Some(seen) = self.show(&uri, &key, ext, before.unwrap_or(""))? {
            awaited.push((key.clone(), seen));
        }
        let mut watched = Vec::new();
        for user in users {
            let Ok(user_uri) = uri_of(user) else {
                continue;
            };
            let user_key = key_of(&user_uri);
            if user_key == key {
                continue;
            }
            let small = fs::metadata(user).is_ok_and(|meta| meta.len() <= OPEN_BYTES);
            let (true, Ok(text)) = (small, fs::read_to_string(user)) else {
                continue;
            };
            let user_ext = user
                .extension()
                .map(|ext| ext.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if let Some(seen) = self.show(&user_uri, &user_key, &user_ext, &text)? {
                awaited.push((user_key.clone(), seen));
            }
            watched.push(user_key);
        }
        let mut looked_before = true;
        for (awaited_key, seen) in &awaited {
            let reported = self.reported_by(awaited_key, *seen, until);
            if *awaited_key == key && !reported {
                looked_before = false;
            }
        }
        let earlier = self.heard.0.lock().expect("heard lock").said.clone();
        let seen = earlier.get(&key).map_or(0, |said| said.count);

        if self.show(&uri, &key, ext, after)?.is_none() {
            // the text did not change: nothing new can have come of it
            return Ok(Brought::default());
        }
        // the server said nothing of the file as it was, in the time given: a
        // server still reading the project. what it says next could not be
        // told from what the file had all along, and every old warning was
        // laid on this edit. the server has the new text; nothing is reported
        if !looked_before {
            return Ok(Brought::default());
        }
        let until = Instant::now() + WAIT;
        if !self.reported_by(&key, seen, until) {
            bail!("the language server said nothing in time");
        }
        self.settled(until);
        let state = self.heard.0.lock().expect("heard lock");
        let none = Vec::new();
        let was = |key: &str| earlier.get(key).map_or(&none, |said| &said.problems);
        let here = state
            .said
            .get(&key)
            .map(|said| fresh(was(&key), &said.problems))
            .unwrap_or_default();
        let mut elsewhere = Vec::new();
        for (other, said) in &state.said {
            // never without a look from before the change: what a file had
            // all along is not this edit's doing. and of the files shown to
            // the server, only those just read from disk: one shown earlier
            // may have changed since
            let known_before = earlier.get(other).is_some_and(|said| said.count > 0);
            let stale = state.open.contains_key(other) && !watched.contains(other);
            if *other == key || !known_before || stale {
                continue;
            }
            let Some(path) = &said.path else {
                continue;
            };
            for problem in fresh(was(other), &said.problems) {
                if problem.severity == 1 {
                    elsewhere.push((path.clone(), problem));
                }
            }
        }
        elsewhere.sort_by(|a, b| (&a.0, a.1.line).cmp(&(&b.0, b.1.line)));
        Ok(Brought { here, elsewhere })
    }

    /// One lookup: the file as it is on disk, then the question.
    fn asked(
        &self,
        path: &Path,
        ext: &str,
        text: &str,
        line: usize,
        character: usize,
        ask: Ask,
    ) -> Result<Looked> {
        // not in the middle of an edit being judged: that shows the server
        // the file as it was and as it is, and counts its reports between
        let _one = self.judging.lock().unwrap_or_else(|held| held.into_inner());
        let uri = uri_of(path)?;
        self.show(&uri, &key_of(&uri), ext, text)?;
        let mut params = json!({
            "textDocument": {"uri": uri},
            "position": {"line": line, "character": character},
        });
        let method = match ask {
            Ask::Definition => "textDocument/definition",
            Ask::References => {
                params["context"] = json!({"includeDeclaration": false});
                "textDocument/references"
            }
            Ask::Hover => "textDocument/hover",
        };
        let once = || -> Result<Found> {
            let id = self.request(method, params.clone())?;
            let answer = self.answer(id, LOOKUP_ANSWER)?;
            if let Some(error) = answer.get("error").filter(|error| !error.is_null()) {
                bail!(
                    "the language server would not answer: {}",
                    error["message"].as_str().unwrap_or("it gave no reason")
                );
            }
            let result = &answer["result"];
            Ok(match ask {
                Ask::Hover => Found::Text(hover_text(&result["contents"])),
                _ => {
                    let mut places = places_of(result);
                    places.sort();
                    places.dedup();
                    Found::Places(places)
                }
            })
        };
        let reading = || !self.heard.0.lock().expect("heard lock").busy.is_empty();
        let mut found = once()?;
        let mut whole = true;
        // a server that has only just started, or says it is at work, may
        // not have found every file: a list of places is asked for again
        // until it stops changing, and said to be short when it does not
        if ask != Ask::Hover && (self.started.elapsed() < YOUNG || reading()) {
            let until = Instant::now() + SETTLE;
            let mut same = 1;
            while same < SAME_TIMES {
                if Instant::now() >= until {
                    whole = false;
                    break;
                }
                thread::sleep(AGAIN);
                let next = once()?;
                if next == found {
                    same += 1;
                } else {
                    same = 1;
                    found = next;
                }
            }
            // a request's own progress has ended by now: what is left is the project being read
            whole &= !reading();
        }
        Ok(Looked { found, whole })
    }

    fn end(&self) {
        let _ = self.request("shutdown", Value::Null);
        let _ = self.notify("exit", Value::Null);
        let mut child = self.child.lock().expect("child lock");
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The places of an answer: one, a list, or links, as servers send them.
fn places_of(result: &Value) -> Vec<Place> {
    let one = |place: &Value| -> Option<Place> {
        // a location, or a link to one
        let (uri, range) = match place.get("uri") {
            Some(uri) => (uri, &place["range"]),
            None => (
                place.get("targetUri")?,
                place
                    .get("targetSelectionRange")
                    .unwrap_or(&place["targetRange"]),
            ),
        };
        Some(Place {
            path: path_of(uri.as_str()?)?,
            line: range["start"]["line"].as_u64()? as usize + 1,
        })
    };
    match result {
        Value::Array(places) => places.iter().filter_map(one).collect(),
        Value::Object(_) => one(result).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// A hover's text: a string, a marked one, or a list of either.
fn hover_text(contents: &Value) -> String {
    match contents {
        Value::String(text) => text.clone(),
        Value::Object(marked) => marked
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        Value::Array(parts) => parts
            .iter()
            .map(hover_text)
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

fn problem_of(diagnostic: &Value) -> Option<Problem> {
    Some(Problem {
        line: diagnostic["range"]["start"]["line"].as_u64()? + 1,
        severity: diagnostic["severity"].as_u64().unwrap_or(1),
        message: diagnostic["message"]
            .as_str()?
            .lines()
            .next()?
            .trim()
            .to_string(),
    })
}

/// One message as the protocol frames it: headers, a blank line, and as
/// many bytes of JSON as the length header says.
fn read_message(reader: &mut impl BufRead) -> Result<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            bail!("the language server closed its output");
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let length = length.context("a message without a length")?;
    // asked to make room for more than any message holds, the program gave
    // out or waited for bytes that never came
    if length > MAX_MESSAGE {
        bail!("a language server's message of {length} bytes is larger than any it has reason to send");
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}
