//! What the window itself asks for: closing, a glance at a folder, a command of the person's own, links, the gate's switches.

use super::*;

/// Whether a close is held to ask first: while the agent works, unless the
/// person already said to close.
pub(crate) fn hold_close(busy: bool, closing: bool) -> bool {
    busy && !closing
}

/// The person chose to close while the agent works: the work is stopped as
/// for any close, and the window goes.
#[tauri::command]
pub(crate) fn close_anyway(
    window: tauri::Window,
    state: State<'_, Arc<Shared>>,
) -> Result<(), String> {
    state.common.closing.store(true, Ordering::SeqCst);
    window.close().map_err(|error| error.to_string())
}

/// A changed file of the folder, with its lines added and taken away when
/// git can count them.
#[derive(Serialize, Debug, PartialEq)]
pub(crate) struct Changed {
    pub(crate) path: String,
    pub(crate) added: Option<u64>,
    pub(crate) removed: Option<u64>,
    pub(crate) new: bool,
}

/// The folder at a glance, for a new session: its branch and what changed
/// since the last commit. None outside a git repository.
#[derive(Serialize, Debug, PartialEq)]
pub(crate) struct Glance {
    pub(crate) branch: Option<String>,
    pub(crate) changed: Vec<Changed>,
    pub(crate) more: usize,
}

/// The files shown on a new session's card. The rest are counted.
pub(crate) const GLANCED: usize = 5;

#[tauri::command(async)]
pub(crate) fn glance(workspace: String) -> Option<Glance> {
    // the folder was only just picked: its own git settings must not start a
    // program, as topo's git calls make sure too
    let git = |args: &[&str]| -> Option<String> {
        let mut command = std::process::Command::new("git");
        command
            .arg("-C")
            .arg(&workspace)
            .args(["-c", "core.fsmonitor=false", "-c", "core.pager=cat"])
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let out = ibexx::tools::windowless(&mut command).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    // a filter the folder's own config names runs when status reads the files,
    // and no switch turns it off. a cloned folder has none; one from a zip may
    if git(&[
        "config",
        "--local",
        "--includes",
        "--get-regexp",
        r"^filter\..+\.(clean|smudge|process)$",
    ])
    .is_some_and(|found| !found.trim().is_empty())
    {
        return None;
    }
    // in a folder below the repository's top, its own changes alone, named
    // from the folder: status gives paths from the top, and a card of the
    // whole repository led to a review of files the agent cannot reach
    let prefix = git(&["rev-parse", "--show-prefix"])
        .map(|prefix| prefix.trim().to_string())
        .unwrap_or_default();
    let status = git(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=normal",
        "--",
        ".",
    ])?;
    let branch = git(&["symbolic-ref", "--short", "-q", "HEAD"])
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    // a repository with no commit yet has nothing to count against
    let counts = git(&[
        "diff",
        "--numstat",
        "-z",
        "--relative",
        "--no-textconv",
        "--no-ext-diff",
        "HEAD",
    ])
    .unwrap_or_default();
    Some(glance_of(&status, &counts, branch, &prefix))
}

pub(crate) fn glance_of(
    status: &str,
    numstat: &str,
    branch: Option<String>,
    prefix: &str,
) -> Glance {
    let mut counted = std::collections::HashMap::new();
    let mut fields = numstat.split('\0');
    while let Some(field) = fields.next() {
        let mut parts = field.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        // a move is written with an empty path, then where from and where to
        let path = if path.is_empty() {
            fields.next();
            fields.next().unwrap_or_default().to_string()
        } else {
            path.to_string()
        };
        counted.insert(path, (added.parse().ok(), removed.parse().ok()));
    }
    let mut changed = Vec::new();
    let mut fields = status.split('\0');
    while let Some(field) = fields.next() {
        if field.len() < 4 {
            continue;
        }
        let (code, path) = field.split_at(3);
        let path = path.strip_prefix(prefix).unwrap_or(path);
        // a move or a copy is followed by where it came from
        if code.contains('R') || code.contains('C') {
            fields.next();
        }
        let (added, removed) = counted.get(path).copied().unwrap_or((None, None));
        changed.push(Changed {
            path: path.to_string(),
            added,
            removed,
            new: code.starts_with("??"),
        });
    }
    let more = changed.len().saturating_sub(GLANCED);
    changed.truncate(GLANCED);
    Glance {
        branch,
        changed,
        more,
    }
}

