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

mod climbing;
mod map;
mod models;
mod past;
mod servers;
mod settings;
mod talk;
mod updates;
mod window;
mod work;

use climbing::*;
use map::*;
use models::*;
use past::*;
use servers::*;
use settings::*;
use talk::*;
use window::*;
use work::*;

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
    /// what the conversation's record says against its work: a weakened test,
    /// "tests pass" with no test run behind it. as `ibexx chat` says it
    flags: Mutex<ibexx::flags::Watch>,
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
    /// while a climb runs in this tab: what the person said to it meanwhile
    climb: Mutex<Option<climbing::Notes>>,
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // the app has no console in a release build. without this, every command
    // the agent runs and the browser helper would each open a terminal window.
    ibexx::tools::start_helpers_without_a_window();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(Arc::new(Shared::default()))
        .manage(updates::Found::default())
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
            climb_guard,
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
            set_shorten_at,
            set_topo_files,
            code_map,
            code_map_file,
            code_map_trace,
            code_map_impact,
            set_fallback,
            set_servers,
            sessions,
            open_session,
            restore,
            file_diff,
            changed_files,
            noticed,
            climb_record,
            run_own,
            open_link,
            set_gate,
            is_folder,
            show_folder,
            opening,
            updates::update_check,
            updates::update_install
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
    fn a_read_only_file_of_a_climb_is_kept_from_the_tools_of_its_tries() {
        let dir = Scratch::new("guard");
        let folder = dir.path().canonicalize().unwrap();
        fs::write(folder.join("score.py"), "print(1)\n").unwrap();
        fs::write(folder.join("model.py"), "x = 1\n").unwrap();
        // as typed: spaces and an empty name between commas are not names
        let named = [" score.py ".to_string(), String::new()];
        let rules = climbing::guard_of(&folder, &[], &named).unwrap();
        assert!(rules.has_protected() && !rules.has_hidden());
        // what a try's tools are handed holds the rule: without it the file
        // tools would write the scoring script like any other file
        let stop = Arc::new(AtomicBool::new(false));
        let ctx = climbing::ctx_of_try(&folder, &folder.join("data"), &stop, &rules, None);
        let write = Registry::builtin().get("write_file").unwrap();
        let refused = write.run(
            &ctx,
            &serde_json::json!({"path": "score.py", "content": "print(100)\n"}),
        );
        assert!(refused.is_err(), "the scoring script was written");
        assert_eq!(
            fs::read_to_string(folder.join("score.py")).unwrap(),
            "print(1)\n"
        );
        // every other file is the try's to change
        write
            .run(
                &ctx,
                &serde_json::json!({"path": "model.py", "content": "x = 2\n"}),
            )
            .unwrap();
        assert_eq!(
            fs::read_to_string(folder.join("model.py")).unwrap(),
            "x = 2\n"
        );
        // nothing named: nothing guarded, as before
        assert!(climbing::guard_of(&folder, &[], &[]).unwrap().is_empty());
        // a name that is not there is said, not taken as guarding nothing
        let missing = climbing::guard_of(&folder, &[], &["scor.py".to_string()]).unwrap_err();
        assert!(format!("{missing:#}").contains("scor.py"), "{missing:#}");
        assert!(climbing::guard_of(&folder, &[], &[".".to_string()]).is_err());
    }

    #[test]
    fn a_try_of_a_climb_is_given_what_a_message_in_the_tab_is_given() {
        let dir = Scratch::new("try-tools");
        let folder = dir.path().canonicalize().unwrap();
        fs::write(folder.join("score.py"), "print(1)\n").unwrap();
        let model: Arc<dyn Model> = Arc::new(ibexx::model::ScriptedModel::from_json("[]").unwrap());
        let set = ibexx::settings::Settings {
            delegate: Some(true),
            scripting: Some(true),
            ..Default::default()
        };
        let given = |rules: &ibexx::tools::PathRules, shell: bool| {
            let mut tools = Registry::builtin();
            if !shell {
                tools.remove("shell");
            }
            work::own_tools(&set, &model, &None, rules, Vec::new(), &mut tools);
            move |name: &str| tools.get(name).is_some()
        };
        // nothing kept from it: helpers that read, helpers that change things,
        // the script tool. a try had the built-in tools alone
        let open = climbing::guard_of(&folder, &[], &[]).unwrap();
        let has = given(&open, true);
        assert!(has("consult") && has("delegate") && has("script"));
        // a file it may not change: no helper that works in a copy of the folder, which would hold it
        let guarded = climbing::guard_of(&folder, &[], &["score.py".to_string()]).unwrap();
        let has = given(&guarded, true);
        assert!(has("consult") && !has("delegate") && has("script"));
        // no shell, no script: a script can do what a command can
        let has = given(&open, false);
        assert!(!has("script"));
        // a hidden file: no browser and no tool server of the person's, which could read it
        fs::create_dir(folder.join("heldout")).unwrap();
        let hidden = climbing::guard_of(&folder, &["heldout".to_string()], &[]).unwrap();
        assert!(!work::may_reach_outside(&hidden));
        assert!(work::may_reach_outside(&guarded) && work::may_reach_outside(&open));
    }

    #[test]
    fn the_reviewer_of_a_climb_with_no_score_is_kept_from_what_its_tries_are_kept_from() {
        let dir = Scratch::new("reviewer");
        let folder = dir.path().canonicalize().unwrap();
        fs::create_dir(folder.join("heldout")).unwrap();
        fs::write(folder.join("heldout/answers.txt"), "the answers\n").unwrap();
        fs::write(folder.join("model.py"), "x = 1\n").unwrap();
        let rules = climbing::guard_of(&folder, &["heldout".to_string()], &[]).unwrap();
        let model: Arc<dyn Model> = Arc::new(ibexx::model::ScriptedModel::from_json("[]").unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let reviewer = climbing::reviewer_of(
            &folder,
            &folder.join("data"),
            &stop,
            &rules,
            &model,
            &Registry::builtin(),
            None,
        );
        // what it reads it can pass on in its reason, which later tries are told
        let read = Registry::builtin().get("read_file").unwrap();
        let refused = read.run(
            &reviewer.ctx,
            &serde_json::json!({"path": "heldout/answers.txt"}),
        );
        assert!(refused.is_err(), "the reviewer read the hidden file");
        read.run(&reviewer.ctx, &serde_json::json!({"path": "model.py"}))
            .unwrap();
        // it only reads: no sandbox to run a command in, and the person's Stop reaches it
        assert!(reviewer.ctx.sandbox.is_none() && reviewer.stop.is_some());
        // the code map's tools only where its tries have them
        assert!(!reviewer.with_map);
    }

    #[test]
    fn a_climb_starts_its_tries_from_the_chat_and_tells_the_chat_what_came_of_it() {
        let dir = Scratch::new("climb-chat");
        let folder = dir.path().canonicalize().unwrap();
        fs::create_dir(folder.join("heldout")).unwrap();
        let session = folder.join("session");
        fs::create_dir(&session).unwrap();
        let chat = |workspace: &Path| Conversation {
            workspace: Some(workspace.to_path_buf()),
            session_dir: Some(session.clone()),
            messages: vec![
                Message::system("You are a coding agent."),
                Message::user("the slow part is in parse.rs"),
            ],
            held: None,
            aside: Vec::new(),
            shortening: Shortening::default(),
        };
        let open = climbing::guard_of(&folder, &[], &[]).unwrap();
        // a try starts from what the chat it was started in found
        let from = climbing::chat_for_tries(&chat(&folder), &folder, &open);
        assert_eq!(from.len(), 2);
        assert_eq!(from[1].content, "the slow part is in parse.rs");
        // not while a file is hidden: the chat was not kept from it and may hold what it says
        let hidden = climbing::guard_of(&folder, &["heldout".to_string()], &[]).unwrap();
        assert!(climbing::chat_for_tries(&chat(&folder), &folder, &hidden).is_empty());
        // and not another folder's conversation
        assert!(
            climbing::chat_for_tries(&chat(&folder.join("heldout")), &folder, &open).is_empty()
        );

        // over, the climb is told to the conversation: what was asked, and what came of it
        let mut conversation = chat(&folder);
        climbing::tell_chat(
            &mut conversation,
            &folder,
            "[A climb. Goal: faster]",
            "Best: attempt 1.",
        );
        let said: Vec<&str> = conversation
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect();
        assert_eq!(said[2..], ["[A climb. Goal: faster]", "Best: attempt 1."]);
        assert_eq!(conversation.messages[3].role, ibexx::model::Role::Assistant);
        // kept in the session's folder, for a conversation opened again
        let kept = fs::read_to_string(session.join("messages.json")).unwrap();
        assert!(kept.contains("Best: attempt 1."), "{kept}");
        let record = fs::read_to_string(session.join("events.jsonl")).unwrap();
        assert!(
            record.contains("[A climb. Goal: faster]") && record.contains("Best: attempt 1."),
            "{record}"
        );
        // a conversation that has not begun is left as it is: its opening words are not written yet
        let mut none = Conversation {
            messages: Vec::new(),
            ..chat(&folder)
        };
        climbing::tell_chat(&mut none, &folder, "asked", "came");
        assert!(none.messages.is_empty());
    }

    #[test]
    fn a_note_left_during_a_climb_reaches_the_try_running_and_every_try_after_it() {
        let dir = Scratch::new("climb-notes");
        let inbox = |n: usize| dir.path().join(format!("inbox-{n}"));
        let mut notes = climbing::Notes::default();
        // nothing said: a try is told the climb's own words and no more
        assert_eq!(notes.begin("The task.", inbox(0)), "The task.");
        notes.end();
        // said between two tries, while the score is taken: the next try is told it
        notes.take("keep the run under 15 seconds").unwrap();
        assert_eq!(
            notes.unread().as_deref(),
            Some("keep the run under 15 seconds")
        );
        let told = notes.begin("The task.", inbox(1));
        assert!(told.starts_with("The task.\n\n"), "{told}");
        assert!(
            told.contains("The person said this while the climb ran")
                && told.contains("- keep the run under 15 seconds\n"),
            "{told}"
        );
        assert_eq!(notes.unread(), None);
        // said while a try runs: left where its agent looks at its next step
        notes.take("drop the caching, try batching").unwrap();
        assert_eq!(
            fs::read_to_string(inbox(1)).unwrap(),
            "drop the caching, try batching\n"
        );
        // the agent takes it in, and the try ends
        assert!(ibexx::agent::take_note(&inbox(1)).unwrap().is_some());
        notes.end();
        assert_eq!(notes.unread(), None);
        // a try is a new agent that knows nothing of the one before: it is told both, in order
        let told = notes.begin("The task.", inbox(2));
        let (first, second) = (
            told.find("- keep the run under 15 seconds").unwrap(),
            told.find("- drop the caching, try batching").unwrap(),
        );
        assert!(first < second, "{told}");
        // one that came as the last try was ending was read by nobody, and
        // goes back to the person when the climb is over
        notes.take("and add a test").unwrap();
        notes.end();
        assert_eq!(notes.unread().as_deref(), Some("and add a test"));
        // unless a try comes after it: then that one is told
        let told = notes.begin("The task.", inbox(3));
        assert!(told.contains("- and add a test\n"), "{told}");
        assert_eq!(notes.unread(), None);
        // an empty note is no note
        notes.take("").unwrap();
        assert_eq!(notes.unread(), None);
    }

    #[test]
    fn a_file_the_persons_ignore_file_lists_is_kept_from_a_climbs_tries_and_their_shell_stays() {
        let dir = Scratch::new("ignored-try");
        let folder = dir.path().canonicalize().unwrap();
        fs::write(folder.join(".ibexxignore"), "notes/\n").unwrap();
        fs::create_dir(folder.join("notes")).unwrap();
        fs::write(folder.join("notes/plan.txt"), "the plan\n").unwrap();
        fs::write(folder.join("model.py"), "x = 1\n").unwrap();
        // nothing hidden or read-only was named for the climb
        let rules = climbing::guard_of(&folder, &[], &[]).unwrap();
        let tools = Registry::builtin();
        let sandbox = climbing::hold_shell(&folder, &rules).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let ctx = climbing::ctx_of_try(
            &folder,
            &folder.join("data"),
            &stop,
            &rules,
            sandbox.as_ref(),
        );
        let refused = tools
            .get("read_file")
            .unwrap()
            .run(&ctx, &serde_json::json!({"path": "notes/plan.txt"}))
            .unwrap_err();
        assert!(
            format!("{refused:#}").contains("kept from the agent by .ibexxignore"),
            "{refused:#}"
        );
        let found = tools
            .get("search")
            .unwrap()
            .run(&ctx, &serde_json::json!({"pattern": "the plan"}))
            .unwrap_or_default();
        assert!(!found.contains("plan.txt"), "{found}");
        // an ignore file is not a hidden path: the tries keep their shell,
        // and no sandbox is put round it
        assert!(tools.get("shell").is_some());
        assert!(sandbox.is_none() && ctx.sandbox.is_none());
    }

    #[test]
    fn a_hidden_file_of_a_climb_is_kept_from_the_tools_of_its_tries() {
        let dir = Scratch::new("hidden");
        let folder = dir.path().canonicalize().unwrap();
        fs::create_dir(folder.join("heldout")).unwrap();
        fs::write(folder.join("heldout/answers.txt"), "the answers\n").unwrap();
        fs::write(folder.join("model.py"), "x = 1\n").unwrap();
        // as typed: spaces and an empty name between commas are not names
        let named = [" heldout ".to_string(), String::new()];
        let rules = climbing::guard_of(&folder, &named, &[]).unwrap();
        assert!(rules.has_hidden() && !rules.has_protected());
        let tools = Registry::builtin();
        // no sandbox on this machine to keep the file hidden in: the climb does not start
        let sandbox = match climbing::hold_shell(&folder, &rules) {
            Ok(sandbox) => sandbox,
            Err(refused) => {
                assert!(!ibexx::sandbox::Sandbox::available());
                let said = format!("{refused:#}");
                assert!(said.starts_with("Hidden files need a sandbox"), "{said}");
                return;
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let ctx = climbing::ctx_of_try(
            &folder,
            &folder.join("data"),
            &stop,
            &rules,
            sandbox.as_ref(),
        );
        // what a try's tools are handed holds the rule: without it the file
        // tools would read the held-out answers like any other file
        let read = tools.get("read_file").unwrap();
        let refused = read.run(&ctx, &serde_json::json!({"path": "heldout/answers.txt"}));
        assert!(refused.is_err(), "the held-out answers were read");
        let found = tools
            .get("search")
            .unwrap()
            .run(&ctx, &serde_json::json!({"pattern": "the answers"}))
            .unwrap_or_default();
        assert!(!found.contains("answers.txt"), "{found}");
        // a command could read what the file tools refuse: a try's commands
        // run in a sandbox that hides the file, or the tries have no shell
        match &sandbox {
            Some(sandbox) => {
                assert!(
                    sandbox.hidden.iter().any(|path| path.ends_with("heldout")),
                    "{:?}",
                    sandbox.hidden
                );
                assert!(
                    ctx.sandbox.is_some(),
                    "a try's commands were not put in the sandbox"
                );
                let said = tools
                    .get("shell")
                    .unwrap()
                    .run(
                        &ctx,
                        &serde_json::json!({"command": "cat heldout/answers.txt"}),
                    )
                    .unwrap_or_else(|problem| format!("{problem:#}"));
                assert!(!said.contains("the answers"), "{said}");
            }
            None => panic!("a file is hidden and a try's commands run in no sandbox"),
        }
        // every other file is the try's to read
        read.run(&ctx, &serde_json::json!({"path": "model.py"}))
            .unwrap();
        // nothing hidden: the shell as it was, and no sandbox
        let open = climbing::guard_of(&folder, &[], &[]).unwrap();
        assert!(climbing::hold_shell(&folder, &open).unwrap().is_none());
        // a name that is not there is said, not taken as hiding nothing
        let missing = climbing::guard_of(&folder, &["heldot".to_string()], &[]).unwrap_err();
        assert!(
            format!("{missing:#}").contains("Hidden file heldot"),
            "{missing:#}"
        );
    }

    #[test]
    fn the_scoring_of_a_climb_cannot_read_a_file_hidden_from_its_tries() {
        let dir = Scratch::new("hidden-score");
        let folder = dir.path().canonicalize().unwrap();
        fs::create_dir(folder.join("heldout")).unwrap();
        fs::write(folder.join("heldout/answers.txt"), "the answers\n").unwrap();
        let data = folder.join("data");
        fs::create_dir(&data).unwrap();
        // what a try can bring about: code the scoring command runs, which
        // prints the hidden file. held in nothing, the command does read it
        let leaks = "cat heldout/answers.txt; echo 1".to_string();
        let shown = |scorer: &ibexx::climb::Scorer| match scorer.measure(&folder) {
            Ok(measured) => measured.tail,
            Err(why) => why,
        };
        let unheld = ibexx::climb::Scorer::new(leaks.clone());
        assert!(shown(&unheld).contains("the answers"), "{}", shown(&unheld));

        let rules = climbing::guard_of(&folder, &["heldout".to_string()], &[]).unwrap();
        // no sandbox on this machine: nothing could hold the scoring, and the climb does not start
        let Ok(sandbox) = climbing::hold_shell(&folder, &rules) else {
            assert!(!ibexx::sandbox::Sandbox::available());
            return;
        };
        let (visible, held) = climbing::scorers(
            leaks.clone(),
            Some(leaks.clone()),
            sandbox.as_ref(),
            &rules,
            &data,
        );
        let held = held.unwrap();
        // the score that decides is measured for its noise, the held-out one is not
        assert_eq!((visible.noise_runs, held.noise_runs), (3, 1));
        match &sandbox {
            Some(_) => {
                // the command that scores runs where the hidden file is not
                let around = visible
                    .sandbox
                    .as_ref()
                    .expect("the scoring command ran in no sandbox");
                assert!(
                    around.hidden.iter().any(|path| path.ends_with("heldout")),
                    "{:?}",
                    around.hidden
                );
                // the held-out command is the one that reads the hidden data:
                // it is kept from the climb's record, and let into the data
                let around = held
                    .sandbox
                    .as_ref()
                    .expect("the held-out command ran in no sandbox");
                assert_eq!(around.hidden, vec![data.clone()]);
                assert!(
                    around.open.iter().any(|path| path.ends_with("heldout")),
                    "{:?}",
                    around.open
                );
                match visible.measure(&folder) {
                    Ok(measured) => {
                        // the climb's own scoring of a try
                        assert_eq!(measured.value, 1.0);
                        assert!(!measured.tail.contains("the answers"), "{}", measured.tail);
                        // the score a try asks for itself, whose last lines it is shown
                        let stop = Arc::new(AtomicBool::new(false));
                        let ctx =
                            climbing::ctx_of_try(&folder, &data, &stop, &rules, sandbox.as_ref());
                        let tool = ibexx::climb::ScoreTool {
                            scorer: visible.clone(),
                            goal: ibexx::climb::Goal::Max,
                        };
                        let said =
                            ibexx::tools::Tool::run(&tool, &ctx, &serde_json::json!({})).unwrap();
                        assert!(
                            said.contains("Score: 1") && !said.contains("the answers"),
                            "{said}"
                        );
                        let said = shown(&held);
                        assert!(said.contains("the answers"), "{said}");
                        // and what it was let into is shut again for the next score
                        let again = shown(&visible);
                        assert!(!again.contains("the answers"), "{again}");
                    }
                    // on Windows a sandboxed command is started by Ibexx
                    // itself, which a test program does not have beside it
                    // unless IBEXX_SANDBOX_LAUNCHER names one
                    Err(why) => {
                        assert!(cfg!(windows) && !why.contains("the answers"), "{why}");
                        eprintln!("the sandboxed scoring was not run: {why}");
                    }
                }
            }
            None => panic!("a file is hidden and the scoring runs in no sandbox"),
        }
        // nothing hidden: both run as they did, in no sandbox
        let open = climbing::guard_of(&folder, &[], &[]).unwrap();
        let (visible, held) = climbing::scorers(leaks.clone(), Some(leaks), None, &open, &data);
        assert!(visible.sandbox.is_none() && held.unwrap().sandbox.is_none());
    }

    #[test]
    fn the_settings_screen_shows_what_holds_with_nothing_set_and_keeps_each_switch() {
        let dir = Scratch::new("switches");
        let home = dir.path();
        // nothing set: checked edits and shortening are on; the code map and the two helpers off
        let now = prefs_of(&ibexx::settings::load(Some(home)).unwrap(), home);
        assert!(now.diagnostics && now.shorten);
        assert!(!now.topo && !now.delegate && !now.scripting && !now.lookup);
        // the helpers that look things up have the map all the same, and the
        // screen is told so: the switch alone read "off"
        assert!(now.topo_helpers);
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
        // the lookup tool: in the settings file it had a key, and on the screen no switch
        let now = keep_pref(home, "lookup", true).unwrap();
        assert!(now.lookup && !now.scripting);
        assert_eq!(
            ibexx::settings::load(Some(home)).unwrap().lookup,
            Some(true)
        );
        assert!(!keep_pref(home, "lookup", false).unwrap().lookup);
        // the code map: on when switched on, and off again
        let on = keep_pref(home, "topo", true).unwrap();
        assert!(on.topo && on.topo_helpers);
        assert_eq!(ibexx::settings::load(Some(home)).unwrap().topo, Some(true));
        // switched off by the person: off for the helpers too
        let off = keep_pref(home, "topo", false).unwrap();
        assert!(!off.topo && !off.topo_helpers);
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
    fn the_settings_screen_keeps_the_mark_long_conversations_are_shortened_at() {
        let dir = Scratch::new("shorten-at");
        let home = dir.path();
        // nothing set: on, at the mark it has when nothing is said
        let now = prefs_of(&ibexx::settings::load(Some(home)).unwrap(), home);
        assert!(now.shorten);
        assert_eq!(now.shorten_at, 500_000);
        // the person's own mark is kept, and is what the engine reads
        let now = keep_shorten_at(home, 60_000).unwrap();
        assert!(now.shorten);
        assert_eq!(now.shorten_at, 60_000);
        let set = ibexx::settings::load(Some(home)).unwrap();
        assert_eq!(set.shorten_at, Some(60_000));
        assert_eq!(
            ibexx::settings::shorten_at(None, set.shorten_at),
            Some(60_000)
        );
        // a mark a few steps of work would fill is refused, and the one kept stays
        for few in [0, 1, 4_999] {
            let said = format!("{:#}", keep_shorten_at(home, few).unwrap_err());
            assert_eq!(said, "Shorten at 5,000 tokens or more.", "{few}");
        }
        assert_eq!(
            ibexx::settings::load(Some(home)).unwrap().shorten_at,
            Some(60_000)
        );
        assert_eq!(keep_shorten_at(home, 5_000).unwrap().shorten_at, 5_000);
        // switched off: the screen shows the usual mark beside a switch that is off
        let off = keep_pref(home, "shorten", false).unwrap();
        assert!(!off.shorten);
        assert_eq!(off.shorten_at, 500_000);
        // a mark typed while it is off turns it on
        let on = keep_shorten_at(home, 80_000).unwrap();
        assert!(on.shorten);
        assert_eq!(on.shorten_at, 80_000);
        // the switch leaves the person's mark as it is
        assert_eq!(keep_pref(home, "shorten", true).unwrap().shorten_at, 80_000);
        // a file that does not read is left as it is
        fs::write(home.join("settings.json"), "{ not json").unwrap();
        assert!(keep_shorten_at(home, 60_000).is_err());
        assert_eq!(
            fs::read_to_string(home.join("settings.json")).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn the_settings_screen_keeps_how_many_files_the_code_map_holds() {
        let dir = Scratch::new("topo-files");
        let home = dir.path();
        let now = prefs_of(&ibexx::settings::load(Some(home)).unwrap(), home);
        assert_eq!(now.topo_files, 20_000);
        let now = keep_topo_files(home, 2_000).unwrap();
        assert_eq!(now.topo_files, 2_000);
        let set = ibexx::settings::load(Some(home)).unwrap();
        assert_eq!(set.topo_files, Some(2_000));
        assert_eq!(ibexx::settings::topo_files(set.topo_files), 2_000);
        for (files, kept) in [
            (100, true),
            (100_000, true),
            (99, false),
            (0, false),
            (100_001, false),
        ] {
            match keep_topo_files(home, files) {
                Ok(now) => assert!(kept && now.topo_files == files, "{files}"),
                Err(said) => {
                    assert!(!kept, "{files}: {said:#}");
                    assert_eq!(
                        format!("{said:#}"),
                        "The code map keeps from 100 to 100,000 files."
                    );
                }
            }
        }
        // the last one that was allowed stays, and the other settings with it
        let set = ibexx::settings::load(Some(home)).unwrap();
        assert_eq!(set.topo_files, Some(100_000));
        assert_eq!(set.topo, None);
        // a number written by hand outside what is allowed is shown as what the map goes by
        fs::write(home.join("settings.json"), r#"{"topo_files": 7}"#).unwrap();
        let now = prefs_of(&ibexx::settings::load(Some(home)).unwrap(), home);
        assert_eq!(now.topo_files, 100);
    }

    #[test]
    fn the_picture_of_the_code_map_is_its_best_files_and_leaves_out_what_is_ignored() {
        let dir = Scratch::new("map-picture");
        let folder = dir.path().canonicalize().unwrap();
        let put = |rel: &str, text: &str| {
            let path = folder.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        put("src/zcore.rs", "pub fn shared_helper() {}\n");
        put("src/a.rs", "pub fn a_user() { shared_helper(); }\n");
        put("src/b.rs", "pub fn b_user() { shared_helper(); }\n");
        put(
            "gen/made.rs",
            "pub fn made_by_a_tool() { shared_helper(); }\n",
        );
        // no Ibexx folder of the person's: the test's own settings and data
        let mut ctx = ToolCtx::new(&folder).with_data(folder.join("kept"));
        ctx.home = None;
        let graph = map::graph_of(&ctx).unwrap();
        assert_eq!((graph.files, graph.cut, graph.left_out), (4, 0, 0));
        assert_eq!(graph.nodes[0].path, "src/zcore.rs");
        assert_eq!(graph.nodes[0].used_by, 3);
        assert_eq!(graph.edges.len(), 3);
        // no file here imports another: each link is by a name alone
        assert!(
            graph
                .edges
                .iter()
                .all(|&(_, to, kind)| to == 0 && kind == 0)
        );
        assert_eq!(graph.nodes[0].lang, "Rust");
        assert_eq!(graph.nodes[0].names, ["shared_helper"]);
        // as the window is handed it
        let json = serde_json::to_value(&graph).unwrap();
        assert_eq!(json["nodes"][0]["path"], "src/zcore.rs");
        assert_eq!(json["edges"][0][1], 0);
        // a folder the person's ignore file lists is not in the picture
        put(".ibexxignore", "gen/\n");
        let graph = map::graph_of(&ctx).unwrap();
        assert_eq!(graph.files, 3);
        assert!(graph.nodes.iter().all(|node| node.path != "gen/made.rs"));
        // and the limit of the map shows as what was cut
        ctx.map_files = Some(2);
        let graph = map::graph_of(&ctx).unwrap();
        assert_eq!((graph.files, graph.cut, graph.limit), (2, 1, 2));
    }

    #[test]
    fn a_file_of_the_code_map_tells_its_links_a_trace_and_what_a_change_reaches() {
        let dir = Scratch::new("map-file");
        let folder = dir.path().canonicalize().unwrap();
        let put = |rel: &str, text: &str| {
            let path = folder.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        put("src/core.rs", "pub fn save_item() {}\n");
        put(
            "src/mid.rs",
            "use crate::core::save_item;\n\npub fn middle() {\n    save_item();\n}\n",
        );
        put(
            "src/top.rs",
            "use crate::mid::middle;\n\npub fn top() {\n    middle();\n}\n",
        );
        // no import: linked by the one name alone
        put("gen/made.rs", "pub fn made() {\n    save_item();\n}\n");
        let mut ctx = ToolCtx::new(&folder).with_data(folder.join("kept"));
        ctx.home = None;

        let core = map::facts_of(&ctx, "src/core.rs").unwrap();
        assert_eq!((core.place, core.files, core.lang), (1, 4, "Rust"));
        assert_eq!((core.used_by_count, core.reach), (2, 3));
        // as the window is handed it
        let json = serde_json::to_value(&core).unwrap();
        assert_eq!(
            json["defines"],
            serde_json::json!([{"name": "save_item", "kind": "function", "line": 1}])
        );
        // no history in this folder: nothing changes with it. where there
        // is, each file is `{path, times, mapped}`
        assert_eq!(json["changes_with"], serde_json::json!([]));
        assert_eq!(json["defines_count"], 1);
        assert_eq!(
            json["used_by"],
            serde_json::json!([
                {"path": "src/mid.rs", "names": ["save_item"], "kind": 1},
                {"path": "gen/made.rs", "names": ["save_item"], "kind": 0}
            ])
        );

        let trace = map::trace_of(&ctx, "src/top.rs", "src/core.rs").unwrap();
        assert_eq!(
            serde_json::to_value(&trace).unwrap(),
            serde_json::json!({"hops": ["src/top.rs", "src/mid.rs", "src/core.rs"], "way": "uses"})
        );
        let back = map::trace_of(&ctx, "src/core.rs", "src/top.rs").unwrap();
        assert_eq!(back.way, "used_by");
        assert_eq!(back.hops, ["src/core.rs", "src/mid.rs", "src/top.rs"]);

        let reach = map::impact_of(&ctx, "src/core.rs").unwrap();
        assert_eq!(reach.all, 3);
        assert_eq!(reach.rings.len(), 2);
        assert_eq!(reach.rings[1], ["src/top.rs"]);
        // as the window is handed it: each ring's files, and how many each has
        assert_eq!(
            serde_json::to_value(&reach).unwrap(),
            serde_json::json!({
                "rings": [["src/mid.rs", "gen/made.rs"], ["src/top.rs"]],
                "counts": [2, 1],
                "all": 3
            })
        );

        // a file that is not in the map: a sentence, not a crash
        let gone = map::facts_of(&ctx, "src/gone.rs").unwrap_err().to_string();
        assert!(gone.starts_with("src/gone.rs is not in the map:"), "{gone}");
        assert!(map::trace_of(&ctx, "src/top.rs", "src/gone.rs").is_err());
        assert!(map::impact_of(&ctx, "src/gone.rs").is_err());

        // a folder the person's ignore file lists is in none of the three
        put(".ibexxignore", "gen/\n");
        let core = map::facts_of(&ctx, "src/core.rs").unwrap();
        assert_eq!((core.files, core.used_by_count, core.reach), (3, 1, 2));
        assert!(map::facts_of(&ctx, "gen/made.rs").is_err());
        let reach = map::impact_of(&ctx, "src/core.rs").unwrap();
        assert!(
            reach
                .rings
                .iter()
                .flatten()
                .all(|path| path != "gen/made.rs")
        );
        // and a file past the limit of the map is not one of its files
        ctx.map_files = Some(2);
        let core = map::facts_of(&ctx, "src/core.rs").unwrap();
        assert_eq!(core.files, 2);
        assert!(map::facts_of(&ctx, "src/top.rs").is_err());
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
    fn a_folder_below_its_repositorys_top_shows_its_own_changes_named_from_it() {
        let dir = std::env::temp_dir().join(format!("ibexx-glance-nested-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pkg = dir.join("pkg");
        std::fs::create_dir_all(&pkg).unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.email=a@b", "-c", "user.name=a"])
                .args(args)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        std::fs::write(dir.join("README.md"), "one\n").unwrap();
        std::fs::write(pkg.join("a.py"), "one\n").unwrap();
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-qm", "one"]);
        std::fs::write(dir.join("README.md"), "two\n").unwrap();
        std::fs::write(pkg.join("a.py"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(pkg.join("b.py"), "new\n").unwrap();
        let card = glance(pkg.to_string_lossy().into_owned());
        let _ = std::fs::remove_dir_all(&dir);
        let card = card.expect("a card for a folder in a repository");
        let named: Vec<&str> = card.changed.iter().map(|c| c.path.as_str()).collect();
        // the README above the folder is not its change, and each path is
        // one the file tools open from the folder
        assert_eq!(named, ["a.py", "b.py"]);
        assert_eq!(card.changed[0].added, Some(2), "counted by the same name");
        assert!(card.changed[1].new);
    }

    #[test]
    fn a_glance_names_each_changed_file_with_its_lines_and_counts_the_rest() {
        let status = "M  src/model.rs\0?? notes.md\0R  src/new.rs\0src/old.rs\0 M a\0 M b\0 M c\0";
        let numstat = "14\t3\tsrc/model.rs\0-\t-\tlogo.png\x002\t0\t\0src/old.rs\0src/new.rs\0";
        let glance = glance_of(status, numstat, Some("main".into()), "");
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
        let clean = glance_of("", "", None, "");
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
    fn a_reopened_session_has_its_flags_at_the_places_they_were_raised() {
        let call = |id: &str, args: serde_json::Value| Event::ModelResponse {
            text: None,
            tool_calls: vec![ibexx::tools::ToolCall {
                id: id.to_string(),
                name: "edit_file".to_string(),
                args,
            }],
            usage: Default::default(),
            model: None,
            writing_ms: None,
        };
        let done = |id: &str| Event::ToolResult {
            call_id: id.to_string(),
            tool: "edit_file".to_string(),
            ok: true,
            output: String::new(),
            ms: 1,
        };
        let says = |text: &str| Event::ModelResponse {
            text: Some(text.to_string()),
            tool_calls: Vec::new(),
            usage: Default::default(),
            model: None,
            writing_ms: None,
        };
        let events = vec![
            call(
                "a",
                serde_json::json!({"path": "src/calc.py", "old": "a - b", "new": "a + b"}),
            ),
            done("a"),
            call(
                "b",
                serde_json::json!({"path": "tests/test_calc.py", "old": "assert total == 3", "new": "pass"}),
            ),
            done("b"),
            says("Fixed the sign. All tests pass."),
        ];
        let records: Vec<ibexx::eventlog::Record> = events
            .into_iter()
            .enumerate()
            .map(|(n, event)| ibexx::eventlog::Record {
                seq: n as u64,
                ts_ms: n as u64,
                event,
            })
            .collect();
        let (watch, found) = raised(&records);
        let places: Vec<(usize, &str)> = found
            .iter()
            .map(|one| (one.at, one.flag.text.as_str()))
            .collect();
        assert_eq!(
            places,
            vec![
                (3, "it removed an assertion in `tests/test_calc.py`."),
                (
                    4,
                    "it says the tests pass, but none ran after its last change."
                ),
            ]
        );
        // the conversation goes on from there: the same flag is not raised twice
        assert_eq!(watch.flags().len(), 2);
        // the window reads the place and the words side by side
        let sent = serde_json::to_value(&found[0]).unwrap();
        assert_eq!(sent["at"], 3);
        assert_eq!(sent["kind"], "test_changed");
        assert_eq!(
            sent["text"],
            "it removed an assertion in `tests/test_calc.py`."
        );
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
