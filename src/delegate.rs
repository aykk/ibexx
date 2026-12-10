//! Helpers that change things: each works in a copy of the folder made from
//! a save point, and what it changed comes back into the folder when it is
//! done.
//!
//! The agent sends one off with a change to make. The helper reads, writes
//! and edits in its copy, in a conversation of its own, and hands back what
//! it did. Its changes are put into the folder unless the folder changed the
//! same files while it worked: those are left as the folder has them, and
//! named. It runs no commands, as it cannot ask the person, and sends no
//! helpers of its own. The agent's own save point before the call covers
//! what the helper changes, so an undo takes it back like any change.

use crate::agent::{Agent, Stop};
use crate::budget::Budget;
use crate::effects::{Effect, Policy};
use crate::eventlog::{Event, EventLog};
use crate::model::{Message, Model, Usage};
use crate::snapshot::Store;
use crate::tools::{Registry, Returned, Spent, Tool, ToolCtx};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// What a helper is told before its task.
pub const HELPER_BRIEF: &str = "You are a helper agent. Another agent sent you to make one change \
in this project. You work in a copy of the project: read, write and edit files to make the change, \
then reply once, briefly: what you changed, file by file, and anything you could not do. You \
cannot run commands. Make only the change you were sent for.";

/// What a helper is told when it works in the project itself.
pub const HELPER_BRIEF_HERE: &str = "You are a helper agent. Another agent sent you to make one change \
in this project. Read, write and edit files to make the change, and run commands to check it: build \
it, run the tests that cover it. A command may be declined; go on without it then, and say so. Reply \
once, briefly: what you changed, file by file, what you ran and how it ended, and anything you could \
not do. Make only the change you were sent for.";

/// How many turns a helper gets to make its change.
const MAX_TURNS: usize = 40;
/// The largest file whose text goes with the question, when a person is
/// asked whether a helper's change to it may be put into the project.
const SHOWN_WHEN_ASKED: u64 = 200 * 1024;
/// The tools a helper has: read, list, search, write and edit.
const HELPING: [&str; 5] = ["read_file", "list_dir", "search", "write_file", "edit_file"];

static SENT: AtomicU64 = AtomicU64::new(0);

/// Held while a helper takes the save point its copy is made from, and
/// again while its changes are put back. Several helpers work at the same
/// time, and two putting back at once could each find the folder half
/// written by the other.
static FOLDER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn one_at_the_folder() -> std::sync::MutexGuard<'static, ()> {
    FOLDER.lock().unwrap_or_else(|held| held.into_inner())
}

pub struct Delegate {
    pub model: Arc<dyn Model>,
    /// The model's name, when it is not the conversation's own, so that what
    /// a helper used is priced at the right rate.
    pub model_name: Option<String>,
    /// The code map's tools too, when the agent that sends it has them: a
    /// helper without them read file after file to find where to change.
    pub topo: bool,
}

/// Offer helpers that change things, run by `model`, with the code map's
/// tools when `topo`.
pub fn register(
    tools: &mut Registry,
    model: &Arc<dyn Model>,
    model_name: Option<String>,
    topo: bool,
) {
    tools.register(Arc::new(Delegate {
        model: model.clone(),
        model_name,
        topo,
    }));
}

fn helping_tools(topo: bool, shell: bool) -> Registry {
    let all = Registry::builtin();
    let mut helping = Registry::new();
    for name in HELPING.into_iter().chain(shell.then_some("shell")) {
        if let Some(tool) = all.get(name) {
            helping.register(tool);
        }
    }
    if topo {
        crate::topo::register(&mut helping);
    }
    helping
}

/// What came of putting a helper's changes into the folder.
#[derive(Debug, Default, PartialEq)]
pub struct Merged {
    /// put into the folder, written or removed
    pub applied: Vec<String>,
    /// changed in the folder too while the helper worked, so left as the folder has them
    pub held: Vec<String>,
    /// not put back, because a change there is one the agent itself would
    /// have to ask about, or one no save point could undo
    pub asked: Vec<String>,
    /// not put back, because the person was asked and said no
    pub declined: Vec<String>,
}