/// A command of the person's own, as it ended.
#[derive(Serialize)]
pub(crate) struct OwnRun {
    pub(crate) code: Option<i32>,
    pub(crate) output: String,
    pub(crate) timed_out: bool,
}

/// Run a command the person typed after a `!`: at once, by them and not by
/// the model, so nothing is asked and no reply is paid for. The agent is
/// told what it printed with their next message.
#[tauri::command]
pub(crate) async fn run_own(
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    workspace: String,
    command: String,
) -> Result<OwnRun, String> {
    // it may run for minutes, as sign-in may wait: on the pool for that
    let shared = state.tab(tab);
    blocking(move || run_own_now(&shared, workspace, command)).await
}

pub(crate) fn run_own_now(
    state: &Arc<Tab>,
    workspace: String,
    command: String,
) -> Result<OwnRun, String> {
    let _claim = Claim::take(&state.busy, UNDER_WAY)?;
    let run = || -> Result<OwnRun> {
        let workspace = PathBuf::from(&workspace)
            .canonicalize()
            .with_context(|| format!("the folder {workspace} was not found"))?;
        // a closed window ends it, as it ends the agent's commands: left to
        // run, it held the folder's files with no window to show it
        state.stop.store(false, Ordering::SeqCst);
        let ran = ibexx::tools::run_sh_until(
            &workspace,
            &command,
            Duration::from_secs(ibexx::agent::OWN_COMMAND_SECONDS),
            None,
            &[],
            Some(&state.stop),
        )?;
        let output = ran.combined();
        let mut conversation = state.conversation.lock().expect("conversation lock");
        // told to the agent of this folder's conversation, and written into
        // its log when there is one, so that it shows again when reopened
        if conversation
            .workspace
            .as_deref()
            .is_none_or(|at| at == workspace)
        {
            conversation
                .aside
                .push(ibexx::agent::own_command(&command, &ran));
            if let Some(dir) = &conversation.session_dir {
                EventLog::open(dir.join("events.jsonl"))?.append(ibexx::eventlog::Event::Ran {
                    command: command.clone(),
                    code: ran.code,
                    output: output.clone(),
                })?;
            }
        }
        Ok(OwnRun {
            code: ran.code,
            output,
            timed_out: ran.timed_out,
        })
    };
    run().map_err(|error| format!("{error:#}"))
}

/// The address a link in a reply may open: http or https with a host, and
/// nothing else. A reply is the model's text, so what it names is checked
/// before the person's browser is handed it: a `file:` address or one of the
/// system's own schemes would open a program, not a page.
pub(crate) fn web_address(url: &str) -> Result<String, String> {
    let no = || "That is not a web address.".to_string();
    let parsed = url::Url::parse(url.trim()).map_err(|_| no())?;
    let web = matches!(parsed.scheme(), "http" | "https");
    if !web || parsed.host_str().is_none_or(str::is_empty) {
        return Err(no());
    }
    Ok(parsed.into())
}

