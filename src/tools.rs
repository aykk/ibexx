//! Tools: the things an agent can do, each declaring its effect.

use crate::effects::Effect;
use crate::model::Usage;
use crate::sandbox::Sandbox;
use crate::snapshot::STORE_DIR;
use anyhow::{anyhow, bail, Context, Result};
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{sinks::Lossy, BinaryDetection, SearcherBuilder};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::{WalkBuilder, WalkState};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, LazyLock, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// Tool output longer than this is cut, with a note saying how much was dropped.
pub const MAX_OUTPUT_CHARS: usize = 16_000;
/// The largest file `search` looks into.
pub const MAX_SEARCHED_BYTES: u64 = 2 * 1024 * 1024;
/// The largest file `read_file` reads.
pub const MAX_READ_BYTES: u64 = 32 * 1024 * 1024;
/// How much of what a command prints is kept, of each of its two streams.
/// What comes after is read and dropped, so that the command is not held up.
pub const MAX_KEPT_OUTPUT: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    pub ok: bool,
    pub content: String,
    /// A picture the tool hands over beside its words, for a model that can
    /// see pictures.
    pub image: Option<Image>,
}

/// What a tool hands back to the agent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Returned {
    pub text: String,
    /// A picture beside the words, for a model that can see pictures.
    pub image: Option<Image>,
    /// What the tool's own request to a model used, when it made one.
    pub spent: Option<Spent>,
    /// The call failed, and `text` says why. For a tool that had already
    /// spent something when it failed: an error alone cannot carry that, and
    /// what was paid for has to be counted either way.
    pub failed: bool,
}

impl From<String> for Returned {
    fn from(text: String) -> Self {
        Returned {
            text,
            ..Returned::default()
        }
    }
}

/// What a tool's own request to a model used. It is paid for like the
/// agent's requests, so it is logged and charged like them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub usage: Usage,
    /// Web searches run. They are paid for apiece, on top of the tokens.
    #[serde(default)]
    pub searches: u64,
    /// The model that was asked, when it was not the conversation's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// A picture as a model takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    /// image/png, image/jpeg, image/gif or image/webp
    pub media_type: &'static str,
    /// the file's bytes in base64
    pub data: String,
}

/// The largest picture file that is handed to a model. In base64 it grows
/// by a third, and the API takes ten megabytes of that.
pub const MAX_IMAGE_BYTES: usize = 7_000_000;

/// What kind of picture a file is, going by how it begins. The name is not
/// asked: a text file called shot.png must not go out as a picture.
pub fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

/// The bytes a piece of base64 stands for. None when it is not base64.
pub fn unbase64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut held) = (0u32, 0u8);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        bits = bits << 6 | value as u32;
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    Some(out)
}

/// A picture as a page hands it over, in base64, checked the way a picture
/// read from disk is: by how it begins, not by what it is called, and by
/// its size.
pub fn picture_from_base64(data: String) -> Result<Image> {
    let size = data.len() / 4 * 3;
    if size > MAX_IMAGE_BYTES {
        bail!(
            "the picture is {} MB. A model takes pictures up to {} MB",
            size / 1_000_000,
            MAX_IMAGE_BYTES / 1_000_000
        );
    }
    let whole = data
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='));
    let head: String = data.chars().take(24).collect();
    let kind = unbase64(&head).and_then(|bytes| image_kind(&bytes));
    match (whole, kind) {
        (true, Some(media_type)) => Ok(Image { media_type, data }),
        _ => bail!("that is not a picture a model takes. It takes PNG, JPEG, GIF and WebP"),
    }
}

/// Bytes as base64. Written out here to keep the dependencies few.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(ABC[(n >> 18) as usize & 63] as char);
        out.push(ABC[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ABC[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ABC[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[derive(Debug, Clone)]
pub struct ToolCtx {
    /// Absolute, normalised path of the workspace root.
    pub workspace: PathBuf,
    /// Paths the agent is kept away from during this run.
    pub rules: PathRules,
    /// Set from outside when the person says stop. A tool that runs for long
    /// on its own, such as a consult agent, looks at it and ends early.
    pub stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// The person's own Ibexx folder, which the file tools keep out of.
    pub home: Option<PathBuf>,
    /// The allowance of the task the call is part of. A tool that makes
    /// requests of its own, such as a consult agent, stays within it.
    pub allowance: Option<crate::budget::Budget>,
    /// When the work this call is part of has to end, if it has a time
    /// limit. A tool that starts work of its own, as a consult agent does,
    /// holds that work to it.
    pub deadline: Option<std::time::Instant>,
    /// The OS sandbox the agent's shell commands run in, when a path is
    /// hidden and this machine has one: then the shell stays on, and a
    /// command cannot read what the file tools would not.
    pub sandbox: Option<Sandbox>,
    /// Where Ibexx keeps what it writes for this folder: the code map, the
    /// helpers' records. The folder's own `.ibexx` unless told otherwise;
    /// the app and the command line put it in the person's Ibexx folder.
    pub data: PathBuf,
    /// The language servers that say what an edit broke, unless the person
    /// turned that off.
    pub diagnostics: Option<Arc<crate::lsp::Lsp>>,
    /// The gate, for a language server that runs the project's own code:
    /// it starts only if this says so. The agent sets it from its policy.
    pub permit: Option<crate::lsp::Permit>,
    /// The gate of the agent that makes this call, for a helper it sends:
    /// what the helper may not do unasked, a command above all, is decided
    /// as the sender's own would be. The agent sets it from its policy.
    pub gate: Option<SenderGate>,
    /// This call runs beside others of its kind made in the same reply.
    pub together: bool,
    /// The agent that makes this call works with the code map. The last map
    /// made of a folder is kept for the whole program, whoever made it: a
    /// consult helper's map, made in a session that has the map turned off,
    /// put its line into that session's edit answers from then on.
    pub code_map: bool,
    /// The person's `.ibexxignore`: what it lists, the file tools and the
    /// code map keep out of. A helper's copy of the folder keeps its
    /// sender's.
    pub ignore_file: IgnoreFile,
    /// The most files the code map keeps, where a caller says it. Left out,
    /// it is what the person's settings say.
    pub map_files: Option<usize>,
}

/// See [`ToolCtx::gate`].
#[derive(Clone)]
pub struct SenderGate(pub crate::effects::Approver);

impl std::fmt::Debug for SenderGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SenderGate")
    }
}

impl ToolCtx {
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        let workspace = workspace.into();
        ToolCtx {
            data: workspace.join(STORE_DIR),
            diagnostics: None,
            permit: None,
            gate: None,
            code_map: false,
            together: false,
            ignore_file: IgnoreFile::of(&workspace),
            map_files: None,
            workspace,
            rules: PathRules::default(),
            stop: None,
            home: crate::home::dir(),
            allowance: None,
            deadline: None,
            sandbox: None,
        }
    }

    pub fn with_sandbox(mut self, sandbox: Option<Sandbox>) -> Self {
        self.sandbox = sandbox;
        self
    }

    pub fn with_stop(mut self, stop: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.stop = Some(stop);
        self
    }

    pub fn with_rules(mut self, rules: PathRules) -> Self {
        self.rules = rules;
        self
    }

    pub fn with_data(mut self, data: PathBuf) -> Self {
        self.data = data;
        self
    }

    pub fn with_diagnostics(mut self, lsp: Option<Arc<crate::lsp::Lsp>>) -> Self {
        self.diagnostics = lsp;
        self
    }

    /// The person's ignore rules as they stand now, or None when their
    /// `.ibexxignore` is not there or lists nothing.
    pub(crate) fn ignoring(&self) -> Option<Ignoring> {
        self.ignore_file.ignoring(&self.workspace)
    }

    /// Whether the person's `.ibexxignore` keeps `path` from the agent, by
    /// how it is spelt or by where it leads.
    pub fn ignores(&self, path: &Path) -> bool {
        self.ignoring()
            .is_some_and(|ignoring| ignoring.keeps_out(path))
    }

    /// What a language server finds the change of `path` brought, as lines
    /// to add to the tool's answer; empty when none was asked for or found.
    fn problems(&self, path: &Path, before: Option<&str>, after: &str) -> String {
        // where this session has the code map: the other files that use a
        // definition whose own line the change touched
        let reach = before
            .filter(|_| self.code_map && !self.rules.has_hidden())
            .and_then(|before| crate::topo::reach_of_change(&self.workspace, path, before, after))
            .map(|said| format!("\n{said}"))
            .unwrap_or_default();
        let found = self.found_by_server(path, before, after);
        format!("{reach}{found}")
    }

    fn found_by_server(&self, path: &Path, before: Option<&str>, after: &str) -> String {
        self.diagnostics
            .as_ref()
            .and_then(|lsp| {
                // the files that use this one, by the code map when there is
                // one: what the change breaks in them is said here too
                let users = match self.code_map {
                    true => crate::topo::last_users(&self.workspace, path, 6),
                    false => Vec::new(),
                };
                lsp.problems_through(
                    &self.workspace,
                    path,
                    before,
                    after,
                    &users,
                    crate::lsp::Gate {
                        permit: self.permit.as_ref(),
                        stop: self.stop.as_deref(),
                    },
                )
            })
            .map(|said| {
                format!(
                    "
{said}"
                )
            })
            .unwrap_or_default()
    }
}

/// The file a person lists paths in that the agent is kept from, at the top
/// of a project.
pub const IGNORE_FILE: &str = ".ibexxignore";

/// The person's `.ibexxignore`: paths the file tools and the code map are
/// kept from, written as a `.gitignore` is, `!` lines included.
///
/// A path it covers cannot be read, listed, searched, written or mapped. It
/// binds the file tools only, as [`PathRules`] do, and unlike a hidden path
/// it does not take the shell away or put it in a sandbox: a command can
/// still read what is listed here. Save points cover these files as they
/// cover any other.
///
/// This is only where the file is. What it says is read when it is asked
/// for, and again once the file has changed, so a line added while a
/// session runs counts from the next call. A helper's copy of the folder is
/// given its sender's file, and the paths in the copy are judged by it.
#[derive(Debug, Clone)]
pub struct IgnoreFile {
    file: PathBuf,
}

/// A file's size and time of change, when it is there.
type Seen = Option<(u64, u128)>;

/// What each ignore file said when it was last read, and how the file stood
/// then. One for the program: every context of a folder reads the same file.
static IGNORES: LazyLock<Mutex<BTreeMap<PathBuf, Listed>>> = LazyLock::new(Default::default);

/// How an ignore file stood when it was read, and the rules it held.
type Listed = (Seen, Option<Arc<Gitignore>>);

impl IgnoreFile {
    /// The ignore file of the project at `workspace`, whether or not there is one.
    pub fn of(workspace: &Path) -> Self {
        IgnoreFile {
            file: workspace.join(IGNORE_FILE),
        }
    }

    /// What the file says now, to judge the paths of the folder at
    /// `workspace` by: the project itself, or a copy of it.
    fn ignoring(&self, workspace: &Path) -> Option<Ignoring> {
        let rules = self.rules()?;
        let real = resolved(workspace);
        let mut tops = vec![workspace.to_path_buf()];
        if real != workspace {
            tops.push(real);
        }
        Some(Ignoring { rules, tops })
    }

    /// What the file says now. None when it is not there or lists nothing.
    fn rules(&self) -> Option<Arc<Gitignore>> {
        let now: Seen = fs::metadata(&self.file)
            .ok()
            .filter(|meta| meta.is_file())
            .map(|meta| {
                let changed = meta
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |since| since.as_nanos());
                (meta.len(), changed)
            });
        let mut seen = IGNORES.lock().unwrap_or_else(|held| held.into_inner());
        let known = match seen.get(&self.file) {
            Some((then, rules)) if *then == now => return rules.clone(),
            Some(_) => true,
            None => false,
        };
        let rules = match now.map(|_| read_ignore(&self.file)) {
            None => None,
            Some(Ok(rules)) => rules,
            // the list is there and cannot be read, so what it keeps out is
            // not known: nothing is let through. not kept, so the next call
            // reads it again. taken as empty, a file an editor held open for
            // a moment left every listed path open until it changed again
            Some(Err(())) => return Some(UNREAD.clone()),
        };
        seen.insert(self.file.clone(), (now, rules.clone()));
        drop(seen);
        // the code map kept of this folder was made by what the file said
        // before: it may name what is kept out now
        if let (true, Some(top)) = (known, self.file.parent()) {
            crate::topo::forget(top);
        }
        rules
    }
}

