//! One turn of work for a tab: the agent made, its tools and gate set, the message run to its end.

use super::*;

/// The Anthropic key: the one saved from the window, or else the one in the
/// environment.
pub(crate) fn api_key() -> Option<String> {
    pick_key(
        saved_text("anthropic.key"),
        std::env::var("ANTHROPIC_API_KEY").ok(),
    )
}

/// The key entered in the window comes first. The other way round, a stale
/// key in the environment was a dead end: the provider refused it, the
/// window asked for another, and the one typed in was never used.
pub(crate) fn pick_key(saved: Option<String>, environment: Option<String>) -> Option<String> {
    [saved, environment]
        .into_iter()
        .flatten()
        .map(|key| key.trim().to_string())
        .find(|key| !key.is_empty())
}

/// Run a turn, and come back with an ending even when it panicked. Without
/// this a panic anywhere in a turn left the window on "Working" for good:
/// nothing said the work was over, and every later message was refused.
pub(crate) fn guarded(turn: impl FnOnce() -> Result<Finished>) -> Finished {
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
pub(crate) fn detail_of(tool: &str, args: &Value) -> String {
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
        // several places of one file in one call: each as it would be shown alone
        "edit_file" if args.get("edits").and_then(Value::as_array).is_some() => {
            let mut shown = text.clone();
            for edit in args["edits"].as_array().into_iter().flatten() {
                shown.push_str(&format!(
                    "\n\n- {}\n+ {}",
                    edit.get("old").and_then(Value::as_str).unwrap_or(""),
                    edit.get("new").and_then(Value::as_str).unwrap_or("")
                ));
            }
            shown
        }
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
pub(crate) fn printable_lines(text: &str) -> String {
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
pub(crate) fn helper_dir() -> PathBuf {
    let dir = ibexx::home::dir()
        .map(|home| home.join("browser"))
        .unwrap_or_else(|| std::env::temp_dir().join("ibexx-browser"));
    let _ = fs::create_dir_all(&dir);
    dir
}

pub(crate) fn stamped(dir: &Path) -> Result<PathBuf> {
    let millis = ibexx::eventlog::now_ms();
    let path = dir.join(format!("{millis}-{}", std::process::id()));
    fs::create_dir_all(&path).with_context(|| format!("creating {}", path.display()))?;
    Ok(path)
}

/// How many pictures go with one message.
pub(crate) const MAX_PICTURES: usize = 5;

/// The efforts a model can be asked to think at.
pub(crate) const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// What a session's record takes in is shown in its tab as it happens: each
/// event, and where the work stands by it, for the side panel. A message's
/// turn is watched this way, and so is each try of a climb. `flagged` is for
/// the tab's own conversation: a try is a session of its own, and what it did
/// is not held against the conversation's next reply.
pub(crate) fn watch(app: &AppHandle, shared: &Arc<Tab>, log: &EventLog, flagged: bool) {
    log.observe({
        let (app, shared) = (app.clone(), shared.clone());
        move |event| {
            let _ = app.emit("ibexx-event", on_tab(shared.id, event));
            let at = ibexx::eventlog::now_ms();
            {
                let mut tracker = shared.status.lock().expect("status lock");
                if tracker.take(event, at) {
                    let _ = app.emit("ibexx-status", on_tab(shared.id, tracker.status()));
                }
            }
            if flagged {
                let mut flags = shared.flags.lock().expect("flags lock");
                let before = flags.flags().len();
                if flags.take(event) {
                    for flag in &flags.flags()[before..] {
                        let _ = app.emit("ibexx-flag", on_tab(shared.id, flag));
                    }
                }
            }
        }
    });
}

/// What an agent of a tab is given beyond the built-in tools, from the
/// person's settings: their skills, the code map's tools, name lookup, the
/// web, helpers, the script tool, a browser and their tool servers. A
/// message and a try of a climb are given them by this one function: a try
/// had the built-in tools alone, and worked without what the chat beside it
/// had. `rules` are the files a climb keeps from its tries. Where one is
/// hidden, what could read it past the file tools is left out: the browser
/// and the tool servers, as the command line refuses `--mcp` with `--hide`.
/// Where any file is guarded, so are the helpers that change things, whose
/// copy of the folder would hold it.
#[allow(clippy::too_many_arguments)] // each is one thing the tools are made from
pub(crate) fn give_tools(
    app: &AppHandle,
    shared: &Arc<Tab>,
    workspace: &Path,
    set: &ibexx::settings::Settings,
    model: &Arc<dyn Model>,
    helper: &Option<(Arc<dyn Model>, String)>,
    rules: &ibexx::tools::PathRules,
    found: Vec<ibexx::skills::Skill>,
    tools: &mut Registry,
) -> Result<()> {
    own_tools(set, model, helper, rules, found, tools);
    if !may_reach_outside(rules) {
        return Ok(());
    }
    // a browser to drive, when the switch is on. its tools reach the network,
    // so the gate asks before the first one.
    if let Some(helper) = browser_for(app, shared, workspace)? {
        // the app's own helper, switched on by the person for one purpose
        for tool in mcp::tools_of(&helper, Effect::Network)? {
            tools.register(tool);
        }
    }
    // the person's own tool servers. a server can do anything its command
    // can, so each call is asked about, as on the command line.
    for server in servers_for(app, shared, workspace, &set.mcp, &set.mcp_headers) {
        match mcp::tools_of(&server, Effect::Irreversible) {
            Ok(found) => found.into_iter().for_each(|tool| tools.register(tool)),
            Err(error) => {
                let _ = app.emit(
                    "ibexx-servers",
                    format!("The tool server {} gave no tools: {error:#}", server.name()),
                );
                forget_server(&shared.common.servers, workspace, &server);
            }
        }
    }
    Ok(())
}

/// Whether an agent kept from `rules` may have the browser and the person's
/// tool servers: not while a file is hidden, which either could read.
pub(crate) fn may_reach_outside(rules: &ibexx::tools::PathRules) -> bool {
    !rules.has_hidden()
}

/// The part of [`give_tools`] that is the engine's own and starts nothing
/// outside it: skills, the code map's tools, name lookup, the web, helpers
/// and the script tool.
pub(crate) fn own_tools(
    set: &ibexx::settings::Settings,
    model: &Arc<dyn Model>,
    helper: &Option<(Arc<dyn Model>, String)>,
    rules: &ibexx::tools::PathRules,
    found: Vec<ibexx::skills::Skill>,
    tools: &mut Registry,
) {
    ibexx::skills::register(tools, rules, found);
    // the code map, when the person's settings turn it on
    if ibexx::settings::topo_tools_on(set.topo_tools) {
        ibexx::topo::register(tools);
    }
    // asking the project's language server about a name, where the settings ask for it
    if set.lookup.unwrap_or(false) {
        ibexx::nav::register(tools);
    }
    // searching the web and reading a page. the gate asks before either.
    ibexx::web::register(tools, model);
    // consult agents: helpers that read and report. on the small model, like
    // lookups: the same answers in our tests, and a consult agent reads a lot.
    match helper {
        Some((small, name)) => ibexx::consult::register(
            tools,
            small,
            Some(name.clone()),
            ibexx::settings::topo_tools_on(set.topo_tools),
            ibexx::settings::consult_map(set.topo),
        ),
        None => ibexx::consult::register(
            tools,
            model,
            None,
            ibexx::settings::topo_tools_on(set.topo_tools),
            ibexx::settings::consult_map(set.topo),
        ),
    }
    // helpers that change things, in copies of the folder, when the settings ask for them
    if set.delegate == Some(true) && rules.is_empty() {
        ibexx::delegate::register(
            tools,
            model,
            None,
            ibexx::settings::topo_tools_on(set.topo_tools),
        );
    }
    // the script tool, when the settings ask for it, as on the command line.
    // a script can do what a shell command can, so it is there where the shell is
    if set.scripting == Some(true) && tools.get("shell").is_some() {
        tools.register(Arc::new(ibexx::script::ScriptTool));
    }
}

/// Run one message from the person to its end.
#[allow(clippy::too_many_arguments)] // each is one thing the message came with
pub(crate) fn turn(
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
            *shared.flags.lock().expect("flags lock") = ibexx::flags::Watch::new();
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
    watch(app, shared, &log, true);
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
    // skills, the web, helpers, a browser, the person's tool servers: what the
    // settings give an agent of this tab. nothing is kept from a message's agent
    give_tools(
        app,
        shared,
        &workspace,
        &set,
        &model,
        &helper,
        &ibexx::tools::PathRules::default(),
        found,
        &mut tools,
    )?;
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
pub(crate) fn policy_for(app: &AppHandle, shared: &Arc<Tab>, kept: Arc<Allowed>) -> Policy {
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

/// A message sent to be worked on until it is done: the commands that have
/// to pass, `auto` for the ones the project comes with, and whether a fresh
/// reviewer has to agree.
#[derive(Clone, Debug)]
pub(crate) struct Checked {
    pub(crate) until: Vec<String>,
    pub(crate) review: bool,
}