/// Hand an address or a folder to the system, to open with what the person
/// has set up for it. Started and left to itself: the window does not wait.
pub(crate) fn hand_to_the_system(program: &str, before: &[&str], what: &str) -> Result<()> {
    let mut command = std::process::Command::new(program);
    // no console window flashes up beside the app
    let mut child = ibexx::tools::windowless(command.args(before).arg(what))
        .spawn()
        .with_context(|| format!("{program} could not be started"))?;
    // waited for off to the side, so it leaves nothing behind when it ends
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Open a link from a reply in the person's own browser.
#[tauri::command]
pub(crate) fn open_link(url: String) -> Result<(), String> {
    let address = web_address(&url)?;
    let opened = if cfg!(windows) {
        // no shell in between: an address is full of characters a shell reads as its own
        hand_to_the_system("rundll32", &["url.dll,FileProtocolHandler"], &address)
    } else if cfg!(target_os = "macos") {
        hand_to_the_system("open", &[], &address)
    } else {
        hand_to_the_system("xdg-open", &[], &address)
    };
    opened.map_err(|error| format!("{error:#}"))
}

/// A switch of the gate, flipped by the person in the side panel. Nothing
/// else calls this: no tool of the agent's reaches the window's commands.
/// A change is written into the session's record as the person's own.
#[tauri::command(async)]
pub(crate) fn set_gate(
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    row: String,
    open: bool,
) -> Result<Gate, String> {
    let state = state.tab(tab);
    let before = gate_of(&state);
    let now = change_gate(&state, &row, open)?;
    if now != before {
        let event = Event::Gate { row, open };
        // through the log of the turn under way, when there is one: two hands on one file
        // would number their entries apart from each other
        let running = state.log.lock().expect("log lock").clone();
        let written = match running {
            Some(log) => log.append(event).map(|_| ()),
            None => {
                let dir = state
                    .conversation
                    .lock()
                    .expect("conversation lock")
                    .session_dir
                    .clone();
                match dir {
                    Some(dir) => EventLog::open(dir.join("events.jsonl"))
                        .and_then(|log| log.append(event).map(|_| ())),
                    // no session yet, so no record to write in: kept until the first
                    // message opens one
                    None => {
                        state.unwritten.lock().expect("unwritten lock").push(event);
                        Ok(())
                    }
                }
            }
        };
        // the switch is flipped either way. a record that could not be written is said.
        written.map_err(|error| {
            format!("The gate is changed, but the record could not be written: {error:#}")
        })?;
    }
    Ok(now)
}

/// Whether a path is a folder that is there now. A folder the window
/// remembers may have been moved or deleted since.
#[tauri::command(async)]
pub(crate) fn is_folder(path: String) -> bool {
    Path::new(&path).is_dir()
}

/// Show a project folder in the system's file manager.
#[tauri::command]
pub(crate) fn show_folder(path: String) -> Result<(), String> {
    let folder = PathBuf::from(&path);
    if !folder.is_dir() {
        return Err(format!("{path} is not a folder that is there now."));
    }
    let shown = if cfg!(windows) {
        // as the person wrote it: Explorer does not take the long form a canonical path has
        hand_to_the_system("explorer.exe", &[], &path.replace('/', "\\"))
    } else if cfg!(target_os = "macos") {
        hand_to_the_system("open", &[], &path)
    } else {
        hand_to_the_system("xdg-open", &[], &path)
    };
    shown.map_err(|error| format!("{error:#}"))
}

/// A folder, a task and a model to start with, taken from the environment.
/// For trying the app from a script: `IBEXX_APP_FOLDER`, `IBEXX_APP_TASK`
/// and optionally `IBEXX_APP_MODEL` and `IBEXX_APP_BROWSER`.
#[tauri::command]
pub(crate) fn opening() -> Option<(String, String, Option<String>, Option<bool>)> {
    Some((
        std::env::var("IBEXX_APP_FOLDER").ok()?,
        std::env::var("IBEXX_APP_TASK").ok()?,
        std::env::var("IBEXX_APP_MODEL").ok(),
        // the browser switch: on, or off with `0`. left out, it stays as the
        // person last set it. the gate still asks before the browser is used.
        std::env::var("IBEXX_APP_BROWSER")
            .ok()
            .map(|set| set != "0"),
    ))
}