/// Whether a helper's change to `key` may be put into the folder unasked.
/// The agent's own write of such a file is asked about, or refused: one
/// that leads out of the folder through a link, one the save point does not
/// hold (too large, or only in the cloud), a file that says what save
/// points hold, the person's rules, their own settings. A helper works
/// where nobody is asked, so its change to one of these is left out.
fn unasked(store: &Store, before: &crate::snapshot::Manifest, workspace: &Path, key: &str) -> bool {
    let dest = workspace.join(key);
    if !crate::snapshot::lands_inside(workspace, &dest) {
        return false;
    }
    // there in the folder, and not in the save point the copy was made
    // from: a link, or a file left out of it. the helper never saw it
    if !before.files.contains_key(key) && fs::symlink_metadata(&dest).is_ok() {
        return false;
    }
    if before.skipped.contains(key) {
        return false;
    }
    let name = key.rsplit('/').next().unwrap_or(key).to_lowercase();
    if name == ".gitignore" || name == ".ignore" || crate::standing::is_rules_file(workspace, key) {
        return false;
    }
    if crate::tools::persons_own(
        &crate::tools::resolved(&dest),
        &crate::tools::resolved(workspace),
    ) {
        return false;
    }
    // a new file that the folder's rules ignore is held by no save point
    before.files.contains_key(key) || store.holds(workspace, key)
}

/// Put what the helper changed in `copy`, from save point `start`, into
/// `workspace`: each file the folder still has as it was at `start`. A file
/// the folder changed too is left alone and named.
pub fn merge(store: &Store, start: &str, copy: &Path, workspace: &Path) -> Result<Merged> {
    merge_asking(store, start, copy, workspace, &|_, _| true)
}

/// As [`merge`], with every file put to `may` before it is written or
/// removed: its key, and where the copy has it, or nothing for a file the
/// helper removed. A file `may` says no to is left as the folder has it.
pub fn merge_asking(
    store: &Store,
    start: &str,
    copy: &Path,
    workspace: &Path,
    may: &dyn Fn(&str, Option<&Path>) -> bool,
) -> Result<Merged> {
    let before = store.manifest(start)?;
    // every file in the copy, whatever its ignore rules say now: a helper
    // that wrote `*` into .gitignore made every file of the project look
    // removed, and the files were then removed from the project
    let after = store.scan_whole(copy)?;
    let now = store.scan(workspace, false)?;
    let helped = Store::diff(&before, &after);
    let mut merged = Merged::default();
    let as_it_was = |key: &String| before.files.get(key) == now.files.get(key);
    for key in helped.changed.iter().chain(helped.added.iter()) {
        if !unasked(store, &before, workspace, key) {
            merged.asked.push(key.clone());
            continue;
        }
        if !as_it_was(key) {
            merged.held.push(key.clone());
            continue;
        }
        if !may(key, Some(&copy.join(key))) {
            merged.declined.push(key.clone());
            continue;
        }
        let dest = workspace.join(key);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(copy.join(key), &dest).with_context(|| format!("putting back {key}"))?;
        merged.applied.push(key.clone());
    }
    for key in &helped.removed {
        if !unasked(store, &before, workspace, key) {
            merged.asked.push(key.clone());
            continue;
        }
        if !as_it_was(key) {
            merged.held.push(key.clone());
            continue;
        }
        if !may(key, None) {
            merged.declined.push(key.clone());
            continue;
        }
        let gone = workspace.join(key);
        if gone.exists() {
            fs::remove_file(&gone).with_context(|| format!("removing {key}"))?;
        }
        merged.applied.push(key.clone());
    }
    merged.applied.sort();
    merged.held.sort();
    merged.asked.sort();
    Ok(merged)
}

