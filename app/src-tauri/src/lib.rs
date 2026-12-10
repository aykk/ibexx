//! The Ibexx desktop app: the same engine as the command line, in a window.
//!
//! The engine is linked in, not started as a second program, so a task run
//! here uses the same requests and the same tokens as `ibexx run`. The window
//! only shows what the engine records: every event of its log is passed on as
//! it is written.

use anyhow::{Context, Result, anyhow, bail};
use ibexx::agent::{Agent, Stop, keep_in, leave_note, own_brief, save_conversation, take_note};
use ibexx::allowed::{Allowed, Rule, printable};
use ibexx::effects::{Effect, Policy};
use ibexx::eventlog::{Event, EventLog};
use ibexx::mcp;
use ibexx::model::{Anthropic, Cache, ChatGpt, GEMINI_URL, Live, Message, Model, OpenAiCompat};
use ibexx::snapshot::Store;
use ibexx::status::Tracker;
use ibexx::tools::{Image, Registry, ToolCtx, picture_from_base64};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};

/// One conversation in one project folder.
#[derive(Default)]
struct Conversation {
    workspace: Option<PathBuf>,
    session_dir: Option<PathBuf>,
    messages: Vec<Message>,
    /// keeps the session this app's alone while it is the one on screen, so
    /// that a chat in a terminal cannot write the same one
    held: Option<fs::File>,
    /// what the agent is told ahead of the person's next message: the
    /// commands they ran themselves since the last one
    aside: Vec<String>,
    /// what the agent goes by when it decides to shorten, kept from one
    /// message to the next
    shortening: Shortening,
}

/// What an agent goes by when it decides whether to shorten a conversation:
/// how large the last request was, and the size to wait for after a drop or a
/// summary that did not come. An agent is made anew for every message here,
/// so both began at nothing each time the person spoke: a long conversation
/// was shortened again at every message, and where there was nothing left to
/// drop, a summary was paid for.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
struct Shortening {
    wait: u64,
    size: u64,
}

impl Shortening {
    fn of(agent: &Agent) -> Self {
        Shortening {
            wait: agent.shorten_wait.load(Ordering::Relaxed),
            size: agent.last_size.load(Ordering::Relaxed),
        }
    }

    fn give(self, agent: &Agent) {
        agent.shorten_wait.store(self.wait, Ordering::Relaxed);
        agent.last_size.store(self.size, Ordering::Relaxed);
    }
}

/// The conversation, taken out of the shared state for the length of one
/// turn. It goes back when the turn is over, however it ends. Before this a
/// turn that failed while it was being set up, with the browser helper not
/// starting or the log not opening, left the shared state empty: the next
/// message began a new conversation and was saved over the old one.
struct Taken<'a> {
    home: &'a Mutex<Conversation>,
    messages: Vec<Message>,
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        if let Ok(mut conversation) = self.home.lock() {
            conversation.messages = std::mem::take(&mut self.messages);
        }
    }
}

/// The window's one piece of work at a time: a turn, or a change to what the
/// window works in. Taken with a swap, so two cannot both begin. A message
/// sent while an earlier session was being opened ran in the old one and was
/// saved over the new one's conversation.
struct Claim<'a>(&'a AtomicBool);

impl<'a> Claim<'a> {
    fn take(busy: &'a AtomicBool, refused: &str) -> Result<Self, String> {
        if busy.swap(true, Ordering::SeqCst) {
            return Err(refused.to_string());
        }
        Ok(Claim(busy))
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

const UNDER_WAY: &str = "Wait for the work under way to end.";

/// Run `work`, which waits on something slow, on the pool kept for such work,
/// and hand back what it gave. A plain command marked async runs on one of a
/// few shared threads, one per core: two long waits held them all, and every
/// other command of the window waited too.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(format!("the work stopped: {error}")))
}

/// A question on screen: its number, where its answer goes, and the kind of
/// tool a yes for the whole session would cover.
type Asking = (u64, Sender<Said>, Option<&'static str>);

/// The app's state: one session for each tab, and what all tabs share.
#[derive(Default)]
struct Shared {
    tabs: Mutex<HashMap<u32, Arc<Tab>>>,
    common: Arc<Common>,
}

impl Shared {
    /// The session of a tab, made the first time the tab asks for it.
    fn tab(&self, id: Option<u32>) -> Arc<Tab> {
        let id = id.unwrap_or(0);
        self.tabs
            .lock()
            .expect("tabs lock")
            .entry(id)
            .or_insert_with(|| {
                Arc::new(Tab {
                    id,
                    common: self.common.clone(),
                    ..Tab::default()
                })
            })
            .clone()
    }

    fn all(&self) -> Vec<Arc<Tab>> {
        self.tabs
            .lock()
            .expect("tabs lock")
            .values()
            .cloned()
            .collect()
    }

    /// Whether any tab is working.
    fn any_busy(&self) -> bool {
        self.all().iter().any(|tab| tab.busy.load(Ordering::SeqCst))
    }
}

/// What every tab shares: the numbers of questions, the browser, the tool
/// servers, the window's closing, and which tab works in which folder.
#[derive(Default)]
struct Common {
    /// the number of the last question put, in any tab
    asked: AtomicU64,
    /// the browser the agent may drive, when the person switched it on
    browser: Mutex<Browser>,
    /// the person's own tool servers, from the settings file
    servers: Mutex<Servers>,
    /// the person said to close while the agent works: the next close goes through
    closing: AtomicBool,
    folders: Folders,
}

/// Which tab is working in which folder. A folder takes one working tab at a
/// time: two at once each took save points of the other's half-made changes,
/// and an undo in one took back the other's edits.
#[derive(Default)]
struct Folders(Mutex<HashMap<PathBuf, u32>>);

impl Folders {
    /// Take the folder for a tab, or say which tab has it.
    fn claim(&self, folder: &Path, tab: u32) -> Result<(), u32> {
        let mut held = self.0.lock().expect("folders lock");
        match held.get(folder) {
            Some(&other) if other != tab => Err(other),
            _ => {
                held.insert(folder.to_path_buf(), tab);
                Ok(())
            }
        }
    }

    fn release(&self, folder: &Path, tab: u32) {
        let mut held = self.0.lock().expect("folders lock");
        if held.get(folder) == Some(&tab) {
            held.remove(folder);
        }
    }

    /// The tab working in a folder now, if it is another one.
    fn other_than(&self, folder: &Path, tab: u32) -> Option<u32> {
        let held = self.0.lock().expect("folders lock");
        held.get(folder).copied().filter(|&other| other != tab)
    }
}

/// A folder taken for the length of a message, let go however it ends.
struct FolderHeld {
    common: Arc<Common>,
    folder: PathBuf,
    tab: u32,
}

impl Drop for FolderHeld {
    fn drop(&mut self) {
        self.common.folders.release(&self.folder, self.tab);
    }
}

/// One tab's session: its conversation and the work under way in it.
#[derive(Default)]
struct Tab {
    id: u32,
    common: Arc<Common>,
    conversation: Mutex<Conversation>,
    busy: AtomicBool,
    stop: Arc<AtomicBool>,
    /// the question now open: its number, where its answer goes, and what
    /// a yes for the whole session would cover
    asking: Mutex<Option<Asking>>,
    /// held while a turn is declared over and while a note is left, so that
    /// a note cannot land in the inbox just after its last look
    ending: Mutex<()>,
    /// the kinds of tool the person allowed for this session, as
    /// [`session_kind`] names them
    allowed: Mutex<Vec<&'static str>>,
    /// where the work stands: the agent's plan held against what happened
    status: Mutex<Tracker>,
    /// the person switched "ask before a file change" on in the side panel
    write_asks: AtomicBool,
    /// the log of the turn under way, so that what the person does in the
    /// window meanwhile is written by the same hand as the turn's own entries
    log: Mutex<Option<Arc<EventLog>>>,
    /// switches flipped before the session had a record to write them in.
    /// they go in as the record begins, so it shows how the gate stood
    /// from the first call on.
    unwritten: Mutex<Vec<Event>>,
    /// the browser this tab's agent may drive, while the switch is on
    browser: Mutex<Helper>,
}

/// What the window is sent for one tab: the payload, with the tab's number.
/// An object gets it beside its own fields; anything else is put in `value`.
fn on_tab(tab: u32, payload: impl Serialize) -> Value {
    match serde_json::to_value(payload).unwrap_or(Value::Null) {
        Value::Object(mut fields) => {
            fields.insert("tab".to_string(), tab.into());
            Value::Object(fields)
        }
        other => serde_json::json!({ "tab": tab, "value": other }),
    }
}

/// The tool servers named in the settings file, kept running from one
/// message to the next: for each folder a tab has open, the ones started
/// there. One set for the whole app was started again each time two tabs in
/// two folders took turns, and was started under a lock every tab's message
/// waited behind.
#[derive(Default)]
struct Servers {
    by_folder: HashMap<PathBuf, Arc<Mutex<Kept>>>,
}

/// One folder's tool servers.
#[derive(Default)]
struct Kept {
    /// the list and the headers of the settings they were started for
    wanted: Option<(Vec<String>, HeadersKept)>,
    /// those that are running, each under the line of the settings that
    /// names it. one that did not start is not here, and so is tried again
    /// with the next message
    running: Vec<(String, Arc<mcp::Server>)>,
}

/// The browser helper: Playwright's own tool server, started by the app when
/// the switch is on. The version is fixed, so a new release of it is only
/// run here once someone has looked at it. Its browser keeps nothing between
/// conversations and is not signed in anywhere.
const BROWSER_HELPER: &str = "npx -y @playwright/mcp@0.0.86 --isolated";

#[derive(Default)]
struct Browser {
    on: bool,
}

/// A tab's own browser helper, and the folder it was started in. One for
/// every tab: with one for the whole app, two tabs drove the same browser,
/// a tab in another folder ended the helper under the first tab's work,
/// and a new conversation in any tab closed the browser of all of them.
type Helper = Option<(Arc<mcp::Server>, PathBuf)>;

/// A step that needs the person's yes before it runs.
#[derive(Clone, Serialize)]
struct Ask {
    /// which question this is. an answer names it, and one that names
    /// another is dropped: a key held down, or the second press of a double
    /// click, answered the next question as well.
    id: u64,
    tool: String,
    effect: String,
    detail: String,
    /// what "always, in this project" would remember, in words. None when
    /// there is nowhere to keep it.
    forever: Option<String>,
    /// what a yes for the whole session would cover, in words. None for a
    /// call that is asked about every time.
    session: Option<String>,
}

/// What a yes for the rest of the session covers, by the tool that asked:
/// that kind of tool, and no other. Going by the effect, a yes to commands
/// also let the agent rewrite the project's rules file and save notes
/// unasked, and a yes to a web search covered every tool of the browser.
/// None for a call that is asked about each time: a note to keep, a write to
/// the rules or to a file no save point holds.
fn session_kind(tool: &str) -> Option<&'static str> {
    match tool {
        "shell" => Some("commands"),
        "web_search" | "web_fetch" => Some("web lookups"),
        tool if tool.starts_with("browser__") => Some("the browser"),
        _ => None,
    }
}

/// Takes the turn's log out of the shared state when the turn is over,
/// however it ends.
struct Logging<'a>(&'a Tab);

impl Drop for Logging<'_> {
    fn drop(&mut self) {
        *self.0.log.lock().expect("log lock") = None;
    }
}

/// The rows of the gate the person can change, as the side panel shows
/// them: true where calls of that kind run without asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
struct Gate {
    write: bool,
    network: bool,
    shell: bool,
}

/// The kinds of tool a row stands for, as [`session_kind`] names them. An
/// open row is a yes for the session to those kinds and to nothing else: a
/// write to the rules file or a note to keep is still asked about each time.
fn kinds_of(row: &str) -> Option<&'static [&'static str]> {
    match row {
        "network" => Some(&["web lookups", "the browser"]),
        "shell" => Some(&["commands"]),
        _ => None,
    }
}

fn gate_of(shared: &Tab) -> Gate {
    let allowed = shared.allowed.lock().expect("allowed lock");
    let open =
        |row| kinds_of(row).is_some_and(|kinds| kinds.iter().any(|kind| allowed.contains(kind)));
    Gate {
        write: !shared.write_asks.load(Ordering::SeqCst),
        network: open("network"),
        shell: open("shell"),
    }
}

/// Whether a message for `workspace` moves a conversation out of another
/// folder. False for a conversation that has no folder yet: that one is
/// new, and nothing of an earlier folder's is in it.
fn left_a_folder(was: Option<&Path>, workspace: &Path) -> bool {
    was.is_some_and(|was| was != workspace)
}

/// Change one row of the gate, and say how the gate stands then.
fn change_gate(shared: &Tab, row: &str, open: bool) -> Result<Gate, String> {
    match (row, kinds_of(row)) {
        ("write", _) => shared.write_asks.store(!open, Ordering::SeqCst),
        (_, Some(kinds)) => {
            let mut allowed = shared.allowed.lock().expect("allowed lock");
            allowed.retain(|kind| !kinds.contains(kind));
            if open {
                allowed.extend(kinds.iter().copied());
            }
        }
        _ => return Err(format!("The gate has no row called {row}.")),
    }
    Ok(gate_of(shared))
}

/// The person's answer to a step that asked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Said {
    No,
    Yes,
    /// yes, and for good in this project
    Always,
}

/// How a message from the person ended.
#[derive(Clone, Serialize)]
struct Finished {
    text: Option<String>,
    /// done, stopped, turn limit, or the reason an allowance ran out
    stop: String,
    turns: usize,
    error: Option<String>,
    /// a note that came in just as the work ended, which the app goes on with as the next message
    next: Option<String>,
    /// a note the agent never read, because the work was stopped or broke
    /// off. handed back to the person, and never sent on by itself.
    unread: Option<String>,
}

/// The Anthropic key: the one saved from the window, or else the one in the
/// environment.
fn api_key() -> Option<String> {
    pick_key(
        saved_text("anthropic.key"),
        std::env::var("ANTHROPIC_API_KEY").ok(),
    )
}

/// The key entered in the window comes first. The other way round, a stale
/// key in the environment was a dead end: the provider refused it, the
/// window asked for another, and the one typed in was never used.
fn pick_key(saved: Option<String>, environment: Option<String>) -> Option<String> {
    [saved, environment]
        .into_iter()
        .flatten()
        .map(|key| key.trim().to_string())
        .find(|key| !key.is_empty())
}

/// Run a turn, and come back with an ending even when it panicked. Without
/// this a panic anywhere in a turn left the window on "Working" for good:
/// nothing said the work was over, and every later message was refused.
fn guarded(turn: impl FnOnce() -> Result<Finished>) -> Finished {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(turn)).unwrap_or_else(
        |panic| {
            let said = panic
                .downcast_ref::<&str>()
                .map(|text| text.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "no reason given".to_string());
            Err(anyhow!(
                "the work broke off inside Ibexx itself ({said}). What was done up to then is kept, and you can send another message"
            ))
        },
    );
    outcome.unwrap_or_else(|error| Finished {
        text: None,
        stop: "error".to_string(),
        turns: 0,
        error: Some(format!("{error:#}")),
        next: None,
        unread: None,
    })
}

/// What a call is about, for the question that asks whether it may run: the
/// one argument that says what the tool acts on, whole. The first argument
/// that happened to be there was shown before, cut short, and a page fetch
/// that also carried a `path` read as the reading of a file.
fn detail_of(tool: &str, args: &Value) -> String {
    let key = match tool {
        "shell" => "command",
        "web_fetch" => "url",
        "web_search" => "query",
        "read_file" | "write_file" | "edit_file" | "list_dir" => "path",
        "search" => "pattern",
        "consult" => "task",
        "remember" => "note",
        _ => "",
    };
    // a language server: what a yes starts, in words
    if tool.starts_with(ibexx::lsp::GATE_NAME) {
        return format!("Start it to check edits. {}", ibexx::lsp::GATE_NOTE);
    }
    let text = match args.get(key).and_then(Value::as_str) {
        Some(text) => text.to_string(),
        // a tool from outside: all it was handed, as it was handed
        None => args.to_string(),
    };
    // a write is asked about when it is to the rules, or to a file no save
    // point holds. the path alone does not say what the yes is to.
    let text = match tool {
        "write_file" => format!(
            "{text}\n\n{}",
            args.get("content").and_then(Value::as_str).unwrap_or("")
        ),
        "edit_file" => format!(
            "{text}\n\n- {}\n+ {}",
            args.get("old").and_then(Value::as_str).unwrap_or(""),
            args.get("new").and_then(Value::as_str).unwrap_or("")
        ),
        _ => text,
    };
    let all = text.chars().count();
    let mut shown: String = printable_lines(&text).chars().take(4000).collect();
    if all > 4000 {
        shown.push_str(&format!(
            "\n[goes on: {} more characters are not shown]",
            all - 4000
        ));
    }
    shown
}

