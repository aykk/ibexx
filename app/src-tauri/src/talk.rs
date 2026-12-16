//! What the person sends while a tab works or waits: a message, a note, an answer, Stop.

use super::*;

/// The file the agent reads notes from, once the conversation has one.
pub(crate) fn inbox_of(shared: &Tab) -> Option<PathBuf> {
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
pub(crate) fn send(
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
pub(crate) fn wait_for_folder(
    app: &AppHandle,
    shared: &Arc<Tab>,
    workspace: &str,
) -> Option<FolderHeld> {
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

/// Call for the person when the window is not the one they are looking at:
/// the taskbar button flashes on Windows, the dock icon bounces on a Mac.
/// `waiting` is for work that stands still until they answer, which keeps
/// calling. Work that is done calls once.
pub(crate) fn nudge(app: &AppHandle, waiting: bool) {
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
pub(crate) fn leftover(
    inbox: Option<&Path>,
    finished: &Finished,
) -> (Option<String>, Option<String>) {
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
pub(crate) fn note(
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    text: String,
) -> Result<(), String> {
    let state = state.tab(tab);
    let _order = state.ending.lock().expect("ending lock");
    if !state.busy.load(Ordering::SeqCst) {
        return Err("Nothing is running to take a note.".to_string());
    }
    // a climb keeps its notes itself: each of its tries is a session of its
    // own, and the tab's has no part in it
    if let Some(notes) = state.climb.lock().expect("climb lock").as_mut() {
        return notes.take(text.trim()).map_err(|e| e.to_string());
    }
    let inbox = inbox_of(&state).ok_or("The session has not started yet.")?;
    leave_note(&inbox, text.trim()).map_err(|e| e.to_string())
}

/// A tab closed in the window: its work is stopped and its session let go.
/// A step under way finishes first, and the session's file is let go when
/// nothing holds the session any more.
#[tauri::command]
pub(crate) fn close_tab(state: State<'_, Arc<Shared>>, tab: u32) {
    if let Some(gone) = state.tabs.lock().expect("tabs lock").remove(&tab) {
        gone.stop.store(true, Ordering::SeqCst);
    }
}

/// Stop after the step now under way.
#[tauri::command]
pub(crate) fn stop(state: State<'_, Arc<Shared>>, tab: Option<u32>) {
    state.tab(tab).stop.store(true, Ordering::SeqCst);
}

/// The person's answer to a step that asked. `always` covers everything of
/// that kind for the rest of the session. `forever` remembers this one
/// command or tool for good, in this project.
#[tauri::command]
pub(crate) fn answer(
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
pub(crate) fn answers(open: u64, id: u64) -> bool {
    open == id
}

/// Forget the conversation and start a fresh one with the next message.
#[tauri::command(async)]
pub(crate) fn new_conversation(
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
) -> Result<(), String> {
    let state = state.tab(tab);
    let _claim = Claim::take(&state.busy, "Still working on the last message.")?;
    *state.conversation.lock().expect("conversation lock") = Conversation::default();
    state.allowed.lock().expect("allowed lock").clear();
    state.write_asks.store(false, Ordering::SeqCst);
    state.unwritten.lock().expect("unwritten lock").clear();
    *state.status.lock().expect("status lock") = Tracker::new();
    *state.flags.lock().expect("flags lock") = ibexx::flags::Watch::new();
    // a new conversation gets a fresh browser, with nothing left open in
    // it. this tab's: another tab's work goes on in its own
    *state.browser.lock().expect("tab browser lock") = None;
    Ok(())
}