impl Tool for Delegate {
    fn name(&self) -> &str {
        "delegate"
    }
    fn description(&self) -> &str {
        "Send a helper agent to make one change in the project, in a conversation of its own, and get back what it changed. Use it for a self-contained change that takes reading and editing several files, so that work does not fill up your conversation. Put the whole change in `task`, with what you already know and how to check it: it has seen nothing of this conversation. Sent alone, it works in the project itself and can run commands to check its change, each allowed or asked about as yours are. Several sent in one reply work at the same time, each in a copy of the project and with no commands: their changes are then put into the project, except files changed here meanwhile, which are named and left as they are; give them changes to different files."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task": {"type": "string", "description": "The change to make, in full, with what is already known."}
            },
            "required": ["task"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Write
    }
    /// sent together, each helper has a copy of the folder to itself
    fn apart(&self) -> bool {
        true
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        self.run_full(ctx, args).map(|returned| returned.text)
    }
    fn run_full(&self, ctx: &ToolCtx, args: &Value) -> Result<Returned> {
        let task = args
            .get("task")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if task.is_empty() {
            bail!("`task` is missing: say what change the helper should make");
        }
        // a copy holds every file, a hidden one too, and a helper's tools in
        // it would not know which: not offered with paths kept out of reach
        if ctx.rules.has_hidden() || ctx.rules.has_protected() {
            bail!("helpers that change files are not offered while paths are hidden or protected");
        }
        let store = Store::kept_in(&ctx.data, &ctx.workspace)?;
        // sent alone, it works in the project itself, where what the project
        // needs to build and test is: a copy holds what save points hold,
        // and the packages a project installs are not among that. the
        // sender's turn took its save point before this call, so undo puts
        // back what the helper did
        if !ctx.together && ctx.gate.is_some() {
            return self.help_here(ctx, task, &store);
        }
        let start = {
            let _one = one_at_the_folder();
            store.snapshot(&ctx.workspace)?
        };
        let n = SENT.fetch_add(1, Ordering::Relaxed);
        let copy = std::env::temp_dir().join(format!(
            "ibexx-helper-{}-{}-{n}",
            std::process::id(),
            crate::eventlog::now_ms()
        ));
        let helped = store
            .materialize(&start, &copy)
            .and_then(|_| self.help(ctx, task, Some(&copy), n));
        // only what a helper finished comes back: one that failed, was
        // stopped or ran out of turns left half a change, and half a change
        // in the project is worse than none
        // a helper in a copy writes there as it likes: the copy is its
        // own. what it changed is written into the project here, and each
        // file of that passes the sending agent's gate as that agent's own
        // write of it would: at once where writes are allowed, asked about
        // where they are asked about. one yes to the call was a yes to
        // whatever the helper went on to change
        let may = |key: &str, from: Option<&Path>| -> bool {
            let Some(gate) = &ctx.gate else {
                return true;
            };
            match from {
                Some(file) => {
                    let content = match fs::metadata(file).map(|meta| meta.len()) {
                        Ok(size) if size <= SHOWN_WHEN_ASKED => fs::read(file)
                            .ok()
                            .and_then(|bytes| String::from_utf8(bytes).ok())
                            .unwrap_or_else(|| "[not text]".to_string()),
                        Ok(size) => format!("[{size} bytes, too long to show]"),
                        Err(_) => String::new(),
                    };
                    (gate.0)(
                        "write_file",
                        &json!({"path": key, "content": content}),
                        Effect::Write,
                    )
                }
                None => (gate.0)("delete_file", &json!({"path": key}), Effect::Write),
            }
        };
        let merged = match &helped {
            Ok(helped) if helped.finished => {
                let _one = one_at_the_folder();
                Some(merge_asking(&store, &start, &copy, &ctx.workspace, &may))
            }
            _ => None,
        };
        // the copy goes whatever came of it, a copy half written out too
        let _ = fs::remove_dir_all(&copy);
        let helped = helped?;
        let mut text = helped.said;
        match merged {
            Some(merged) => {
                let merged = merged?;
                if !merged.applied.is_empty() {
                    text.push_str(&format!(
                        "\n\nPut into the project: {}.",
                        merged.applied.join(", ")
                    ));
                } else if merged.held.is_empty()
                    && merged.asked.is_empty()
                    && merged.declined.is_empty()
                {
                    text.push_str("\n\nThe helper changed no file.");
                } else {
                    text.push_str("\n\nNothing was put into the project.");
                }
                if !merged.asked.is_empty() {
                    text.push_str(&format!(
                        "\nNot put into the project, because a change there is asked about first or is held by no save point: {}. Make that change yourself if it is wanted.",
                        merged.asked.join(", ")
                    ));
                }
                if !merged.declined.is_empty() {
                    text.push_str(&format!(
                        "\nNot put into the project, because the person was asked and declined: {}.",
                        merged.declined.join(", ")
                    ));
                }
                if !merged.held.is_empty() {
                    text.push_str(&format!(
                        "\nLeft as the project has them, because they changed here while the helper worked: {}.",
                        merged.held.join(", ")
                    ));
                }
            }
            None => text.push_str(
                "\n\nNothing was put into the project: the helper did not finish, and what it had changed went with its copy.",
            ),
        }
        Ok(Returned {
            text,
            image: None,
            // what it used was paid for, also when it failed part way
            spent: helped.spent,
            failed: helped.failed,
        })
    }
}

