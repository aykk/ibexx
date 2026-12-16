//! A climb started from the window, and its record.

use super::*;

/// Start a climb in a tab: the agent tries a change at a time, a change is
/// kept only when the score goes up, and the folder ends at the best version.
/// Answers at once; each try arrives as `ibexx-climb`, the end as
/// `ibexx-finished` with what the command line says at the end.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)] // the window names each one
pub(crate) fn start_climb(
    app: AppHandle,
    state: State<'_, Arc<Shared>>,
    tab: Option<u32>,
    workspace: String,
    task: String,
    score: String,
    holdout: Option<String>,
    hide: Option<Vec<String>>,
    protect: Option<Vec<String>>,
    attempts: Option<usize>,
    minutes: Option<u64>,
    model: String,
    effort: Option<String>,
) -> Result<(), String> {
    let (task, score) = (task.trim().to_string(), score.trim().to_string());
    if task.is_empty() {
        return Err("Say what the climb is for.".to_string());
    }
    let holdout = holdout
        .map(|command| command.trim().to_string())
        .filter(|command| !command.is_empty());
    // no command that prints a score: a reviewer compares each try with the
    // best so far, and a held-out command has no score to stand beside
    if score.is_empty() && holdout.is_some() {
        return Err("A held-out check needs a command that prints the score.".to_string());
    }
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
                        hide: hide.unwrap_or_default(),
                        protect: protect.unwrap_or_default(),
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

/// The files of a folder a climb's tries are kept from, from what the window
/// gave. Hidden: a try cannot read them, the data of the held-out check above
/// all, which a try that read it could fit its change to. Read-only: a try
/// can read them but not change them, the scoring script above all, which it
/// could otherwise rewrite to print a better number. A name that is not in
/// the folder is refused, so that a misspelt one does not guard nothing.
pub(crate) fn guard_of(
    workspace: &Path,
    hide: &[String],
    protect: &[String],
) -> Result<ibexx::tools::PathRules> {
    let named = |given: &[String]| -> Vec<String> {
        given
            .iter()
            .map(|path| path.trim().to_string())
            .filter(|path| !path.is_empty())
            .collect()
    };
    let (hidden, read_only) = (named(hide), named(protect));
    // said as the window names them, before the engine's own words for the rest
    for (kind, names) in [("Hidden", &hidden), ("Read-only", &read_only)] {
        if let Some(missing) = names.iter().find(|path| !workspace.join(path).exists()) {
            bail!("{kind} file {missing} is not in this folder.");
        }
    }
    ibexx::tools::PathRules::new(workspace, &hidden, &read_only)
        .context("Hidden and read-only files")
}

/// With a file hidden, a command of a try could still read it, and so could
/// the scoring command, which runs what a try wrote. The sandbox they then
/// run in. Where this machine has none the climb does not start: taking the
/// shell from the tries, as was done before, left the scoring command, and
/// a try that cannot ask for its score keeps nothing. None when nothing is
/// hidden.
pub(crate) fn hold_shell(
    workspace: &Path,
    rules: &ibexx::tools::PathRules,
) -> Result<Option<ibexx::sandbox::Sandbox>> {
    if !rules.has_hidden() {
        return Ok(None);
    }
    match rules.shell_sandbox(workspace) {
        Some(sandbox) => Ok(Some(sandbox)),
        // said as the window names the field, which is where it is shown
        None => bail!(
            "Hidden files need a sandbox, and this computer has none: {}.",
            ibexx::sandbox::Sandbox::how_to_get()
        ),
    }
}

/// The climb's two scoring commands. Both run the code a try wrote. With a
/// file hidden they run in a sandbox, as a try's shell does: outside one
/// that code read the hidden file as the person, and a try had only to ask
/// for the score to have it copied into view. The command that scores runs
/// in the shell's own sandbox. The held-out command is the one that reads
/// the hidden data, so it is kept only from the climb's record, which holds
/// the held-out numbers, and from changing a read-only file, and is let
/// into what the others are kept from.
pub(crate) fn scorers(
    score: String,
    holdout: Option<String>,
    sandbox: Option<&ibexx::sandbox::Sandbox>,
    rules: &ibexx::tools::PathRules,
    data: &Path,
) -> (ibexx::climb::Scorer, Option<ibexx::climb::Scorer>) {
    // only the score that decides is measured for its noise, as on the command line
    let visible = ibexx::climb::Scorer {
        noise_runs: 3,
        sandbox: sandbox.cloned(),
        ..ibexx::climb::Scorer::new(score)
    };
    let held = holdout.map(|command| ibexx::climb::Scorer {
        sandbox: sandbox.map(|shell| ibexx::sandbox::Sandbox {
            hidden: vec![data.to_path_buf()],
            protected: shell.protected.clone(),
            open: rules.sandbox().hidden,
            ..Default::default()
        }),
        ..ibexx::climb::Scorer::new(command)
    });
    (visible, held)
}

/// What a try starts from: the conversation of the tab the climb was started
/// in, where there is one in this folder, so that a try knows what the chat
/// before it found. A try was a new agent that knew the task and no more.
/// Not while a file is hidden: the chat was not kept from it, and may hold
/// what it says. Empty: a try starts from the task alone, as it did.
pub(crate) fn chat_for_tries(
    conversation: &Conversation,
    workspace: &Path,
    rules: &ibexx::tools::PathRules,
) -> Vec<Message> {
    if rules.has_hidden() || conversation.workspace.as_deref() != Some(workspace) {
        return Vec::new();
    }
    conversation.messages.clone()
}

/// The climb, told to the conversation it was started in when it is over:
/// what was asked for and what came of it, so that the person's next message
/// is answered by an agent that knows. Kept in the session's folder too, so
/// that a conversation opened again holds it. A conversation that has not
/// begun, or is another folder's, is left as it is.
pub(crate) fn tell_chat(
    conversation: &mut Conversation,
    workspace: &Path,
    asked: &str,
    came: &str,
) {
    if conversation.messages.is_empty() || conversation.workspace.as_deref() != Some(workspace) {
        return;
    }
    conversation.messages.push(Message::user(asked.to_string()));
    conversation
        .messages
        .push(Message::assistant(Some(came.to_string()), Vec::new()));
    let Some(dir) = &conversation.session_dir else {
        return;
    };
    // should this fail, the next message's first step writes it again
    let _ = save_conversation(dir, &conversation.messages);
    // and in the record the conversation is drawn from when it is opened again
    if let Ok(log) = EventLog::open(dir.join("events.jsonl")) {
        let _ = log.append(Event::UserMessage {
            text: asked.to_string(),
            pictures: 0,
        });
        let _ = log.append(Event::ModelResponse {
            text: Some(came.to_string()),
            tool_calls: Vec::new(),
            usage: Default::default(),
            model: None,
            writing_ms: None,
        });
    }
}

/// What the conversation is told a climb came to: the climb's closing lines,
/// and each try with what became of it and why.
pub(crate) fn what_came(closing: &str, attempts: &[ibexx::climb::Attempt]) -> String {
    let mut came = closing.to_string();
    for attempt in attempts {
        let why = attempt
            .note
            .as_deref()
            .or(attempt.reason.as_deref())
            .unwrap_or_default();
        came.push_str(&format!(
            "\nTry {}: {}. {why}",
            attempt.attempt,
            format!("{:?}", attempt.verdict).to_lowercase()
        ));
    }
    came
}

/// Who decides in a climb with no scoring command: a reviewer that reads the
/// folder as a try does, kept from the same files, on the tab's model. It
/// only reads. Each try it is asked twice, the two versions swapped, and the
/// try is kept only when both answers name it: two more requests a try.
pub(crate) fn reviewer_of(
    workspace: &Path,
    data: &Path,
    stop: &Arc<AtomicBool>,
    rules: &ibexx::tools::PathRules,
    model: &Arc<dyn Model>,
    tools: &Registry,
    deadline: Option<std::time::Instant>,
) -> ibexx::judge::Reviewer {
    ibexx::judge::Reviewer {
        model: model.clone(),
        ctx: ToolCtx::new(workspace)
            .with_data(data.to_path_buf())
            .with_rules(rules.clone()),
        with_map: tools.get("topo").is_some(),
        budget: ibexx::budget::Budget::unlimited(),
        deadline,
        stop: Some(stop.clone()),
    }
}

/// What a try's tools work in: the folder, and the files of it they are kept
/// from. The file tools refuse those, and a try's commands run in `sandbox`
/// when a file is hidden; a command that changes one anyway is found when
/// the try is over, and the try is thrown away.
pub(crate) fn ctx_of_try(
    workspace: &Path,
    data: &Path,
    stop: &Arc<AtomicBool>,
    rules: &ibexx::tools::PathRules,
    sandbox: Option<&ibexx::sandbox::Sandbox>,
) -> ToolCtx {
    ToolCtx::new(workspace)
        .with_data(data.to_path_buf())
        .with_stop(stop.clone())
        .with_rules(rules.clone())
        .with_sandbox(sandbox.cloned())
}

/// Asked before a climb starts from the window: do the hidden and read-only
/// files it names exist in the folder, and can a hidden one be kept hidden
/// on this machine. Refused here, nothing starts and what was typed stays as
/// it is.
#[tauri::command(async)]
pub(crate) fn climb_guard(
    workspace: String,
    hide: Vec<String>,
    protect: Vec<String>,
) -> Result<(), String> {
    let folder = PathBuf::from(&workspace);
    let folder = folder
        .canonicalize()
        .map_err(|_| format!("The folder {workspace} was not found."))?;
    let rules = guard_of(&folder, &hide, &protect).map_err(|problem| format!("{problem:#}"))?;
    hold_shell(&folder, &rules)
        .map(|_| ())
        .map_err(|problem| format!("{problem:#}"))
}

/// What the person said while a climb ran. In a chat a note reaches the
/// agent at its next step. A climb's try is a new agent each time and knows
/// nothing of the one before, so here a note holds for the rest of the
/// climb: the try running now reads it at its next step, and every try after
/// it is told it with the task.
#[derive(Default)]
pub(crate) struct Notes {
    /// every note, in the order they came
    said: Vec<String>,
    /// the ones no try has taken in yet
    unread: Vec<String>,
    /// the inbox of the try running now. None between tries, while the score is taken
    inbox: Option<PathBuf>,
}

impl Notes {
    /// A note from the person: kept for the tries to come, and left for the
    /// one running now to read at its next step.
    pub(crate) fn take(&mut self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.said.push(text.to_string());
        self.unread.push(text.to_string());
        if let Some(inbox) = &self.inbox {
            ibexx::agent::leave_note(inbox, text)?;
        }
        Ok(())
    }

    /// A try begins: `prompt` with the notes so far after it, and from here
    /// a note goes to `inbox` too. The window marks a note as read when it
    /// sees its words in a message the agent took in, and the prompt is one.
    pub(crate) fn begin(&mut self, prompt: &str, inbox: PathBuf) -> String {
        self.inbox = Some(inbox);
        self.unread.clear();
        if self.said.is_empty() {
            return prompt.to_string();
        }
        let mut told = format!(
            "{prompt}\n\nThe person said this while the climb ran. It holds for this attempt too:\n"
        );
        for note in &self.said {
            told.push_str("- ");
            told.push_str(note);
            told.push('\n');
        }
        told
    }

    /// The try is over. What it read of its inbox it has read; a note still
    /// lying there came too late for it, and waits for the next try.
    pub(crate) fn end(&mut self) {
        let left = self
            .inbox
            .take()
            .and_then(|inbox| ibexx::agent::take_note(&inbox).ok().flatten())
            .unwrap_or_default();
        self.unread
            .retain(|note| left.lines().any(|line| line == note));
    }

    /// The notes no try took in, when the climb is over: handed back to the
    /// person, as a note is that a stopped chat never read.
    pub(crate) fn unread(&self) -> Option<String> {
        (!self.unread.is_empty()).then(|| self.unread.join("\n"))
    }
}

/// For the length of a climb, the tab takes notes for it; when the climb
/// ends, however it ends, the tab's notes are a chat's again.
struct Noting<'a>(&'a Tab);

