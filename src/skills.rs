//! Skills: what the person or a project wrote down for one kind of task.
//!
//! A skill is a folder with a `SKILL.md` in it: a name, a line on when to
//! use it, then the instructions. Claude Code, Codex and Antigravity keep
//! theirs in this one format, each in folders of its own. Ibexx reads all of
//! those folders, so a skill written for one of them works here as it is.
//!
//! Only the names and the lines on when to use them reach the agent at the
//! start, as part of the `skill` tool's description. The instructions are
//! read when the agent calls the tool, and a skill's other files when it asks
//! for one. With no skill on disk there is no tool, and a session is exactly
//! what it was without this.

use crate::effects::Effect;
use crate::tools::{self, Registry, Tool, ToolCtx};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// The file that makes a folder a skill.
pub const FILE: &str = "SKILL.md";
/// The person's own, in their Ibexx folder.
pub const OWN_DIR: &str = "skills";
/// Where the other tools keep a person's skills, under their home folder,
/// and whose each folder is: Codex, Claude Code, then Antigravity's app and
/// command line.
pub const PERSONAL_DIRS: [(&str, Source); 6] = [
    (".agents/skills", Source::Codex),
    (".claude/skills", Source::ClaudeCode),
    (".gemini/config/skills", Source::Antigravity),
    (".gemini/antigravity/skills", Source::Antigravity),
    (".gemini/antigravity-cli/skills", Source::Antigravity),
    (".gemini/skills", Source::Antigravity),
];
/// Where they keep a project's skills: Codex and Antigravity, Claude Code,
/// and the name Antigravity used before.
pub const PROJECT_DIRS: [&str; 3] = [".agents/skills", ".claude/skills", ".agent/skills"];

/// The most of a skill file that is read to find its name and its line.
const MAX_HEAD: u64 = 64 * 1024;
/// The largest file of a skill that is read.
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// The most of a skill's line that the list hands to the agent.
const MAX_LINE: usize = 250;
/// The most the whole list may come to. Skills past it are named only.
const MAX_LISTED: usize = 8_000;
/// The most of a skill's instructions handed over at once. Under what a
/// tool's answer is cut at, so that the note on how to read on is not lost.
const MAX_BODY: usize = 12_000;
/// How many of a skill's other files are named with its instructions.
const MAX_NAMED: usize = 40;

/// Whose a skill is: the tool it was written down for, or the project. The
/// person switches these on and off, in their settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Ibexx,
    ClaudeCode,
    Codex,
    Antigravity,
    Project,
}

impl Source {
    pub const ALL: [Source; 5] = [
        Source::Ibexx,
        Source::ClaudeCode,
        Source::Codex,
        Source::Antigravity,
        Source::Project,
    ];

    /// As the settings file writes it.
    pub fn word(self) -> &'static str {
        match self {
            Source::Ibexx => "ibexx",
            Source::ClaudeCode => "claude-code",
            Source::Codex => "codex",
            Source::Antigravity => "antigravity",
            Source::Project => "project",
        }
    }

    /// As a person reads it.
    pub fn name(self) -> &'static str {
        match self {
            Source::Ibexx => "Ibexx",
            Source::ClaudeCode => "Claude Code",
            Source::Codex => "Codex",
            Source::Antigravity => "Antigravity",
            Source::Project => "This project",
        }
    }
}

/// The sources a list of words names. A word that names none is an error
/// that says which ones there are: taken in silence, a misspelt one would
/// switch that source off without a sign.
pub fn sources(words: &[String]) -> Result<Vec<Source>> {
    words
        .iter()
        .map(|word| {
            Source::ALL
                .into_iter()
                .find(|source| source.word() == word.trim())
                .ok_or_else(|| {
                    let known: Vec<&str> = Source::ALL.iter().map(|s| s.word()).collect();
                    anyhow!(
                        "`{word}` is not a place skills come from. They are: {}",
                        known.join(", ")
                    )
                })
        })
        .collect()
}

/// A skill found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    /// What it does and when to use it, on one line.
    pub description: String,
    /// Its folder.
    pub dir: PathBuf,
    /// Where it was found, as the person would write it.
    pub from: String,
    /// Whose it is.
    pub source: Source,
    /// Its author asked that it is used only when the person names it, so
    /// the list the agent gets leaves it out.
    pub manual: bool,
}