/// Whether the `.ibexxignore` of the project at `workspace` keeps `path`
/// from the agent. For what is read of a project before any tool is given
/// a context: its rules file, its skills.
pub fn ignored_in(workspace: &Path, path: &Path) -> bool {
    IgnoreFile::of(workspace)
        .ignoring(workspace)
        .is_some_and(|ignoring| ignoring.keeps_out(path))
}

/// The rules an ignore file holds. A line that is no pattern keeps nothing
/// out, and that is said: taken in silence, a slip would guard nothing.
/// Rules that keep every path out: what stands in for an ignore file that
/// is there and could not be read.
static UNREAD: LazyLock<Arc<Gitignore>> = LazyLock::new(|| {
    let mut all = GitignoreBuilder::new("");
    let _ = all.add_line(None, "*");
    Arc::new(all.build().expect("one plain line builds"))
});

/// The rules an ignore file holds, None when it lists nothing. `Err` when
/// the file could not be read or its rules not made.
fn read_ignore(file: &Path) -> std::result::Result<Option<Arc<Gitignore>>, ()> {
    let text = crate::standing::decoded(&fs::read(file).map_err(|_| ())?);
    // rooted nowhere: a path is put to the rules as it lies below the
    // project's top, so the same rules judge a helper's copy of the folder
    let mut builder = GitignoreBuilder::new("");
    // where the file system takes no notice of case, neither do the rules:
    // `SECRET.TXT` is the `secret.txt` they name
    let _ = builder.case_insensitive(cfg!(any(windows, target_os = "macos")));
    for line in text.lines() {
        if let Err(problem) = builder.add_line(None, line) {
            eprintln!(
                "ibexx: a line of {IGNORE_FILE} was not understood and keeps nothing out: {line} ({problem})"
            );
        }
    }
    let rules = builder.build().map_err(|_| ())?;
    Ok((!rules.is_empty()).then(|| Arc::new(rules)))
}

/// The person's ignore rules as they stand, and the spellings of the
/// project's top a path may come under: as the project was named, and where
/// that really is.
pub(crate) struct Ignoring {
    rules: Arc<Gitignore>,
    tops: Vec<PathBuf>,
}

impl Ignoring {
    /// Whether the rules cover `path` as it is spelt: itself, or a folder
    /// it lies in. `is_dir` for a path that is a folder, which a line ending
    /// in `/` asks for.
    pub(crate) fn covers(&self, path: &Path, is_dir: bool) -> bool {
        self.tops.iter().any(|top| match below(path, top) {
            Some(rel) if !rel.as_os_str().is_empty() => self
                .rules
                .matched_path_or_any_parents(&rel, is_dir)
                .is_ignore(),
            _ => false,
        })
    }

    /// Whether the rules cover `path`, by how it is spelt or by where it
    /// leads: a link, a short name or other capitals reach the same file.
    pub(crate) fn keeps_out(&self, path: &Path) -> bool {
        let real = resolved(path);
        self.covers(path, path.is_dir()) || self.covers(&real, real.is_dir())
    }

    /// The ignore file is there and could not be read: every path is kept
    /// out until it can be.
    pub(crate) fn unread(&self) -> bool {
        Arc::ptr_eq(&self.rules, &UNREAD)
    }
}

/// `path` as it lies below `base`, each name as the file system here takes
/// it. None when it is not below it.
fn below(path: &Path, base: &Path) -> Option<PathBuf> {
    if !under(path, base) {
        return None;
    }
    Some(
        path.components()
            .skip(base.components().count())
            .map(|part| folded(part.as_os_str()))
            .collect(),
    )
}

/// Paths the agent is kept away from during a run.
///
/// A hidden path cannot be read, listed, searched or written by the file
/// tools. A protected path can be read but not written. Both cover everything
/// beneath a directory. The rules bind the file tools only: a shell command
/// can read anything, so callers switch the shell off when something is
/// hidden, and check afterwards that nothing guarded was changed.
#[derive(Debug, Clone, Default)]
pub struct PathRules {
    hidden: Vec<PathBuf>,
    protected: Vec<PathBuf>,
    hidden_labels: Vec<String>,
    protected_labels: Vec<String>,
}

impl PathRules {
    /// Paths are relative to the workspace root and must exist, so that a
    /// misspelt path fails loudly instead of guarding nothing.
    pub fn new(workspace: &Path, hidden: &[String], protected: &[String]) -> Result<Self> {
        let resolve = |list: &[String], kind: &str| -> Result<Vec<PathBuf>> {
            let mut out = Vec::new();
            for rel in list {
                let path = lexical(workspace, rel)?;
                if path == workspace {
                    bail!("{kind} path `{rel}` is the whole workspace");
                }
                let real = fs::canonicalize(&path)
                    .with_context(|| format!("{kind} path `{rel}` does not exist"))?;
                if real != path {
                    out.push(real);
                }
                out.push(path);
            }
            Ok(out)
        };
        Ok(PathRules {
            hidden: resolve(hidden, "hidden")?,
            protected: resolve(protected, "protected")?,
            hidden_labels: hidden.to_vec(),
            protected_labels: protected.to_vec(),
        })
    }

    /// The hidden and protected paths as they were given.
    pub fn labels(&self) -> (Vec<String>, Vec<String>) {
        (self.hidden_labels.clone(), self.protected_labels.clone())
    }

    /// A sandbox spec from these rules: the absolute hidden and protected paths.
    /// `resolve` also stored each path's canonical form, so bind both; `dedup`
    /// after sorting drops the duplicates when a path is already canonical.
    pub fn sandbox(&self) -> Sandbox {
        let unique = |v: &[PathBuf]| {
            let mut out = v.to_vec();
            out.sort();
            out.dedup();
            out
        };
        Sandbox {
            hidden: unique(&self.hidden),
            protected: unique(&self.protected),
            ..Sandbox::default()
        }
    }

    /// What the agent's shell runs in while a path is hidden, because a shell
    /// command could read it: these rules as a sandbox, with the save points
    /// and the climb record, which holds the held-out numbers, out of reach
    /// and the person's own Ibexx folder out of sight, as the file tools keep
    /// out of them. None where this machine has no sandbox: the caller then
    /// takes the shell away.
    pub fn shell_sandbox(&self, workspace: &Path) -> Option<Sandbox> {
        if !Sandbox::available() {
            return None;
        }
        let mut sandbox = self.sandbox();
        sandbox.hidden.push(crate::home::project_data(workspace));
        // a store an earlier version left in the folder
        sandbox.hidden.push(workspace.join(STORE_DIR));
        if let Some(home) = crate::home::dir().filter(|home| home.exists()) {
            sandbox.masked.push(home);
        }
        Some(sandbox)
    }

    pub fn is_empty(&self) -> bool {
        self.hidden.is_empty() && self.protected.is_empty()
    }

    pub fn has_hidden(&self) -> bool {
        !self.hidden.is_empty()
    }

    pub fn has_protected(&self) -> bool {
        !self.protected.is_empty()
    }

    pub fn is_hidden(&self, path: &Path) -> bool {
        self.hidden.iter().any(|h| under(path, h))
    }

    pub fn is_protected(&self, path: &Path) -> bool {
        self.protected.iter().any(|p| under(path, p))
    }

    /// Of some workspace-relative paths, the ones a rule covers.
    pub fn guarded<'a>(
        &self,
        workspace: &Path,
        paths: impl IntoIterator<Item = &'a String>,
    ) -> Vec<String> {
        if self.is_empty() {
            return Vec::new();
        }
        paths
            .into_iter()
            .filter(|rel| {
                let path = workspace.join(rel);
                self.is_hidden(&path) || self.is_protected(&path)
            })
            .cloned()
            .collect()
    }
}

pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    /// JSON Schema for the arguments.
    fn schema(&self) -> Value;
    /// What this call can do. May depend on the arguments.
    fn effect(&self, args: &Value) -> Effect;
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String>;
    /// As [`Tool::run`], for a tool that hands back more than words: a
    /// picture, or what a request of its own used. The agent calls this one.
    fn run_full(&self, ctx: &ToolCtx, args: &Value) -> Result<Returned> {
        self.run(ctx, args).map(Returned::from)
    }
    /// Whether calls of this tool made in one reply can run at the same
    /// time, once each has been let through: its work is done in a place of
    /// its own, as a helper's is in its copy of the folder.
    fn apart(&self) -> bool {
        false
    }
}