/// What a helper came back with.
struct Helped {
    said: String,
    spent: Option<Spent>,
    /// it said it was done: only then do its changes come back
    finished: bool,
    /// it ended in an error
    failed: bool,
    /// the files its own write and edit calls changed, each as
    /// [`store_key`] gives it
    edited: Vec<String>,
}

/// A path a helper named in a write or an edit, as a save point names the
/// file: below `workspace`, slashes forward, and in the letters the file
/// system here tells apart. As the helper spelt it, `C:/repo/src/a.rs` and
/// `src/../src/a.rs` were not the `src/a.rs` the save point showed as
/// changed, and the helper's own edit was said to be a file its commands
/// had left behind.
fn store_key(workspace: &Path, named: &str) -> String {
    let below = crate::tools::lexical(workspace, named)
        .ok()
        .and_then(|path| path.strip_prefix(workspace).map(Path::to_path_buf).ok());
    match below {
        Some(below) => folded_key(&below.to_string_lossy()),
        None => folded_key(named.trim_start_matches("./")),
    }
}

/// A file's key with each part as the file system here takes it.
fn folded_key(key: &str) -> String {
    key.replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty())
        .map(|part| crate::tools::folded(std::ffi::OsStr::new(part)))
        .collect::<Vec<_>>()
        .join("/")
}

impl Delegate {
    /// A helper sent alone: it works in the project itself and may run
    /// commands, each through the gate of the agent that sent it. What it
    /// changed is said by name, also when it did not finish: nothing is
    /// taken back here, and the sender has to know what is now different.
    fn help_here(&self, ctx: &ToolCtx, task: &str, store: &Store) -> Result<Returned> {
        let n = SENT.fetch_add(1, Ordering::Relaxed);
        let before = store.snapshot(&ctx.workspace).ok();
        let helped = self.help(ctx, task, None, n)?;
        let mut text = helped.said;
        let changed: Option<Vec<String>> = before
            .as_deref()
            .and_then(|id| store.changed_since(id, &ctx.workspace).ok())
            .map(|diff| {
                let mut files: Vec<String> = diff
                    .changed
                    .into_iter()
                    .chain(diff.added)
                    .chain(diff.removed)
                    .collect();
                files.sort();
                files
            });
        if let Some(files) = changed {
            // what its own edits changed is the change it was sent for. what
            // its commands left behind, a test run's caches, is said apart
            // and in short: listed with the rest, five cache files stood
            // before the one file that mattered
            let (own, left): (Vec<String>, Vec<String>) = files
                .into_iter()
                .partition(|file| helped.edited.contains(&folded_key(file)));
            if own.is_empty() && left.is_empty() {
                text.push_str("\n\nNo file of the project was changed.");
            } else {
                if own.is_empty() {
                    text.push_str("\n\nIts own edits changed no file of the project.");
                } else if helped.finished {
                    text.push_str(&format!("\n\nChanged in the project: {}.", own.join(", ")));
                } else {
                    text.push_str(&format!(
                        "\n\nThe helper did not finish. What it had changed is in the project as it left it: {}. Check it, or put those files back.",
                        own.join(", ")
                    ));
                }
                if !left.is_empty() {
                    let shown: Vec<&str> = left.iter().take(3).map(String::as_str).collect();
                    text.push_str(&format!(
                        " Its commands left {} more file{} changed or made: {}{}.",
                        left.len(),
                        if left.len() == 1 { "" } else { "s" },
                        shown.join(", "),
                        if left.len() > shown.len() {
                            format!(", and {} more", left.len() - shown.len())
                        } else {
                            String::new()
                        }
                    ));
                }
            }
        }
        Ok(Returned {
            text,
            image: None,
            spent: helped.spent,
            failed: helped.failed,
        })
    }

