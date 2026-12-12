//! The settings screen: what is switched on, the skills, the fallback models, the tool servers, the browser.

use super::*;

/// Switch the browser on or off. Off closes the browser at once. On takes
/// effect with the next message, which is when the helper is started.
#[tauri::command(async)]
pub(crate) fn browser(state: State<'_, Arc<Shared>>, on: bool) -> Result<(), String> {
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

/// One of the places skills come from, for the box that asks whose to keep.
#[derive(Serialize)]
pub(crate) struct SkillSource {
    pub(crate) word: &'static str,
    pub(crate) name: &'static str,
    pub(crate) count: usize,
    pub(crate) on: bool,
}

/// Whose skills were found, and whether the person has said whose to read.
#[derive(Serialize)]
pub(crate) struct SkillsFound {
    pub(crate) chosen: bool,
    pub(crate) sources: Vec<SkillSource>,
}

/// The skills on disk, counted by whose they are. Every source is counted,
/// switched on or not, so the person sees what a switch would bring.
#[tauri::command(async)]
pub(crate) fn skills(workspace: Option<String>) -> SkillsFound {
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
pub(crate) fn keep_skills(sources: Vec<String>) -> Result<(), String> {
    let keep = || -> Result<()> {
        ibexx::skills::sources(&sources)?;
        let home =
            ibexx::home::dir().ok_or_else(|| anyhow!("no home folder to keep the choice in"))?;
        ibexx::settings::keep_skills_from(&home, &sources)
    };
    keep().map_err(|error| format!("{error:#}"))
}

/// What the settings screen shows: each switch as it stands, defaults
/// counted in, and the lists a person would otherwise edit by hand.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub(crate) struct Prefs {
    /// the code map and its tools
    pub(crate) topo: bool,
    /// the map for helpers that look things up. they have it where the
    /// file says nothing, so the switch reads off while they use it: the
    /// window says so beside the switch
    pub(crate) topo_helpers: bool,
    /// edits checked by a language server
    pub(crate) diagnostics: bool,
    /// long conversations shortened
    pub(crate) shorten: bool,
    /// the size in tokens past which they are, while that is on: the
    /// person's own or 100,000. 100,000 while it is off
    pub(crate) shorten_at: u64,
    /// the most files the code map keeps
    pub(crate) topo_files: u64,
    /// helpers that change things
    pub(crate) delegate: bool,
    /// the script tool
    pub(crate) scripting: bool,
    /// the tool that asks a language server where a name is defined and used
    pub(crate) lookup: bool,
    /// models asked when the one picked keeps failing, in order
    pub(crate) fallback: Vec<String>,
    pub(crate) servers: Vec<ServerPref>,
    /// where all of this is kept
    pub(crate) file: String,
}

/// One tool server: its name, the command or address, and the headers its
/// requests carry when it is at an address.
#[derive(Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct ServerPref {
    pub(crate) name: String,
    pub(crate) target: String,
    #[serde(default)]
    pub(crate) headers: Vec<(String, String)>,
}

pub(crate) fn prefs_of(set: &ibexx::settings::Settings, home: &Path) -> Prefs {
    Prefs {
        topo: ibexx::settings::topo_on(set.topo),
        topo_helpers: ibexx::settings::consult_map(set.topo),
        diagnostics: ibexx::settings::diagnostics_on(None, set.diagnostics, false),
        shorten: ibexx::settings::shorten_at(None, set.shorten_at).is_some(),
        shorten_at: ibexx::settings::shorten_at(None, set.shorten_at)
            .unwrap_or(ibexx::settings::SHORTEN_AT),
        topo_files: ibexx::settings::topo_files(set.topo_files) as u64,
        delegate: set.delegate == Some(true),
        scripting: set.scripting == Some(true),
        lookup: set.lookup == Some(true),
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
pub(crate) fn prefs() -> Result<Prefs, String> {
    settings_home()
        .and_then(|home| Ok(prefs_of(&ibexx::settings::load(Some(&home))?, &home)))
        .map_err(|error| format!("{error:#}"))
}

pub(crate) fn settings_home() -> Result<PathBuf> {
    ibexx::home::dir().ok_or_else(|| anyhow!("no home folder to keep settings in"))
}

/// Turn one of the switches on or off. Counts from the next message.
#[tauri::command]
pub(crate) fn set_pref(name: String, on: bool) -> Result<Prefs, String> {
    settings_home()
        .and_then(|home| keep_pref(&home, &name, on))
        .map_err(|error| format!("{error:#}"))
}

pub(crate) fn keep_pref(home: &Path, name: &str, on: bool) -> Result<Prefs> {
    if ![
        "topo",
        "diagnostics",
        "shorten",
        "delegate",
        "scripting",
        "lookup",
    ]
    .contains(&name)
    {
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
        "scripting" => set.scripting = Some(on),
        _ => set.lookup = Some(on),
    })?;
    Ok(prefs_of(&set, home))
}

/// The fewest tokens a conversation may be shortened at from this screen.
/// Under it a few steps of work fill the conversation, and it would be
/// shortened at every turn.
const SHORTEN_AT_LEAST: u64 = 5_000;

/// Keep the size, in tokens, past which a long conversation is shortened.
/// Counts from the next message, and turns shortening on.
#[tauri::command]
pub(crate) fn set_shorten_at(tokens: u64) -> Result<Prefs, String> {
    settings_home()
        .and_then(|home| keep_shorten_at(&home, tokens))
        .map_err(|error| format!("{error:#}"))
}

pub(crate) fn keep_shorten_at(home: &Path, tokens: u64) -> Result<Prefs> {
    if tokens < SHORTEN_AT_LEAST {
        bail!("Shorten at 5,000 tokens or more.");
    }
    let set = ibexx::settings::change(home, |set| set.shorten_at = Some(tokens))?;
    Ok(prefs_of(&set, home))
}

/// Keep the most files the code map holds. Counts from the next map made.
#[tauri::command]
pub(crate) fn set_topo_files(files: u64) -> Result<Prefs, String> {
    settings_home()
        .and_then(|home| keep_topo_files(&home, files))
        .map_err(|error| format!("{error:#}"))
}

pub(crate) fn keep_topo_files(home: &Path, files: u64) -> Result<Prefs> {
    let allowed = ibexx::settings::TOPO_FILES_LEAST..=ibexx::settings::TOPO_FILES_MOST;
    if !allowed.contains(&files) {
        bail!("The code map keeps from 100 to 100,000 files.");
    }
    let set = ibexx::settings::change(home, |set| set.topo_files = Some(files))?;
    Ok(prefs_of(&set, home))
}

/// Keep the models asked in turn when the one picked keeps failing.
#[tauri::command]
pub(crate) fn set_fallback(models: Vec<String>) -> Result<Prefs, String> {
    settings_home()
        .and_then(|home| keep_fallback(&home, &models))
        .map_err(|error| format!("{error:#}"))
}

pub(crate) fn keep_fallback(home: &Path, models: &[String]) -> Result<Prefs> {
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
pub(crate) fn set_servers(servers: Vec<ServerPref>) -> Result<Prefs, String> {
    settings_home()
        .and_then(|home| keep_servers(&home, &servers))
        .map_err(|error| format!("{error:#}"))
}

pub(crate) fn keep_servers(home: &Path, servers: &[ServerPref]) -> Result<Prefs> {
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
pub(crate) fn rules(workspace: String) -> Vec<String> {
    ibexx::standing::load(Path::new(&workspace), ibexx::home::dir().as_deref()).from
}

// ------------------------------------------------------------ providers and setup