#[derive(Clone, Default)]
pub struct Registry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// The built-in tools: read, list, search, write, edit and shell.
    pub fn builtin() -> Self {
        let mut registry = Self::new();
        registry.register(Arc::new(ReadFile));
        registry.register(Arc::new(ListDir));
        registry.register(Arc::new(Search));
        registry.register(Arc::new(WriteFile));
        registry.register(Arc::new(EditFile));
        registry.register(Arc::new(Shell));
        registry.register(Arc::new(crate::jobs::JobOutput));
        registry.register(Arc::new(crate::jobs::JobStop));
        registry.register(Arc::new(SetPlan));
        registry.register(Arc::new(crate::memory::Remember));
        registry
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.name().to_string(), tool);
    }

    pub fn remove(&mut self, name: &str) -> bool {
        self.tools.remove(name).is_some()
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Tool>> {
        self.tools.values()
    }
}

/// A path in the form people and other programs write it. A resolved path on
/// Windows starts with `\\?\`, which a program run in it, or a hook handed it,
/// may not take. A network path keeps its form.
pub fn plain_path(path: &Path) -> PathBuf {
    if cfg!(windows) {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            if !rest.starts_with("UNC") {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

/// Turn a path into an absolute path inside the workspace. Purely lexical:
/// `..` is collapsed and anything that lands outside is refused.
pub(crate) fn lexical(workspace: &Path, rel: &str) -> Result<PathBuf> {
    let candidate = Path::new(rel);
    let joined = if candidate.is_absolute() {
        // the model writes `C:\work\a.rs` for a workspace resolved to
        // `\\?\C:\work`, in any case of letters: the same place. compared as
        // spelled, a path inside the workspace was refused as outside it.
        let (given, base) = (plain_path(candidate), plain_path(workspace));
        if under(&given, &base) {
            let mut inside = workspace.to_path_buf();
            inside.extend(given.components().skip(base.components().count()));
            inside
        } else {
            candidate.to_path_buf()
        }
    } else {
        workspace.join(candidate)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                if !out.pop() {
                    bail!("path `{rel}` is outside the workspace");
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if !out.starts_with(workspace) {
        bail!("path `{rel}` is outside the workspace");
    }
    Ok(out)
}

/// One part of a path as the file system here takes it. Windows drops dots
/// and spaces at the end of a name, and reads a colon as the start of a
/// stream of the same file; Windows and macOS take no notice of case. A guard
/// that compared the spelling alone let `.IBEXX`, `.ibexx.` and
/// `.ibexx::$INDEX_ALLOCATION` through to the store, and a hidden file was
/// read through its folder in capitals.
pub(crate) fn folded(part: &std::ffi::OsStr) -> String {
    let mut text = part.to_string_lossy().into_owned();
    if cfg!(windows) {
        if let Some(at) = text.find(':') {
            text.truncate(at);
        }
        let kept = text.trim_end_matches(['.', ' ']).len();
        text.truncate(kept);
    }
    if cfg!(any(windows, target_os = "macos")) {
        text = text.to_lowercase();
    }
    text
}

/// Whether `path` is `base` or lies beneath it, by the names the file system
/// here would treat as the same.
pub fn under(path: &Path, base: &Path) -> bool {
    let mut parts = path.components();
    for want in base.components() {
        let same = match (parts.next(), want) {
            (Some(Component::Normal(got)), Component::Normal(want)) => folded(got) == folded(want),
            (Some(got), want) => folded(got.as_os_str()) == folded(want.as_os_str()),
            (None, _) => false,
        };
        if !same {
            return false;
        }
    }
    true
}

/// The path as the file system resolves it, as far as it exists: links
/// followed, and every name in the spelling it is stored under, which also
/// turns a short `NAME~1` into the long name. What does not exist yet is
/// added as given.
pub(crate) fn resolved(path: &Path) -> PathBuf {
    resolved_through(path, 0)
}

fn resolved_through(path: &Path, links: usize) -> PathBuf {
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut at = path.to_path_buf();
    loop {
        let found = match fs::canonicalize(&at) {
            Ok(real) => Some(real),
            // a link to something that is not there yet. a write through it
            // lands where it points, so that is the place to judge: a link
            // to a settings file that did not exist passed every guard.
            Err(_) if links < 16 => fs::read_link(&at).ok().map(|target| {
                let target = match at.parent() {
                    Some(parent) if target.is_relative() => parent.join(target),
                    _ => target,
                };
                resolved_through(&target, links + 1)
            }),
            // more links in a row than are followed here, and the system
            // follows more: where a write would land is not known, so it
            // lands nowhere. taken for a plain name, the seventeenth link
            // of a chain led a write out of the project.
            Err(_) if fs::read_link(&at).is_ok() => {
                let top = at.ancestors().last().unwrap_or(Path::new("/"));
                return top.join("too-many-links");
            }
            Err(_) => None,
        };
        if let Some(mut out) = found {
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                at = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Whether `real` is one of the person's own settings, when `workspace` holds
/// their home folder: a dot-file or dot-folder at the top of it (`~/.ssh`,
/// `~/.claude`, `~/.gitconfig`, `~/.bashrc`), or where programs are set to
/// start, `AppData` and `Library`, and the PowerShell profile folders. A
/// project kept under a dot-folder, such as `~/.dotfiles`, does not hold the
/// home folder, and its files are its own.
pub(crate) fn persons_own(real: &Path, workspace: &Path) -> bool {
    let Some(home) = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE"))
    else {
        return false;
    };
    let home = resolved(Path::new(&home));
    if !under(&home, workspace) || !under(real, &home) {
        return false;
    }
    let mut parts = real
        .components()
        .skip(home.components().count())
        .map(|part| part.as_os_str().to_string_lossy().to_ascii_lowercase());
    match (parts.next(), parts.next()) {
        (Some(first), _) if first.starts_with('.') => true,
        (Some(first), _) if first == "appdata" || first == "library" => true,
        (Some(first), Some(second)) => {
            first == "documents" && (second == "powershell" || second == "windowspowershell")
        }
        _ => false,
    }
}

/// Whether a path has a part of this name below `base`, by the names the
/// file system here treats as the same.
fn has_part_below(path: &Path, base: &Path, name: &str) -> bool {
    let below = path.strip_prefix(base).unwrap_or(path);
    below
        .components()
        .any(|part| matches!(part, Component::Normal(part) if folded(part) == name))
}

/// Resolve a path the model gave us to an absolute path inside the workspace.
/// The harness's own store is refused: it holds logs the agent must not see
/// or rewrite. That holds for the path as it is written and for where it
/// leads.
pub fn resolve_path(ctx: &ToolCtx, rel: &str) -> Result<PathBuf> {
    let path = lexical(&ctx.workspace, rel)?;
    let real = resolved(&path);
    // the spelling stays inside the workspace by now. where it leads has to
    // as well: through a link in the project, a file outside it was read,
    // written and listed.
    if real.components().any(|part| part == Component::ParentDir)
        || !under(&real, &resolved(&ctx.workspace))
    {
        bail!("path `{rel}` leads outside the workspace, through a link in it");
    }
    let store = ctx.workspace.join(STORE_DIR);
    if under(&path, &store) || under(&real, &resolved(&store)) {
        bail!("path `{rel}` is inside the harness's own store, which tools cannot touch");
    }
    // the person's own Ibexx folder holds their settings, their rules and
    // what they allowed for good. where it lies inside the workspace, a tool
    // that could write there could grant itself a permission.
    if let Some(home) = &ctx.home {
        if under(&path, home) || under(&real, &resolved(home)) {
            bail!("path `{rel}` is inside your own Ibexx folder, which tools cannot touch");
        }
    }
    Ok(path)
}

/// Resolve a path the agent wants to read. Refuses hidden paths, including
/// ones reached through a symlink.
pub fn resolve_read(ctx: &ToolCtx, rel: &str) -> Result<PathBuf> {
    let path = resolve_path(ctx, rel)?;
    if ctx.rules.has_hidden()
        && (ctx.rules.is_hidden(&path) || ctx.rules.is_hidden(&resolved(&path)))
    {
        bail!("path `{rel}` is hidden from the agent for this run");
    }
    if let Some(ignoring) = ctx.ignoring().filter(|ignoring| ignoring.keeps_out(&path)) {
        if ignoring.unread() {
            // said as what it is: told the path is on the list, a model
            // gives up on a file the person never listed
            bail!("{IGNORE_FILE} is there but could not be read just now, so no file is opened until it can be: try `{rel}` again");
        }
        bail!("path `{rel}` is kept from the agent by {IGNORE_FILE}");
    }
    Ok(path)
}

/// Resolve a path the agent wants to create or change. Refuses hidden and
/// protected paths.
pub fn resolve_write(ctx: &ToolCtx, rel: &str) -> Result<PathBuf> {
    let path = resolve_read(ctx, rel)?;
    // a file that does not exist yet is checked by the folder it would land in
    let real = resolved(&path);
    if !ctx.rules.protected.is_empty()
        && (ctx.rules.is_protected(&path) || ctx.rules.is_protected(&real))
    {
        bail!("path `{rel}` is read-only for this run");
    }
    // the list of what the agent is kept from is the person's: an agent that
    // could change it could let itself back in
    let lists =
        |at: &Path, top: &Path| below(at, top).is_some_and(|rel| rel == Path::new(IGNORE_FILE));
    if lists(&path, &ctx.workspace) || lists(&real, &resolved(&ctx.workspace)) {
        bail!(
            "path `{rel}` says what the agent is kept from, and the file tools do not write to it"
        );
    }
    // git runs what it finds in its own folder: a hook, a command named in
    // its config. a file written there would be a command run later without
    // being asked about, and no save point covers that folder to undo it.
    // any of them: a workspace can hold checkouts of its own further down.
    if has_part_below(&path, &ctx.workspace, ".git")
        || has_part_below(&real, &resolved(&ctx.workspace), ".git")
    {
        bail!("path `{rel}` is inside git's own folder, which the file tools do not write to");
    }
    Ok(path)
}

/// The top of the git repository `workspace` lies in, when that is a folder
/// above it. Found by `.git` alone, so nothing runs. None when the workspace
/// is a repository's top, or in none.
pub fn repository_above(workspace: &Path) -> Option<PathBuf> {
    let here = resolved(workspace);
    let top = here.ancestors().find(|at| at.join(".git").exists())?;
    (top != here).then(|| top.to_path_buf())
}

/// The workspace's path from the top of the repository above it, as git
/// writes paths.
fn from_top(workspace: &Path, top: &Path) -> String {
    let here = resolved(workspace);
    here.strip_prefix(top)
        .map(|inside| inside.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default()
}

/// What the agent is told when its folder lies below its git repository's
/// top: git gives paths from the top, and the file tools take them from the
/// folder. Not told, an agent opened one folder down read the paths `git
/// status` gave and found none of them (issue 207). Empty otherwise, so the
/// first message of every other session is as it was.
pub fn folder_note(workspace: &Path) -> String {
    let Some(top) = repository_above(workspace) else {
        return String::new();
    };
    format!(
        "\n\nThe folder you work in is `{}/` of a git repository whose top is above it. Git gives paths from that top; the file tools take them from this folder and reach nothing above it.",
        from_top(workspace, &top)
    )
}

/// Why a path the file tools did not find is not there, when it is there
/// from the top of the repository the workspace lies in: git gave it.
fn outside_folder(ctx: &ToolCtx, rel: &str) -> Option<String> {
    let top = repository_above(&ctx.workspace)?;
    if Path::new(rel).is_absolute() || !top.join(rel).exists() {
        return None;
    }
    Some(format!(
        "`{rel}` is not in this folder. It is there from the top of the git repository this folder, `{}/`, lies in: git gives paths from that top, and the file tools take them from this folder and reach nothing above it.",
        from_top(&ctx.workspace, &top)
    ))
}

/// everything a command started, so one that ran out of time can be stopped whole.
#[cfg(windows)]
pub(crate) mod tree {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    type Handle = *mut c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    /// a job object. on Windows, killing a shell leaves the programs it
    /// started running, and they keep our pipes open; a job holds them all.
    pub struct Tree(Handle);

    // a job object's handle may be used and closed from any thread
    unsafe impl Send for Tree {}
    unsafe impl Sync for Tree {}

    impl Tree {
        pub fn of(child: &Child) -> Option<Tree> {
            // a program the shell starts before this line is not in the job.
            // none is that fast in practice, and std cannot start one suspended.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                if AssignProcessToJobObject(job, child.as_raw_handle() as Handle) == 0 {
                    CloseHandle(job);
                    return None;
                }
                Some(Tree(job))
            }
        }

        pub fn kill(&self) {
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }

        /// The most memory everything in the job has held at one time, in
        /// bytes: what Windows counts for a job is what was committed.
        pub fn held(&self) -> Option<u64> {
            use windows_sys::Win32::System::JobObjects::{
                JobObjectExtendedLimitInformation, QueryInformationJobObject,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            };
            unsafe {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                let ok = QueryInformationJobObject(
                    self.0,
                    JobObjectExtendedLimitInformation,
                    &mut info as *mut _ as *mut c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                );
                (ok != 0).then_some(info.PeakJobMemoryUsed as u64)
            }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            // closing the job does not stop what is in it
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// elsewhere only the shell itself is stopped. what it started may run on,
/// but does not hold the caller up.
#[cfg(not(windows))]
pub(crate) mod tree {
    use std::process::{Child, Command, Stdio};

    /// A command and whatever it started, found by who started whom.
    ///
    /// The command stays in the terminal's own process group, so that a
    /// ctrl-c still reaches it. That is why the group is not what is ended
    /// here: the processes are looked up one by one.
    pub struct Tree {
        root: u32,
    }

    impl Tree {
        pub fn of(child: &Child) -> Option<Tree> {
            Some(Tree { root: child.id() })
        }

        /// End the command and everything it started. Before this only the
        /// shell itself was ended, and a test runner or server it had
        /// started ran on after the time limit.
        pub fn kill(&self) {
            let signal = |name: &str, pids: &[u32]| {
                let _ = Command::new("kill")
                    .arg(name)
                    .args(pids.iter().map(|pid| pid.to_string()))
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            };
            // the shell is held still first. ended after what it started, it
            // went on to the next command of its line in the moment between:
            // `slow; next` ran `next` when `slow` was stopped or timed out.
            signal("-STOP", &[self.root]);
            // all of them are found before any is ended: once a process is
            // gone, what it started can no longer be traced to it
            let mut found = vec![self.root];
            let mut at = 0;
            while at < found.len() {
                let started = Command::new("pgrep")
                    .args(["-P", &found[at].to_string()])
                    .stderr(Stdio::null())
                    .output();
                if let Ok(started) = started {
                    for pid in String::from_utf8_lossy(&started.stdout)
                        .lines()
                        .filter_map(|line| line.trim().parse::<u32>().ok())
                    {
                        if !found.contains(&pid) {
                            found.push(pid);
                        }
                    }
                }
                at += 1;
            }
            // held still, all of them, so that none starts another, then ended
            signal("-STOP", &found);
            signal("-KILL", &found);
        }

        /// The memory the command and everything it started hold now, in
        /// bytes. `None` where it cannot be read, and then nothing is capped.
        pub fn held(&self) -> Option<u64> {
            let rows = processes()?;
            let mut found = vec![self.root];
            let mut kb = 0u64;
            let mut at = 0;
            while at < found.len() {
                for (pid, parent, rss) in &rows {
                    if *pid == found[at] {
                        kb += rss;
                    }
                    if *parent == found[at] && !found.contains(pid) {
                        found.push(*pid);
                    }
                }
                at += 1;
            }
            Some(kb * 1024)
        }
    }

    /// Every process: its id, its parent's, and the memory it holds in kB.
    #[cfg(target_os = "linux")]
    fn processes() -> Option<Vec<(u32, u32, u64)>> {
        let mut rows = Vec::new();
        for entry in std::fs::read_dir("/proc").ok()?.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            // gone between the listing and the read: not an error
            let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
                continue;
            };
            let field = |name: &str| {
                status
                    .lines()
                    .find_map(|line| line.strip_prefix(name))
                    .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
            };
            // a kernel thread has no VmRSS line
            rows.push((
                pid,
                field("PPid:").unwrap_or(0) as u32,
                field("VmRSS:").unwrap_or(0),
            ));
        }
        Some(rows)
    }

    #[cfg(not(target_os = "linux"))]
    fn processes() -> Option<Vec<(u32, u32, u64)>> {
        let out = Command::new("ps")
            .args(["-axo", "pid=,ppid=,rss="])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        Some(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| {
                    let mut parts = line.split_whitespace();
                    Some((
                        parts.next()?.parse().ok()?,
                        parts.next()?.parse().ok()?,
                        parts.next()?.parse().ok()?,
                    ))
                })
                .collect(),
        )
    }
}

/// The memory this machine has, in bytes.
fn machine_memory() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let info = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb = info
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?;
        Some(kb * 1024)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        unsafe {
            let mut status: MEMORYSTATUSEX = std::mem::zeroed();
            status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            (GlobalMemoryStatusEx(&mut status) != 0).then_some(status.ullTotalPhys)
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let out = Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }
}

/// The most memory a command and everything it started may hold, in bytes,
/// before it is ended. `None` is no limit.
///
/// Three quarters of the machine's memory unless the person's settings say
/// otherwise (`"command_memory_gb"`, 0 for no limit). A command had a time
/// limit and no other: a small model's own script grew to 13 GB on a machine
/// with 11 and took it down, tests and all (test H8, 2026-12-12).
pub fn command_memory() -> Option<u64> {
    static LIMIT: OnceLock<Option<u64>> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        let set = crate::settings::load(crate::home::dir().as_deref())
            .ok()
            .and_then(|settings| settings.command_memory_gb);
        match set {
            Some(0) => None,
            Some(gb) => Some(gb.saturating_mul(1024 * 1024 * 1024)),
            None => machine_memory().map(|all| all / 4 * 3),
        }
    })
}

/// A size in bytes as a person reads it: `1.5 GB`, `200 MB`.
pub fn memory_words(bytes: u64) -> String {
    let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{:.0} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// What a shell command did.
#[derive(Debug, Clone, Default)]
pub struct ShOutput {
    /// Exit code. `None` if a signal ended the command or it timed out.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    /// Set when the command was ended for holding too much memory: how much
    /// it and what it started held, in bytes.
    pub over_memory: Option<u64>,
}

impl ShOutput {
    /// Why the command was ended for its memory, in words for whoever ran it.
    pub fn over_memory_words(&self) -> Option<String> {
        let held = self.over_memory?;
        Some(format!(
            "ended: the command and what it started held {} of memory, over the {} a command may hold here (`\"command_memory_gb\"` in settings.json changes that; 0 is no limit)",
            memory_words(held),
            command_memory().map(memory_words).unwrap_or_default(),
        ))
    }

    /// Standard output, then standard error under a `[stderr]` heading.
    pub fn combined(&self) -> String {
        let mut text = String::from_utf8_lossy(&self.stdout).into_owned();
        if !self.stderr.is_empty() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str("[stderr]\n");
            text.push_str(&String::from_utf8_lossy(&self.stderr));
        }
        text
    }
}

/// Run `sh -c <command>` in `dir`, killing it if it runs longer than `timeout`.
pub fn run_sh(dir: &Path, command: &str, timeout: Duration) -> Result<ShOutput> {
    run_sh_in(dir, command, timeout, None)
}

/// As [`run_sh`], but run the command inside `sandbox` when one is given, so a
/// hidden path cannot be read and a protected path cannot be written even by
/// code the command itself runs.
pub fn run_sh_in(
    dir: &Path,
    command: &str,
    timeout: Duration,
    sandbox: Option<&Sandbox>,
) -> Result<ShOutput> {
    run_sh_env(dir, command, timeout, sandbox, &[])
}

/// The program that runs a command line: `sh`.
///
/// On Windows `sh` is rarely on the path, even with Git for Windows
/// installed: its installer puts `git` on the path and leaves `sh` in a
/// folder beside it. A machine set up for tests has it on the path, which is
/// how every test passed there while a normal Windows PC could run no command
/// at all. So on Windows it is looked for where Git keeps it.
pub fn shell() -> &'static Path {
    static SHELL: OnceLock<PathBuf> = OnceLock::new();
    SHELL.get_or_init(find_shell)
}

fn find_shell() -> PathBuf {
    if cfg!(windows) {
        let on_path = |name: &str| {
            std::env::var_os("PATH").and_then(|paths| {
                std::env::split_paths(&paths)
                    .map(|dir| dir.join(name))
                    .find(|file| file.is_file())
            })
        };
        if let Some(sh) = on_path("sh.exe") {
            return sh;
        }
        // <Git>\cmd\git.exe is on the path, and <Git>\bin\sh.exe sits beside it
        let beside_git =
            on_path("git.exe").and_then(|git| Some(git.parent()?.parent()?.to_path_buf()));
        let usual = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(std::env::var_os)
            .flat_map(|base| {
                let base = PathBuf::from(base);
                [base.join("Git"), base.join("Programs").join("Git")]
            });
        for root in beside_git.into_iter().chain(usual) {
            for sh in ["bin/sh.exe", "usr/bin/sh.exe"] {
                let sh = root.join(sh);
                if sh.is_file() {
                    return sh;
                }
            }
        }
    }
    PathBuf::from("sh")
}

/// Whether helper programs are started without a console window of their own.
static NO_WINDOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For a program that has no console, such as the desktop app: start every
/// helper program (a shell command, a tool server) without one too. On
/// Windows each would otherwise open a terminal window on the person's
/// screen. A program run in a terminal leaves this off, so that its helpers
/// share its console and stop with it on Ctrl+C.
pub fn start_helpers_without_a_window() {
    NO_WINDOW.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Apply [`start_helpers_without_a_window`] to a command about to be started.
pub fn windowless(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    if NO_WINDOW.load(std::sync::atomic::Ordering::Relaxed) {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW
        command.creation_flags(0x0800_0000);
    }
    command
}

/// The environment variables that hold a model provider's key. What the
/// agent runs starts without them: a test the agent wrote and then ran, a
/// script in a project, could read the key from its environment and send it
/// anywhere. The person's own commands and an outside agent keep them.
static KEY_VARS: LazyLock<Mutex<Vec<String>>> = LazyLock::new(|| {
    Mutex::new(
        [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "OPENAI_API_KEY",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "IBEXX_API_KEY",
        ]
        .map(String::from)
        .to_vec(),
    )
});

/// Treat `name` as holding a key too: the variable `--api-key-env` names.
pub fn hide_key_var(name: &str) {
    let mut vars = KEY_VARS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !vars.iter().any(|known| known.eq_ignore_ascii_case(name)) {
        vars.push(name.to_string());
    }
}

/// Start `command` without the variables that hold a provider's key.
pub fn without_keys(command: &mut Command) -> &mut Command {
    let vars = KEY_VARS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for name in vars.iter() {
        command.env_remove(name);
    }
    command
}

/// As [`run_sh_until`], for a command the agent runs, or one that runs code
/// the agent wrote, such as a score: started without the provider's key.
pub fn run_agent_sh(
    dir: &Path,
    command: &str,
    timeout: Duration,
    sandbox: Option<&Sandbox>,
    envs: &[(&str, &str)],
    stop: Option<&std::sync::atomic::AtomicBool>,
) -> Result<ShOutput> {
    run_sh_keyed(
        dir,
        command,
        timeout,
        sandbox,
        envs,
        stop,
        false,
        command_memory(),
    )
}

/// As [`run_sh_in`], with extra environment variables for the command. An
/// external agent gets its prompt this way, so no quoting can mangle it.
pub fn run_sh_env(
    dir: &Path,
    command: &str,
    timeout: Duration,
    sandbox: Option<&Sandbox>,
    envs: &[(&str, &str)],
) -> Result<ShOutput> {
    run_sh_until(dir, command, timeout, sandbox, envs, None)
}

/// As [`run_sh_env`], and ended at once when `stop` is set: the person
/// pressed Stop, or closed the window. Without it Stop waited for the
/// command to end by itself, up to its own time limit, and a closed window
/// left the command running with nothing to show it.
pub fn run_sh_until(
    dir: &Path,
    command: &str,
    timeout: Duration,
    sandbox: Option<&Sandbox>,
    envs: &[(&str, &str)],
    stop: Option<&std::sync::atomic::AtomicBool>,
) -> Result<ShOutput> {
    run_sh_keyed(
        dir,
        command,
        timeout,
        sandbox,
        envs,
        stop,
        true,
        command_memory(),
    )
}

/// As [`run_sh`], ended when the command and what it started hold more than
/// `memory` bytes. The other ways in use [`command_memory`] for that.
pub fn run_sh_within(
    dir: &Path,
    command: &str,
    timeout: Duration,
    memory: Option<u64>,
) -> Result<ShOutput> {
    run_sh_keyed(dir, command, timeout, None, &[], None, true, memory)
}

#[allow(clippy::too_many_arguments)]
fn run_sh_keyed(
    dir: &Path,
    command: &str,
    timeout: Duration,
    sandbox: Option<&Sandbox>,
    envs: &[(&str, &str)],
    stop: Option<&std::sync::atomic::AtomicBool>,
    keys: bool,
    memory: Option<u64>,
) -> Result<ShOutput> {
    let mut builder = match sandbox {
        Some(sb) => sb.wrap(dir, command),
        None => {
            let mut c = Command::new(shell());
            c.arg("-c").arg(command);
            c
        }
    };
    if !keys {
        without_keys(&mut builder);
    }
    for (key, value) in envs {
        builder.env(key, value);
    }
    let mut child = windowless(&mut builder)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context(if cfg!(windows) {
            "starting a shell: on Windows this needs Git for Windows, which brings `sh`"
        } else {
            "starting shell"
        })?;
    let tree = tree::Tree::of(&child);
    // what the command prints is gathered as it comes, so that it can be
    // handed over without waiting for the pipes to close
    let gather = |mut pipe: Box<dyn Read + Send>, done: mpsc::Sender<()>| {
        let into = Arc::new(Mutex::new(Vec::new()));
        let filled = into.clone();
        thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut kept = filled
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        // a command that prints without end, `yes` say, is
                        // read to its end and not kept beyond this
                        let room = MAX_KEPT_OUTPUT.saturating_sub(kept.len());
                        kept.extend_from_slice(&chunk[..n.min(room)]);
                    }
                }
            }
            let _ = done.send(());
        });
        into
    };
    let (done, finished) = mpsc::channel();
    let out = gather(
        Box::new(child.stdout.take().expect("stdout is piped")),
        done.clone(),
    );
    let err = gather(
        Box::new(child.stderr.take().expect("stderr is piped")),
        done,
    );
    let taken = |buf: &Arc<Mutex<Vec<u8>>>| {
        std::mem::take(&mut *buf.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    };
    let started = Instant::now();
    let mut weighed = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let stopped = stop.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed));
        // weighed twice a second: adding up a tree of processes is not free
        let mut over_memory = None;
        if let (Some(most), Some(tree)) = (memory, &tree) {
            if weighed.elapsed() >= MEMORY_LOOK {
                weighed = Instant::now();
                over_memory = tree.held().filter(|held| *held > most);
            }
        }
        if stopped || over_memory.is_some() || started.elapsed() > timeout {
            if let Some(tree) = &tree {
                tree.kill();
            }
            let _ = child.kill();
            let _ = child.wait();
            // what it had printed by then is handed over. the pipes are not
            // waited for: a process the command started may still hold them open.
            return Ok(ShOutput {
                code: None,
                stdout: taken(&out),
                stderr: taken(&err),
                timed_out: !stopped && over_memory.is_none(),
                over_memory,
            });
        }
        thread::sleep(Duration::from_millis(10));
    };
    // the shell is done, and the pipes close with it, unless something it
    // left running holds them open (`server &`). waiting for the end would
    // then be waiting for that program, past any time limit: a call with
    // `sleep 6 &` and a limit of one second came back after six. so the
    // pipes get a moment, and what was printed by then is the output.
    let until = Instant::now() + LINGER;
    for _ in 0..2 {
        let left = until.saturating_duration_since(Instant::now());
        if finished.recv_timeout(left).is_err() {
            break;
        }
    }
    Ok(ShOutput {
        code: status.code(),
        stdout: taken(&out),
        stderr: taken(&err),
        timed_out: false,
        over_memory: None,
    })
}