/// A place skills are looked for.
#[derive(Debug, Clone)]
pub struct Place {
    /// A folder of skill folders. With `single`, one skill's own folder.
    pub folder: PathBuf,
    /// The place as the person would write it.
    pub said: String,
    pub source: Source,
    /// The folder a project's skill file has to really be in.
    inside: Option<PathBuf>,
    /// The plugin the skills here came with. Its name goes in front of
    /// theirs, `plugin:skill`, as Claude Code names them.
    plugin: Option<String>,
    single: bool,
}

/// Every place skills are looked for, in the order they are read. A skill
/// found earlier keeps its name against one found later: the person's own
/// come first, so that a project cannot put other instructions under the
/// name of a skill the person trusts.
pub fn places(workspace: &Path, home: Option<&Path>, person: Option<&Path>) -> Vec<Place> {
    places_with(workspace, home, person, &[])
}

/// Where Claude Code keeps its files for this person: `~/.claude`, or the
/// folder `CLAUDE_CONFIG_DIR` names. Claude Code itself reads only the one
/// that variable names when it is set, so the other is left alone.
pub(crate) fn claude_home(person: &Path) -> (PathBuf, String) {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|value| !value.is_empty()) {
        Some(moved) => {
            let said = PathBuf::from(&moved).to_string_lossy().replace('\\', "/");
            (PathBuf::from(moved), said)
        }
        None => (person.join(".claude"), "~/.claude".to_string()),
    }
}

/// As [`places`], with the folders the person named in their settings:
/// each a folder of skill folders, read as their own, after Ibexx's.
pub fn places_with(
    workspace: &Path,
    home: Option<&Path>,
    person: Option<&Path>,
    extra: &[PathBuf],
) -> Vec<Place> {
    let folder = |folder: PathBuf, said: String, source: Source, inside: Option<PathBuf>| Place {
        folder,
        said,
        source,
        inside,
        plugin: None,
        single: false,
    };
    let mut places = Vec::new();
    if let Some(home) = home {
        let own = home.join(OWN_DIR);
        let said = own.to_string_lossy().replace('\\', "/");
        places.push(folder(own, said, Source::Ibexx, None));
    }
    for named in extra {
        let said = named.to_string_lossy().replace('\\', "/");
        places.push(folder(named.clone(), said, Source::Ibexx, None));
    }
    if let Some(person) = person {
        let (claude, claude_said) = claude_home(person);
        for (dir, source) in PERSONAL_DIRS {
            // Claude Code's own folder may have been moved
            match dir.strip_prefix(".claude/") {
                Some(rest) => places.push(folder(
                    claude.join(rest),
                    format!("{claude_said}/{rest}"),
                    source,
                    None,
                )),
                None => places.push(folder(person.join(dir), format!("~/{dir}"), source, None)),
            }
        }
        places.extend(claude_plugins(&claude));
        places.extend(antigravity_plugins(person));
    }
    // the project's folder, then the folders above it up to the top of its
    // repository: a skill for the whole repository sits at its top
    let folders = project_folders(workspace);
    let top = folders
        .last()
        .and_then(|top| fs::canonicalize(top).ok())
        .unwrap_or_else(|| workspace.to_path_buf());
    for (above, at) in folders.iter().enumerate() {
        for dir in PROJECT_DIRS {
            let said = match above {
                0 => dir.to_string(),
                _ => at.join(dir).to_string_lossy().replace('\\', "/"),
            };
            places.push(folder(
                at.join(dir),
                said,
                Source::Project,
                Some(top.clone()),
            ));
        }
    }
    places
}

