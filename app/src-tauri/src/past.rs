//! Earlier sessions: listed, opened again, put back to a save point, and what changed in them.

use super::*;

/// An earlier session of a folder, as the side panel lists it.
#[derive(Serialize)]
pub(crate) struct Past {
    pub(crate) name: String,
    pub(crate) first: String,
    pub(crate) last: Option<String>,
    pub(crate) ago: String,
    /// when it was last worked in, so the sessions of several folders can be put in one order
    pub(crate) last_ms: u64,
    /// the one the window is showing now
    pub(crate) current: bool,
    /// started on this computer or picked here before. false for one that
    /// came with the folder, which the window marks as such.
    pub(crate) ours: bool,
}

/// The sessions of a folder that can be carried on, the one worked in most
/// recently first.
#[tauri::command(async)]
pub(crate) fn sessions(
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    workspace: String,
) -> Vec<Past> {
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
pub(crate) struct Opened {
    pub(crate) records: Vec<ibexx::eventlog::Record>,
    /// for the plan in the side panel. handed back with the log: sent ahead
    /// of it as an event, the page wiped it when it cleared itself.
    pub(crate) status: ibexx::status::Status,
    /// written as the last turn ended and never read. back to the person:
    /// left in the inbox it went along with their next message.
    pub(crate) unread: Option<String>,
    /// what the person said to the agent's choices in this session
    pub(crate) verdicts: Verdicts,
    /// what the record says against its work, each at the place it was raised
    pub(crate) flags: Vec<Raised>,
}

/// A flag and the place in the record where it was raised: the window draws
/// it under the reply of the turn that holds that place.
#[derive(Serialize, Debug, PartialEq)]
pub(crate) struct Raised {
    pub(crate) at: usize,
    #[serde(flatten)]
    pub(crate) flag: ibexx::flags::Flag,
}

/// The flags of a record, each at its place, and the reducer that read them,
/// to go on with as the conversation does.
pub(crate) fn raised(records: &[ibexx::eventlog::Record]) -> (ibexx::flags::Watch, Vec<Raised>) {
    let mut watch = ibexx::flags::Watch::new();
    let mut found = Vec::new();
    for (at, record) in records.iter().enumerate() {
        let before = watch.flags().len();
        if watch.take(&record.event) {
            found.extend(
                watch.flags()[before..]
                    .iter()
                    .cloned()
                    .map(|flag| Raised { at, flag }),
            );
        }
    }
    (watch, found)
}

/// The person's word on the choices the agent says it made on its own: the
/// ones they approved and the ones they rejected, each by its text. Kept in
/// the session's folder: held by the page alone, a tick was gone when the
/// session was opened again.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub(crate) struct Verdicts {
    pub(crate) approved: Vec<String>,
    pub(crate) rejected: Vec<String>,
}

pub(crate) fn verdicts_file(session: &Path) -> PathBuf {
    session.join("choices.json")
}

/// A session's verdicts. None where none was kept, or the file does not read.
pub(crate) fn verdicts_in(session: &Path) -> Verdicts {
    fs::read(verdicts_file(session))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Keep a verdict on one choice. A later word on the same choice replaces
/// the earlier one.
pub(crate) fn keep_verdict(session: &Path, choice: &str, approved: bool) -> Result<Verdicts> {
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
pub(crate) fn judge(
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
pub(crate) fn open_session(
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
        let mut notes = ibexx::tools::folder_note(&workspace);
        notes.push_str(&ibexx::memory::opening(
            ibexx::home::dir().as_deref(),
            &workspace,
        ));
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
        let (watch, flags) = raised(&records);
        *state.flags.lock().expect("flags lock") = watch;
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
            flags,
        })
    };
    reopen().map_err(|error| format!("{error:#}"))
}

/// Put the folder back as it was at a save point. What it holds now is kept
/// as a save point of its own first, and the agent is told what was put
/// back. Says what that changed.
#[tauri::command(async)]
pub(crate) fn restore(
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
pub(crate) fn store_of(workspace: &Path) -> Result<Store> {
    Ok(
        Store::kept_in(ibexx::home::project_data(workspace), workspace)?
            .remembering_for(ibexx::home::dir().as_deref(), workspace),
    )
}

#[tauri::command(async)]
pub(crate) fn changed_files(workspace: String, id: String) -> Result<Vec<String>, String> {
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

/// What changed since a save point that a person would want to know of,
/// read off the files: packages added, stubs left, tests weakened, then the
/// plain files changed. See `ibexx::noticed`.
#[tauri::command(async)]
pub(crate) fn noticed(
    workspace: String,
    id: String,
) -> Result<Vec<ibexx::noticed::Noticed>, String> {
    let find = || -> Result<Vec<ibexx::noticed::Noticed>> {
        let workspace = PathBuf::from(&workspace).canonicalize()?;
        ibexx::noticed::since(&store_of(&workspace)?, &id, &workspace)
    };
    find().map_err(|error| format!("{error:#}"))
}

/// One file as it is now, held against what it was at a save point: the
/// lines that were added and removed, for the window to show.
#[tauri::command(async)]
pub(crate) fn file_diff(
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