/// How long a finished command's output is waited for when something it
/// started still holds the pipes.
const LINGER: Duration = Duration::from_millis(300);
/// How often a running command's memory is added up.
const MEMORY_LOOK: Duration = Duration::from_millis(500);

/// Cut long output at a character boundary and say how much was dropped.
pub fn truncate(text: String) -> String {
    let total = text.chars().count();
    if total <= MAX_OUTPUT_CHARS {
        return text;
    }
    let cut = text
        .char_indices()
        .nth(MAX_OUTPUT_CHARS)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    format!(
        "{}\n[output truncated: {} more characters]",
        &text[..cut],
        total - MAX_OUTPUT_CHARS
    )
}

pub(crate) fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing string argument `{key}`"))
}

pub(crate) fn u64_arg(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(Value::as_u64)
}

pub(crate) fn rel_display(ctx: &ToolCtx, path: &Path) -> String {
    path.strip_prefix(&ctx.workspace)
        .or_else(|_| path.strip_prefix(resolved(&ctx.workspace)))
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Whether the file tools pass an entry over when they list or search: the
/// store, git's folder, a hidden path, the person's own Ibexx folder, what
/// their `.ibexxignore` lists. `at` is where the entry really is, not a
/// spelling that leads there.
fn kept_out(
    ctx: &ToolCtx,
    home: Option<&Path>,
    ignoring: Option<&Ignoring>,
    at: &Path,
    is_dir: bool,
) -> bool {
    let name = at.file_name().map(folded).unwrap_or_default();
    name == ".git"
        || name == STORE_DIR
        || ctx.rules.is_hidden(at)
        || home.is_some_and(|home| under(at, home))
        || ignoring.is_some_and(|ignoring| ignoring.covers(at, is_dir))
}

/// A walk for the list and search tools. It starts from where `root` really
/// is, so that every entry is met under its own name: started from a link to
/// a folder, or from its short name, a hidden file in it was found by a
/// spelling the rules did not know.
pub(crate) fn walker(root: &Path, ctx: &ToolCtx) -> WalkBuilder {
    let (ctx, home) = (ctx.clone(), ctx.home.as_deref().map(resolved));
    // read once for the walk: asked at every entry, the ignore file was
    // looked at as often as the folder has files
    let ignoring = ctx.ignoring();
    let mut builder = WalkBuilder::new(resolved(root));
    builder
        .hidden(false)
        .require_git(false)
        .git_global(false)
        .git_exclude(false)
        .parents(false)
        .filter_entry(move |entry| {
            let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
            !kept_out(
                &ctx,
                home.as_deref(),
                ignoring.as_ref(),
                entry.path(),
                is_dir,
            )
        });
    builder
}

pub struct ReadFile;

impl Tool for ReadFile {
    fn name(&self) -> &str {
        "read_file"
    }
    fn description(&self) -> &str {
        "Read a file from the workspace. For a text file, optionally start at a 1-based line `offset` and return at most `limit` lines, or give `symbol` to read one definition alone. A picture (PNG, JPEG, GIF or WebP) is shown to you as a picture, so you can read a screenshot, a chart or a scan."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path relative to the workspace root."},
                "offset": {"type": "integer", "minimum": 1},
                "limit": {"type": "integer", "minimum": 1},
                "symbol": {"type": "string", "description": "A function, method, type or class the file defines: only its definition comes back, with the lines it is on. `Type.method` picks one of several methods of that name."}
            },
            "required": ["path"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        self.run_full(ctx, args).map(|returned| returned.text)
    }
    fn run_full(&self, ctx: &ToolCtx, args: &Value) -> Result<Returned> {
        let rel = str_arg(args, "path")?;
        let path = resolve_read(ctx, rel)?;
        if !path.exists() {
            if let Some(said) = outside_folder(ctx, rel) {
                bail!(said);
            }
        }
        // asked before it is read: a file is read whole even when a few
        // lines of it are wanted
        let size = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        if size > MAX_READ_BYTES {
            bail!(
                "{rel} is {:.0} MB, too large to read here ({} MB at most). Use `search` to find the lines you need in it, or a command that prints a part of it.",
                size as f64 / 1e6,
                MAX_READ_BYTES / 1_000_000
            );
        }
        let bytes = fs::read(&path).with_context(|| format!("reading {rel}"))?;
        if let Some(media_type) = image_kind(&bytes) {
            if bytes.len() > MAX_IMAGE_BYTES {
                bail!(
                    "{rel} is a picture of {:.1} MB, and one can be at most {} MB to be shown. Make it smaller first.",
                    bytes.len() as f64 / 1e6,
                    MAX_IMAGE_BYTES / 1_000_000
                );
            }
            let said = format!(
                "{rel} is a picture ({media_type}, {} KB). It is shown to you beside this line, if you can see pictures.",
                bytes.len().div_ceil(1000)
            );
            return Ok(Returned {
                text: said,
                image: Some(Image {
                    media_type,
                    data: base64(&bytes),
                }),
                spent: None,
                failed: false,
            });
        }
        if let Some(symbol) = args.get("symbol").and_then(Value::as_str) {
            if args.get("offset").is_some() || args.get("limit").is_some() {
                bail!("give `symbol` or `offset` and `limit`, not both");
            }
            let text = String::from_utf8_lossy(&bytes);
            return crate::topo::definition_in(&path, rel, &text, symbol).map(Returned::from);
        }
        self.text(&bytes, args).map(Returned::from)
    }
}

impl ReadFile {
    fn text(&self, bytes: &[u8], args: &Value) -> Result<String> {
        let text = String::from_utf8_lossy(bytes).into_owned();
        let offset = u64_arg(args, "offset").unwrap_or(1).max(1) as usize;
        let limit = u64_arg(args, "limit").map(|n| n as usize);
        if offset == 1 && limit.is_none() {
            return Ok(text);
        }
        let lines = text.lines().skip(offset - 1);
        let selected: Vec<&str> = match limit {
            Some(n) => lines.take(n).collect(),
            None => lines.collect(),
        };
        Ok(selected.join("\n"))
    }
}

pub struct ListDir;

impl Tool for ListDir {
    fn name(&self) -> &str {
        "list_dir"
    }
    fn description(&self) -> &str {
        "List the entries of a directory in the workspace. Directories end with `/`."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Directory relative to the workspace root. Defaults to the root."}
            }
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let rel = args.get("path").and_then(Value::as_str).unwrap_or(".");
        // listed from where the folder really is, as a search is walked
        let path = resolved(&resolve_read(ctx, rel)?);
        if !path.exists() {
            if let Some(said) = outside_folder(ctx, rel) {
                bail!(said);
            }
        }
        let home = ctx.home.as_deref().map(resolved);
        let ignoring = ctx.ignoring();
        let mut names = Vec::new();
        for dent in fs::read_dir(&path).with_context(|| format!("listing {rel}"))? {
            let dent = dent?;
            let name = dent.file_name().to_string_lossy().into_owned();
            let is_dir = dent.file_type()?.is_dir();
            if kept_out(
                ctx,
                home.as_deref(),
                ignoring.as_ref(),
                &dent.path(),
                is_dir,
            ) {
                continue;
            }
            if is_dir {
                names.push(format!("{name}/"));
            } else {
                names.push(name);
            }
        }
        names.sort();
        if names.is_empty() {
            return Ok("(empty)".to_string());
        }
        Ok(names.join("\n"))
    }
}