/// The skills that came with the plugins the person installed in Claude
/// Code and has not switched off: each plugin's `skills` folder, and the
/// plugin's own folder where the plugin is one skill. Claude Code keeps the
/// list of installs in one file and the switches in its settings.
fn claude_plugins(base: &Path) -> Vec<Place> {
    let json = |path: PathBuf| -> Option<Value> {
        serde_json::from_str(&text_of(&path, MAX_FILE_BYTES)?).ok()
    };
    let Some(installed) = json(base.join("plugins/installed_plugins.json")) else {
        return Vec::new();
    };
    let switches = json(base.join("settings.json"));
    let off = |key: &str| {
        switches
            .as_ref()
            .and_then(|settings| settings.get("enabledPlugins"))
            .and_then(|enabled| enabled.get(key))
            .and_then(Value::as_bool)
            == Some(false)
    };
    let mut places = Vec::new();
    let Some(plugins) = installed.get("plugins").and_then(Value::as_object) else {
        return places;
    };
    for (key, installs) in plugins {
        // `name@marketplace`
        let plugin = one_line(key.split('@').next().unwrap_or(key));
        if off(key) || !is_name(&plugin) {
            continue;
        }
        let installs: Vec<&Value> = match installs {
            Value::Array(list) => list.iter().collect(),
            one => vec![one],
        };
        for install in installs {
            let Some(path) = install.get("installPath").and_then(Value::as_str) else {
                continue;
            };
            let path = PathBuf::from(path);
            if !path.is_dir() {
                continue;
            }
            for single in [false, true] {
                places.push(Place {
                    folder: if single {
                        path.clone()
                    } else {
                        path.join("skills")
                    },
                    said: format!("Claude Code plugin {plugin}"),
                    source: Source::ClaudeCode,
                    inside: None,
                    plugin: Some(plugin.clone()),
                    single,
                });
            }
        }
    }
    places
}

/// The skills of Antigravity's plugins: each plugin's `skills` folder.
fn antigravity_plugins(person: &Path) -> Vec<Place> {
    let Ok(entries) = fs::read_dir(person.join(".gemini/config/plugins")) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    dirs.sort();
    dirs.into_iter()
        .filter_map(|dir| {
            let plugin = one_line(&dir.file_name()?.to_string_lossy());
            (dir.is_dir() && is_name(&plugin)).then(|| Place {
                folder: dir.join("skills"),
                said: format!("Antigravity plugin {plugin}"),
                source: Source::Antigravity,
                inside: None,
                plugin: Some(plugin),
                single: false,
            })
        })
        .collect()
}

/// The project's folder and those above it, as far as the folder that holds
/// its repository. Without a repository around it, the folder alone: the
/// folders above then belong to nobody in particular.
fn project_folders(workspace: &Path) -> Vec<PathBuf> {
    let above: Vec<&Path> = workspace.ancestors().collect();
    match above.iter().position(|folder| folder.join(".git").exists()) {
        Some(top) => above[..=top].iter().map(|f| f.to_path_buf()).collect(),
        None => vec![workspace.to_path_buf()],
    }
}

/// The skills on disk for a workspace, from every source. `home` is the
/// person's Ibexx folder and `person` their home folder, where the other
/// tools keep theirs.
pub fn find(workspace: &Path, home: Option<&Path>, person: Option<&Path>) -> Vec<Skill> {
    find_from(workspace, home, person, None)
}

/// As [`find`], from the sources in `only` alone. A source left out is not
/// read at all, so a skill of it does not take a name from one that is.
pub fn find_from(
    workspace: &Path,
    home: Option<&Path>,
    person: Option<&Path>,
    only: Option<&[Source]>,
) -> Vec<Skill> {
    find_with(workspace, home, person, only, &[])
}

/// As [`find_from`], with the folders the person named in their settings.
pub fn find_with(
    workspace: &Path,
    home: Option<&Path>,
    person: Option<&Path>,
    only: Option<&[Source]>,
    extra: &[PathBuf],
) -> Vec<Skill> {
    let mut found: Vec<Skill> = Vec::new();
    for place in places_with(workspace, home, person, extra) {
        if only.is_some_and(|only| !only.contains(&place.source)) {
            continue;
        }
        let dirs = if place.single {
            vec![place.folder.clone()]
        } else {
            let Ok(entries) = fs::read_dir(&place.folder) else {
                continue;
            };
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
            // in one order every time: the list is part of every request,
            // and one that changed would be paid for anew
            dirs.sort();
            dirs
        };
        for dir in dirs {
            // a project's skill in a folder the person's ignore file lists
            // is not offered: its name and its line would be read from it
            if place.source == Source::Project && tools::ignored_in(workspace, &dir) {
                continue;
            }
            let Some(skill) = read(&dir, &place) else {
                continue;
            };
            let taken = found
                .iter()
                .any(|have| have.name.eq_ignore_ascii_case(&skill.name));
            if !taken {
                found.push(skill);
            }
        }
    }
    found
}