    /// Run the helper, in `copy` or, with none, in the project itself: what
    /// it said, and what it used.
    fn help(&self, ctx: &ToolCtx, task: &str, copy: Option<&Path>, n: u64) -> Result<Helped> {
        let record = helper_dir(ctx, n);
        let log_path = record.join("events.jsonl");
        // in the project itself every write and every command passes the
        // gate of the agent that sent it: allowed where that agent's are,
        // asked about where its own would be. with writes allowed outright,
        // one yes to the `delegate` call was a yes to forty turns of edits
        // to any file, for a person who had set writes to be asked about.
        // a copy is the helper's own: the gate is asked when what it
        // changed is put into the project
        let policy = match (copy, &ctx.gate) {
            (None, Some(gate)) => Policy::allowing([Effect::Read]).with_approver(gate.0.clone()),
            _ => Policy::allowing([Effect::Read, Effect::Write]),
        };
        let agent = Agent {
            budget: match ctx.allowance.as_ref().and_then(Budget::tokens_left) {
                Some(left) => Budget::new(Some(left), None),
                None => Budget::unlimited(),
            },
            max_turns: MAX_TURNS,
            deadline: ctx.deadline,
            stop: ctx.stop.clone(),
            ..Agent::new(
                self.model.clone(),
                helping_tools(self.topo, copy.is_none()),
                policy,
                Arc::new(EventLog::open(&log_path)?),
                ToolCtx {
                    workspace: copy.unwrap_or(&ctx.workspace).to_path_buf(),
                    // no language server for a copy that is gone in a moment
                    diagnostics: copy.is_none().then(|| ctx.diagnostics.clone()).flatten(),
                    together: false,
                    // what is kept for a copy, its code map among it, is
                    // kept apart: written beside the project's own, the map
                    // of a copy with other file times would replace it, and
                    // the project's would be read from nothing again. a
                    // helper in the project itself reads and keeps the
                    // project's own: given a folder of its own too, it made
                    // the whole map again at every call and threw it away
                    data: match copy {
                        Some(_) => record.clone(),
                        None => ctx.data.clone(),
                    },
                    ..ctx.clone()
                },
            )
        };
        let mut messages = vec![Message::system(if copy.is_some() {
            HELPER_BRIEF
        } else {
            HELPER_BRIEF_HERE
        })];
        let outcome = agent.follow_up(&mut messages, task);
        // the copy's map is of no use once the copy is gone
        if copy.is_some() {
            let _ = fs::remove_dir_all(record.join("topo"));
        }
        let mut usage = Usage::default();
        // which file each of its write and edit calls named, and which went through
        let mut named: std::collections::HashMap<String, String> = Default::default();
        let mut edited: Vec<String> = Vec::new();
        for record in EventLog::read(&log_path)? {
            match record.event {
                Event::ModelResponse {
                    usage: used,
                    tool_calls,
                    ..
                } => {
                    usage.input_tokens += used.input_tokens;
                    usage.output_tokens += used.output_tokens;
                    usage.cache_read_tokens += used.cache_read_tokens;
                    usage.cache_write_tokens += used.cache_write_tokens;
                    for call in tool_calls {
                        if let ("write_file" | "edit_file", Some(path)) = (
                            call.name.as_str(),
                            call.args.get("path").and_then(Value::as_str),
                        ) {
                            named.insert(call.id, store_key(copy.unwrap_or(&ctx.workspace), path));
                        }
                    }
                }
                Event::ToolResult {
                    call_id, ok: true, ..
                } => {
                    if let Some(path) = named.remove(&call_id) {
                        if !edited.contains(&path) {
                            edited.push(path);
                        }
                    }
                }
                _ => {}
            }
        }
        let spent = Some(Spent {
            usage,
            searches: 0,
            model: self.model_name.clone(),
        });
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                return Ok(Helped {
                    said: format!("The helper failed: {error:#}"),
                    spent,
                    finished: false,
                    failed: true,
                    edited,
                })
            }
        };
        let said = outcome.text.unwrap_or_default();
        let (said, finished) = match outcome.stop {
            Stop::Done if !said.trim().is_empty() => (said, true),
            Stop::Done => (
                "The helper came back without saying what it did.".to_string(),
                true,
            ),
            Stop::Stopped => (
                "The helper was stopped before it was done.".to_string(),
                false,
            ),
            Stop::Budget(reason) => (
                format!("The helper stopped before it was done: {reason}."),
                false,
            ),
            _ => (
                "The helper ran out of turns before it was done.".to_string(),
                false,
            ),
        };
        Ok(Helped {
            said,
            spent,
            finished,
            failed: false,
            edited,
        })
    }
}

/// A folder of its own for one helper's record.
fn helper_dir(ctx: &ToolCtx, n: u64) -> PathBuf {
    let millis = crate::eventlog::now_ms();
    ctx.data
        .join("helpers")
        .join(format!("{millis:013}-{}-{n}", std::process::id()))
}