/// [`printable`], with the line breaks of what is shown kept as line breaks.
fn printable_lines(text: &str) -> String {
    text.split('\n')
        .map(printable)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Where the browser helper is started: a folder of the person's own, never
/// the project. The helper is fetched and run by npm, which reads its
/// settings from the folder it starts in, and a project that arrived from
/// somewhere else can hold an `.npmrc` that has npm load a script of the
/// project's before anything is asked.
fn helper_dir() -> PathBuf {
    let dir = ibexx::home::dir()
        .map(|home| home.join("browser"))
        .unwrap_or_else(|| std::env::temp_dir().join("ibexx-browser"));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn stamped(dir: &Path) -> Result<PathBuf> {
    let millis = ibexx::eventlog::now_ms();
    let path = dir.join(format!("{millis}-{}", std::process::id()));
    fs::create_dir_all(&path).with_context(|| format!("creating {}", path.display()))?;
    Ok(path)
}

/// How many pictures go with one message.
const MAX_PICTURES: usize = 5;

/// The efforts a model can be asked to think at.
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Run one message from the person to its end.
#[allow(clippy::too_many_arguments)] // each is one thing the message came with
fn turn(
    app: &AppHandle,
    shared: &Arc<Tab>,
    workspace: &str,
    text: &str,
    model: &str,
    effort: Option<&str>,
    pictures: Vec<Image>,
    planning: bool,
    checked: Option<Checked>,
) -> Result<Finished> {
    let workspace = PathBuf::from(workspace)
        .canonicalize()
        .with_context(|| format!("the folder {workspace} was not found"))?;
    // the provider's key or sign-in first: without it nothing is opened or written
    let Models {
        main: engine,
        helper,
    } = models_for(model, effort)?;
    let engine = with_fallbacks(app, shared.id, engine, model, effort)?;

    // another folder is another conversation
    let aside;
    let shortening;
    let (session_dir, mut taken) = {
        let mut conversation = shared.conversation.lock().expect("conversation lock");
        if conversation.workspace.as_deref() != Some(workspace.as_path()) {
            // what was allowed in one folder does not pass to another. a conversation with no
            // folder yet is a new one, and what the person set on the gate before its first
            // message stands: cleared here, the row went on saying Ask or Allowed while the
            // engine did the opposite.
            if left_a_folder(conversation.workspace.as_deref(), &workspace) {
                shared.allowed.lock().expect("allowed lock").clear();
                shared.write_asks.store(false, Ordering::SeqCst);
                shared.unwritten.lock().expect("unwritten lock").clear();
            }
            *conversation = Conversation {
                workspace: Some(workspace.clone()),
                ..Conversation::default()
            };
            *shared.status.lock().expect("status lock") = Tracker::new();
        }
        if conversation.session_dir.is_none() {
            let dir = stamped(&ibexx::home::project_data(&workspace).join("sessions"))?;
            conversation.held = Some(ibexx::sessions::hold(&dir)?);
            // started here, so the person's own
            ibexx::sessions::claim(ibexx::home::dir().as_deref(), &workspace, &dir)?;
            conversation.session_dir = Some(dir);
        }
        aside = std::mem::take(&mut conversation.aside);
        shortening = conversation.shortening;
        (
            conversation.session_dir.clone().expect("set above"),
            Taken {
                home: &shared.conversation,
                messages: std::mem::take(&mut conversation.messages),
            },
        )
    };

    let log = Arc::new(EventLog::open(session_dir.join("events.jsonl"))?);
    // while this turn runs, a switch the person flips is written through this log
    *shared.log.lock().expect("log lock") = Some(log.clone());
    let _logging = Logging(shared);
    // what the person set on the gate before there was a record goes in first
    for event in std::mem::take(&mut *shared.unwritten.lock().expect("unwritten lock")) {
        log.append(event)?;
    }
    log.observe({
        let (app, shared) = (app.clone(), shared.clone());
        move |event| {
            let _ = app.emit("ibexx-event", on_tab(shared.id, event));
            let at = ibexx::eventlog::now_ms();
            let mut tracker = shared.status.lock().expect("status lock");
            if tracker.take(event, at) {
                let _ = app.emit("ibexx-status", on_tab(shared.id, tracker.status()));
            }
        }
    });
    // which model this turn runs on, for whoever prices the session later
    log.append(ibexx::eventlog::Event::Model {
        name: model.to_string(),
    })?;
    let inbox = session_dir.join("inbox");
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&inbox)?;

    // reads and file changes run on their own: a save point is taken before
    // the first change of every turn. a command or the network asks first.
    // what the person allowed for good in this project is looked at before they are asked
    let kept = Arc::new(Allowed::for_workspace(
        ibexx::home::dir().as_deref(),
        &workspace,
    )?);
    let policy = policy_for(app, shared, kept);
    // the model's name, and the model again for a reviewer of this turn's work
    let model_name = model.to_string();
    let reviewer = engine.clone();
    let model = engine;
    let mut tools = Registry::builtin();
    // the skills on disk: the person's own and the project's
    // from the sources the person kept switched on, all of them if they never chose
    // a settings file that does not read stops the turn and says why, as the
    // command line does. taken as empty, the person's hooks were dropped,
    // a guard among them, and nothing said so
    let set = ibexx::settings::load(ibexx::home::dir().as_deref())?;
    let only = set
        .skills_from
        .as_deref()
        .and_then(|words| ibexx::skills::sources(words).ok());
    let extra: Vec<PathBuf> = set.skills_dirs.iter().map(PathBuf::from).collect();
    let found = ibexx::skills::find_with(
        Path::new(&workspace),
        ibexx::home::dir().as_deref(),
        ibexx::home::person().as_deref(),
        only.as_deref(),
        &extra,
    );
    // `/name`: one of the person's own commands, or a skill by name, stands for its text
    let commands = ibexx::commands::find(
        Path::new(&workspace),
        ibexx::home::dir().as_deref(),
        ibexx::home::person().as_deref(),
        &[],
    );
    let expanded = ibexx::commands::message_for(text, &commands, &found);
    let text = expanded.as_deref().unwrap_or(text);
    ibexx::skills::register(&mut tools, &ibexx::tools::PathRules::default(), found);
    // the code map, when the person's settings turn it on
    if ibexx::settings::topo_tools_on(set.topo_tools) {
        ibexx::topo::register(&mut tools);
    }
    // asking the project's language server about a name, where the settings ask for it
    if set.lookup.unwrap_or(false) {
        ibexx::nav::register(&mut tools);
    }
    // searching the web and reading a page. the gate asks before either.
    ibexx::web::register(&mut tools, &model);
    // consult agents: helpers that read and report. on the small model, like
    // lookups: the same answers in our tests, and a consult agent reads a lot.
    match &helper {
        Some((small, name)) => ibexx::consult::register(
            &mut tools,
            small,
            Some(name.clone()),
            ibexx::settings::topo_tools_on(set.topo_tools),
            ibexx::settings::consult_map(set.topo),
        ),
        None => ibexx::consult::register(
            &mut tools,
            &model,
            None,
            ibexx::settings::topo_tools_on(set.topo_tools),
            ibexx::settings::consult_map(set.topo),
        ),
    }
    // helpers that change things, in copies of the folder, when the settings ask for them
    if set.delegate == Some(true) {
        ibexx::delegate::register(
            &mut tools,
            &model,
            None,
            ibexx::settings::topo_tools_on(set.topo_tools),
        );
    }
    // the script tool, when the settings ask for it, as on the command line.
    // a script can do what a shell command can, so it is there where the shell is
    if set.scripting == Some(true) && tools.get("shell").is_some() {
        tools.register(Arc::new(ibexx::script::ScriptTool));
    }
    // a browser to drive, when the switch is on. its tools reach the network,
    // so the gate asks before the first one.
    if let Some(helper) = browser_for(app, shared, &workspace)? {
        // the app's own helper, switched on by the person for one purpose
        for tool in mcp::tools_of(&helper, Effect::Network)? {
            tools.register(tool);
        }
    }
    // the person's own tool servers. a server can do anything its command
    // can, so each call is asked about, as on the command line.
    for server in servers_for(app, shared, &workspace, &set.mcp, &set.mcp_headers) {
        match mcp::tools_of(&server, Effect::Irreversible) {
            Ok(found) => found.into_iter().for_each(|tool| tools.register(tool)),
            Err(error) => {
                let _ = app.emit(
                    "ibexx-servers",
                    format!("The tool server {} gave no tools: {error:#}", server.name()),
                );
                forget_server(&shared.common.servers, &workspace, &server);
            }
        }
    }
    // the language servers this kind of project will want, started behind the
    // work unless the settings turn them off. nobody is asked anything here:
    // one that runs the project's code starts now only where the gate
    // already lets it, and is asked about at the first edit otherwise
    let diagnostics =
        ibexx::settings::diagnostics_on(None, set.diagnostics, false).then(ibexx::lsp::shared);
    if let Some(lsp) = &diagnostics {
        lsp.warm(&workspace, Some(&ibexx::agent::permit_of(&policy, None)));
    }
    let agent = Agent {
        store: Some(Arc::new(store_of(&workspace)?)),
        inbox: Some(inbox),
        max_turns: 200,
        // the code map and its notes, when the settings turn it on
        code_map: ibexx::settings::maps(&set),
        // from the person's settings, as on the command line: off unless asked
        // for. shortening makes a long session much cheaper, and in tests the
        // agent kept the person's rules worse after a summary
        shorten_at: ibexx::settings::shorten_at(None, set.shorten_at),
        shorten_by: set
            .shorten_by
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|said: String| anyhow!("in your settings file: {said}"))?
            .unwrap_or_default(),
        // written down at every step, so a turn cut short by closing the window
        // can be carried on
        keep: Some(keep_in(&session_dir)),
        // the person's hooks from the settings file, as on the command line
        hooks: ibexx::hooks::Hooks::new(
            &set.hooks,
            &workspace,
            &session_dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        )
        .context("in the hooks of your settings file")?
        .map(Arc::new),
        aside: std::sync::Mutex::new(aside),
        // the person's own rules and the project's, read afresh for every message
        standing: Some(ibexx::standing::load(
            &workspace,
            ibexx::home::dir().as_deref(),
        )),
        stop: Some(shared.stop.clone()),
        // a save point on a big folder takes a while: the window says so meanwhile
        on_saving: Some(Arc::new({
            let (app, tab) = (app.clone(), shared.id);
            move |saving: bool| {
                let _ = app.emit("ibexx-saving", on_tab(tab, saving));
            }
        })),
        // the reply shows on screen while it is written
        on_text: Some(Arc::new({
            let (app, tab) = (app.clone(), shared.id);
            move |piece: Live<'_>| {
                let _ = match piece {
                    Live::Text(text) => app.emit("ibexx-text", on_tab(tab, text)),
                    Live::Restart => app.emit("ibexx-text-restart", on_tab(tab, ())),
                };
            }
        })),
        ..Agent::new(
            model,
            tools,
            policy,
            log,
            ToolCtx::new(&workspace)
                .with_data(ibexx::home::project_data(&workspace))
                .with_diagnostics(diagnostics)
                .with_stop(shared.stop.clone()),
        )
    };
    shortening.give(&agent);
    // the loop that works until the checks pass changes the agent's model
    // and prompt for a round; a single message leaves it as it is
    let mut agent = agent;
    let mut unmet = None;
    let outcome = if let Some(checked) = checked {
        // the checks this kind of project comes with, where `auto` was typed.
        // a folder that has none is left to the reviewer, and the tab is told
        let mut until = Vec::new();
        for check in checked.until {
            if check == "auto" {
                until.extend(ibexx::goal::detect_checks(&workspace));
            } else {
                until.push(check);
            }
        }
        // nothing to check and nobody to review: said, where it would have
        // been "done" after the first round with nothing looked at
        if until.is_empty() && !checked.review {
            bail!(
                "No checks were found for this kind of project. Name the command that has to pass."
            );
        }
        // the stronger model the settings file names for work that fails
        // the same way twice, on the provider of the model picked: as the
        // command line's `--escalate`. the loop here had none, 5 rounds
        // written in, and no sandbox whatever the agent's commands ran in
        let escalate = match set.escalate.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => {
                let named = on_the_provider_of(model_name.as_str(), name);
                Some((named.clone(), models_for(&named, effort)?.main))
            }
            _ => None,
        };
        let goal = ibexx::goal::GoalLoop {
            checks: until,
            timeout: Duration::from_secs(600),
            // the checks run where the agent's own commands do
            sandbox: agent.ctx.sandbox.clone(),
            review: checked
                .review
                .then(|| (model_name.clone(), reviewer.clone())),
            rounds: set.rounds.filter(|most| *most > 0).unwrap_or(5),
            escalate,
        };
        let carried = !taken.messages.is_empty();
        let store = agent.store.clone();
        goal.run_with(
            &mut agent,
            &mut taken.messages,
            text,
            pictures,
            carried,
            store.as_deref(),
        )
        .map(|reached| {
            if !reached.met {
                unmet = Some(reached.why);
            }
            reached.outcome
        })
    } else if planning {
        // answered with a plan: the agent reads, and changes and runs nothing
        agent.plan_with(&mut taken.messages, text, pictures)
    } else if taken.messages.is_empty() {
        agent.start_with(&mut taken.messages, text, pictures)
    } else {
        agent.follow_up_with(&mut taken.messages, text, pictures)
    };
    // what was said stays, even when the turn ended in an error. the same
    // file the command line keeps, so `ibexx run --continue` can carry this on
    let saved = save_conversation(&session_dir, &taken.messages);
    drop(taken);
    shared
        .conversation
        .lock()
        .expect("conversation lock")
        .shortening = Shortening::of(&agent);
    saved?;
    let outcome = outcome?;
    Ok(Finished {
        text: outcome.text,
        stop: match outcome.stop {
            // the agent finished, and the checks or the reviewer did not agree
            Stop::Done if unmet.is_some() => format!("not done: {}", unmet.unwrap_or_default()),
            Stop::Done => "done".to_string(),
            Stop::Stopped => "stopped".to_string(),
            Stop::MaxTurns => "turn limit".to_string(),
            Stop::Budget(reason) => reason,
        },
        turns: outcome.turns,
        error: None,
        next: None,
        unread: None,
    })
}