/// The lines under `root` that match `pattern`, as (path, line number,
/// text), at most `per_file` from a file, in no set order. Walked as the
/// file tools walk, and read with ripgrep's own engine.
pub(crate) fn grep(
    ctx: &ToolCtx,
    root: &Path,
    pattern: &str,
    per_file: usize,
    ignore_case: bool,
    glob: Option<&str>,
) -> Result<Vec<(String, usize, String)>> {
    // a match stays within one line, as in `rg`, unless the pattern asks
    // for a line break, as `rg -U` would
    let across_lines = pattern.contains("\\n") || pattern.contains('\n');
    let mut builder = RegexMatcherBuilder::new();
    builder.multi_line(true).case_insensitive(ignore_case);
    // crlf lets `$` end a line that ends in \r\n. it also makes a line
    // break a terminator, which a pattern over lines cannot have
    if !across_lines {
        builder.crlf(true).line_terminator(Some(b'\n'));
    }
    let matcher = builder
        .build(pattern)
        .with_context(|| format!("invalid pattern `{pattern}`"))?;

    // Files are searched on several threads; a caller that shows the hits
    // sorts them, so the result does not depend on which thread finished first.
    let found: Mutex<Vec<(String, usize, String)>> = Mutex::new(Vec::new());
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .min(8);
    let mut walk = walker(root, ctx);
    if let Some(glob) = glob {
        // only the files the pattern names, as `rg -g` reads it
        let mut only = ignore::overrides::OverrideBuilder::new(resolved(root));
        only.add(glob)
            .with_context(|| format!("invalid glob `{glob}`"))?;
        walk.overrides(
            only.build()
                .with_context(|| format!("invalid glob `{glob}`"))?,
        );
    }
    walk.threads(threads).build_parallel().run(|| {
        let matcher = matcher.clone();
        let found = &found;
        // as `rg` does: a file with a zero byte is binary, and its
        // search stops there
        let mut searcher = SearcherBuilder::new()
            .line_number(true)
            .multi_line(across_lines)
            .binary_detection(BinaryDetection::quit(b'\x00'))
            .build();
        Box::new(move |dent| {
            let Ok(dent) = dent else {
                return WalkState::Continue;
            };
            if !dent.file_type().map(|t| t.is_file()).unwrap_or(false) {
                return WalkState::Continue;
            }
            // its size first, from the listing: read whole to learn
            // that it is too large, a data file of many gigabytes
            // in the project took the memory of the machine
            if dent
                .metadata()
                .is_ok_and(|meta| meta.len() > MAX_SEARCHED_BYTES)
            {
                return WalkState::Continue;
            }
            let mut hits: Vec<(usize, String)> = Vec::new();
            // a match over several lines is shown by its first
            let sink = Lossy(|line_no, text: &str| {
                let first = text.lines().next().unwrap_or("");
                hits.push((line_no as usize, first.trim().chars().take(200).collect()));
                Ok(hits.len() < per_file)
            });
            // a file that cannot be read is passed over, as before
            let _ = searcher.search_path(&matcher, dent.path(), sink);
            if !hits.is_empty() {
                let path = rel_display(ctx, dent.path());
                let mut all = found.lock().expect("search lock poisoned");
                all.extend(hits.into_iter().map(|(n, line)| (path.clone(), n, line)));
            }
            WalkState::Continue
        })
    });
    Ok(found.into_inner().expect("search lock poisoned"))
}