/// One folder, read as a skill. `inside` is the folder a project's skill
/// file has to really be in: a link that leads out of the project is no
/// skill of the project's. Followed, it put a private file of the person's
/// into every request, and so in front of the model's provider.
fn read(dir: &Path, place: &Place) -> Option<Skill> {
    let file = dir.join(FILE);
    if !fs::metadata(&file).ok()?.is_file() {
        return None;
    }
    if let Some(top) = &place.inside {
        if !fs::canonicalize(&file).ok()?.starts_with(top) {
            return None;
        }
    }
    let text = text_of(&file, MAX_HEAD)?;
    let (fields, body) = front(&text);
    let field = |key: &str| fields.get(key).map(|value| one_line(value));
    // the folder's name where the file gives none, or one that is no name.
    // a plugin that is one skill sits in a folder named for its version.
    let folder = match (&place.plugin, place.single) {
        (Some(plugin), true) => plugin.clone(),
        _ => one_line(&dir.file_name()?.to_string_lossy()),
    };
    let name = field("name")
        .filter(|name| is_name(name))
        .or(Some(folder))
        .filter(|name| is_name(name))?;
    let name = match &place.plugin {
        Some(plugin) => format!("{plugin}:{name}"),
        None => name,
    };
    let mut description = field("description")
        .filter(|line| !line.is_empty())
        .or_else(|| {
            // as Claude Code does: the first line of the instructions
            body.lines()
                .map(|line| one_line(line.trim_start_matches('#')))
                .find(|line| !line.is_empty())
        })
        .unwrap_or_default();
    if let Some(when) = field("when_to_use").filter(|when| !when.is_empty()) {
        description = format!("{description} {when}").trim().to_string();
    }
    let manual = fields
        .get("disable-model-invocation")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"));
    Some(Skill {
        name,
        description,
        dir: dir.to_path_buf(),
        from: place.said.clone(),
        source: place.source,
        manual,
    })
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 64 && !name.contains(char::is_whitespace)
}

/// Words on one line: every run of spaces, line ends and control characters
/// is one space.
fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A file's words, as far as `most` bytes of it.
fn text_of(file: &Path, most: u64) -> Option<String> {
    let mut bytes = Vec::new();
    fs::File::open(file)
        .ok()?
        .take(most)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(crate::standing::decoded(&bytes))
}

/// The header of a skill file, and the instructions after it. The header is
/// YAML between two lines of three dashes. Only what a skill's header holds
/// is read: a key at the left edge with its value after the colon, in
/// quotes or not, or on the indented lines below it. A file without a header
/// is all instructions.
pub fn front(text: &str) -> (BTreeMap<String, String>, &str) {
    let none = (BTreeMap::new(), text);
    let start = text.trim_start_matches(['\u{feff}', '\r', '\n']);
    let Some(after) = start.strip_prefix("---") else {
        return none;
    };
    let Some(first_end) = after.find('\n') else {
        return none;
    };
    if !after[..first_end].trim().is_empty() {
        return none;
    }
    let rest = &after[first_end + 1..];
    let mut at = 0;
    let mut closed = None;
    for line in rest.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\r', '\n']);
        if bare == "---" || bare == "..." {
            closed = Some((at, at + line.len()));
            break;
        }
        at += line.len();
    }
    // never closed: what looked like a header is the text itself
    let Some((end, body_at)) = closed else {
        return none;
    };
    let lines: Vec<&str> = rest[..end].lines().collect();
    let mut fields = BTreeMap::new();
    let mut next = 0;
    while next < lines.len() {
        let line = lines[next];
        next += 1;
        // what is indented belongs to the key above it
        if line.starts_with([' ', '\t', '#']) || line.trim().is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let mut below: Vec<&str> = Vec::new();
        while next < lines.len()
            && (lines[next].starts_with([' ', '\t']) || lines[next].trim().is_empty())
        {
            below.push(lines[next].trim());
            next += 1;
        }
        let below = below
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let said = match value.chars().next() {
            // a block: the value is the lines below
            Some('|') | Some('>') => below,
            Some(quote @ ('"' | '\'')) => unquoted(value, quote),
            _ => format!("{value} {below}").trim().to_string(),
        };
        fields.insert(key.trim().to_string(), said);
    }
    (fields, &rest[body_at..])
}

/// A quoted value without its quotes. Inside double quotes a backslash
/// stands before a quote or another backslash, inside single ones a quote is
/// written twice.
fn unquoted(value: &str, quote: char) -> String {
    let inner = value
        .strip_prefix(quote)
        .and_then(|rest| rest.strip_suffix(quote))
        .unwrap_or(value);
    match quote {
        '\'' => inner.replace("''", "'"),
        _ => {
            let mut out = String::new();
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => match chars.next() {
                        Some('n') | Some('t') => out.push(' '),
                        Some(other) => out.push(other),
                        None => {}
                    },
                    other => out.push(other),
                }
            }
            out
        }
    }
}

