//! The person's settings: what a command would otherwise be told with flags,
//! every time.
//!
//! One file, `settings.json` in the person's Ibexx folder. A flag given on
//! the command line wins over it. There is no settings file inside a
//! project, on purpose: what is set here decides which server the key is
//! sent to and what runs without asking, and a project cloned from somewhere
//! must not be able to decide that.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const FILE: &str = "settings.json";

/// Every field is optional. A key this does not know is an error, so that a
/// misspelt one is not taken in silence and then found to do nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// `anthropic`, or left out for a chat-completions endpoint at `base_url`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The environment variable that holds the API key. The key itself is
    /// never kept here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    /// Effects that run without asking: read, write, network, irreversible.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
    /// How hard the model thinks: low, medium, high, xhigh or max.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The model that does web lookups.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_model: Option<String>,
    /// The model planning turns run on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_model: Option<String>,
    /// The model that consult agents run on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consult_model: Option<String>,
    /// Shorten the conversation once a prompt has passed this many tokens:
    /// 500000 unless set, and 0 for never.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shorten_at: Option<u64>,
    /// The most memory, in GB, a command and what it started may hold before
    /// it is ended: three quarters of the machine's memory unless set, and 0
    /// for no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_memory_gb: Option<u64>,
    /// After a reply that changed files, run the agent's last test command
    /// again and show it the outcome. Off unless true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recheck: Option<bool>,
    /// How a long conversation is shortened: "tools" (the default), which
    /// drops the output of older tool calls and asks no model, or "summary",
    /// where the model writes a summary of the older turns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shorten_by: Option<String>,
    /// After each edit, ask a language server on the PATH what the edit
    /// broke, and add that to the edit's answer. On unless this is false.
    /// A server that runs the project's own code, as rust-analyzer does
    /// with build scripts, starts only through the gate, as a command does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<bool>,
    /// Give the agent helpers that change things, each in a copy of the
    /// folder, their changes put back when they are done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegate: Option<bool>,
    /// Models to ask in turn when the one before keeps failing in a way
    /// waiting might mend, such as an overload.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<String>,
    /// Outside tool servers, each as `name=command`, or `name=address` for
    /// one reached over HTTP at an `http://` or `https://` address.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    /// Headers for the requests to a tool server at an address, by the
    /// server's name: `{"relay": {"Authorization": "Bearer ${RELAY_TOKEN}"}}`.
    /// `${NAME}` is filled in from the environment, so that a token is named
    /// here and not kept here.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub mcp_headers: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    /// Whose skills are read: any of `ibexx`, `claude-code`, `codex`,
    /// `antigravity` and `project`. Left out, all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills_from: Option<Vec<String>>,
    /// More folders of skills, each a folder that holds skill folders, for
    /// skills kept somewhere none of the tools look. Read as your own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills_dirs: Vec<String>,
    /// The code map: a short map at the top of the agent's prompt, a note
    /// on what each message names, and a line on a name that is searched
    /// for. Off unless this is true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topo: Option<bool>,
    /// The code map's four tools too (`topo`, `topo_impact`,
    /// `topo_analyze`, `topo_query`), for the agent and its helpers. Off
    /// unless this is true: they add to every request, and in 240 test runs
    /// no agent called one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topo_tools: Option<bool>,
    /// The most files the code map keeps: 20000 unless set, from 100 to
    /// 100000. In a folder with more source files than this, the best
    /// ranked stay and the rest are cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topo_files: Option<u64>,
    /// Give the agent the `lookup` tool, which asks the project's language
    /// server where a name is defined, where it is used, and what it is.
    /// Off unless set, until a test shows what it is worth.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lookup: Option<bool>,
    /// Give the agent the `script` tool. Off unless set, until a test shows
    /// that it helps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scripting: Option<bool>,
    /// The most rounds of work that goes on until its checks pass, where
    /// `--rounds` says nothing: 5 unless set. The app has no flag to say it
    /// with, and had 5 written into it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rounds: Option<usize>,
    /// The model such work goes on with when the same check fails two
    /// rounds in a row, where `--escalate` says nothing. Asked on the
    /// provider of the model in use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escalate: Option<String>,
    /// `false`: no line saying a newer release is out, and no looking for one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_check: Option<bool>,
    /// Commands run at fixed points of the work, in Claude Code's shape: see
    /// [`crate::hooks`].
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub hooks: std::collections::BTreeMap<String, Vec<crate::hooks::Group>>,
}

/// The size of prompt, in tokens, past which a conversation is shortened
/// when nothing else is said. A session left to grow went on until the
/// model refused its length. 500,000 is the owner's choice of 2026-12-12,
/// half of what the current models hold; it was 100,000 before, their
/// choice of 2026-12-09. Neither was tested: the test of it (H7) is not paid
/// for.
pub const SHORTEN_AT: u64 = 500_000;