impl Drop for Noting<'_> {
    fn drop(&mut self) {
        *self.0.climb.lock().expect("climb lock") = None;
    }
}

/// What a climb started from the window asked for.
pub(crate) struct Climbing {
    pub(crate) task: String,
    pub(crate) score: String,
    pub(crate) holdout: Option<String>,
    /// Paths a try may not read, as the window gave them.
    pub(crate) hide: Vec<String>,
    /// Paths a try may read but not change, as the window gave them.
    pub(crate) protect: Vec<String>,
    pub(crate) attempts: usize,
    pub(crate) minutes: Option<u64>,
}

/// Run a climb in a tab's folder to its end, as `ibexx climb` does: the same
/// loop, the same scoring and the same words at the end. Each try is the
/// tab's agent, which asks the person in the tab as a message does, and
/// Stop ends the climb as Ctrl-C ends it on the command line. A try has the
/// built-in tools, the score, the person's hooks and rules, and what a
/// message's agent in the tab is given: skills, the web, helpers, a browser
/// and their tool servers, less what could reach a file kept from it. What a
/// try does is shown in the
/// tab as a message's work is, and a note the person leaves meanwhile
/// reaches the try running and every try after it.
pub(crate) fn climb_in(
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
    let Models {
        main: engine,
        helper,
    } = models_for(model, effort)?;
    let engine = with_fallbacks(app, shared.id, engine, model, effort)?;
    let home = ibexx::home::dir();
    let kept = Arc::new(Allowed::for_workspace(home.as_deref(), &workspace)?);
    let policy = policy_for(app, shared, kept);
    // a climb keeps every file, so a try cannot leave a poisoned grader where a restore would not look
    let store = store_of(&workspace)?.tracking_ignored(true);
    let data = ibexx::home::project_data(&workspace);
    let record = stamped(&data.join("climbs"))?.join("climb.jsonl");
    let mut tools = Registry::builtin();
    let rules = guard_of(&workspace, &asked.hide, &asked.protect)?;
    let sandbox = hold_shell(&workspace, &rules)?;
    // the Score left blank: no command decides, a reviewer does
    let judged = asked.score.is_empty();
    // the tab's conversation so far: what each try starts from, and what is told the climb when it ends
    let chat = chat_for_tries(
        &shared.conversation.lock().expect("conversation lock"),
        &workspace,
        &rules,
    );
    let asked_for = format!(
        "[The person started a climb in this folder. Goal: {}\n{}, {} tries. What follows is what came of it.]",
        asked.task,
        if judged {
            "Each try judged by a reviewer".to_string()
        } else {
            format!("Scored by `{}`", asked.score)
        },
        asked.attempts
    );
    let (visible, held) = scorers(asked.score, asked.holdout, sandbox.as_ref(), &rules, &data);
    // the agent can run the scoring command itself: a try that cannot check its change works blind
    if !judged {
        tools.register(Arc::new(ibexx::climb::ScoreTool {
            scorer: visible.clone(),
            goal: ibexx::climb::Goal::Max,
        }));
    }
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
    // and what a message's agent in this tab is given: their skills, the web,
    // helpers, a browser, their tool servers. a try had none of these, and
    // worked without what the chat it was started from had
    let only = set
        .skills_from
        .as_deref()
        .and_then(|words| ibexx::skills::sources(words).ok());
    let extra: Vec<PathBuf> = set.skills_dirs.iter().map(PathBuf::from).collect();
    let found = ibexx::skills::find_with(
        &workspace,
        home.as_deref(),
        ibexx::home::person().as_deref(),
        only.as_deref(),
        &extra,
    );
    work::give_tools(
        app, shared, &workspace, &set, &engine, &helper, &rules, found, &mut tools,
    )?;
    let shorten_by = set
        .shorten_by
        .as_deref()
        .map(str::parse)
        .transpose()
        .map_err(|said: String| anyhow!("in your settings file: {said}"))?
        .unwrap_or_default();
    let deadline = asked
        .minutes
        .map(|minutes| std::time::Instant::now() + Duration::from_secs(minutes * 60));
    // the reviewer of a climb with no scoring command, as on the command line
    let reviewer = judged.then(|| {
        reviewer_of(
            &workspace,
            &data,
            &shared.stop,
            &rules,
            &engine,
            &tools,
            deadline,
        )
    });
    let climb = ibexx::climb::Climb {
        workspace: &workspace,
        store: &store,
        rules: &rules,
        task: asked.task,
        score: visible,
        holdout: held,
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
        judge: reviewer
            .as_ref()
            .map(|reviewer| reviewer as &dyn ibexx::judge::Judge),
    };
    // from here a note the person leaves is the climb's
    *shared.climb.lock().expect("climb lock") = Some(Notes::default());
    let _noting = Noting(shared);
    let mut runner = |attempt: usize, prompt: &str| -> Result<ibexx::climb::AttemptRun> {
        let session_dir = stamped(&data.join("sessions"))?;
        ibexx::sessions::claim(home.as_deref(), &workspace, &session_dir)?;
        let log = Arc::new(EventLog::open(session_dir.join("events.jsonl"))?);
        // the tab is told a try has begun: the engine's record has a line
        // for a try only once it is over, and the window showed nothing of
        // one that ran for minutes. the side panel starts over with it,
        // since a try's plan is its own
        {
            let mut tracker = shared.status.lock().expect("status lock");
            *tracker = Tracker::new();
            let _ = app.emit("ibexx-status", on_tab(shared.id, tracker.status()));
        }
        let _ = app.emit(
            "ibexx-climb",
            on_tab(
                shared.id,
                serde_json::json!({ "type": "trying", "attempt": attempt }),
            ),
        );
        // what a try does is shown as a message's work is: each step, its
        // plan in the side panel, a question answered, and what it spent
        watch(app, shared, &log, false);
        log.append(Event::Model {
            name: model.to_string(),
        })?;
        let inbox = session_dir.join("inbox");
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&inbox)?;
        // the notes so far go with the task, and one left from here on is read at the try's next step
        let prompt = shared
            .climb
            .lock()
            .expect("climb lock")
            .as_mut()
            .map_or_else(
                || prompt.to_string(),
                |notes| notes.begin(prompt, inbox.clone()),
            );
        let budget = ibexx::budget::Budget::unlimited();
        let agent = Agent {
            budget: budget.clone(),
            inbox: Some(inbox),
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
                ctx_of_try(&workspace, &data, &shared.stop, &rules, sandbox.as_ref()),
            )
        };
        // from the chat the climb was started in, where there is one: it knows what was found there
        let outcome = if chat.is_empty() {
            agent.run(&prompt)
        } else {
            agent.follow_up(&mut chat.clone(), &prompt)
        };
        // a job the try left running is its work, and ends with it
        ibexx::jobs::end_in(&workspace);
        // a note that came too late for this try waits for the next
        {
            let _order = shared.ending.lock().expect("ending lock");
            if let Some(notes) = shared.climb.lock().expect("climb lock").as_mut() {
                notes.end();
            }
        }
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
    // a note no try took in goes back to the person, and is not lost with the climb
    let unread = {
        let _order = shared.ending.lock().expect("ending lock");
        shared
            .climb
            .lock()
            .expect("climb lock")
            .take()
            .and_then(|notes| notes.unread())
    };
    let closing = ibexx::climb::closing_lines(&report, ibexx::climb::Goal::Max, &record).join("\n");
    // the conversation the climb was started in is told what came of it
    tell_chat(
        &mut shared.conversation.lock().expect("conversation lock"),
        &workspace,
        &asked_for,
        &what_came(&closing, &report.attempts),
    );
    Ok(Finished {
        text: Some(closing),
        stop: if report.ended == ibexx::climb::Ended::Stopped {
            "stopped".to_string()
        } else {
            "done".to_string()
        },
        turns: report.attempts.len(),
        error: None,
        next: None,
        unread,
    })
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
pub(crate) fn climb_record(workspace: String) -> Result<Option<Vec<serde_json::Value>>, String> {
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