/// The tool the agent loads a skill with. Its description is the list.
pub struct UseSkill {
    skills: Vec<Skill>,
    said: String,
}

impl UseSkill {
    pub fn new(skills: Vec<Skill>) -> Self {
        let said = listing(&skills);
        UseSkill { skills, said }
    }

    fn instructions(&self, ctx: &ToolCtx, skill: &Skill) -> Result<String> {
        let file = allowed(ctx, skill, FILE)?;
        let text = whole(&file, FILE)?;
        let (_, body) = front(&text);
        let before = text[..text.len() - body.len()].lines().count();
        let mut shown = String::new();
        let mut lines = 0;
        let total = body.lines().count();
        for line in body.lines() {
            if shown.chars().count() + line.chars().count() > MAX_BODY && lines > 0 {
                break;
            }
            shown.push_str(line);
            shown.push('\n');
            lines += 1;
        }
        let mut out = shown.trim().to_string();
        if lines < total {
            out.push_str(&format!(
                "\n\n[The skill goes on for {} more lines. Read them with `file`: \"{FILE}\" and `offset`: {}.]",
                total - lines,
                before + lines + 1
            ));
        }
        let others = others(ctx, skill);
        let folder = skill.dir.to_string_lossy().replace('\\', "/");
        match others.len() {
            0 => out.push_str(&format!(
                "\n\n[The skill's folder is {folder}. It holds no other files.]"
            )),
            count => {
                let named: Vec<&str> = others.iter().take(MAX_NAMED).map(String::as_str).collect();
                let more = match count.saturating_sub(MAX_NAMED) {
                    0 => String::new(),
                    more => format!(", and {more} more"),
                };
                out.push_str(&format!(
                    "\n\n[The skill's folder is {folder}. Its other files, read with `file`: {}{more}.]",
                    named.join(", ")
                ));
            }
        }
        Ok(out)
    }

    fn file(&self, ctx: &ToolCtx, skill: &Skill, rel: &str, args: &Value) -> Result<String> {
        let file = allowed(ctx, skill, rel)?;
        let text = whole(&file, rel)?;
        let offset = args
            .get("offset")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        if offset == 1 && limit.is_none() {
            return Ok(text);
        }
        let lines = text.lines().skip(offset - 1);
        let picked: Vec<&str> = match limit {
            Some(most) => lines.take(most).collect(),
            None => lines.collect(),
        };
        Ok(picked.join("\n"))
    }
}

/// What the agent is told about the tool: how to use it, and the skills.
fn listing(skills: &[Skill]) -> String {
    let mut said = String::from(
        "Load a skill: instructions the person or the project wrote down for one kind of task. \
When what you are asked to do matches a skill below, call this with its name before you start \
on it, and follow what it says. Load one the person names, too, listed here or not. A skill's \
folder can hold more files (scripts, references, templates), which its instructions name: pass \
`file` to read one.",
    );
    let offered: Vec<&Skill> = skills.iter().filter(|skill| !skill.manual).collect();
    if offered.is_empty() {
        said.push_str("\n\nNo skill is offered unasked here: load one when the person names it.");
        return said;
    }
    said.push_str("\n\nThe skills:");
    let mut size = 0;
    let mut by_name: Vec<&str> = Vec::new();
    for skill in offered {
        let line: String = skill.description.chars().take(MAX_LINE).collect();
        let cut = if skill.description.chars().count() > MAX_LINE {
            "…"
        } else {
            ""
        };
        let entry = format!("\n- {}: {line}{cut}", skill.name);
        size += entry.chars().count();
        if size > MAX_LISTED {
            by_name.push(&skill.name);
        } else {
            said.push_str(&entry);
        }
    }
    if !by_name.is_empty() {
        said.push_str(&format!("\nAnd, by name only: {}.", by_name.join(", ")));
    }
    said
}