pub struct Search;

impl Tool for Search {
    fn name(&self) -> &str {
        "search"
    }
    fn description(&self) -> &str {
        "Search file contents with a regular expression, with ripgrep's engine. Honours .gitignore. A match stays within one line unless the pattern has `\\n` in it. Returns `path:line: text` matches. `context` adds the lines around each match, `glob` keeps to some files, and `mode` can list only the files or count the matches in each: what `grep -C`, `-g`, `-l` and `-c` would do in a shell, in one call."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "Regular expression."},
                "path": {"type": "string", "description": "File or directory to search. Defaults to the workspace root."},
                "max_results": {"type": "integer", "minimum": 1},
                "context": {"type": "integer", "minimum": 0, "maximum": 20, "description": "Lines to show before and after each match."},
                "glob": {"type": "string", "description": "Only files matching this, such as `*.py` or `src/**/*.rs`."},
                "ignore_case": {"type": "boolean"},
                "mode": {"type": "string", "enum": ["matches", "files", "count"], "description": "matches (the default), files for the paths alone, count for matches a file."}
            },
            "required": ["pattern"]
        })
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let pattern = str_arg(args, "pattern")?;
        let rel = args.get("path").and_then(Value::as_str).unwrap_or(".");
        let root = resolve_read(ctx, rel)?;
        let max = (u64_arg(args, "max_results").unwrap_or(50) as usize).max(1);
        let mode = args
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("matches");
        if !["matches", "files", "count"].contains(&mode) {
            bail!("`mode` is matches, files or count, not `{mode}`");
        }
        let context = (u64_arg(args, "context").unwrap_or(0) as usize).min(20);
        let ignore_case = args["ignore_case"].as_bool() == Some(true);
        let glob = args.get("glob").and_then(Value::as_str);
        // a count is of every match in a file, not of the first few shown
        let per_file = if mode == "count" { usize::MAX } else { max };
        let mut hits = grep(ctx, &root, pattern, per_file, ignore_case, glob)?;
        if hits.is_empty() {
            return Ok("No matches.".to_string());
        }
        hits.sort();
        if mode != "matches" {
            let mut files: Vec<(String, usize)> = Vec::new();
            for (path, _, _) in &hits {
                match files.last_mut() {
                    Some((last, n)) if last == path => *n += 1,
                    _ => files.push((path.clone(), 1)),
                }
            }
            let total = files.len();
            let mut lines: Vec<String> = files
                .into_iter()
                .take(max)
                .map(|(path, n)| {
                    if mode == "count" {
                        format!("{path}: {n}")
                    } else {
                        path
                    }
                })
                .collect();
            if total > max {
                lines.push(format!("[showing the first {max} of {total} files]"));
            }
            return Ok(lines.join("\n"));
        }
        // a search for a name, where this session has the code map: the
        // files that define it come first, so a cut-off list still holds
        // them, and one line ahead says where it is defined and who uses it
        let name = Some(pattern).filter(|name| {
            name.len() >= 3
                && !ctx.rules.has_hidden()
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        });
        let said = name.and_then(|name| crate::topo::said_of(&ctx.workspace, name));
        if let (Some(name), Some(_)) = (name, &said) {
            let defined = crate::topo::defined_in(&ctx.workspace, name);
            hits.sort_by_key(|(path, _, _)| !defined.iter().any(|file| file == path));
        }
        let total = hits.len();
        let shown: Vec<(String, usize, String)> = hits.into_iter().take(max).collect();
        let mut lines: Vec<String> = if context == 0 {
            shown
                .into_iter()
                .map(|(path, n, line)| format!("{path}:{n}: {line}"))
                .collect()
        } else {
            around(ctx, &shown, context)
        };
        if total > max {
            lines.push(format!("[showing the first {max} matches]"));
        }
        if let Some(said) = said {
            lines.insert(0, format!("Code map: {said}\n"));
        }
        Ok(lines.join("\n"))
    }
}