/// The size of prompt past which a conversation is shortened, or None for
/// never. `asked` is what was said for this run, `set` what the settings
/// file says; 0 in either means never.
pub fn shorten_at(asked: Option<u64>, set: Option<u64>) -> Option<u64> {
    Some(asked.or(set).unwrap_or(SHORTEN_AT)).filter(|at| *at > 0)
}

/// Whether the code map is on where nothing was said. It was on for a day
/// (PR 114) and is off again since the test of it: on 30 bug fixes run twice
/// with it and twice without, the agent resolved 51 and 50 of 60, never
/// called one of its tools, and every request was about 4,800 tokens larger.
pub const TOPO: bool = false;

/// Whether the code map is given to the agent: where the settings ask for it.
pub fn topo_on(set: Option<bool>) -> bool {
    set.unwrap_or(TOPO)
}

/// Whether a consult agent is given the code map: unless the code map is
/// turned off. On where nothing is said since test F2 (2026-12-09): a small
/// model finding files in four projects it had not seen named the same
/// files with the map, for 17 per 100 fewer requests and 15 per 100 less
/// money. That is a consult agent's job and its model. For the agent
/// itself the map stays something to ask for.
pub fn consult_map(set: Option<bool>) -> bool {
    set != Some(false)
}

/// The most files the code map keeps when nothing else is said.
pub const TOPO_FILES: u64 = 20_000;
/// The fewest and the most that can be asked for. Under a hundred files a
/// map says little; past a hundred thousand, reading them takes minutes.
pub const TOPO_FILES_LEAST: u64 = 100;
pub const TOPO_FILES_MOST: u64 = 100_000;

/// The most files the code map keeps: what the settings say, held to what
/// can be asked for, or 20,000.
pub fn topo_files(set: Option<u64>) -> usize {
    set.unwrap_or(TOPO_FILES)
        .clamp(TOPO_FILES_LEAST, TOPO_FILES_MOST) as usize
}

/// Whether the code map's four tools are given too: only where asked for.
pub fn topo_tools_on(set: Option<bool>) -> bool {
    set.unwrap_or(false)
}

/// Whether the agent works with the code map at all: asked for by itself,
/// or with its tools.
pub fn maps(set: &Settings) -> bool {
    topo_on(set.topo) || topo_tools_on(set.topo_tools)
}

/// Whether edits are checked by a language server. `asked` is what was
/// said for this run, `set` what the settings file says. On unless turned
/// off, except where `quiet`: a climb, whose attempts are scored and need
/// no second opinion, or a run whose replies are written out beforehand.
pub fn diagnostics_on(asked: Option<bool>, set: Option<bool>, quiet: bool) -> bool {
    asked.or(set).unwrap_or(!quiet)
}

/// Where the settings file is, whether or not it exists yet.
pub fn file(home: Option<&Path>) -> Option<PathBuf> {
    home.map(|home| home.join(FILE))
}

/// Read the settings. No file is no settings. A file that cannot be read as
/// settings is an error that names it: going on without it would run with
/// other defaults than the person set.
pub fn load(home: Option<&Path>) -> Result<Settings> {
    let Some(path) = file(home) else {
        return Ok(Settings::default());
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Settings::default())
        }
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    // the mark some editors, and Windows PowerShell, put at the start of a
    // file. it is no part of the settings, and with it nothing would read
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(Settings::default());
    }
    serde_json::from_str(text).with_context(|| format!("{} is not valid settings", path.display()))
}

/// Write down whose skills are read, and leave every other setting as it is.
pub fn keep_skills_from(home: &Path, words: &[String]) -> Result<()> {
    change(home, |set| set.skills_from = Some(words.to_vec())).map(|_| ())
}

/// Change the settings file: read it, let `with` change what it holds, and
/// write it back, every other setting as it was. Hands back what it holds
/// now. A file that does not read is an error and is left alone: written
/// over, a person's settings would be gone for a slip of theirs.
pub fn change(home: &Path, with: impl FnOnce(&mut Settings)) -> Result<Settings> {
    let mut set = load(Some(home))?;
    with(&mut set);
    fs::create_dir_all(home).with_context(|| format!("creating {}", home.display()))?;
    let path = home.join(FILE);
    let text = serde_json::to_string_pretty(&set)?;
    // written whole beside it and put in its place: cut off half way, the
    // file did not read, and the app went on as if there were no settings
    let fresh = home.join(format!("{FILE}.tmp"));
    fs::write(&fresh, text + "\n").with_context(|| format!("writing {}", path.display()))?;
    fs::rename(&fresh, &path).with_context(|| format!("writing {}", path.display()))?;
    Ok(set)
}