/// A file of a skill, where the agent may read it. Nothing above the skill's
/// folder, by the path as written or by where a link in it leads. A skill
/// inside the workspace is read by the workspace's own rules, so a hidden
/// path stays hidden here too.
fn allowed(ctx: &ToolCtx, skill: &Skill, rel: &str) -> Result<PathBuf> {
    let asked = Path::new(rel);
    let stays = asked
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if asked.is_absolute() || !stays {
        bail!(
            "`{rel}` is not a path inside the skill `{}`: give one from the skill's own folder",
            skill.name
        );
    }
    let path = skill.dir.join(asked);
    if tools::under(&path, &ctx.workspace) {
        let from_top = path
            .strip_prefix(&ctx.workspace)
            .map_err(|_| anyhow!("`{rel}` could not be placed in the workspace"))?;
        return tools::resolve_read(ctx, &from_top.to_string_lossy());
    }
    let real = fs::canonicalize(&path)
        .with_context(|| format!("the skill `{}` has no file `{rel}`", skill.name))?;
    let top = fs::canonicalize(&skill.dir)
        .with_context(|| format!("the folder of the skill `{}` is gone", skill.name))?;
    if !real.starts_with(&top) {
        bail!(
            "`{rel}` leads out of the folder of the skill `{}`, through a link in it",
            skill.name
        );
    }
    Ok(path)
}

/// A file's words, whole. One too large to be instructions is refused.
fn whole(file: &Path, rel: &str) -> Result<String> {
    let meta = fs::metadata(file).with_context(|| format!("reading {rel}"))?;
    if !meta.is_file() {
        bail!("{rel} is not a file");
    }
    if meta.len() > MAX_FILE_BYTES {
        bail!(
            "{rel} is {:.1} MB, too large to read here ({} MB at most)",
            meta.len() as f64 / 1e6,
            MAX_FILE_BYTES / 1_000_000
        );
    }
    let bytes = fs::read(file).with_context(|| format!("reading {rel}"))?;
    Ok(crate::standing::decoded(&bytes))
}

/// The files of a skill beside its `SKILL.md`, from its folder, in order.
fn others(ctx: &ToolCtx, skill: &Skill) -> Vec<String> {
    fn walk(
        ctx: &ToolCtx,
        ignoring: Option<&tools::Ignoring>,
        top: &Path,
        at: &Path,
        depth: usize,
        out: &mut Vec<String>,
    ) {
        let Ok(entries) = fs::read_dir(at) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            // a file the person's ignore file lists is not named either
            if name == ".git"
                || ctx.rules.is_hidden(&path)
                || ignoring.is_some_and(|ignoring| ignoring.keeps_out(&path))
            {
                continue;
            }
            if path.is_dir() {
                // deep enough for scripts/ and references/ and what they hold
                if depth < 4 {
                    walk(ctx, ignoring, top, &path, depth + 1, out);
                }
            } else if let Ok(rel) = path.strip_prefix(top) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                if rel != FILE {
                    out.push(rel);
                }
            }
        }
    }
    let mut out = Vec::new();
    let ignoring = ctx.ignoring();
    walk(ctx, ignoring.as_ref(), &skill.dir, &skill.dir, 0, &mut out);
    out
}

impl Tool for UseSkill {
    fn name(&self) -> &str {
        "skill"
    }
    fn description(&self) -> &str {
        &self.said
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "The skill's name."},
                "file": {"type": "string", "description": "A file in the skill's folder to read, as a path from that folder. Left out, the skill's instructions are returned."},
                "offset": {"type": "integer", "minimum": 1, "description": "With `file`: the 1-based line to start at."},
                "limit": {"type": "integer", "minimum": 1, "description": "With `file`: the most lines to return."}
            },
            "required": ["name"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| anyhow!("missing string argument `name`"))?;
        let Some(skill) = self
            .skills
            .iter()
            .find(|skill| skill.name.eq_ignore_ascii_case(name))
        else {
            let names: Vec<&str> = self.skills.iter().map(|s| s.name.as_str()).collect();
            bail!(
                "there is no skill named `{name}`. The skills are: {}",
                names.join(", ")
            );
        };
        let file = args
            .get("file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|file| !file.is_empty());
        match file {
            Some(rel) => self.file(ctx, skill, rel, args),
            None => self.instructions(ctx, skill),
        }
    }
}

/// Give the agent the `skill` tool, when there is a skill it may read. A
/// project's skill under a hidden path is left out: its name and its line
/// would tell of what the run hides.
pub fn register(tools: &mut Registry, rules: &tools::PathRules, mut skills: Vec<Skill>) -> usize {
    skills.retain(|skill| !rules.is_hidden(&skill.dir));
    let count = skills.len();
    if count > 0 {
        tools.register(Arc::new(UseSkill::new(skills)));
    }
    count
}