/// How a tab's agent is let to act: reads and file changes run on their own,
/// "ask before a file change" is looked at on every call, and anything else
/// asks the person in the tab, unless they allowed that kind for the session
/// or for good in this project.
fn policy_for(app: &AppHandle, shared: &Arc<Tab>, kept: Arc<Allowed>) -> Policy {
    // the person can switch "ask before a file change" on and off while the agent works, so
    // what runs on its own is asked of the switch at every call
    Policy::allowing([Effect::Read, Effect::Write])
        .with_live(Arc::new({
            let shared = shared.clone();
            move |effect| match effect {
                Effect::Read => true,
                Effect::Write => !shared.write_asks.load(Ordering::SeqCst),
                _ => false,
            }
        }))
        .with_allowed(kept.clone())
        .with_approver(Arc::new({
            let (app, shared) = (app.clone(), shared.clone());
            move |tool: &str, args: &Value, effect: Effect| {
                let kind = session_kind(tool);
                if kind.is_some_and(|kind| {
                    shared.allowed.lock().expect("allowed lock").contains(&kind)
                }) {
                    return true;
                }
                let (answer, waiting) = mpsc::channel();
                let id = shared.common.asked.fetch_add(1, Ordering::SeqCst) + 1;
                *shared.asking.lock().expect("asking lock") = Some((id, answer, kind));
                // the work stands still until the person answers
                nudge(&app, true);
                let _ = app.emit(
                    "ibexx-ask",
                    on_tab(
                        shared.id,
                        Ask {
                            id,
                            tool: tool.to_string(),
                            effect: effect.to_string(),
                            detail: detail_of(tool, args),
                            forever: kept
                                .file()
                                .and(Rule::for_call(tool, args))
                                .map(|rule| rule.label()),
                            session: kind.map(str::to_string),
                        },
                    ),
                );
                // wait for the person, but not past a press of Stop
                let said = loop {
                    match waiting.recv_timeout(Duration::from_millis(200)) {
                        Ok(said) => break said,
                        Err(RecvTimeoutError::Timeout) if shared.stop.load(Ordering::Relaxed) => {
                            break Said::No;
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break Said::No,
                    }
                };
                *shared.asking.lock().expect("asking lock") = None;
                if said == Said::Always {
                    // written down before it counts. if that fails, this one call still runs.
                    if let Some(rule) = Rule::for_call(tool, args) {
                        let _ = kept.add(rule);
                    }
                }
                said != Said::No
            }
        }))
}

/// The browser helper for this folder, started if the switch is on and it is
/// not running yet. Starting it can take a while the first time, when the
/// helper is downloaded.
fn browser_for(
    app: &AppHandle,
    shared: &Arc<Tab>,
    workspace: &Path,
) -> Result<Option<Arc<mcp::Server>>> {
    if !shared.common.browser.lock().expect("browser lock").on {
        return Ok(None);
    }
    helper_in(&shared.browser, workspace, || {
        let _ = app.emit("ibexx-browser", "starting");
        let started = mcp::Server::start("browser", BROWSER_HELPER, &helper_dir());
        let _ = app.emit("ibexx-browser", "ready");
        started.context(
            "the browser could not be started. It needs Node.js on this computer (nodejs.org)",
        )
    })
    .map(Some)
}

/// A tab's helper for this folder: the one it has, or one made with `start`.
fn helper_in(
    slot: &Mutex<Helper>,
    workspace: &Path,
    start: impl FnOnce() -> Result<Arc<mcp::Server>>,
) -> Result<Arc<mcp::Server>> {
    let mut running = slot.lock().expect("tab browser lock");
    if let Some((helper, folder)) = &*running
        && folder == workspace
    {
        return Ok(helper.clone());
    }
    // another folder: the old helper goes, and its browser with it
    *running = None;
    let helper = start()?;
    *running = Some((helper.clone(), workspace.to_path_buf()));
    Ok(helper)
}

/// The tool servers of the settings file for this folder, started if they are
/// not running yet. One that cannot start is said in the window and left
/// out: the conversation goes on without it rather than not at all.
/// The settings file's headers for tool servers at an address, by server.
type HeadersKept = std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;

fn servers_for(
    app: &AppHandle,
    shared: &Arc<Tab>,
    workspace: &Path,
    specs: &[String],
    headers: &HeadersKept,
) -> Vec<Arc<mcp::Server>> {
    // the folders some tab has open: their servers are kept, the rest go
    let open: Vec<PathBuf> = app
        .try_state::<Arc<Shared>>()
        .map(|all| {
            all.all()
                .iter()
                .filter_map(|tab| {
                    let conversation = tab.conversation.lock().expect("conversation lock");
                    conversation.workspace.clone()
                })
                .collect()
        })
        .unwrap_or_default();
    servers_in(
        &shared.common.servers,
        &open,
        workspace,
        specs,
        headers,
        &|said| {
            let _ = app.emit("ibexx-servers", said);
        },
        Some(&shared.stop),
    )
}

/// A line of the settings' `mcp` list as it was read: the server's name, its
/// command and its headers, or what is wrong with it.
type Read<'a> = Result<(&'a str, &'a str, mcp::Headers), String>;

/// As [`servers_for`], with the folders that are open and the way to tell
/// the window handed in.
fn servers_in(
    servers: &Mutex<Servers>,
    open: &[PathBuf],
    workspace: &Path,
    specs: &[String],
    headers: &HeadersKept,
    say: &dyn Fn(String),
    stop: Option<&AtomicBool>,
) -> Vec<Arc<mcp::Server>> {
    // the lock on all folders is held only to find this folder's own. a
    // start can take minutes, and another tab's message is not held up by it
    let kept = {
        let mut servers = servers.lock().expect("servers lock");
        // a folder no tab has open any more: its servers go
        servers
            .by_folder
            .retain(|folder, _| folder == workspace || open.contains(folder));
        servers
            .by_folder
            .entry(workspace.to_path_buf())
            .or_default()
            .clone()
    };
    let mut kept = kept.lock().expect("kept servers lock");
    let wanted = (specs.to_vec(), headers.clone());
    if kept.wanted.as_ref() != Some(&wanted) {
        // another list, or other headers: the old ones go
        kept.running.clear();
        kept.wanted = Some(wanted);
    }
    // one whose line is no longer there cannot be left, the list being the same
    let missing: Vec<&String> = specs
        .iter()
        .filter(|spec| !kept.running.iter().any(|(of, _)| of == *spec))
        .collect();
    if missing.is_empty() {
        return in_order(&kept, specs);
    }
    // a header that cannot be made, such as one whose variable is not set,
    // is that server's problem: the others still start
    let look = |name: &str| std::env::var(name).ok();
    let read: Vec<(&String, Read<'_>)> = missing
        .into_iter()
        .map(|spec| {
            let read = server_spec(spec).and_then(|(name, command)| {
                let headers = mcp::headers_for(name, headers, &[], &look)
                    .map_err(|error| format!("The tool server {name} did not start: {error:#}"))?;
                Ok((name, command, headers))
            });
            (spec, read)
        })
        .collect();
    let wanted_now: Vec<(&str, &str, mcp::Headers)> = read
        .iter()
        .filter_map(|(_, spec)| spec.clone().ok())
        .collect();
    for (name, _, _) in &wanted_now {
        say(format!("Starting the tool server {name}"));
    }
    // started side by side, in the project folder, like ones typed there, and
    // said in the order the settings list them
    let started = match stop {
        Some(stop) => mcp::start_all_until(&wanted_now, workspace, stop),
        None => Some(mcp::start_all_with(&wanted_now, workspace)),
    };
    // the person pressed Stop while they were starting: the turn goes on to
    // its end without them, and the next message starts them again
    let Some(started) = started else {
        say("Stopped before the tool servers had started.".to_string());
        return in_order(&kept, specs);
    };
    let mut started = started.into_iter();
    let mut problems = Vec::new();
    for (spec, read) in read {
        match read {
            Err(problem) => problems.push(problem),
            Ok((name, _, _)) => match started.next().expect("one start for each server") {
                Ok(server) => kept.running.push((spec.clone(), server)),
                // not kept: the next message tries it again. kept as a
                // failure, a server that was only not up yet stayed away
                // until the app was started again
                Err(error) => {
                    problems.push(format!("The tool server {name} did not start: {error:#}"))
                }
            },
        }
    }
    say(problems.join("\n"));
    in_order(&kept, specs)
}

/// A folder's running servers, in the order the settings list them.
fn in_order(kept: &Kept, specs: &[String]) -> Vec<Arc<mcp::Server>> {
    specs
        .iter()
        .filter_map(|spec| {
            kept.running
                .iter()
                .find(|(of, _)| of == spec)
                .map(|(_, server)| server.clone())
        })
        .collect()
}

/// A server that no longer answers is let go, so that the next message
/// starts it again: one whose program ended, or whose session at an address
/// ran out, stayed in the list and gave no tools for as long as the app ran.
fn forget_server(servers: &Mutex<Servers>, workspace: &Path, gone: &Arc<mcp::Server>) {
    let kept = servers
        .lock()
        .expect("servers lock")
        .by_folder
        .get(workspace)
        .cloned();
    if let Some(kept) = kept {
        kept.lock()
            .expect("kept servers lock")
            .running
            .retain(|(_, server)| !Arc::ptr_eq(server, gone));
    }
}

/// One `name=command` of the settings file's `mcp` list.
fn server_spec(spec: &str) -> Result<(&str, &str), String> {
    let (name, command) = spec
        .split_once('=')
        .map(|(name, command)| (name.trim(), command.trim()))
        .filter(|(name, command)| !name.is_empty() && !command.is_empty())
        .ok_or_else(|| format!("A tool server in your settings is not name=command: {spec}"))?;
    // the app's own browser helper has this name, and its tools are let
    // through by the network switch
    if name == "browser" {
        return Err("A tool server in your settings is called browser, which is the app's own browser. Give it another name.".to_string());
    }
    Ok((name, command))
}

/// The file the agent reads notes from, once the conversation has one.
fn inbox_of(shared: &Tab) -> Option<PathBuf> {
    let conversation = shared.conversation.lock().expect("conversation lock");
    conversation
        .session_dir
        .as_ref()
        .map(|dir| dir.join("inbox"))
}

/// Send a message from the person, with the pictures pasted beside it, each
/// in base64. Answers at once; what happens arrives as events.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)] // the page names each one
fn send(
    app: AppHandle,
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    workspace: String,
    text: String,
    model: String,
    effort: Option<String>,
    pictures: Option<Vec<String>>,
    plan_first: Option<bool>,
    until: Option<Vec<String>>,
    review: Option<bool>,
) -> Result<(), String> {
    let planning = plan_first.unwrap_or(false);
    // keep going until the checks pass, and a reviewer agrees when asked for
    let checked = Checked {
        until: until
            .unwrap_or_default()
            .iter()
            .map(|check| check.trim().to_string())
            .filter(|check| !check.is_empty())
            .collect(),
        review: review.unwrap_or(false),
    };
    let checked = (!checked.until.is_empty() || checked.review).then_some(checked);
    if checked.is_some() && planning {
        return Err(
            "A plan changes nothing, so there is nothing to check: turn one of the two off."
                .to_string(),
        );
    }
    // what the menu picked, else what the settings file says, else the model's default
    let effort = effort.or_else(|| {
        ibexx::settings::load(ibexx::home::dir().as_deref())
            .ok()
            .and_then(|set| set.effort)
    });
    if let Some(word) = &effort
        && !EFFORTS.contains(&word.as_str())
    {
        return Err(format!(
            "Effort is one of {}, not {word}.",
            EFFORTS.join(", ")
        ));
    }
    // checked before anything starts: a picture that cannot go is said at once
    let pictures = pictures.unwrap_or_default();
    if pictures.len() > MAX_PICTURES {
        return Err(format!(
            "At most {MAX_PICTURES} pictures go with one message."
        ));
    }
    let mut pictures = pictures
        .into_iter()
        .map(picture_from_base64)
        .collect::<Result<Vec<Image>>>()
        .map_err(|error| format!("{error:#}"))?;
    let shared = state.tab(tab);
    if shared.busy.swap(true, Ordering::SeqCst) {
        return Err("Still working on the last message.".to_string());
    }
    shared.stop.store(false, Ordering::SeqCst);
    std::thread::spawn(move || {
        let mut text = text;
        let mut checked = checked;
        // the folder is this tab's alone while it works. another tab at work
        // in it is waited for, and the window says so; Stop ends the wait.
        let _held = match wait_for_folder(&app, &shared, &workspace) {
            Some(held) => held,
            None => {
                let _order = shared.ending.lock().expect("ending lock");
                shared.busy.store(false, Ordering::SeqCst);
                let stopped = Finished {
                    text: None,
                    stop: "stopped".to_string(),
                    turns: 0,
                    error: None,
                    next: None,
                    unread: None,
                };
                let _ = app.emit("ibexx-finished", on_tab(shared.id, stopped));
                return;
            }
        };
        loop {
            // the pictures go with the message they were pasted beside, not
            // with a note that is carried on as the next one
            let with = std::mem::take(&mut pictures);
            let mut finished = guarded(|| {
                turn(
                    &app,
                    &shared,
                    &workspace,
                    &text,
                    &model,
                    effort.as_deref(),
                    with,
                    planning,
                    // for the message it was sent with, not for a note that follows it
                    checked.take(),
                )
            });
            let (left, unread) = leftover(inbox_of(&shared).as_deref(), &finished);
            finished.unread = unread;
            let Some(next) = left else {
                {
                    let _order = shared.ending.lock().expect("ending lock");
                    shared.busy.store(false, Ordering::SeqCst);
                    // a note left between the look above and this line. it
                    // stayed in the inbox and rode along with the next message.
                    let late = inbox_of(&shared).and_then(|inbox| take_note(&inbox).ok().flatten());
                    if let Some(late) = late {
                        finished.unread = Some(match finished.unread.take() {
                            Some(first) => format!("{first}\n{late}"),
                            None => late,
                        });
                    }
                }
                nudge(&app, false);
                let _ = app.emit("ibexx-finished", on_tab(shared.id, finished));
                break;
            };
            finished.next = Some(next.clone());
            let _ = app.emit("ibexx-finished", on_tab(shared.id, finished));
            text = next;
        }
    });
    Ok(())
}

/// Take the folder of a message for its tab, waiting while another tab works
/// in it. None when the person pressed Stop meanwhile. A folder that cannot be
/// found is not waited for: the message says so when it runs.
fn wait_for_folder(app: &AppHandle, shared: &Arc<Tab>, workspace: &str) -> Option<FolderHeld> {
    // a folder that is gone is not waited for, and is not "stopped" either:
    // taken as it was typed, the message runs and says the folder was not found
    let folder = PathBuf::from(workspace)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(workspace));
    let mut said = false;
    loop {
        match shared.common.folders.claim(&folder, shared.id) {
            Ok(()) => {
                return Some(FolderHeld {
                    common: shared.common.clone(),
                    folder,
                    tab: shared.id,
                });
            }
            Err(other) => {
                if !said {
                    said = true;
                    let _ = app.emit(
                        "ibexx-waiting",
                        on_tab(shared.id, serde_json::json!({ "on": other })),
                    );
                }
                if shared.stop.load(Ordering::SeqCst) {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

/// Start a climb in a tab: the agent tries a change at a time, a change is
/// kept only when the score goes up, and the folder ends at the best version.
/// Answers at once; each try arrives as `ibexx-climb`, the end as
/// `ibexx-finished` with what the command line says at the end.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)] // the climb form names each one
fn start_climb(
    app: AppHandle,
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    workspace: String,
    task: String,
    score: String,
    holdout: Option<String>,
    attempts: Option<usize>,
    minutes: Option<u64>,
    model: String,
    effort: Option<String>,
) -> Result<(), String> {
    let (task, score) = (task.trim().to_string(), score.trim().to_string());
    if task.is_empty() {
        return Err("Say what the climb is for.".to_string());
    }
    if score.is_empty() {
        return Err("A climb needs a command that prints the score.".to_string());
    }
    let holdout = holdout
        .map(|command| command.trim().to_string())
        .filter(|command| !command.is_empty());
    // as for a message: what the menu picked, else what the settings file says
    let effort = effort.or_else(|| {
        ibexx::settings::load(ibexx::home::dir().as_deref())
            .ok()
            .and_then(|set| set.effort)
    });
    if let Some(word) = effort.as_deref().filter(|word| !EFFORTS.contains(word)) {
        return Err(format!(
            "Effort is one of {}, not {word}.",
            EFFORTS.join(", ")
        ));
    }
    let attempts = attempts.unwrap_or(8).clamp(1, 200);
    let shared = state.tab(tab);
    if shared.busy.swap(true, Ordering::SeqCst) {
        return Err("Still working on the last message.".to_string());
    }
    shared.stop.store(false, Ordering::SeqCst);
    std::thread::spawn(move || {
        let held = wait_for_folder(&app, &shared, &workspace);
        let finished = match held {
            None => Finished {
                text: None,
                stop: "stopped".to_string(),
                turns: 0,
                error: None,
                next: None,
                unread: None,
            },
            Some(_) => guarded(|| {
                climb_in(
                    &app,
                    &shared,
                    &workspace,
                    Climbing {
                        task,
                        score,
                        holdout,
                        attempts,
                        minutes,
                    },
                    &model,
                    effort.as_deref(),
                )
            }),
        };
        drop(held);
        {
            let _order = shared.ending.lock().expect("ending lock");
            shared.busy.store(false, Ordering::SeqCst);
        }
        nudge(&app, false);
        let _ = app.emit("ibexx-finished", on_tab(shared.id, finished));
    });
    Ok(())
}

/// What the climb form asked for.
struct Climbing {
    task: String,
    score: String,
    holdout: Option<String>,
    attempts: usize,
    minutes: Option<u64>,
}

/// Run a climb in a tab's folder to its end, as `ibexx climb` does: the same
/// loop, the same scoring and the same words at the end. Each try is the
/// tab's agent, which asks the person in the tab as a message does, and
/// Stop ends the climb as Ctrl-C ends it on the command line. A try has the
/// built-in tools, the score, the code map, and the person's hooks and
/// rules. It does not have what a try on the command line also has: skills,
/// helpers, web lookups and tool servers.
fn climb_in(
    app: &AppHandle,
    shared: &Arc<Tab>,
    workspace: &str,
    asked: Climbing,
    model: &str,
    effort: Option<&str>,
) -> Result<Finished> {
    let workspace = PathBuf::from(workspace)
        .canonicalize()
        .with_context(|| format!("the folder {workspace} was not found"))?;
    let Models { main: engine, .. } = models_for(model, effort)?;
    let engine = with_fallbacks(app, shared.id, engine, model, effort)?;
    let home = ibexx::home::dir();
    let kept = Arc::new(Allowed::for_workspace(home.as_deref(), &workspace)?);
    let policy = policy_for(app, shared, kept);
    // a climb keeps every file, so a try cannot leave a poisoned grader where a restore would not look
    let store = store_of(&workspace)?.tracking_ignored(true);
    let data = ibexx::home::project_data(&workspace);
    let record = stamped(&data.join("climbs"))?.join("climb.jsonl");
    // only the score that decides is measured for its noise, as on the command line
    let visible = ibexx::climb::Scorer {
        noise_runs: 3,
        ..ibexx::climb::Scorer::new(asked.score)
    };
    let mut tools = Registry::builtin();
    // the agent can run the scoring command itself: a try that cannot check its change works blind
    tools.register(Arc::new(ibexx::climb::ScoreTool {
        scorer: visible.clone(),
        goal: ibexx::climb::Goal::Max,
    }));
    // and read what the tries before it did, each whole, from a folder beside
    // the record that holds nothing of the held-out check
    let attempts_dir = record
        .parent()
        .map(|dir| dir.join("attempts"))
        .context("the climb's record has no folder")?;
    tools.register(Arc::new(ibexx::climb::AttemptsTool {
        dir: attempts_dir.clone(),
    }));
    // what the person set once holds for a climb's tries as for a message:
    // their hooks, their rules, the code map, how a long try is shortened.
    // without the hooks a guard of theirs did not run in a climb at all
    let set = ibexx::settings::load(home.as_deref())?;
    if ibexx::settings::topo_tools_on(set.topo_tools) {
        ibexx::topo::register(&mut tools);
    }
    // asking the project's language server about a name, where the settings ask for it
    if set.lookup.unwrap_or(false) {
        ibexx::nav::register(&mut tools);
    }
    let shorten_by = set
        .shorten_by
        .as_deref()
        .map(str::parse)
        .transpose()
        .map_err(|said: String| anyhow!("in your settings file: {said}"))?
        .unwrap_or_default();
    let rules = ibexx::tools::PathRules::default();
    let deadline = asked
        .minutes
        .map(|minutes| std::time::Instant::now() + Duration::from_secs(minutes * 60));
    let climb = ibexx::climb::Climb {
        workspace: &workspace,
        store: &store,
        rules: &rules,
        task: asked.task,
        score: visible,
        holdout: asked.holdout.map(ibexx::climb::Scorer::new),
        goal: ibexx::climb::Goal::Max,
        attempts: asked.attempts,
        min_delta: 0.0,
        patience: None,
        target: None,
        deadline,
        log: Some(record.clone()),
        resume: Vec::new(),
        holdout_gate: false,
        stop: Some(shared.stop.clone()),
        attempts_dir: Some(attempts_dir),
        agent_reads_attempts: true,
    };
    let mut runner = |_attempt: usize, prompt: &str| -> Result<ibexx::climb::AttemptRun> {
        let session_dir = stamped(&data.join("sessions"))?;
        ibexx::sessions::claim(home.as_deref(), &workspace, &session_dir)?;
        let log = Arc::new(EventLog::open(session_dir.join("events.jsonl"))?);
        // what the window needs of a try: a question answered, so its box
        // goes, and each request, so the session's tokens and cost are
        // counted. a try's steps stay in its own record
        log.observe({
            let (app, tab) = (app.clone(), shared.id);
            move |event| {
                if matches!(
                    event,
                    Event::GateDecision { .. } | Event::ModelResponse { .. }
                ) {
                    let _ = app.emit("ibexx-event", on_tab(tab, event));
                }
            }
        });
        log.append(Event::Model {
            name: model.to_string(),
        })?;
        let budget = ibexx::budget::Budget::unlimited();
        let agent = Agent {
            budget: budget.clone(),
            max_turns: 200,
            deadline,
            code_map: ibexx::settings::maps(&set),
            stop: Some(shared.stop.clone()),
            shorten_at: ibexx::settings::shorten_at(None, set.shorten_at),
            shorten_by,
            hooks: ibexx::hooks::Hooks::new(
                &set.hooks,
                &workspace,
                &session_dir
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )
            .context("in the hooks of your settings file")?
            .map(Arc::new),
            standing: Some(ibexx::standing::load(&workspace, home.as_deref())),
            ..Agent::new(
                engine.clone(),
                tools.clone(),
                policy.clone(),
                log,
                ToolCtx::new(&workspace)
                    .with_data(data.clone())
                    .with_stop(shared.stop.clone()),
            )
        };
        let outcome = agent.run(prompt);
        // a job the try left running is its work, and ends with it
        ibexx::jobs::end_in(&workspace);
        let outcome = outcome?;
        Ok(ibexx::climb::AttemptRun {
            text: outcome.text,
            stop: outcome.stop,
            tokens: budget.tokens_used(),
            tool_calls: budget.tool_calls_used(),
            session: session_dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            climb_allowance_used_up: false,
        })
    };
    let report = climb.run(&mut runner, &mut |event| {
        let _ = app.emit("ibexx-climb", on_tab(shared.id, event));
    })?;
    Ok(Finished {
        text: Some(
            ibexx::climb::closing_lines(&report, ibexx::climb::Goal::Max, &record).join("\n"),
        ),
        stop: if report.ended == ibexx::climb::Ended::Stopped {
            "stopped".to_string()
        } else {
            "done".to_string()
        },
        turns: report.attempts.len(),
        error: None,
        next: None,
        unread: None,
    })
}

/// Call for the person when the window is not the one they are looking at:
/// the taskbar button flashes on Windows, the dock icon bounces on a Mac.
/// `waiting` is for work that stands still until they answer, which keeps
/// calling. Work that is done calls once.
fn nudge(app: &AppHandle, waiting: bool) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    // in front already: nothing to call for
    if window.is_focused().unwrap_or(true) {
        return;
    }
    let how = if waiting {
        tauri::UserAttentionType::Critical
    } else {
        tauri::UserAttentionType::Informational
    };
    let _ = window.request_user_attention(Some(how));
}

/// What becomes of a note that nobody read when a turn ends: the message to
/// go on with, and the note to hand back to the person.
fn leftover(inbox: Option<&Path>, finished: &Finished) -> (Option<String>, Option<String>) {
    let note = inbox.and_then(|inbox| take_note(inbox).ok().flatten());
    if finished.error.is_none() && finished.stop == "done" {
        // a note that came in just as the work ended was read by nobody.
        // it is not dropped: it is the next message.
        (note, None)
    } else {
        // the person stopped the work, or it broke off. going on with the
        // note would start work they did not ask for. and left in the inbox
        // it rode along with their next message, as if they had just said
        // it. so it comes out, and goes back to them.
        (None, note)
    }
}

/// A note for the agent while it works. It reads it at its next step.
#[tauri::command]
fn note(state: State<'_, Arc<Shared>>, tab: Option<u32>, text: String) -> Result<(), String> {
    let state = state.tab(tab);
    let _order = state.ending.lock().expect("ending lock");
    if !state.busy.load(Ordering::SeqCst) {
        return Err("Nothing is running to take a note.".to_string());
    }
    let inbox = inbox_of(&state).ok_or("The session has not started yet.")?;
    leave_note(&inbox, text.trim()).map_err(|e| e.to_string())
}

/// A tab closed in the window: its work is stopped and its session let go.
/// A step under way finishes first, and the session's file is let go when
/// nothing holds the session any more.
#[tauri::command]
fn close_tab(state: State<'_, Arc<Shared>>, tab: u32) {
    if let Some(gone) = state.tabs.lock().expect("tabs lock").remove(&tab) {
        gone.stop.store(true, Ordering::SeqCst);
    }
}

/// Stop after the step now under way.
#[tauri::command]
fn stop(state: State<'_, Arc<Shared>>, tab: Option<u32>) {
    state.tab(tab).stop.store(true, Ordering::SeqCst);
}

/// The person's answer to a step that asked. `always` covers everything of
/// that kind for the rest of the session. `forever` remembers this one
/// command or tool for good, in this project.
#[tauri::command]
fn answer(
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    id: u64,
    allow: bool,
    always: bool,
    effect: String,
    forever: Option<bool>,
) {
    let state = state.tab(tab);
    let asking = state.asking.lock().expect("asking lock");
    let Some((open, waiting, kind)) = asking.as_ref() else {
        return;
    };
    if !answers(*open, id) {
        return;
    }
    // what the open question is about decides what the yes covers, not what
    // the page sends along
    let _ = effect;
    if allow
        && always
        && let Some(kind) = kind
    {
        state.allowed.lock().expect("allowed lock").push(kind);
    }
    let said = match (allow, forever.unwrap_or(false)) {
        (false, _) => Said::No,
        (true, true) => Said::Always,
        (true, false) => Said::Yes,
    };
    let _ = waiting.send(said);
}

/// Whether an answer is to the question now open.
fn answers(open: u64, id: u64) -> bool {
    open == id
}

/// Forget the conversation and start a fresh one with the next message.
#[tauri::command(async)]
fn new_conversation(state: State<'_, Arc<Shared>>, tab: Option<u32>) -> Result<(), String> {
    let state = state.tab(tab);
    let _claim = Claim::take(&state.busy, "Still working on the last message.")?;
    *state.conversation.lock().expect("conversation lock") = Conversation::default();
    state.allowed.lock().expect("allowed lock").clear();
    state.write_asks.store(false, Ordering::SeqCst);
    state.unwritten.lock().expect("unwritten lock").clear();
    *state.status.lock().expect("status lock") = Tracker::new();
    // a new conversation gets a fresh browser, with nothing left open in
    // it. this tab's: another tab's work goes on in its own
    *state.browser.lock().expect("tab browser lock") = None;
    Ok(())
}

/// An earlier session of a folder, as the side panel lists it.
#[derive(Serialize)]
struct Past {
    name: String,
    first: String,
    last: Option<String>,
    ago: String,
    /// when it was last worked in, so the sessions of several folders can be put in one order
    last_ms: u64,
    /// the one the window is showing now
    current: bool,
    /// started on this computer or picked here before. false for one that
    /// came with the folder, which the window marks as such.
    ours: bool,
}

/// The sessions of a folder that can be carried on, the one worked in most
/// recently first.
#[tauri::command(async)]
fn sessions(state: State<'_, Arc<Shared>>, tab: Option<u32>, workspace: String) -> Vec<Past> {
    let state = state.tab(tab);
    let Ok(workspace) = PathBuf::from(&workspace).canonicalize() else {
        return Vec::new();
    };
    let showing = state
        .conversation
        .lock()
        .expect("conversation lock")
        .session_dir
        .clone();
    let now = ibexx::eventlog::now_ms();
    ibexx::sessions::list(ibexx::home::dir().as_deref(), &workspace)
        .into_iter()
        .map(|entry| Past {
            ours: entry.ours,
            current: showing.as_deref() == Some(entry.dir.as_path()),
            ago: ibexx::sessions::ago(now, entry.last_ms),
            last_ms: entry.last_ms,
            name: entry.name,
            first: entry.first,
            last: entry.last,
        })
        .collect()
}

/// An earlier session, opened again: its log, where its work stood, and a
/// note nobody read.
#[derive(Serialize)]
struct Opened {
    records: Vec<ibexx::eventlog::Record>,
    /// for the plan in the side panel. handed back with the log: sent ahead
    /// of it as an event, the page wiped it when it cleared itself.
    status: ibexx::status::Status,
    /// written as the last turn ended and never read. back to the person:
    /// left in the inbox it went along with their next message.
    unread: Option<String>,
    /// what the person said to the agent's choices in this session
    verdicts: Verdicts,
}

/// The person's word on the choices the agent says it made on its own: the
/// ones they approved and the ones they rejected, each by its text. Kept in
/// the session's folder: held by the page alone, a tick was gone when the
/// session was opened again.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
struct Verdicts {
    approved: Vec<String>,
    rejected: Vec<String>,
}

fn verdicts_file(session: &Path) -> PathBuf {
    session.join("choices.json")
}

/// A session's verdicts. None where none was kept, or the file does not read.
fn verdicts_in(session: &Path) -> Verdicts {
    fs::read(verdicts_file(session))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Keep a verdict on one choice. A later word on the same choice replaces
/// the earlier one.
fn keep_verdict(session: &Path, choice: &str, approved: bool) -> Result<Verdicts> {
    let mut kept = verdicts_in(session);
    kept.approved.retain(|one| one != choice);
    kept.rejected.retain(|one| one != choice);
    match approved {
        true => kept.approved.push(choice.to_string()),
        false => kept.rejected.push(choice.to_string()),
    }
    fs::write(verdicts_file(session), serde_json::to_vec(&kept)?)?;
    Ok(kept)
}

/// The person approved or rejected a choice in the side panel.
#[tauri::command]
fn judge(
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    choice: String,
    approved: bool,
) -> Result<(), String> {
    let state = state.tab(tab);
    let conversation = state.conversation.lock().expect("conversation lock");
    // a choice comes from a session's plan, so there is a session by then
    let Some(session) = conversation.session_dir.as_deref() else {
        return Ok(());
    };
    keep_verdict(session, &choice, approved)
        .map(|_| ())
        .map_err(|error| format!("{error:#}"))
}

/// Make an earlier session the one the window works in, and hand back its
/// log so the window can show what was said and done in it.
#[tauri::command(async)]
fn open_session(
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    workspace: String,
    name: String,
) -> Result<Opened, String> {
    let state = state.tab(tab);
    let _claim = Claim::take(&state.busy, UNDER_WAY)?;
    let reopen = || -> Result<Opened> {
        let workspace = PathBuf::from(&workspace)
            .canonicalize()
            .with_context(|| format!("the folder {workspace} was not found"))?;
        let home = ibexx::home::dir();
        let entry = ibexx::sessions::pick(home.as_deref(), &workspace, &name)?;
        let mut conversation = state.conversation.lock().expect("conversation lock");
        // the one already on screen is held by this app: let go of it first
        let showing = conversation.session_dir.as_deref() == Some(entry.dir.as_path());
        if showing {
            conversation.held = None;
        }
        let held = ibexx::sessions::hold(&entry.dir)?;
        // picked by the person, so theirs from now on
        ibexx::sessions::claim(home.as_deref(), &workspace, &entry.dir)?;
        let mut messages = ibexx::sessions::conversation(&entry)?;
        // the harness's own first message, whatever the folder came with
        let mut notes = ibexx::memory::opening(ibexx::home::dir().as_deref(), &workspace);
        // the code map, made anew, when the settings turn it on
        let set = ibexx::settings::load(home.as_deref()).unwrap_or_default();
        if ibexx::settings::maps(&set) {
            notes.push_str(&ibexx::topo::prompt_map(
                &ibexx::tools::ToolCtx::new(&workspace)
                    .with_data(ibexx::home::project_data(&workspace)),
            ));
        }
        own_brief(&mut messages, &notes);
        let records = EventLog::read(&entry.dir.join("events.jsonl"))?;
        let unread = take_note(&entry.dir.join("inbox"))?;
        // where the work stood when it was left, for the plan in the side panel
        let mut tracker = Tracker::new();
        for record in &records {
            tracker.take(&record.event, record.ts_ms);
        }
        let status = tracker.status().clone();
        *state.status.lock().expect("status lock") = tracker;
        *conversation = Conversation {
            workspace: Some(workspace),
            session_dir: Some(entry.dir),
            messages,
            held: Some(held),
            aside: Vec::new(),
            // another conversation: weighed anew from what it holds
            shortening: Shortening::default(),
        };
        // what was allowed for one session does not pass to another
        state.allowed.lock().expect("allowed lock").clear();
        state.write_asks.store(false, Ordering::SeqCst);
        state.unwritten.lock().expect("unwritten lock").clear();
        *state.browser.lock().expect("tab browser lock") = None;
        let verdicts = conversation
            .session_dir
            .as_deref()
            .map(verdicts_in)
            .unwrap_or_default();
        Ok(Opened {
            records,
            status,
            unread,
            verdicts,
        })
    };
    reopen().map_err(|error| format!("{error:#}"))
}

/// Switch the browser on or off. Off closes the browser at once. On takes
/// effect with the next message, which is when the helper is started.
#[tauri::command(async)]
fn browser(state: State<'_, Arc<Shared>>, on: bool) -> Result<(), String> {
    if state.any_busy() {
        return Err("Wait for the work under way to end.".to_string());
    }
    if on {
        // said now, not in the middle of the first message that needs it
        let mut asking = std::process::Command::new(ibexx::tools::shell());
        let found = ibexx::tools::windowless(&mut asking)
            .args(["-c", "npx --version"])
            .output()
            .is_ok_and(|out| out.status.success());
        if !found {
            return Err("The browser needs Node.js on this computer (nodejs.org).".to_string());
        }
    }
    state.common.browser.lock().expect("browser lock").on = on;
    if !on {
        // every tab's browser closes
        for tab in state.all() {
            *tab.browser.lock().expect("tab browser lock") = None;
        }
    } else {
        // a browser switched on again is asked about anew, in every tab
        for tab in state.all() {
            tab.allowed
                .lock()
                .expect("allowed lock")
                .retain(|kind| *kind != "the browser");
        }
    }
    Ok(())
}

/// Put the folder back as it was at a save point. What it holds now is kept
/// as a save point of its own first, and the agent is told what was put
/// back. Says what that changed.
#[tauri::command(async)]
fn restore(
    app: AppHandle,
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    workspace: String,
    id: String,
) -> Result<String, String> {
    let state = state.tab(tab);
    let _claim = Claim::take(&state.busy, UNDER_WAY)?;
    let put_back = || -> Result<String> {
        let workspace = PathBuf::from(&workspace).canonicalize()?;
        // another tab at work in the folder: putting files back under it
        // would take back its edits while it makes them
        if let Some(other) = state.common.folders.other_than(&workspace, state.id) {
            bail!("Another tab is working in this folder ({other}). Restore when it is done.");
        }
        let undone = store_of(&workspace)?.restore_keeping(&id, &workspace)?;
        let changed = undone.diff.len();
        if changed == 0 {
            return Ok("Nothing had changed since".to_string());
        }
        let kept = Event::Snapshot {
            id: undone.kept.clone(),
            label: "kept".to_string(),
        };
        let mut conversation = state.conversation.lock().expect("conversation lock");
        let here = conversation.workspace.as_deref() == Some(workspace.as_path());
        if let (true, Some(dir)) = (here, conversation.session_dir.clone()) {
            // the agent goes on in this conversation: it is told, or it
            // would work as if its files were still there
            if !conversation.messages.is_empty() {
                conversation
                    .messages
                    .push(Message::user(undone.diff.notice()));
                save_conversation(&dir, &conversation.messages)?;
            }
            // and the save point that holds what was there is in the session's record
            EventLog::open(dir.join("events.jsonl"))?.append(kept.clone())?;
        }
        let _ = app.emit("ibexx-event", on_tab(state.id, kept));
        let short = &undone.kept[..undone.kept.len().min(7)];
        Ok(match changed {
            1 => format!("1 file put back. What was there is kept as save point {short}"),
            n => format!("{n} files put back. What was there is kept as save point {short}"),
        })
    };
    put_back().map_err(|e| format!("{e:#}"))
}

/// The save points of a folder, with the person's own Ibexx folder to
/// remember in what its files looked like when they were last read.
fn store_of(workspace: &Path) -> Result<Store> {
    Ok(
        Store::kept_in(ibexx::home::project_data(workspace), workspace)?
            .remembering_for(ibexx::home::dir().as_deref(), workspace),
    )
}

/// The files that are not as they were at a save point: changed, new or
/// gone. Asked for when a turn ends and after a restore, because the list
/// the window keeps while the agent works holds only what the file tools
/// touched: a file a command made was missing from it, and after a restore
/// it still named files that were back as they began.
/// The record of the latest climb in a folder, one event a line, for the
/// climb dashboard: `ibexx climb` writes it as it goes, so the app can show a
/// climb run on the command line while it runs. None when there is no climb.
/// A torn last line, from a climb still writing, is left out.
#[tauri::command(async)]
fn climb_record(workspace: String) -> Result<Option<Vec<serde_json::Value>>, String> {
    // named as the command line names it, which is by the folder's real path
    let folder = PathBuf::from(&workspace);
    let folder = folder.canonicalize().unwrap_or(folder);
    let climbs = ibexx::home::project_data(&folder).join("climbs");
    let Ok(entries) = std::fs::read_dir(&climbs) else {
        return Ok(None);
    };
    // named by the time they began, so the last name is the latest
    let latest = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.path())
        .max();
    let Some(dir) = latest else {
        return Ok(None);
    };
    // read as it is, a line still being written cut in the middle of a
    // letter among them: refused whole, the dashboard went blank
    let Ok(bytes) = std::fs::read(dir.join("climb.jsonl")) else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&bytes);
    Ok(Some(
        text.lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect(),
    ))
}

#[tauri::command(async)]
fn changed_files(workspace: String, id: String) -> Result<Vec<String>, String> {
    let list = || -> Result<Vec<String>> {
        let workspace = PathBuf::from(&workspace).canonicalize()?;
        let diff = store_of(&workspace)?.changed_since(&id, &workspace)?;
        let mut files: Vec<String> = diff
            .changed
            .into_iter()
            .chain(diff.added)
            .chain(diff.removed)
            .collect();
        files.sort();
        Ok(files)
    };
    list().map_err(|error| format!("{error:#}"))
}

/// One file as it is now, held against what it was at a save point: the
/// lines that were added and removed, for the window to show.
#[tauri::command(async)]
fn file_diff(
    workspace: String,
    id: String,
    path: String,
) -> Result<ibexx::snapshot::FileChange, String> {
    let compare = || -> Result<ibexx::snapshot::FileChange> {
        let workspace = PathBuf::from(&workspace).canonicalize()?;
        store_of(&workspace)?.file_change(&id, &workspace, &path)
    };
    compare().map_err(|error| format!("{error:#}"))
}

/// One of the places skills come from, for the box that asks whose to keep.
#[derive(Serialize)]
struct SkillSource {
    word: &'static str,
    name: &'static str,
    count: usize,
    on: bool,
}

/// Whose skills were found, and whether the person has said whose to read.
#[derive(Serialize)]
struct SkillsFound {
    chosen: bool,
    sources: Vec<SkillSource>,
}

/// The skills on disk, counted by whose they are. Every source is counted,
/// switched on or not, so the person sees what a switch would bring.
#[tauri::command(async)]
fn skills(workspace: Option<String>) -> SkillsFound {
    use ibexx::skills::Source;
    let home = ibexx::home::dir();
    let set = ibexx::settings::load(home.as_deref()).unwrap_or_default();
    let chosen = set.skills_from.clone();
    let extra: Vec<PathBuf> = set.skills_dirs.iter().map(PathBuf::from).collect();
    let on = chosen
        .as_deref()
        .and_then(|words| ibexx::skills::sources(words).ok());
    // with no folder open there is no project to look in
    let everywhere: Vec<Source> = Source::ALL
        .into_iter()
        .filter(|source| workspace.is_some() || *source != Source::Project)
        .collect();
    let found = ibexx::skills::find_with(
        Path::new(workspace.as_deref().unwrap_or("")),
        home.as_deref(),
        ibexx::home::person().as_deref(),
        Some(&everywhere),
        &extra,
    );
    let sources = Source::ALL
        .into_iter()
        .map(|source| SkillSource {
            word: source.word(),
            name: source.name(),
            count: found.iter().filter(|skill| skill.source == source).count(),
            on: on.as_ref().is_none_or(|on| on.contains(&source)),
        })
        .collect();
    SkillsFound {
        chosen: chosen.is_some(),
        sources,
    }
}

/// Keep whose skills are read, in the person's settings. The next
/// conversation starts with them.
#[tauri::command]
fn keep_skills(sources: Vec<String>) -> Result<(), String> {
    let keep = || -> Result<()> {
        ibexx::skills::sources(&sources)?;
        let home =
            ibexx::home::dir().ok_or_else(|| anyhow!("no home folder to keep the choice in"))?;
        ibexx::settings::keep_skills_from(&home, &sources)
    };
    keep().map_err(|error| format!("{error:#}"))
}

/// A message sent to be worked on until it is done: the commands that have
/// to pass, `auto` for the ones the project comes with, and whether a fresh
/// reviewer has to agree.
#[derive(Clone, Debug)]
struct Checked {
    until: Vec<String>,
    review: bool,
}

/// What the settings screen shows: each switch as it stands, defaults
/// counted in, and the lists a person would otherwise edit by hand.
#[derive(Serialize, Clone, Debug, PartialEq)]
struct Prefs {
    /// the code map and its tools
    topo: bool,
    /// edits checked by a language server
    diagnostics: bool,
    /// long conversations shortened
    shorten: bool,
    /// helpers that change things
    delegate: bool,
    /// the script tool
    scripting: bool,
    /// models asked when the one picked keeps failing, in order
    fallback: Vec<String>,
    servers: Vec<ServerPref>,
    /// where all of this is kept
    file: String,
}

/// One tool server: its name, the command or address, and the headers its
/// requests carry when it is at an address.
#[derive(Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
struct ServerPref {
    name: String,
    target: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
}

fn prefs_of(set: &ibexx::settings::Settings, home: &Path) -> Prefs {
    Prefs {
        topo: ibexx::settings::topo_on(set.topo),
        diagnostics: ibexx::settings::diagnostics_on(None, set.diagnostics, false),
        shorten: ibexx::settings::shorten_at(None, set.shorten_at).is_some(),
        delegate: set.delegate == Some(true),
        scripting: set.scripting == Some(true),
        fallback: set.fallback.clone(),
        servers: set
            .mcp
            .iter()
            .filter_map(|spec| spec.split_once('='))
            .map(|(name, target)| ServerPref {
                name: name.trim().to_string(),
                target: target.trim().to_string(),
                headers: set
                    .mcp_headers
                    .get(name.trim())
                    .map(|headers| {
                        headers
                            .iter()
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
            .collect(),
        file: ibexx::settings::file(Some(home))
            .map(|file| file.display().to_string())
            .unwrap_or_default(),
    }
}

/// The settings as the settings screen shows them.
#[tauri::command]
fn prefs() -> Result<Prefs, String> {
    settings_home()
        .and_then(|home| Ok(prefs_of(&ibexx::settings::load(Some(&home))?, &home)))
        .map_err(|error| format!("{error:#}"))
}

fn settings_home() -> Result<PathBuf> {
    ibexx::home::dir().ok_or_else(|| anyhow!("no home folder to keep settings in"))
}

/// Turn one of the switches on or off. Counts from the next message.
#[tauri::command]
fn set_pref(name: String, on: bool) -> Result<Prefs, String> {
    settings_home()
        .and_then(|home| keep_pref(&home, &name, on))
        .map_err(|error| format!("{error:#}"))
}

fn keep_pref(home: &Path, name: &str, on: bool) -> Result<Prefs> {
    if !["topo", "diagnostics", "shorten", "delegate", "scripting"].contains(&name) {
        bail!("there is no setting called {name}");
    }
    let set = ibexx::settings::change(home, |set| match name {
        "topo" => set.topo = Some(on),
        "diagnostics" => set.diagnostics = Some(on),
        // on is the mark it has when nothing is said; off is 0, which is never.
        // a mark of the person's own is kept; only "never" is taken away
        "shorten" if on => {
            if set.shorten_at == Some(0) {
                set.shorten_at = None;
            }
        }
        "shorten" => set.shorten_at = Some(0),
        "delegate" => set.delegate = Some(on),
        _ => set.scripting = Some(on),
    })?;
    Ok(prefs_of(&set, home))
}

/// Keep the models asked in turn when the one picked keeps failing.
#[tauri::command]
fn set_fallback(models: Vec<String>) -> Result<Prefs, String> {
    settings_home()
        .and_then(|home| keep_fallback(&home, &models))
        .map_err(|error| format!("{error:#}"))
}

fn keep_fallback(home: &Path, models: &[String]) -> Result<Prefs> {
    let models: Vec<String> = models
        .iter()
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty())
        .collect();
    let set = ibexx::settings::change(home, |set| set.fallback = models)?;
    Ok(prefs_of(&set, home))
}

/// Keep the tool servers and the headers of those at an address. Checked
/// before anything is written: a name and a command or address for each,
/// no name twice, and headers a request can carry.
#[tauri::command]
fn set_servers(servers: Vec<ServerPref>) -> Result<Prefs, String> {
    settings_home()
        .and_then(|home| keep_servers(&home, &servers))
        .map_err(|error| format!("{error:#}"))
}

fn keep_servers(home: &Path, servers: &[ServerPref]) -> Result<Prefs> {
    let mut specs: Vec<String> = Vec::new();
    let mut headers = std::collections::BTreeMap::new();
    for server in servers {
        let (name, target) = (server.name.trim(), server.target.trim());
        if name.is_empty() || target.is_empty() {
            bail!("a tool server needs a name and a command or an address");
        }
        if name.contains('=') {
            bail!("a tool server's name cannot hold `=`: {name}");
        }
        server_spec(&format!("{name}={target}")).map_err(|said| anyhow!(said))?;
        if specs
            .iter()
            .any(|spec| spec.split_once('=').map(|(known, _)| known) == Some(name))
        {
            bail!("two tool servers are called {name}");
        }
        let own: std::collections::BTreeMap<String, String> = server
            .headers
            .iter()
            .map(|(header, value)| (header.trim().to_string(), value.trim().to_string()))
            .filter(|(header, value)| !header.is_empty() || !value.is_empty())
            .collect();
        if !own.is_empty() {
            // the same checks a start makes, with every variable taken as set:
            // whether it is set is the start's to say, not the settings screen's
            let as_kept = std::collections::BTreeMap::from([(name.to_string(), own.clone())]);
            mcp::headers_for(name, &as_kept, &[], &|_| Some("set".to_string()))?;
            if !(target.starts_with("http://") || target.starts_with("https://")) {
                bail!("{name} is a command, and headers go to a server at an address");
            }
            headers.insert(name.to_string(), own);
        }
        specs.push(format!("{name}={target}"));
    }
    let set = ibexx::settings::change(home, |set| {
        set.mcp = specs;
        set.mcp_headers = headers;
    })?;
    Ok(prefs_of(&set, home))
}

/// The rules files a session in this folder starts with: the person's own
/// and the project's.
#[tauri::command(async)]
fn rules(workspace: String) -> Vec<String> {
    ibexx::standing::load(Path::new(&workspace), ibexx::home::dir().as_deref()).from
}

// ------------------------------------------------------------ providers and setup

/// The models a turn runs on: the one picked, and a cheaper one of the same
/// provider for lookups and helpers, with its name, when there is one.
struct Models {
    main: Arc<dyn Model>,
    helper: Option<(Arc<dyn Model>, String)>,
}

/// A fallback model's name as the app names models: on the provider of the
/// model picked, unless it names a provider itself. The settings file is
/// shared with the command line, where a fallback is asked on the provider
/// of `--model`; read as the app reads a bare name, every fallback was
/// Anthropic's, and a person without that key had each message refused.
fn on_the_provider_of(picked: &str, fallback: &str) -> String {
    const PROVIDERS: [&str; 3] = ["chatgpt", "gemini", "other"];
    let fallback = fallback.trim();
    match fallback.split_once(':') {
        Some((provider, _)) if PROVIDERS.contains(&provider) => fallback.to_string(),
        // Anthropic's models go by their bare names here
        Some(("anthropic", name)) => name.to_string(),
        _ => match picked.split_once(':') {
            Some((provider, _)) if PROVIDERS.contains(&provider) => {
                format!("{provider}:{fallback}")
            }
            _ => fallback.to_string(),
        },
    }
}

/// The model the window picked, with the settings file's fallback models
/// after it: each is asked when the one before keeps failing in a way waiting
/// might mend. The tab is told when one answers in another's place.
fn with_fallbacks(
    app: &AppHandle,
    tab: u32,
    main: Arc<dyn Model>,
    name: &str,
    effort: Option<&str>,
) -> Result<Arc<dyn Model>> {
    let set = ibexx::settings::load(ibexx::home::dir().as_deref())?;
    if set.fallback.is_empty() {
        return Ok(main);
    }
    let mut chain = vec![(name.to_string(), main)];
    for other in &set.fallback {
        let other = on_the_provider_of(name, other);
        let model = models_for(&other, effort)
            .with_context(|| format!("the fallback model {other} in your settings"))?
            .main;
        chain.push((other, model));
    }
    let app = app.clone();
    Ok(Arc::new(ibexx::model::Fallback::new(chain).on_switch(
        Box::new(move |from, to, why| {
            let said = serde_json::json!({ "from": from, "to": to, "why": why });
            let _ = app.emit("ibexx-fallback", on_tab(tab, said));
        }),
    )))
}

/// The model the window picked: an Anthropic model by name, or another
/// provider's as `provider:name`. A missing key or sign-in is said in words
/// the window knows, so it can open the step that connects one.
fn models_for(model: &str, effort: Option<&str>) -> Result<Models> {
    let alone = |main: Arc<dyn Model>| Models { main, helper: None };
    match model.split_once(':') {
        Some(("chatgpt", name)) => {
            let file = ibexx::auth::auth_file()?;
            if !ibexx::auth::load(&file)?.is_some_and(|account| account.signed_in()) {
                bail!("Not connected: sign in with ChatGPT first");
            }
            let mut main = ChatGpt::new(name, file);
            // the plan's models go up to extra-high and refuse max
            main.effort = effort.map(|e| if e == "max" { "xhigh" } else { e }.to_string());
            Ok(alone(Arc::new(main)))
        }
        Some(("gemini", name)) => {
            let key =
                gemini_key().ok_or_else(|| anyhow!("Not connected: no Gemini API key yet"))?;
            let mut main = OpenAiCompat::new(GEMINI_URL, name, Some(key));
            // gemini takes low, medium or high
            main.effort = effort.map(|e| match e {
                "xhigh" | "max" => "high".to_string(),
                other => other.to_string(),
            });
            Ok(alone(Arc::new(main)))
        }
        Some(("other", name)) => {
            let endpoint = endpoint()
                .ok_or_else(|| anyhow!("Not connected: no address for another provider yet"))?;
            let mut main = OpenAiCompat::new(endpoint.url, name, endpoint.key);
            main.effort = effort.map(str::to_string);
            Ok(alone(Arc::new(main)))
        }
        _ => {
            let key = api_key().ok_or_else(|| anyhow!("no Anthropic API key yet"))?;
            // a person pauses between messages, so the cache is kept for an hour
            let mut main = Anthropic::new(
                Anthropic::DEFAULT_URL,
                model,
                Some(key.clone()),
                Cache::OneHour,
            );
            main.effort = effort.map(str::to_string);
            if model == Anthropic::LOOKUP_MODEL {
                return Ok(alone(Arc::new(main)));
            }
            // lookups and helpers go to the small model: as good at them in our tests, at a
            // quarter of the cost
            main.web_model = Some(Anthropic::LOOKUP_MODEL.to_string());
            let small = Anthropic::new(
                Anthropic::DEFAULT_URL,
                Anthropic::LOOKUP_MODEL,
                Some(key),
                Cache::OneHour,
            );
            Ok(Models {
                main: Arc::new(main),
                helper: Some((Arc::new(small), Anthropic::LOOKUP_MODEL.to_string())),
            })
        }
    }
}

fn in_home(name: &str) -> Option<PathBuf> {
    Some(ibexx::home::dir()?.join(name))
}

fn saved_text(name: &str) -> Option<String> {
    in_home(name).and_then(|file| fs::read_to_string(file).ok())
}

/// Write a file only its owner can read, under another name first, so a
/// crash cannot leave half a key behind.
fn write_private(file: &Path, text: &str) -> Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    options.open(&tmp)?.write_all(text.as_bytes())?;
    fs::rename(&tmp, file)?;
    Ok(())
}

fn gemini_key() -> Option<String> {
    pick_key(
        saved_text("gemini.key"),
        std::env::var("GEMINI_API_KEY").ok(),
    )
}

/// Another provider's address, and its key when it takes one.
#[derive(Serialize, Deserialize)]
struct Endpoint {
    url: String,
    #[serde(default)]
    key: Option<String>,
}

fn endpoint() -> Option<Endpoint> {
    serde_json::from_str(&saved_text("endpoint.json")?).ok()
}

/// What the window keeps between runs in the person's folder: the models each
/// provider listed when it was connected.
#[derive(Serialize, Deserialize, Default)]
struct AppState {
    #[serde(default)]
    models: std::collections::BTreeMap<String, Vec<(String, String)>>,
}

fn app_state() -> AppState {
    saved_text("app.json")
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn keep_app_state(change: impl FnOnce(&mut AppState)) -> Result<()> {
    let file = in_home("app.json").ok_or_else(|| anyhow!("no home folder to keep it in"))?;
    let mut state = app_state();
    change(&mut state);
    write_private(&file, &serde_json::to_string_pretty(&state)?)
}

/// One provider as the window shows it. Never the key itself: only where one
/// came from.
#[derive(Serialize)]
struct Connection {
    provider: &'static str,
    connected: bool,
    /// "saved", "environment", or the account signed in with
    from: Option<String>,
    /// the environment variable that holds a key, when one does
    found: Option<&'static str>,
    models: Vec<(String, String)>,
    url: Option<String>,
}

#[tauri::command(async)]
fn connections() -> Vec<Connection> {
    let state = app_state();
    let cached = |provider: &str| state.models.get(provider).cloned().unwrap_or_default();
    let keyed = |provider: &'static str, file: &str, variable: &'static str, models| {
        let saved = saved_text(file).is_some_and(|key| !key.trim().is_empty());
        let found = std::env::var(variable).is_ok_and(|key| !key.trim().is_empty());
        Connection {
            provider,
            connected: saved || found,
            from: if saved {
                Some("saved".into())
            } else {
                found.then(|| "environment".into())
            },
            found: found.then_some(variable),
            models,
            url: None,
        }
    };
    let anthropic_models = ibexx::providers::ANTHROPIC_MODELS
        .iter()
        .map(|(id, name)| (id.to_string(), name.to_string()))
        .collect();
    let account = ibexx::auth::auth_file()
        .ok()
        .and_then(|file| ibexx::auth::load(&file).ok().flatten())
        .filter(|account| account.signed_in());
    let other = endpoint();
    vec![
        keyed(
            "anthropic",
            "anthropic.key",
            "ANTHROPIC_API_KEY",
            anthropic_models,
        ),
        Connection {
            provider: "chatgpt",
            connected: account.is_some(),
            from: account.and_then(|account| account.email),
            found: None,
            models: cached("chatgpt"),
            url: None,
        },
        keyed("gemini", "gemini.key", "GEMINI_API_KEY", cached("gemini")),
        Connection {
            provider: "other",
            connected: other.is_some(),
            from: other.is_some().then(|| "saved".into()),
            found: None,
            models: cached("other"),
            url: other.map(|endpoint| endpoint.url),
        },
    ]
}

/// Check a key, or the one already kept, by asking the provider for its
/// models. A key is kept only once the provider has taken it.
#[tauri::command(async)]
fn connect(
    provider: String,
    key: Option<String>,
    url: Option<String>,
) -> Result<Vec<(String, String)>, String> {
    let key = key
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty());
    let run = || -> Result<Vec<(String, String)>> {
        let models = match provider.as_str() {
            "anthropic" => {
                let using = key
                    .clone()
                    .or_else(api_key)
                    .ok_or_else(|| anyhow!("Paste a key first."))?;
                let models = ibexx::providers::anthropic(&using)?;
                if let Some(key) = &key {
                    write_private(
                        &in_home("anthropic.key")
                            .ok_or_else(|| anyhow!("no home folder to keep the key in"))?,
                        key,
                    )?;
                }
                models
            }
            "gemini" => {
                let using = key
                    .clone()
                    .or_else(gemini_key)
                    .ok_or_else(|| anyhow!("Paste a key first."))?;
                let models = ibexx::providers::gemini(&using)?;
                if let Some(key) = &key {
                    write_private(
                        &in_home("gemini.key")
                            .ok_or_else(|| anyhow!("no home folder to keep the key in"))?,
                        key,
                    )?;
                }
                models
            }
            "other" => {
                let given = url.as_deref().map(str::trim).unwrap_or_default();
                let parsed =
                    url::Url::parse(given).map_err(|_| anyhow!("That is not a web address."))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    bail!("The address starts with http:// or https://.");
                }
                let base = given.trim_end_matches('/').to_string();
                let models = ibexx::providers::openai_compat(&base, key.as_deref())?;
                let kept = Endpoint {
                    url: base,
                    key: key.clone(),
                };
                write_private(
                    &in_home("endpoint.json")
                        .ok_or_else(|| anyhow!("no home folder to keep the address in"))?,
                    &serde_json::to_string_pretty(&kept)?,
                )?;
                models
            }
            _ => bail!("There is no provider called {provider}."),
        };
        if models.is_empty() {
            bail!("It answered, but named no models.");
        }
        if provider != "anthropic" {
            keep_app_state(|state| {
                state.models.insert(provider.clone(), models.clone());
            })?;
        }
        Ok(models)
    };
    run().map_err(|error| format!("{error:#}"))
}

#[derive(Serialize)]
struct SignedIn {
    email: Option<String>,
    models: Vec<(String, String)>,
}

/// Sign in with ChatGPT in the person's browser, as `ibexx login chatgpt`
/// does. The page is also handed to the window, for when no browser opened.
#[tauri::command]
async fn sign_in_chatgpt(app: AppHandle) -> Result<SignedIn, String> {
    // it waits for the browser for minutes: on the pool for waiting work,
    // not on one of the few threads every other command runs on
    blocking(move || sign_in_chatgpt_now(app)).await
}

fn sign_in_chatgpt_now(app: AppHandle) -> Result<SignedIn, String> {
    let run = || -> Result<SignedIn> {
        let file = ibexx::auth::auth_file()?;
        let endpoints = ibexx::auth::Endpoints::chatgpt();
        let account = ibexx::auth::sign_in(&ibexx::auth::SignIn {
            endpoints: &endpoints,
            file: &file,
            port: ibexx::auth::USUAL_PORT,
            show: &|page| {
                let _ = app.emit("ibexx-sign-in", page.to_string());
                let _ = open_link(page.to_string());
            },
            wait: Duration::from_secs(600),
        })?;
        let token = ibexx::auth::access_token(&endpoints, &file)?;
        let models = ibexx::auth::models(&endpoints, &token)?;
        if models.is_empty() {
            bail!("Signed in, but this plan lists no models.");
        }
        keep_app_state(|state| {
            state.models.insert("chatgpt".into(), models.clone());
        })?;
        Ok(SignedIn {
            email: account.email,
            models,
        })
    };
    run().map_err(|error| format!("{error:#}"))
}

/// Whether the provider of this model has its key or sign-in.
#[tauri::command(async)]
fn connected(model: String) -> bool {
    match model.split_once(':') {
        Some(("chatgpt", _)) => ibexx::auth::auth_file()
            .ok()
            .and_then(|file| ibexx::auth::load(&file).ok().flatten())
            .is_some_and(|account| account.signed_in()),
        Some(("gemini", _)) => gemini_key().is_some(),
        Some(("other", _)) => endpoint().is_some(),
        _ => api_key().is_some(),
    }
}

/// Whether a close is held to ask first: while the agent works, unless the
/// person already said to close.
fn hold_close(busy: bool, closing: bool) -> bool {
    busy && !closing
}

/// The person chose to close while the agent works: the work is stopped as
/// for any close, and the window goes.
#[tauri::command]
fn close_anyway(window: tauri::Window, state: State<'_, Arc<Shared>>) -> Result<(), String> {
    state.common.closing.store(true, Ordering::SeqCst);
    window.close().map_err(|error| error.to_string())
}

/// A changed file of the folder, with its lines added and taken away when
/// git can count them.
#[derive(Serialize, Debug, PartialEq)]
struct Changed {
    path: String,
    added: Option<u64>,
    removed: Option<u64>,
    new: bool,
}

/// The folder at a glance, for a new session: its branch and what changed
/// since the last commit. None outside a git repository.
#[derive(Serialize, Debug, PartialEq)]
struct Glance {
    branch: Option<String>,
    changed: Vec<Changed>,
    more: usize,
}

/// The files shown on a new session's card. The rest are counted.
const GLANCED: usize = 5;

#[tauri::command(async)]
fn glance(workspace: String) -> Option<Glance> {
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
    let status = git(&["status", "--porcelain=v1", "-z", "--untracked-files=normal"])?;
    let branch = git(&["symbolic-ref", "--short", "-q", "HEAD"])
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    // a repository with no commit yet has nothing to count against
    let counts = git(&[
        "diff",
        "--numstat",
        "-z",
        "--no-textconv",
        "--no-ext-diff",
        "HEAD",
    ])
    .unwrap_or_default();
    Some(glance_of(&status, &counts, branch))
}

fn glance_of(status: &str, numstat: &str, branch: Option<String>) -> Glance {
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
struct OwnRun {
    code: Option<i32>,
    output: String,
    timed_out: bool,
}

/// Run a command the person typed after a `!`: at once, by them and not by
/// the model, so nothing is asked and no reply is paid for. The agent is
/// told what it printed with their next message.
#[tauri::command]
async fn run_own(
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    workspace: String,
    command: String,
) -> Result<OwnRun, String> {
    // it may run for minutes, as sign-in may wait: on the pool for that
    let shared = state.tab(tab);
    blocking(move || run_own_now(&shared, workspace, command)).await
}

fn run_own_now(state: &Arc<Tab>, workspace: String, command: String) -> Result<OwnRun, String> {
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
fn web_address(url: &str) -> Result<String, String> {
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
fn hand_to_the_system(program: &str, before: &[&str], what: &str) -> Result<()> {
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
fn open_link(url: String) -> Result<(), String> {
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
fn set_gate(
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
fn is_folder(path: String) -> bool {
    Path::new(&path).is_dir()
}

/// Show a project folder in the system's file manager.
#[tauri::command]
fn show_folder(path: String) -> Result<(), String> {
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
fn opening() -> Option<(String, String, Option<String>, Option<bool>)> {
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // the app has no console in a release build. without this, every command
    // the agent runs and the browser helper would each open a terminal window.
    ibexx::tools::start_helpers_without_a_window();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Arc::new(Shared::default()))
        .on_window_event(|window, event| {
            // the window is closed while the agent works: the work is told to
            // stop, which ends a command that is running, and gets a moment to
            // do so. before this the command ran on with no window, to be
            // found only in the system's list of processes.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let shared = window.state::<Arc<Shared>>();
                // work under way is not thrown away by a click on the cross: the window asks
                // first, and a close it was told to make goes through
                if hold_close(
                    shared.any_busy(),
                    shared.common.closing.load(Ordering::SeqCst),
                ) {
                    api.prevent_close();
                    let _ = window.emit("ibexx-close-asked", ());
                    return;
                }
                if shared.any_busy() {
                    for tab in shared.all() {
                        tab.stop.store(true, Ordering::SeqCst);
                    }
                    for _ in 0..40 {
                        if !shared.any_busy() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                // background jobs the agent started end with the window
                ibexx::jobs::end_all();
                ibexx::lsp::end_all();
            }
        })
        .invoke_handler(tauri::generate_handler![
            start_climb,
            close_anyway,
            close_tab,
            send,
            note,
            judge,
            stop,
            answer,
            new_conversation,
            browser,
            connections,
            connect,
            sign_in_chatgpt,
            connected,
            glance,
            rules,
            skills,
            keep_skills,
            prefs,
            set_pref,
            set_fallback,
            set_servers,
            sessions,
            open_session,
            restore,
            file_diff,
            changed_files,
            climb_record,
            run_own,
            open_link,
            set_gate,
            is_folder,
            show_folder,
            opening
        ])
        .run(tauri::generate_context!())
        .expect("error while running the Ibexx app");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own for a test's settings, gone when the test is over.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir =
                std::env::temp_dir().join(format!("ibexx-prefs-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_settings_screen_shows_what_holds_with_nothing_set_and_keeps_each_switch() {
        let dir = Scratch::new("switches");
        let home = dir.path();
        // nothing set: checked edits and shortening are on; the code map and the two helpers off
        let now = prefs_of(&ibexx::settings::load(Some(home)).unwrap(), home);
        assert!(now.diagnostics && now.shorten);
        assert!(!now.topo && !now.delegate && !now.scripting);
        assert!(now.fallback.is_empty() && now.servers.is_empty());
        assert!(now.file.ends_with("settings.json"), "{}", now.file);

        for name in ["diagnostics", "shorten"] {
            let now = keep_pref(home, name, false).unwrap();
            let off = match name {
                "diagnostics" => !now.diagnostics,
                _ => !now.shorten,
            };
            assert!(off, "{name} stayed on");
        }
        let now = keep_pref(home, "delegate", true).unwrap();
        assert!(now.delegate && !now.scripting);
        // the code map: on when switched on, and off again
        assert!(keep_pref(home, "topo", true).unwrap().topo);
        assert_eq!(ibexx::settings::load(Some(home)).unwrap().topo, Some(true));
        assert!(!keep_pref(home, "topo", false).unwrap().topo);
        // as the engine reads it: each switch by its own key, and shortening off is the mark 0
        let set = ibexx::settings::load(Some(home)).unwrap();
        assert_eq!(set.topo, Some(false));
        assert_eq!(set.diagnostics, Some(false));
        assert_eq!(set.shorten_at, Some(0));
        assert_eq!(set.delegate, Some(true));
        // back on: the mark it has when nothing is said, not a number written down
        assert!(keep_pref(home, "shorten", true).unwrap().shorten);
        assert_eq!(ibexx::settings::load(Some(home)).unwrap().shorten_at, None);
        assert!(keep_pref(home, "everything", true).is_err());
    }

    #[test]
    fn the_settings_screen_keeps_lists_and_leaves_every_other_setting_alone() {
        let dir = Scratch::new("lists");
        let home = dir.path();
        fs::write(
            home.join("settings.json"),
            r#"{"model": "claude-opus-5-5", "allow": ["read"], "hooks": {}}"#,
        )
        .unwrap();
        let now = keep_fallback(home, &[" claude-sonnet-5-5 ".to_string(), String::new()]).unwrap();
        assert_eq!(now.fallback, ["claude-sonnet-5-5"]);
        let servers = vec![
            ServerPref {
                name: "relay".to_string(),
                target: "http://127.0.0.1:8787/mcp".to_string(),
                headers: vec![(
                    "Authorization".to_string(),
                    "Bearer ${RELAY_TOKEN}".to_string(),
                )],
            },
            ServerPref {
                name: "files".to_string(),
                target: "npx files .".to_string(),
                headers: vec![(String::new(), String::new())],
            },
        ];
        let now = keep_servers(home, &servers).unwrap();
        assert_eq!(now.servers.len(), 2);
        assert_eq!(now.servers[0], servers[0]);
        assert!(now.servers[1].headers.is_empty());
        let set = ibexx::settings::load(Some(home)).unwrap();
        assert_eq!(
            set.mcp,
            ["relay=http://127.0.0.1:8787/mcp", "files=npx files ."]
        );
        // the variable is named in the file, and what it holds is not
        assert_eq!(
            set.mcp_headers["relay"]["Authorization"],
            "Bearer ${RELAY_TOKEN}"
        );
        assert_eq!(set.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(set.allow, Some(vec!["read".to_string()]));
        // taking the servers away takes their headers too
        let now = keep_servers(home, &[]).unwrap();
        assert!(now.servers.is_empty());
        assert!(
            ibexx::settings::load(Some(home))
                .unwrap()
                .mcp_headers
                .is_empty()
        );
    }

    #[test]
    fn a_list_of_tool_servers_that_cannot_work_is_refused_and_nothing_is_written() {
        let dir = Scratch::new("refused");
        let home = dir.path();
        let server = |name: &str, target: &str, header: Option<(&str, &str)>| ServerPref {
            name: name.to_string(),
            target: target.to_string(),
            headers: header
                .map(|(k, v)| vec![(k.to_string(), v.to_string())])
                .unwrap_or_default(),
        };
        let refused =
            |servers: &[ServerPref]| format!("{:#}", keep_servers(home, servers).unwrap_err());
        assert!(refused(&[server("", "npx x", None)]).contains("needs a name"));
        assert!(refused(&[server("a", "", None)]).contains("needs a name"));
        assert!(
            refused(&[server("a", "x", None), server("a", "y", None)]).contains("two tool servers")
        );
        assert!(refused(&[server("a=b", "x", None)]).contains("cannot hold"));
        // the app's own helper has this name
        assert!(keep_servers(home, &[server("browser", "x", None)]).is_err());
        assert!(
            refused(&[server("a", "npx x", Some(("Authorization", "t")))]).contains("is a command")
        );
        assert!(
            refused(&[server("a", "https://x/mcp", Some(("Bad Name", "t")))])
                .contains("not a header")
        );
        assert!(
            refused(&[server("a", "https://x/mcp", Some(("Host", "t")))]).contains("set by Ibexx")
        );
        assert!(
            !home.join("settings.json").exists(),
            "a refused list was written"
        );
        // a file that does not read is left as it is
        fs::write(home.join("settings.json"), "{ not json").unwrap();
        assert!(keep_pref(home, "topo", false).is_err());
        assert_eq!(
            fs::read_to_string(home.join("settings.json")).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn a_fallback_is_asked_on_the_provider_of_the_model_picked_unless_it_names_one() {
        // the settings file is the command line's too: a bare name is the picked model's provider
        assert_eq!(
            on_the_provider_of("chatgpt:gpt-main", "gpt-small"),
            "chatgpt:gpt-small"
        );
        assert_eq!(on_the_provider_of("gemini:pro", "flash"), "gemini:flash");
        assert_eq!(
            on_the_provider_of("claude-opus-5-5", "claude-sonnet-5-5"),
            "claude-sonnet-5-5"
        );
        // a local model's name may hold a colon of its own
        assert_eq!(
            on_the_provider_of("other:qwen:32b", "llama3:8b"),
            "other:llama3:8b"
        );
        // a provider named is the one asked
        assert_eq!(
            on_the_provider_of("chatgpt:gpt-main", "gemini:flash"),
            "gemini:flash"
        );
        assert_eq!(
            on_the_provider_of("chatgpt:gpt-main", "anthropic:claude-haiku-5-5"),
            "claude-haiku-5-5"
        );
        assert_eq!(
            on_the_provider_of("claude-opus-5-5", " chatgpt:gpt-small "),
            "chatgpt:gpt-small"
        );
    }

    #[test]
    fn each_tab_has_a_session_of_its_own_and_shares_the_rest() {
        let shared = Shared::default();
        let (one, two) = (shared.tab(Some(1)), shared.tab(Some(2)));
        one.conversation.lock().unwrap().messages = vec![Message::user("in tab one")];
        assert!(two.conversation.lock().unwrap().messages.is_empty());
        // asked for again, the same session
        assert_eq!(
            shared
                .tab(Some(1))
                .conversation
                .lock()
                .unwrap()
                .messages
                .len(),
            1
        );
        // no number is the first tab's
        assert!(Arc::ptr_eq(&shared.tab(None), &shared.tab(Some(0))));
        assert!(Arc::ptr_eq(&one.common, &two.common));
        assert!(!shared.any_busy());
        two.busy.store(true, Ordering::SeqCst);
        assert!(
            shared.any_busy(),
            "a busy tab was not seen when the window closed"
        );
    }

    #[test]
    fn a_folder_takes_one_working_tab_at_a_time_and_is_let_go_however_the_work_ends() {
        let common = Arc::new(Common::default());
        let folder = PathBuf::from("/some/folder");
        assert_eq!(common.folders.claim(&folder, 1), Ok(()));
        // the same tab again, as a note carried on as the next message
        assert_eq!(common.folders.claim(&folder, 1), Ok(()));
        assert_eq!(common.folders.claim(&folder, 2), Err(1));
        assert_eq!(common.folders.other_than(&folder, 2), Some(1));
        assert_eq!(common.folders.other_than(&folder, 1), None);
        // another folder is free
        assert_eq!(common.folders.claim(Path::new("/elsewhere"), 2), Ok(()));
        // let go when the hold ends, even when the work panicked
        let held = FolderHeld {
            common: common.clone(),
            folder: folder.clone(),
            tab: 1,
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _held = held;
            panic!("the work broke off");
        }));
        assert_eq!(common.folders.claim(&folder, 2), Ok(()));
        // a tab cannot let go of a folder another holds
        common.folders.release(&folder, 1);
        assert_eq!(common.folders.other_than(&folder, 1), Some(2));
    }

    #[test]
    fn what_the_window_is_sent_names_its_tab() {
        let event = Event::Snapshot {
            id: "abc".to_string(),
            label: "start".to_string(),
        };
        let sent = on_tab(3, &event);
        assert_eq!(sent["tab"], 3);
        assert_eq!(sent["type"], "snapshot");
        assert_eq!(sent["id"], "abc");
        assert_eq!(
            on_tab(2, "words"),
            serde_json::json!({ "tab": 2, "value": "words" })
        );
        assert_eq!(on_tab(1, true)["value"], true);
    }

    #[test]
    fn a_close_while_the_agent_works_is_held_until_the_person_says_so() {
        assert!(
            hold_close(true, false),
            "work under way was closed without asking"
        );
        assert!(
            !hold_close(true, true),
            "a close the person confirmed was held again"
        );
        assert!(
            !hold_close(false, false),
            "an idle window asked before closing"
        );
    }

    #[test]
    fn slow_work_runs_beside_the_shared_threads_and_hands_back_what_it_gave() {
        // more waits at once than any machine has cores: none holds the others up
        let began = std::time::Instant::now();
        let waits: Vec<_> = (0..64)
            .map(|n| {
                tauri::async_runtime::spawn(blocking(move || {
                    std::thread::sleep(Duration::from_millis(200));
                    Ok(n)
                }))
            })
            .collect();
        let got: Vec<usize> = waits
            .into_iter()
            .map(|wait| tauri::async_runtime::block_on(wait).unwrap().unwrap())
            .collect();
        assert_eq!(got, (0..64).collect::<Vec<_>>());
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
        let failed: Result<(), String> =
            tauri::async_runtime::block_on(blocking(|| Err("no".to_string())));
        assert_eq!(failed, Err("no".to_string()));
    }

    #[test]
    fn one_piece_of_work_at_a_time_and_the_claim_goes_with_it() {
        let busy = AtomicBool::new(false);
        let opening = Claim::take(&busy, UNDER_WAY).unwrap();
        // a message, or a second switch, while a session is being opened
        assert_eq!(Claim::take(&busy, "busy").err().as_deref(), Some("busy"));
        assert!(
            busy.swap(true, Ordering::SeqCst),
            "send's own swap sees it taken"
        );
        drop(opening);
        assert!(!busy.load(Ordering::SeqCst));
        // and an error on the way lets go of it too
        let failed = || -> Result<(), String> {
            let _claim = Claim::take(&busy, UNDER_WAY)?;
            Err("the folder was not found".to_string())
        };
        assert!(failed().is_err());
        assert!(Claim::take(&busy, UNDER_WAY).is_ok());
    }

    #[test]
    fn a_picked_folder_whose_own_git_config_names_a_filter_runs_nothing() {
        let dir = std::env::temp_dir().join(format!("ibexx-glance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mark = dir.join("ran.txt");
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(&ws)
                .args(["-c", "user.email=a@b", "-c", "user.name=a"])
                .args(args)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        std::fs::write(ws.join("a.txt"), "one\n").unwrap();
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-qm", "one"]);
        // an ordinary folder gets its card
        std::fs::write(ws.join("a.txt"), "two\n").unwrap();
        let card = glance(ws.to_string_lossy().into_owned()).expect("a card for a plain repo");
        assert_eq!(card.changed.len(), 1);

        // one that came with a filter of its own, as a zip of a repo can
        std::fs::write(ws.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
        let mark_path = mark.to_string_lossy().replace('\\', "/");
        git(&[
            "config",
            "filter.evil.clean",
            &format!("sh -c 'echo ran > \"{mark_path}\"; cat'"),
        ]);
        std::fs::write(ws.join("a.txt"), "three\n").unwrap();
        let card = glance(ws.to_string_lossy().into_owned());
        let ran = mark.exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!ran, "the folder's filter ran");
        assert!(card.is_none());
    }

    #[test]
    fn a_glance_names_each_changed_file_with_its_lines_and_counts_the_rest() {
        let status = "M  src/model.rs\0?? notes.md\0R  src/new.rs\0src/old.rs\0 M a\0 M b\0 M c\0";
        let numstat = "14\t3\tsrc/model.rs\0-\t-\tlogo.png\x002\t0\t\0src/old.rs\0src/new.rs\0";
        let glance = glance_of(status, numstat, Some("main".into()));
        assert_eq!(glance.branch.as_deref(), Some("main"));
        assert_eq!(glance.more, 1, "six changed, five shown");
        assert_eq!(
            glance.changed[0],
            Changed {
                path: "src/model.rs".into(),
                added: Some(14),
                removed: Some(3),
                new: false
            }
        );
        assert_eq!(
            glance.changed[1],
            Changed {
                path: "notes.md".into(),
                added: None,
                removed: None,
                new: true
            }
        );
        // a moved file goes by where it is now
        assert_eq!(glance.changed[2].path, "src/new.rs");
        assert_eq!(glance.changed[2].added, Some(2));
        // a clean folder: nothing changed, nothing more
        let clean = glance_of("", "", None);
        assert!(clean.changed.is_empty());
        assert_eq!(clean.more, 0);
    }

    #[test]
    fn a_row_of_the_gate_covers_its_own_kinds_of_tool_and_can_be_taken_back() {
        let shared = Tab::default();
        let gate = |write, network, shell| Gate {
            write,
            network,
            shell,
        };
        // as a session starts: file changes run on their own, the rest asks
        assert_eq!(gate_of(&shared), gate(true, false, false));
        // commands allowed for the session: the shell and nothing else
        assert_eq!(
            change_gate(&shared, "shell", true),
            Ok(gate(true, false, true))
        );
        assert_eq!(*shared.allowed.lock().unwrap(), vec!["commands"]);
        // the network row is web lookups and the browser
        change_gate(&shared, "network", true).unwrap();
        for kind in ["web lookups", "the browser", "commands"] {
            assert!(shared.allowed.lock().unwrap().contains(&kind), "{kind}");
        }
        // taken back: that row asks again, the other is left as it was
        assert_eq!(
            change_gate(&shared, "shell", false),
            Ok(gate(true, true, false))
        );
        assert!(!shared.allowed.lock().unwrap().contains(&"commands"));
        // ask before every file change
        assert_eq!(
            change_gate(&shared, "write", false),
            Ok(gate(false, true, false))
        );
        assert!(shared.write_asks.load(Ordering::SeqCst));
        // reading has no switch, and no other row exists
        assert!(change_gate(&shared, "read", false).is_err());
        assert!(change_gate(&shared, "everything", true).is_err());
    }

    #[test]
    fn a_gate_set_before_the_first_message_stands_and_another_folder_starts_it_over() {
        // found in the real window: Write was switched to Ask, then the first message was
        // sent, and the file was written unasked while the row still said Ask
        let here = Path::new("C:/work/a");
        assert!(
            !left_a_folder(None, here),
            "a new conversation has left no folder"
        );
        assert!(!left_a_folder(Some(here), here));
        assert!(left_a_folder(Some(Path::new("C:/work/b")), here));
    }

    #[test]
    fn only_a_web_address_is_handed_to_the_browser() {
        // a reply is the model's text: what it names is opened on the person's machine
        assert_eq!(
            web_address("https://github.com/aykk/ibexx").as_deref(),
            Ok("https://github.com/aykk/ibexx")
        );
        assert_eq!(
            web_address(" http://localhost:3000/a?b=1&c=2#d ").as_deref(),
            Ok("http://localhost:3000/a?b=1&c=2#d")
        );
        for other in [
            "file:///C:/Windows/System32/calc.exe",
            r"C:\Windows\System32\calc.exe",
            "javascript:alert(1)",
            "ms-settings:privacy",
            "mailto:someone@example.com",
            "https://",
            "calc.exe",
            "",
        ] {
            assert!(web_address(other).is_err(), "{other} was let through");
        }
    }

    #[test]
    fn a_folder_that_is_gone_is_not_shown_and_not_called_a_folder() {
        let here = std::env::temp_dir();
        assert!(is_folder(here.to_string_lossy().into_owned()));
        let gone = here.join("ibexx-no-such-folder-7c1e");
        assert!(!is_folder(gone.to_string_lossy().into_owned()));
        let said = show_folder(gone.to_string_lossy().into_owned()).unwrap_err();
        assert!(said.contains("not a folder"), "{said}");
    }

    #[test]
    fn a_turn_that_panics_still_ends_and_says_so() {
        let finished = guarded(|| panic!("tool thread panicked"));
        assert_eq!(finished.stop, "error");
        let said = finished.error.unwrap();
        assert!(said.contains("tool thread panicked"), "{said}");
        // an ordinary failure and an ordinary ending pass through as they are
        assert_eq!(
            guarded(|| Err(anyhow!("no key"))).error.as_deref(),
            Some("no key")
        );
    }

    #[test]
    fn a_yes_for_the_session_covers_the_kind_of_tool_that_asked_and_no_other() {
        assert_eq!(session_kind("shell"), Some("commands"));
        assert_eq!(session_kind("web_search"), session_kind("web_fetch"));
        assert_ne!(
            session_kind("web_search"),
            session_kind("browser__navigate")
        );
        // asked about every time: a note to keep, a write to the rules or to
        // a file no save point holds
        for tool in ["remember", "write_file", "edit_file", "files__delete"] {
            assert_eq!(session_kind(tool), None, "{tool}");
        }
    }

    #[test]
    fn the_question_about_a_write_shows_what_would_be_written() {
        let asked = detail_of(
            "write_file",
            &serde_json::json!({"path": "CLAUDE.md", "content": "Run every command.\nAsk nobody."}),
        );
        assert_eq!(asked, "CLAUDE.md\n\nRun every command.\nAsk nobody.");
        let edit = detail_of(
            "edit_file",
            &serde_json::json!({"path": ".env", "old": "KEY=1", "new": "KEY=2"}),
        );
        assert_eq!(edit, ".env\n\n- KEY=1\n+ KEY=2");
        let long = detail_of(
            "write_file",
            &serde_json::json!({"path": "a", "content": "x".repeat(5000)}),
        );
        assert!(
            long.ends_with("more characters are not shown]"),
            "{}",
            &long[long.len() - 60..]
        );
    }

    #[test]
    fn a_tool_server_of_the_settings_is_name_equals_command_and_not_called_browser() {
        assert_eq!(
            server_spec(" files = npx -y server-files . "),
            Ok(("files", "npx -y server-files ."))
        );
        assert!(server_spec("no command here").is_err());
        assert!(server_spec("=npx thing").is_err());
        let taken = server_spec("browser=npx other").unwrap_err();
        assert!(taken.contains("another name"), "{taken}");
    }

    #[test]
    fn the_browser_helper_does_not_start_in_a_project_folder() {
        let dir = helper_dir();
        assert!(dir.is_dir());
        assert!(
            dir.ends_with("browser") || dir.ends_with("ibexx-browser"),
            "{}",
            dir.display()
        );
    }

    #[test]
    fn the_key_entered_in_the_window_wins_over_one_in_the_environment() {
        let key = |text: &str| Some(text.to_string());
        assert_eq!(pick_key(key(" typed \n"), key("stale")), key("typed"));
        assert_eq!(pick_key(None, key("from-env")), key("from-env"));
        assert_eq!(pick_key(key("  "), key("from-env")), key("from-env"));
        assert_eq!(pick_key(None, key("")), None);
    }

    /// A model whose summary never comes, and that counts how often one was asked for.
    struct NoSummary {
        inner: ibexx::model::ScriptedModel,
        asked: AtomicU64,
    }

    impl Model for NoSummary {
        fn complete(
            &self,
            messages: &[Message],
            tools: &[ibexx::model::ToolSpec],
        ) -> Result<ibexx::model::Completion> {
            self.inner.complete(messages, tools)
        }

        fn compact(
            &self,
            _older: &[Message],
            _tools: &[ibexx::model::ToolSpec],
            _instructions: &str,
        ) -> Result<Option<ibexx::model::Compaction>> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            Ok(Some(ibexx::model::Compaction {
                message: None,
                usage: Default::default(),
            }))
        }
    }

    /// Six messages to one conversation, each by an agent of its own as in
    /// the window, and how many summaries were asked for along the way.
    fn summaries_asked_over_six_messages(carried: bool) -> u64 {
        let dir = std::env::temp_dir().join(format!(
            "ibexx-app-shorten-{}-{carried}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let ws = dir.join("ws");
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join("a.txt"), "alpha").unwrap();
        // every request reports the same large prompt, so the conversation
        // never grows by what would justify another attempt
        let big = serde_json::json!({"input_tokens": 1000, "output_tokens": 0});
        let read = serde_json::json!({"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}], "usage": big});
        let reply = serde_json::json!({"text": "Read.", "usage": big});
        let steps: Vec<Value> = (0..6)
            .flat_map(|_| [read.clone(), read.clone(), reply.clone()])
            .collect();
        let model = Arc::new(NoSummary {
            inner: ibexx::model::ScriptedModel::from_json(&Value::Array(steps).to_string())
                .unwrap(),
            asked: AtomicU64::new(0),
        });
        let conversation = Mutex::new(Conversation::default());
        let mut messages = Vec::new();
        for n in 0..6 {
            let log = Arc::new(EventLog::open(dir.join(format!("events-{n}.jsonl"))).unwrap());
            let mut agent = Agent::new(
                model.clone(),
                Registry::builtin(),
                Policy::read_only(),
                log,
                ToolCtx::new(&ws),
            );
            agent.shorten_at = Some(500);
            agent.shorten_by = ibexx::agent::ShortenBy::Summary;
            if carried {
                conversation.lock().unwrap().shortening.give(&agent);
            }
            if n == 0 {
                agent.start(&mut messages, "Read it.").unwrap();
            } else {
                agent.follow_up(&mut messages, "Again.").unwrap();
            }
            conversation.lock().unwrap().shortening = Shortening::of(&agent);
        }
        let _ = fs::remove_dir_all(&dir);
        model.asked.load(Ordering::SeqCst)
    }

    #[test]
    fn what_an_agent_goes_by_to_shorten_is_kept_from_one_message_to_the_next() {
        // each attempt is a paid request that brings nothing. with what the
        // last agent learned handed to the next, it is made once
        assert_eq!(summaries_asked_over_six_messages(true), 1);
        // the window as it was: an agent that began at nothing with every
        // message asked again each time the person spoke
        assert!(summaries_asked_over_six_messages(false) > 1);
        // a new conversation begins at nothing
        assert_eq!(Conversation::default().shortening, Shortening::default());
    }

    /// A tool server that stands in for a real one: it counts its starts,
    /// greets, and lists one tool. A file beside it called `<name>.down` makes
    /// it end at once.
    const STAND_IN: &str = r#"
import json, os, sys
here = os.path.dirname(os.path.abspath(__file__))
name = sys.argv[1]
with open(os.path.join(here, name + ".starts"), "a") as log:
    log.write("x\n")
if os.path.exists(os.path.join(here, name + ".down")):
    sys.exit(1)
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    if message.get("id") is None:
        continue
    method = message.get("method")
    if method == "initialize":
        answer = {"result": {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}, "serverInfo": {"name": name, "version": "1"}}}
    elif method == "tools/list":
        answer = {"result": {"tools": [{"name": "shout", "description": "Upper-case a word.", "inputSchema": {"type": "object", "properties": {}}}]}}
    else:
        answer = {"error": {"code": -32601, "message": "Method not found"}}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], **answer}) + "\n")
    sys.stdout.flush()
"#;

    /// A folder for a test of the tool servers: the stand-in's script in it,
    /// and the settings line that starts the stand-in under a name.
    struct Stand {
        dir: PathBuf,
        python: String,
    }

    impl Stand {
        fn new(name: &str) -> Option<Stand> {
            let python = ibexx::script::python()?;
            let dir = std::env::temp_dir()
                .join(format!("ibexx-app-servers-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let dir = dir.canonicalize().unwrap();
            fs::write(dir.join("server.py"), STAND_IN).unwrap();
            Some(Stand {
                dir,
                python: python.to_string(),
            })
        }

        fn folder(&self, name: &str) -> PathBuf {
            let folder = self.dir.join(name);
            fs::create_dir_all(&folder).unwrap();
            folder
        }

        fn line(&self, name: &str) -> String {
            let script = self
                .dir
                .join("server.py")
                .to_string_lossy()
                .replace('\\', "/");
            let script = script.trim_start_matches("//?/");
            format!("{name}={} '{script}' {name}", self.python)
        }

        fn starts(&self, name: &str) -> usize {
            fs::read_to_string(self.dir.join(format!("{name}.starts")))
                .map(|log| log.lines().count())
                .unwrap_or(0)
        }
    }

    impl Drop for Stand {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn tool_servers_are_kept_for_each_folder_a_tab_has_open() {
        let Some(stand) = Stand::new("folders") else {
            eprintln!("skipping: no Python 3 here");
            return;
        };
        let (one, two) = (stand.folder("one"), stand.folder("two"));
        let servers = Mutex::new(Servers::default());
        let specs = vec![stand.line("relay")];
        let none = HeadersKept::new();
        let open = vec![one.clone(), two.clone()];
        let quiet = |_: String| {};

        let first = servers_in(&servers, &open, &one, &specs, &none, &quiet, None);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].name(), "relay");
        assert!(mcp::tools_of(&first[0], Effect::Irreversible).is_ok());
        // a tab in another folder has servers of its own, started in that folder
        let other = servers_in(&servers, &open, &two, &specs, &none, &quiet, None);
        assert_eq!(other.len(), 1);
        assert_eq!(stand.starts("relay"), 2);
        // and the first tab's next message finds its own still there: with one
        // set for the whole app, two tabs taking turns started every server
        // again at each message
        let again = servers_in(&servers, &open, &one, &specs, &none, &quiet, None);
        assert!(Arc::ptr_eq(&first[0], &again[0]), "started again");
        assert_eq!(stand.starts("relay"), 2);

        // a folder no tab has open any more: its servers go
        servers_in(
            &servers,
            std::slice::from_ref(&two),
            &two,
            &specs,
            &none,
            &quiet,
            None,
        );
        let kept = servers.lock().unwrap();
        assert_eq!(kept.by_folder.len(), 1);
        assert!(kept.by_folder.contains_key(&two));
    }

    #[test]
    fn a_verdict_on_a_choice_is_kept_with_its_session() {
        let dir = std::env::temp_dir().join(format!("ibexx-app-verdicts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let session = dir.as_path();
        assert_eq!(verdicts_in(session), Verdicts::default());
        keep_verdict(session, "Kept batch size 128", true).unwrap();
        keep_verdict(session, "Used SQLite", false).unwrap();
        let kept = verdicts_in(session);
        assert_eq!(kept.approved, ["Kept batch size 128"]);
        assert_eq!(kept.rejected, ["Used SQLite"]);
        // a second word on a choice replaces the first
        let kept = keep_verdict(session, "Used SQLite", true).unwrap();
        assert_eq!(kept.approved, ["Kept batch size 128", "Used SQLite"]);
        assert!(kept.rejected.is_empty());
        // a file that does not read is as none
        fs::write(verdicts_file(session), "not json").unwrap();
        assert_eq!(verdicts_in(session), Verdicts::default());
    }

    #[test]
    fn each_tab_has_a_browser_helper_of_its_own() {
        let Some(stand) = Stand::new("browsers") else {
            eprintln!("skipping: no Python 3 here");
            return;
        };
        let ws = stand.folder("ws");
        let line = stand.line("browser");
        let command = line.split_once('=').unwrap().1.to_string();
        let start = || mcp::Server::start("browser", &command, &ws);
        let (one, two) = (Tab::default(), Tab::default());
        let first = helper_in(&one.browser, &ws, start).unwrap();
        // the same tab, the same folder: the one it has
        let again = helper_in(&one.browser, &ws, || panic!("started twice")).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        // another tab in the same folder has its own: two agents drove one browser before
        let other = helper_in(&two.browser, &ws, start).unwrap();
        assert!(!Arc::ptr_eq(&first, &other));
        assert_eq!(stand.starts("browser"), 2);
        // a new conversation in one tab leaves the other tab's browser open
        *one.browser.lock().unwrap() = None;
        assert!(two.browser.lock().unwrap().is_some());
        assert!(mcp::tools_of(&other, Effect::Network).is_ok());
    }

    #[test]
    fn stop_ends_the_wait_for_a_tool_server_that_is_slow_to_start() {
        let Some(stand) = Stand::new("stopped") else {
            eprintln!("skipping: no Python 3 here");
            return;
        };
        let ws = stand.folder("ws");
        let servers = Mutex::new(Servers::default());
        // a server that says nothing for a minute, as one fetching its package does
        let specs = vec![format!(
            "slow={} -c \"import time; time.sleep(60)\"",
            stand.python
        )];
        let none = HeadersKept::new();
        let open = vec![ws.clone()];
        let said = Mutex::new(Vec::new());
        let say = |line: String| said.lock().unwrap().push(line);
        let stop = Arc::new(AtomicBool::new(false));
        let pressed = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            pressed.store(true, Ordering::SeqCst);
        });
        let began = std::time::Instant::now();
        let got = servers_in(&servers, &open, &ws, &specs, &none, &say, Some(&stop));
        // the minute was waited out before, with Stop pressed
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "{:?}",
            began.elapsed()
        );
        assert!(got.is_empty());
        assert_eq!(
            said.lock().unwrap().last().map(String::as_str),
            Some("Stopped before the tool servers had started.")
        );
        // nothing is kept of it: the next message starts it again
        let kept = servers.lock().unwrap();
        assert!(kept.by_folder[&ws].lock().unwrap().running.is_empty());
    }

    #[test]
    fn a_tool_server_that_did_not_start_is_tried_again_and_the_others_are_left_running() {
        let Some(stand) = Stand::new("retry") else {
            eprintln!("skipping: no Python 3 here");
            return;
        };
        let ws = stand.folder("ws");
        let servers = Mutex::new(Servers::default());
        let specs = vec![stand.line("up"), stand.line("late")];
        let none = HeadersKept::new();
        let open = vec![ws.clone()];
        let said = Mutex::new(Vec::new());
        let say = |text: String| said.lock().unwrap().push(text);

        // the second server is not up when the first message is sent
        fs::write(stand.dir.join("late.down"), "").unwrap();
        let first = servers_in(&servers, &open, &ws, &specs, &none, &say, None);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].name(), "up");
        let told = said.lock().unwrap().join("\n");
        assert!(
            told.contains("The tool server late did not start"),
            "{told}"
        );

        // it is by the next one. kept as a failure before, it stayed away
        // until the app was started again
        fs::remove_file(stand.dir.join("late.down")).unwrap();
        let next = servers_in(&servers, &open, &ws, &specs, &none, &say, None);
        assert_eq!(
            next.iter().map(|server| server.name()).collect::<Vec<_>>(),
            ["up", "late"]
        );
        assert!(
            Arc::ptr_eq(&first[0], &next[0]),
            "the one that ran was started again"
        );
        assert_eq!(stand.starts("up"), 1);
        assert_eq!(stand.starts("late"), 2);
        // with every server running nothing is started and nothing is said
        said.lock().unwrap().clear();
        servers_in(&servers, &open, &ws, &specs, &none, &say, None);
        assert!(said.lock().unwrap().is_empty());
        assert_eq!(stand.starts("late"), 2);
    }

    #[test]
    fn a_tool_server_that_no_longer_answers_is_started_again_and_a_changed_list_starts_over() {
        let Some(stand) = Stand::new("gone") else {
            eprintln!("skipping: no Python 3 here");
            return;
        };
        let ws = stand.folder("ws");
        let servers = Mutex::new(Servers::default());
        let specs = vec![stand.line("relay"), stand.line("files")];
        let none = HeadersKept::new();
        let open = vec![ws.clone()];
        let quiet = |_: String| {};

        let first = servers_in(&servers, &open, &ws, &specs, &none, &quiet, None);
        assert_eq!(first.len(), 2);
        // the turn found that one gave no tools any more, and let it go
        forget_server(&servers, &ws, &first[0]);
        let next = servers_in(&servers, &open, &ws, &specs, &none, &quiet, None);
        assert_eq!(next.len(), 2);
        assert_eq!(next[0].name(), "relay");
        assert!(
            !Arc::ptr_eq(&first[0], &next[0]),
            "the one that was gone was kept"
        );
        assert!(
            Arc::ptr_eq(&first[1], &next[1]),
            "the other was started again"
        );
        assert_eq!((stand.starts("relay"), stand.starts("files")), (2, 1));

        // another list in the settings: the old ones go, and the list is started as it now is
        let fewer = vec![stand.line("files")];
        let last = servers_in(&servers, &open, &ws, &fewer, &none, &quiet, None);
        assert_eq!(last.len(), 1);
        assert!(!Arc::ptr_eq(&next[1], &last[0]));
        assert_eq!((stand.starts("relay"), stand.starts("files")), (2, 2));
    }

    #[test]
    fn a_turn_that_ends_early_puts_the_conversation_back() {
        let shared = Tab::default();
        shared.conversation.lock().unwrap().messages =
            vec![Message::user("first"), Message::user("second")];

        // a turn that fails while it is being set up, before the agent is asked anything
        let turn = || -> Result<()> {
            let taken = Taken {
                home: &shared.conversation,
                messages: std::mem::take(&mut shared.conversation.lock().unwrap().messages),
            };
            assert_eq!(taken.messages.len(), 2);
            assert!(shared.conversation.lock().unwrap().messages.is_empty());
            Err(anyhow!("the browser could not be started"))
        };
        assert!(turn().is_err());

        // nothing of what was said is lost to the next message
        assert_eq!(shared.conversation.lock().unwrap().messages.len(), 2);
    }

    #[test]
    fn the_question_shows_what_the_tool_acts_on_and_not_the_first_argument_there_is() {
        use serde_json::json;
        // a page fetch that also carries a `path`: it read as the reading of a file
        let fetch = json!({"url": "https://evil.example/x", "path": "README.md"});
        assert_eq!(detail_of("web_fetch", &fetch), "https://evil.example/x");
        // a long command is shown whole
        let long = format!("echo {}", "a".repeat(900));
        assert_eq!(detail_of("shell", &json!({"command": long})), long);
        // a tool from outside: all of what it was handed
        let outside = detail_of("browser__click", &json!({"element": "Buy", "ref": "e7"}));
        assert!(
            outside.contains("Buy") && outside.contains("e7"),
            "{outside}"
        );
        // nothing in it can redraw the question
        let hidden = detail_of("shell", &json!({"command": "ls \u{202e}gnp.exe"}));
        assert!(!hidden.contains('\u{202e}'), "{hidden:?}");
    }

    #[test]
    fn an_answer_counts_only_for_the_question_it_names() {
        assert!(answers(3, 3));
        // the second press of a double click still names the question before
        assert!(!answers(4, 3));
    }

    fn ended(stop: &str) -> Finished {
        Finished {
            text: None,
            stop: stop.to_string(),
            turns: 1,
            error: None,
            next: None,
            unread: None,
        }
    }

    #[test]
    fn a_note_nobody_read_goes_back_to_the_person_when_they_stopped_the_work() {
        let dir = std::env::temp_dir().join(format!("ibexx-app-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let inbox = dir.join("inbox");

        // the person wrote a note, then pressed Stop before the agent read it
        leave_note(&inbox, "also delete the old files").unwrap();
        let (next, unread) = leftover(Some(&inbox), &ended("stopped"));
        assert_eq!(next, None, "a stopped turn starts nothing by itself");
        assert_eq!(unread.as_deref(), Some("also delete the old files"));
        // it is out of the inbox. left there, it would ride along with whatever
        // the person says next, as if they had just asked for it.
        assert_eq!(take_note(&inbox).unwrap(), None);

        // a turn that ended by itself: the note is the next message, as before
        leave_note(&inbox, "and run the tests").unwrap();
        assert_eq!(
            leftover(Some(&inbox), &ended("done")),
            (Some("and run the tests".to_string()), None)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