/// The matches with the lines around them, as `grep -C` prints them: a
/// matched line as `path:line: text`, a line of context as `path-line- text`,
/// and `--` where two stretches do not touch. Lines keep their indentation
/// here: the reader is about to edit them.
fn around(ctx: &ToolCtx, hits: &[(String, usize, String)], context: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < hits.len() {
        let path = &hits[at].0;
        let mut end = at;
        while end < hits.len() && &hits[end].0 == path {
            end += 1;
        }
        let matched: Vec<usize> = hits[at..end].iter().map(|(_, n, _)| *n).collect();
        let text = fs::read_to_string(ctx.workspace.join(path)).unwrap_or_default();
        let all: Vec<&str> = text.lines().collect();
        let mut last_shown = 0usize;
        for (which, &n) in matched.iter().enumerate() {
            let from = n.saturating_sub(context).max(1).max(last_shown + 1);
            let to = (n + context).min(all.len());
            // between two files, and between two stretches of one that do not touch
            if !out.is_empty() && (which == 0 || from > last_shown + 1) {
                out.push("--".to_string());
            }
            for line_no in from..=to {
                let Some(line) = all.get(line_no - 1) else {
                    break;
                };
                let line: String = line.chars().take(200).collect();
                out.push(if matched.contains(&line_no) {
                    format!("{path}:{line_no}: {line}")
                } else {
                    format!("{path}-{line_no}- {line}")
                });
            }
            last_shown = last_shown.max(to);
        }
        at = end;
    }
    out
}

/// What a write to this path can do. A file that sessions read as the
/// person's standing rules is asked about as a command is, whatever folder
/// it is in: what is written there comes back to every later session as the
/// person's own words. An agent that could write it unasked could tell the
/// next one, in the person's name, to run anything.
fn write_effect(args: &Value) -> Effect {
    let named = args
        .get("path")
        .and_then(Value::as_str)
        .and_then(|path| Path::new(path).file_name())
        .map(|name| folded(name).to_lowercase());
    let rules = crate::standing::PROJECT_FILES
        .iter()
        .any(|file| Some(file.to_lowercase()) == named);
    if rules {
        Effect::Irreversible
    } else {
        Effect::Write
    }
}

pub struct WriteFile;

impl Tool for WriteFile {
    fn name(&self) -> &str {
        "write_file"
    }
    fn description(&self) -> &str {
        "Create or overwrite a file in the workspace with the given content."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "content": {"type": "string"}
            },
            "required": ["path", "content"]
        })
    }
    fn effect(&self, args: &Value) -> Effect {
        write_effect(args)
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let rel = str_arg(args, "path")?;
        let content = str_arg(args, "content")?;
        let path = resolve_write(ctx, rel)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let before = ctx
            .diagnostics
            .as_ref()
            .and_then(|_| fs::read_to_string(&path).ok());
        fs::write(&path, content).with_context(|| format!("writing {rel}"))?;
        let problems = ctx.problems(&path, before.as_deref(), content);
        Ok(format!("Wrote {} bytes to {rel}.{problems}", content.len()))
    }
}

pub struct EditFile;

impl Tool for EditFile {
    fn name(&self) -> &str {
        "edit_file"
    }
    fn description(&self) -> &str {
        "Replace one exact occurrence of `old` with `new` in a file. Fails if `old` is missing or appears more than once. To change several places of one file, give `edits` in place of `old` and `new`: they are made in order, all of them or none."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "old": {"type": "string", "description": "Exact text to replace. Must occur exactly once."},
                "new": {"type": "string"},
                "edits": {
                    "type": "array",
                    "description": "Several replacements in this file, in place of `old` and `new`. Each is made on the text the one before it left.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "old": {"type": "string", "description": "Exact text to replace. Must occur exactly once."},
                            "new": {"type": "string"}
                        },
                        "required": ["old", "new"]
                    }
                }
            },
            "required": ["path"]
        })
    }
    fn effect(&self, args: &Value) -> Effect {
        write_effect(args)
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        let rel = str_arg(args, "path")?;
        // one file a call, so that what is asked about a path, and what is
        // kept from the agent by path, holds for every edit in it
        let pairs: Vec<(&str, &str)> = match args.get("edits") {
            Some(Value::Array(list)) if !list.is_empty() => {
                if args.get("old").is_some() || args.get("new").is_some() {
                    bail!("give `old` and `new`, or `edits`, not both");
                }
                let mut pairs = Vec::new();
                for (n, edit) in list.iter().enumerate() {
                    let field = |name: &str| {
                        edit.get(name).and_then(Value::as_str).ok_or_else(|| {
                            anyhow!("edit {} of {}: missing string `{name}`", n + 1, list.len())
                        })
                    };
                    pairs.push((field("old")?, field("new")?));
                }
                pairs
            }
            _ => vec![(str_arg(args, "old")?, str_arg(args, "new")?)],
        };
        let path = resolve_write(ctx, rel)?;
        let text = fs::read_to_string(&path).with_context(|| format!("reading {rel}"))?;
        // every edit is made on the text in memory first: one that does not
        // fit leaves the file as it was, with none of the others made
        let many = pairs.len() > 1;
        let mut updated = text.clone();
        let mut landed = Vec::new();
        for (n, (old, new)) in pairs.iter().enumerate() {
            match replace_once(&updated, rel, old, new) {
                Ok((next, shown, loose)) => {
                    updated = next;
                    landed.push((shown, loose));
                }
                Err(error) if many => bail!(
                    "edit {} of {}: {error}. None of the {} edits was made.",
                    n + 1,
                    pairs.len(),
                    pairs.len()
                ),
                Err(error) => return Err(error),
            }
        }
        fs::write(&path, &updated).with_context(|| format!("writing {rel}"))?;
        let problems = ctx.problems(&path, Some(&text), &updated);
        if !many {
            let (shown, loose) = &landed[0];
            return Ok(if *loose {
                format!("Edited {rel}, where `old` matched once with other spaces at the start or end of its lines. {shown}{problems}")
            } else {
                format!("Edited {rel}. {shown}{problems}")
            });
        }
        let mut said = format!("Made {} edits in {rel}.", landed.len());
        for (n, (shown, loose)) in landed.iter().enumerate() {
            said.push_str(&format!(
                "\n{}. {}{shown}",
                n + 1,
                if *loose {
                    "`old` matched once with other spaces at the start or end of its lines. "
                } else {
                    ""
                }
            ));
        }
        Ok(format!("{said}{problems}"))
    }
}

/// One replacement in a file's text: the text after it, where it landed in
/// words, and whether `old` was found only with the spaces at the start and
/// end of its lines left out.
fn replace_once(text: &str, rel: &str, old: &str, new: &str) -> Result<(String, String, bool)> {
    if old.is_empty() {
        bail!("`old` must not be empty");
    }
    // a model quotes and writes a line break as a bare line feed. in a
    // file with Windows line endings that left text spanning lines
    // unfound, and gave added lines an ending unlike the ones around them.
    let windows = uses_crlf(text);
    let (old, new) = if text.contains(old) {
        let one_line = !old.replace("\r\n", "").contains('\n');
        let new = if windows && one_line {
            to_crlf(new)
        } else {
            new.to_string()
        };
        (old.to_string(), new)
    } else if windows {
        (to_crlf(old), to_crlf(new))
    } else {
        (old.to_string(), new.to_string())
    };
    let (old, new) = (old.as_str(), new.as_str());
    match text.matches(old).count() {
        0 => {
            // quoted with other spaces at the start or end of its lines, as a
            // model quotes from memory: found when the lines match without
            // them, and only when they match in one place. a turn spent
            // quoting again was the usual cost of a near miss.
            match loose_match(text, old) {
                Loose::One { start, end, indent } => {
                    let new = reindent(new, &indent);
                    let updated = format!("{}{}{}", &text[..start], new, &text[end..]);
                    let shown = landing(&updated, start, &text[start..end], &new);
                    return Ok((updated, shown, true));
                }
                Loose::Many(n) => bail!(
                    "`old` text not found in {rel} as written, and found {n} times when spaces at the start and end of lines are left out; include more context so it is unique"
                ),
                Loose::None => bail!("`old` text not found in {rel}{}", nearest(text, old)),
            }
        }
        1 => {}
        n => {
            bail!("`old` text appears {n} times in {rel}; include more context so it is unique")
        }
    }
    let at = text.find(old).expect("counted once above");
    let updated = text.replacen(old, new, 1);
    let shown = landing(&updated, at, old, new);
    Ok((updated, shown, false))
}

/// Where quoted text stands in a file when spaces at the start and end of
/// each line are left out of the comparison.
enum Loose {
    None,
    /// Found once: the bytes it spans, whole lines, and what the file's
    /// lines there begin with beyond what the quote's begin with (or, with a
    /// leading `-`, short of it).
    One {
        start: usize,
        end: usize,
        indent: Reindent,
    },
    Many(usize),
}

/// How the replacement's lines are moved to sit as the file's lines do.
#[derive(Debug, Clone, PartialEq)]
enum Reindent {
    Add(String),
    Take(usize),
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// Find `old` among the file's lines, comparing each line without the spaces
/// at its start and end. Only whole lines are compared, so a quote that
/// begins or ends inside a line is never found this way.
fn loose_match(text: &str, old: &str) -> Loose {
    let quote: Vec<&str> = old.trim_end_matches(['\r', '\n']).split('\n').collect();
    if quote.iter().all(|line| line.trim().is_empty()) {
        return Loose::None;
    }
    // where each of the file's lines begins and ends, its own line break left out
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut from = 0;
    for (at, _) in text.match_indices('\n') {
        lines.push((from, at));
        from = at + 1;
    }
    if from < text.len() {
        lines.push((from, text.len()));
    }
    let same = |file: &str, quoted: &str| file.trim() == quoted.trim();
    let mut found = Vec::new();
    for top in 0..lines.len().saturating_sub(quote.len() - 1) {
        let fits = quote.iter().enumerate().all(|(i, quoted)| {
            let (a, b) = lines[top + i];
            same(&text[a..b], quoted)
        });
        if fits {
            found.push(top);
        }
    }
    match found.as_slice() {
        [] => Loose::None,
        [top] => {
            let (start, _) = lines[*top];
            let (_, mut end) = lines[top + quote.len() - 1];
            // a line ending the Windows way keeps its carriage return
            if text[..end].ends_with('\r') {
                end -= 1;
            }
            // the indent the file uses where the quote's first written line is
            let first = quote
                .iter()
                .position(|line| !line.trim().is_empty())
                .unwrap_or(0);
            let (a, b) = lines[top + first];
            let (have, quoted) = (indent_of(&text[a..b]), indent_of(quote[first]));
            let indent = match have.strip_prefix(quoted) {
                Some(more) => Reindent::Add(more.to_string()),
                None => Reindent::Take(quoted.len().saturating_sub(have.len())),
            };
            Loose::One { start, end, indent }
        }
        many => Loose::Many(many.len()),
    }
}

/// The replacement, its lines moved by what the file's lines had more or
/// less than the quote's. A blank line stays blank.
fn reindent(new: &str, indent: &Reindent) -> String {
    new.split('\n')
        .map(|line| {
            if line.trim().is_empty() {
                return line.trim_end_matches(' ').to_string();
            }
            match indent {
                Reindent::Add(more) => format!("{more}{line}"),
                Reindent::Take(n) => {
                    let lead = indent_of(line).len().min(*n);
                    line[lead..].to_string()
                }
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Where the quote's first line most likely is, for an edit that found
/// nothing: the agent quotes again from there, not from memory.
fn nearest(text: &str, old: &str) -> String {
    let Some(first) = old.lines().map(str::trim).find(|line| !line.is_empty()) else {
        return String::new();
    };
    let near: Vec<usize> = text
        .lines()
        .enumerate()
        .filter(|(_, line)| {
            let line = line.trim();
            !line.is_empty() && (line.contains(first) || first.contains(line) && line.len() > 8)
        })
        .map(|(n, _)| n + 1)
        .take(3)
        .collect();
    match near.as_slice() {
        [] => ". Read the file again before quoting from it".to_string(),
        [one] => format!(
            ". Its first line is like line {one}: read the lines there and quote them exactly"
        ),
        many => format!(
            ". Its first line is like lines {}: read the lines there and quote them exactly",
            many.iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Whether a file's lines end the Windows way: most of its line breaks are
/// a carriage return and a line feed.
fn uses_crlf(text: &str) -> bool {
    let windows = text.matches("\r\n").count();
    windows > 0 && windows >= text.matches('\n').count() - windows
}

/// Text with every line break written the Windows way.
fn to_crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// Where an edit landed: the line numbers it touched, out of how many, with
/// the lines around it.
///
/// A model edits from what it remembers of a file. In a long session that
/// memory goes stale, and "Edited" alone never told it: one agent kept adding
/// a line "at the end" of a file dozens of times, each one a few lines above
/// the end, because it anchored on a line that was no longer the last.
fn landing(updated: &str, at: usize, old: &str, new: &str) -> String {
    // the lines of `new` that differ from `old`: an edit that quotes a line
    // to add another after it changed only the added one
    let (old_lines, new_lines): (Vec<&str>, Vec<&str>) =
        (old.split('\n').collect(), new.split('\n').collect());
    let same_start = old_lines
        .iter()
        .zip(&new_lines)
        .take_while(|(a, b)| a == b)
        .count();
    let same_end = old_lines[same_start..]
        .iter()
        .rev()
        .zip(new_lines[same_start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let changed = new_lines.len() - same_start - same_end;
    let lines: Vec<&str> = updated.lines().collect();
    let total = lines.len().max(1);
    let first = (updated[..at].matches('\n').count() + 1 + same_start).min(total);
    // text that was only taken out leaves no line of its own: point at where it was
    let last = (first + changed.max(1) - 1).min(total);

    let (show_from, show_to) = (first.saturating_sub(2).max(1), (last + 2).min(total));
    let mut excerpt = String::new();
    for n in show_from..=show_to {
        // a long change is shown by its first and last lines
        if n > first + 4 && n + 4 < last {
            if n == first + 5 {
                excerpt.push_str("        ...\n");
            }
            continue;
        }
        let text: String = lines.get(n - 1).unwrap_or(&"").chars().take(160).collect();
        let mark = if (first..=last).contains(&n) {
            '>'
        } else {
            ' '
        };
        excerpt.push_str(&format!("{n:>5}{mark} {text}\n"));
    }
    let place = if first == last {
        format!("line {first}")
    } else {
        format!("lines {first} to {last}")
    };
    format!(
        "The change is at {place} of {total}:\n{}",
        excerpt.trim_end_matches('\n')
    )
}

/// The agent's own account of where the work stands: the goal, the steps
/// and which of them are done.
///
/// It is for the person, not for the model. Nothing is sent back but a word
/// of receipt, and the plan is not repeated into the conversation. A screen
/// reads it from the log, where every call is kept. What it holds is what the
/// agent says, as opposed to what the log shows it did.
///
/// It is not free: every call stays in the conversation and is read again
/// with each later request. Measured on a session of 44 small jobs, an agent
/// that planned each of them, two calls a job, cost 37 and 77 per 100 more
/// than one with no plan, the dearer of the two because it took a turn of
/// its own to tick the last step of every job. Hence the wording below: for
/// longer work only and never alone, and hence the agent loop ends the turn
/// on closing words that carry the final plan, so the last tick costs no
/// request of its own.
pub struct SetPlan;

/// The states a step of a plan can be in.
pub const STEP_STATES: [&str; 3] = ["done", "doing", "todo"];

impl Tool for SetPlan {
    fn name(&self) -> &str {
        "set_plan"
    }
    fn description(&self) -> &str {
        "Show the person where a longer piece of work stands. Use it only for work that will take more than about five tool calls; for a small job do not call it at all. Send the goal in one line and the steps in order, and send the whole plan again when a step is finished, added or dropped. Call a step done only once you have seen the results of the calls made for it; while its calls are being sent it is doing. Always send it together with your other tool calls, never alone, with one exception: when the work is finished, send the final plan, every step done, in the same reply as your closing words. That reply ends your turn. It goes to the person's screen and is not kept in front of you."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "goal": {"type": "string", "description": "What this work is for, in one line."},
                "steps": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "text": {"type": "string", "description": "The step in a few words."},
                            "state": {"type": "string", "enum": STEP_STATES},
                            "decided": {"type": "string", "description": "A choice you made on your own at this step, and why, in one line. Leave it out when there was none."}
                        },
                        "required": ["text", "state"]
                    }
                }
            },
            "required": ["goal", "steps"]
        })
    }
    /// A note for the person. Nothing in the project changes.
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, _ctx: &ToolCtx, args: &Value) -> Result<String> {
        let goal = str_arg(args, "goal")?;
        let steps = args
            .get("steps")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("missing list argument `steps`"))?;
        if goal.trim().is_empty() {
            bail!("say the goal in one line");
        }
        // a plan is read at a glance or not at all
        if steps.len() > 30 {
            bail!("at most 30 steps: put small steps together");
        }
        for step in steps {
            let text = step.get("text").and_then(Value::as_str).unwrap_or("");
            let state = step.get("state").and_then(Value::as_str).unwrap_or("");
            if text.trim().is_empty() {
                bail!("every step needs its `text`");
            }
            if !STEP_STATES.contains(&state) {
                bail!("a step's `state` is one of done, doing, todo");
            }
        }
        Ok("Shown.".to_string())
    }
}

pub struct Shell;

impl Tool for Shell {
    fn name(&self) -> &str {
        "shell"
    }
    fn description(&self) -> &str {
        "Run a shell command in the workspace root and return its output. Needs approval: its effects cannot be predicted or undone. With background: true it runs on while you work (a dev server, a long build or test run): you get a job number at once, read its output with job_output and end it with job_stop; timeout_secs is then its time limit, 1800 by default, at most 7200."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": {"type": "string"},
                "timeout_secs": {"type": "integer", "minimum": 1},
                "background": {"type": "boolean"}
            },
            "required": ["command"]
        })
    }
    /// A shell command can do anything, so until commands run inside an OS
    /// sandbox that can prove otherwise, it is treated as irreversible.
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Irreversible
    }
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String> {
        if args["background"].as_bool() == Some(true) {
            return crate::jobs::start_from(ctx, args);
        }
        let command = str_arg(args, "command")?;
        let timeout = Duration::from_secs(u64_arg(args, "timeout_secs").unwrap_or(120));
        let out = run_agent_sh(
            &ctx.workspace,
            command,
            timeout,
            ctx.sandbox.as_ref(),
            &[],
            ctx.stop.as_deref(),
        )?;
        if out.timed_out {
            bail!("command timed out after {} seconds", timeout.as_secs());
        }
        if let Some(why) = out.over_memory_words() {
            bail!("{why}. What it had printed:\n{}", out.combined());
        }
        let stopped = ctx
            .stop
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed));
        if stopped && out.code.is_none() {
            bail!(
                "stopped by the person before it ended. What it had printed:\n{}",
                out.combined()
            );
        }
        let mut text = out.combined();
        if out.code != Some(0) {
            let code = out
                .code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string());
            bail!("exit status {code}\n{text}");
        }
        if text.is_empty() {
            text.push_str("(no output)");
        }
        Ok(text)
    }
}
