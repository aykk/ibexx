//! Save points: content-addressed snapshots of the workspace.
//!
//! Every tracked file is stored once under its SHA-256, and a snapshot is a
//! manifest mapping paths to hashes. The snapshot's id is the hash of that
//! manifest, so two identical trees always get the same id. That property is
//! what later makes results cacheable.
//!
//! Files are copied with `std::fs::copy`, which reflinks (copy-on-write) on
//! filesystems that support it, so forking a workspace is cheap there.
//!
//! Not tracked in this version: symlinks, empty directories, and anything
//! matched by `.gitignore`.
//!
//! An everyday save point (not a climb's, which keeps everything) leaves out
//! files over 5 MB and files that are only in the cloud, such as OneDrive's
//! "online only" ones, which reading would download. Each is named in the
//! save point as left out, and undo leaves it as it is. A folder of more than
//! 20,000 files gets no save point at all: the first one of a Desktop on
//! OneDrive copied 5.4 GB into it and took 52 seconds. What is stored is
//! compressed when that makes it smaller, and save points older than 30 days
//! are cleared, the newest kept whatever its age.
//!
//! A save point reads only the files that changed. What a file looked like
//! when it was last hashed, its size and the time it was modified, is
//! remembered, and a file that still looks the same is not opened again.
//! Before this every save point read every file: 1.7 s for a project of
//! 20,000 files, before each step that changed one. The rule is the one git
//! uses for its index, with the same guard: a file modified within two
//! seconds of its hashing is never trusted, since a second change in that
//! time could leave size and time as they were. What is remembered is kept
//! in the person's own Ibexx folder and names the store it speaks of: a
//! project cannot bring its own, and a store that was removed and made anew
//! starts with nothing remembered. Nobody may remove objects from a store
//! and leave the store itself: what is remembered says what it holds.

use anyhow::{bail, Context, Result};
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Directory inside a workspace that holds the store and the sessions.
pub const STORE_DIR: &str = ".ibexx";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub hash: String,
    pub size: u64,
    pub exec: bool,
    /// The file's permission bits, where the system has them. A restore
    /// gives them back: with only `exec` kept, a key file readable by its
    /// owner alone came back readable by everyone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Workspace-relative path (forward slashes) to file entry.
    pub files: BTreeMap<String, Entry>,
    /// Files that were there and left out: over [`MAX_STORED_BYTES`], or
    /// only in the cloud. Undo leaves them as they are. Not written when
    /// empty, so a save point of a folder with none is named as before.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub skipped: BTreeSet<String>,
}

/// A file larger than this is left out of an everyday save point.
pub const MAX_STORED_BYTES: u64 = 5 * 1024 * 1024;
/// A folder with more files than this, after its ignore files, gets no
/// everyday save point.
pub const MAX_SAVED_FILES: usize = 20_000;
/// Save points older than this are cleared, the newest kept whatever its age.
pub const KEEP_DAYS: u64 = 30;
/// A stored file no save point names is cleared only once it is this old: a
/// save point being taken in another program may be about to name it.
const SPARE_NEW_OBJECTS: Duration = Duration::from_secs(24 * 60 * 60);

/// Too many files in the folder for a save point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyFiles {
    pub found: usize,
}

impl std::fmt::Display for TooManyFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "save points are off in this folder: it has {} files, more than {MAX_SAVED_FILES}. A .gitignore can leave some out",
            self.found
        )
    }
}

impl std::error::Error for TooManyFiles {}

/// Whether an everyday save point leaves a file out, by what its folder
/// listing says: too big, or not on this computer.
fn left_out(meta: &fs::Metadata) -> bool {
    meta.len() > MAX_STORED_BYTES || only_in_cloud(meta)
}

/// A file whose content is in the cloud and not on disk: reading it would
/// download it. OneDrive marks these on Windows, iCloud on a Mac.
#[cfg(windows)]
pub(crate) fn only_in_cloud(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    meta.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(target_os = "macos")]
pub(crate) fn only_in_cloud(meta: &fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const SF_DATALESS: u32 = 0x4000_0000;
    meta.st_flags() & SF_DATALESS != 0
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn only_in_cloud(_meta: &fs::Metadata) -> bool {
    false
}

/// What became of one file since a save point, for showing to a person.
#[derive(Debug, Clone, Serialize)]
pub struct FileChange {
    pub path: String,
    /// changed, added, removed or same
    pub state: String,
    /// Not text, or too long to compare line by line: said, not shown.
    pub binary: bool,
    pub added: usize,
    pub removed: usize,
    pub hunks: Vec<crate::diff::Hunk>,
}

/// The largest file that is compared line by line.
const MAX_COMPARED: usize = 1024 * 1024;

/// The most threads that write a save point out as a folder.
const COPY_HANDS: usize = 8;
/// Files for each of them before another joins: a small folder is written
/// by one, where starting more would cost more than it saves.
const COPY_SHARE: usize = 64;

/// What an undo did, and the save point that holds what was there before it.
#[derive(Debug, Clone)]
pub struct Undone {
    pub kept: String,
    pub diff: Diff,
}

/// What differs between two trees, as paths.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }

    pub fn len(&self) -> usize {
        self.added.len() + self.removed.len() + self.changed.len()
    }

    /// What the agent is told when the person took its changes back: which
    /// files, so it does not go on as if they held what it wrote.
    pub fn notice(&self) -> String {
        let list = |files: &[String]| {
            let mut names = files
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            if files.len() > 20 {
                names.push_str(&format!(" and {} more", files.len() - 20));
            }
            names
        };
        let mut parts = Vec::new();
        if !self.changed.is_empty() {
            parts.push(format!("back as they were before: {}", list(&self.changed)));
        }
        if !self.added.is_empty() {
            parts.push(format!("brought back: {}", list(&self.added)));
        }
        if !self.removed.is_empty() {
            parts.push(format!("removed: {}", list(&self.removed)));
        }
        format!(
            "[From the harness, not typed by the person: the person undid your changes. Files {}. What you wrote to them is no longer on disk. Read a file again before you rely on it.]",
            parts.join("; ")
        )
    }
}

pub struct Store {
    root: PathBuf,
    /// The folder this store keeps save points of, as its own. A scan of
    /// any other folder is a passing copy, a fork for one.
    own: Option<PathBuf>,
    /// When true, snapshots also cover files matched by `.gitignore`.
    track_ignored: bool,
    /// the name this store gave itself when it was made
    id: String,
    /// where what is remembered of the workspace's files is kept between
    /// runs: a folder of the person's own. None keeps it for this run only.
    memory: Option<PathBuf>,
    /// What files looked like when they were last hashed and stored here,
    /// for each workspace this store has taken save points of.
    seen: Mutex<HashMap<PathBuf, HashMap<String, Seen>>>,
    /// How many files were read to hash them.
    hashed: AtomicU64,
    /// Numbers the files on their way into the store.
    arriving: AtomicU64,
}

/// What a file looked like when it was last hashed and stored. Times are in
/// nanoseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    size: u64,
    modified: u64,
    /// When the system last changed the file's own record (unix). A program
    /// can set a file's modified time back; it cannot set this.
    #[serde(default)]
    changed: i64,
    /// When it was hashed.
    at: u64,
    hash: String,
}

/// A file modified this close to its hashing is hashed again next time.
const TOO_FRESH: u64 = 2_000_000_000;

/// The remembered looks of one workspace's files, as kept on disk.
#[derive(Default, Serialize, Deserialize)]
struct SeenFile {
    /// The store whose contents this speaks of, by the name it gave itself
    /// when it was made. A project's `.ibexx` folder that was removed and
    /// made anew is another store, and holds none of what the old one held.
    #[serde(default)]
    store: String,
    files: HashMap<String, Seen>,
}

/// What the folder listing says of a file, without opening it.
struct Look {
    size: u64,
    modified: Option<u64>,
    changed: i64,
    exec: bool,
    mode: Option<u32>,
}

fn look(meta: &fs::Metadata) -> Look {
    #[cfg(unix)]
    let (changed, exec, mode) = {
        use std::os::unix::fs::MetadataExt;
        (
            meta.ctime()
                .saturating_mul(1_000_000_000)
                .saturating_add(meta.ctime_nsec()),
            meta.mode() & 0o111 != 0,
            Some(meta.mode() & 0o7777),
        )
    };
    #[cfg(not(unix))]
    let (changed, exec, mode) = (0, false, None);
    Look {
        mode,
        size: meta.len(),
        modified: meta
            .modified()
            .ok()
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map(|since| since.as_nanos() as u64),
        changed,
        exec,
    }
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_nanos() as u64)
        .unwrap_or(0)
}

/// One file of a scan: its entry, what to remember of it, and whether it was
/// taken from what was remembered.
type Scanned = (String, Entry, Option<Seen>, bool);

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Whether an error says another program has the file and will not share it.
fn held_elsewhere(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            // 32 and 33: the sharing and lock violations of Windows
            io.kind() == std::io::ErrorKind::PermissionDenied
                || (cfg!(windows) && matches!(io.raw_os_error(), Some(32) | Some(33)))
        })
    })
}

/// Do `step` again for a moment while another program holds the file on
/// Windows. A program that was just stopped, such as a server an attempt
/// left running, lets go of its files a little after it is told to end; an
/// undo that met one of them stopped half way, with the rest not put back.
fn patiently<T>(mut step: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut tries = 0;
    loop {
        match step() {
            Err(error)
                if cfg!(windows)
                    && tries < 20
                    // 5 also answers for a file that is on its way out
                    && matches!(error.raw_os_error(), Some(5) | Some(32) | Some(33)) =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

/// Whether an error says the file is not there.
fn gone(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    })
}

fn hash_file(path: &Path) -> Result<(String, u64)> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    hash_reader(file)
}

fn hash_reader(mut file: impl Read) -> Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((to_hex(&hasher.finalize()), size))
}

/// Compress `path` into `to`, and say how long the result is.
fn compress(path: &Path, to: &Path) -> Result<u64> {
    let mut source = File::open(path)?;
    let mut packed = DeflateEncoder::new(File::create(to)?, flate2::Compression::fast());
    std::io::copy(&mut source, &mut packed)?;
    let file = packed.finish()?;
    Ok(file.metadata()?.len())
}

#[cfg(unix)]
fn is_exec(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_exec(_path: &Path) -> bool {
    false
}

/// A file's permission bits, where the system has them.
#[cfg(unix)]
fn mode_of(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .ok()
        .map(|meta| meta.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode_of(_path: &Path) -> Option<u32> {
    None
}

/// Give a restored file the permissions the save point kept for it. A save
/// point from before they were kept says only whether it could be run.
#[cfg(unix)]
fn set_mode(path: &Path, entry: &Entry) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = entry.mode.unwrap_or(if entry.exec { 0o755 } else { 0o644 });
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _entry: &Entry) -> Result<()> {
    Ok(())
}

/// Every tracked file under `workspace`, as (relative key, absolute path). With
/// `track_ignored`, files matched by `.gitignore` are included too; a climb
/// needs this so an attempt cannot hide state (a poisoned grader, say) in an
/// ignored file that a restore would then leave in place.
/// Whether a save point's name for a file is one [`walk`] could have given
/// it: a path below the folder, and not in the store or in git's own folder.
fn key_stays_inside(key: &str) -> bool {
    use std::path::Component;
    let mut parts = Path::new(key).components().peekable();
    parts.peek().is_some()
        && parts.all(|part| match part {
            Component::Normal(name) => {
                !is_own_folder(name) && !(cfg!(windows) && name.to_string_lossy().contains(':'))
            }
            _ => false,
        })
}

/// The store's folder or git's, however the name is spelt.
fn is_own_folder(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy().to_lowercase();
    // windows reads `.ibexx.` and `.ibexx ` as `.ibexx`
    let name = name.trim_end_matches(['.', ' ']);
    name == STORE_DIR || name == ".git"
}

/// Whether a file a restore is about to write lands in the folder, seen
/// through any link or short name on the way to it. [`walk`] never follows
/// a link, so a save point taken honestly never needs one followed.
pub(crate) fn lands_inside(workspace: &Path, dest: &Path) -> bool {
    let Ok(root) = workspace.canonicalize() else {
        return false;
    };
    // the deepest folder on the way that exists. what is below it is made new.
    let mut at = dest.parent();
    while let Some(dir) = at {
        if let Ok(real) = dir.canonicalize() {
            return match real.strip_prefix(&root) {
                Ok(below) => below
                    .components()
                    .all(|part| !is_own_folder(part.as_os_str())),
                Err(_) => false,
            };
        }
        at = dir.parent();
    }
    false
}

fn walk(
    workspace: &Path,
    track_ignored: bool,
) -> Result<Vec<(String, PathBuf, Option<fs::Metadata>)>> {
    let mut builder = WalkBuilder::new(workspace);
    builder
        .hidden(false)
        .require_git(false)
        .git_global(false)
        .git_exclude(false)
        .parents(false)
        .follow_links(false)
        .filter_entry(|entry| {
            let name = entry.file_name();
            name != ".git" && name != STORE_DIR
        });
    if track_ignored {
        builder.git_ignore(false).ignore(false);
    }
    let mut out = Vec::new();
    for dent in builder.build() {
        let dent = match dent {
            Ok(dent) => dent,
            // gone between being listed and being looked at
            Err(error)
                if error
                    .io_error()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) =>
            {
                continue
            }
            Err(error) => return Err(error.into()),
        };
        let is_file = dent.file_type().map(|t| t.is_file()).unwrap_or(false);
        if !is_file {
            continue;
        }
        let rel = dent
            .path()
            .strip_prefix(workspace)
            .with_context(|| format!("{} is not under the workspace", dent.path().display()))?;
        let key = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        // from the folder listing where the system gives it there, so no
        // file is opened to learn its size and time
        let meta = dent.metadata().ok();
        out.push((key, dent.path().to_path_buf(), meta));
    }
    out.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    Ok(out)
}

impl Store {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(root.join("objects"))?;
        fs::create_dir_all(root.join("snapshots"))?;
        // Keep the store out of version control without touching the
        // project's own ignore file.
        let ignore = root.join(".gitignore");
        if !ignore.exists() {
            fs::write(&ignore, "*\n")?;
        }
        // the store's own name, given once. what is remembered elsewhere of
        // its contents is only believed when it names this store.
        let named = root.join("id");
        let id = match fs::read_to_string(&named) {
            Ok(id) if !id.trim().is_empty() => id.trim().to_string(),
            _ => {
                let seed = format!(
                    "{:?} {} {:p} {}",
                    SystemTime::now(),
                    std::process::id(),
                    &root,
                    root.display()
                );
                let id = to_hex(&Sha256::digest(seed.as_bytes()))[..32].to_string();
                fs::write(&named, &id)?;
                id
            }
        };
        Ok(Store {
            root,
            own: None,
            id,
            track_ignored: false,
            memory: None,
            seen: Mutex::new(HashMap::new()),
            hashed: AtomicU64::new(0),
            arriving: AtomicU64::new(0),
        })
    }

    /// How many files this store has read to hash them. A save point of a
    /// folder in which nothing changed reads none.
    pub fn files_hashed(&self) -> u64 {
        self.hashed.load(Ordering::Relaxed)
    }

    /// Where the looks of a workspace's files are kept between runs. Only
    /// for the workspace the store lives in: any other is a passing copy.
    fn seen_file(&self, workspace: &Path) -> Option<PathBuf> {
        let dir = self.memory.as_ref()?;
        (self.own.as_deref() == Some(workspace)).then(|| dir.join("seen.json"))
    }

    /// Take out what is remembered of a workspace's files. It goes back in
    /// with [`Store::remember`].
    fn remembered(&self, workspace: &Path) -> HashMap<String, Seen> {
        if let Some(seen) = self.seen.lock().expect("seen lock").remove(workspace) {
            return seen;
        }
        self.seen_file(workspace)
            .and_then(|file| fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice::<SeenFile>(&bytes).ok())
            .filter(|kept| kept.store == self.id)
            .map(|kept| kept.files)
            .unwrap_or_default()
    }

    fn remember(&self, workspace: &Path, files: HashMap<String, Seen>, changed: bool) {
        if changed {
            if let Some(file) = self.seen_file(workspace) {
                // a help and no more: when it cannot be written, files are read again
                let kept = SeenFile {
                    store: self.id.clone(),
                    files,
                };
                if let Some(dir) = file.parent() {
                    let _ = fs::create_dir_all(dir);
                }
                if let Ok(bytes) = serde_json::to_vec(&kept) {
                    let tmp = file.with_extension(format!("tmp-{}", std::process::id()));
                    if fs::write(&tmp, bytes).is_ok() && fs::rename(&tmp, &file).is_err() {
                        let _ = fs::remove_file(&tmp);
                    }
                }
                self.seen
                    .lock()
                    .expect("seen lock")
                    .insert(workspace.to_path_buf(), kept.files);
                return;
            }
        }
        self.seen
            .lock()
            .expect("seen lock")
            .insert(workspace.to_path_buf(), files);
    }

    /// Copy a file into the store under its hash, if it is not there yet.
    fn keep_object(&self, path: &Path, hash: &str) -> Result<()> {
        // one of that name is there already: it is the same content only if
        // it hashes to its name. a store can arrive with a project, with
        // other content filed under the name of one of the project's own
        // files, and undo then wrote that content into the folder.
        if self.holds_object(hash) {
            return Ok(());
        }
        let object = self.object_path(hash);
        let dir = object.parent().expect("object path has a parent");
        fs::create_dir_all(dir)?;
        let n = self.arriving.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".tmp-{}-{n}-{}", std::process::id(), &hash[2..10]));
        // compressed when that saves a tenth or more; as it is otherwise,
        // which keeps a plain copy (and copy-on-write) for what does not shrink
        let size = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        let packed = compress(path, &tmp).with_context(|| format!("storing {}", path.display()))?;
        let (made, place) = if packed.saturating_mul(10) <= size.saturating_mul(9) {
            (Ok(()), self.packed_path(hash))
        } else {
            let _ = fs::remove_file(&tmp);
            let copied = fs::copy(path, &tmp).map(|_| ());
            (copied, object)
        };
        made.with_context(|| format!("storing {}", path.display()))?;
        if let Err(error) = fs::rename(&tmp, &place) {
            let _ = fs::remove_file(&tmp);
            // another thread put the same content there first
            if !self.holds_object(hash) {
                return Err(error).with_context(|| format!("storing {}", path.display()));
            }
        }
        Ok(())
    }

    /// Whether the store holds the content `hash` names, as it is or
    /// compressed, and that content hashes to the name.
    fn holds_object(&self, hash: &str) -> bool {
        let plain = self.object_path(hash);
        if plain.is_file() && hash_file(&plain).is_ok_and(|(found, _)| found == hash) {
            return true;
        }
        let packed = self.packed_path(hash);
        packed.is_file()
            && File::open(&packed)
                .map_err(anyhow::Error::from)
                .and_then(|file| hash_reader(DeflateDecoder::new(file)))
                .is_ok_and(|(found, _)| found == hash)
    }

    /// Whether a file of the content `hash` names is in the store at all.
    fn has_object(&self, hash: &str) -> bool {
        self.object_path(hash).is_file() || self.packed_path(hash).is_file()
    }

    /// The content `hash` names, read from the store.
    fn open_object(&self, hash: &str) -> Result<Box<dyn Read>> {
        let plain = self.object_path(hash);
        if plain.is_file() {
            return Ok(Box::new(File::open(plain)?));
        }
        let file = File::open(self.packed_path(hash))?;
        Ok(Box::new(DeflateDecoder::new(file)))
    }

    fn read_object(&self, hash: &str) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.open_object(hash)?.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// Write the content `hash` names to `dest`: a plain copy where the
    /// store keeps it plain, so copy-on-write still makes a fork cheap.
    fn copy_object(&self, hash: &str, dest: &Path) -> Result<()> {
        let plain = self.object_path(hash);
        if plain.is_file() {
            fs::copy(&plain, dest)?;
            return Ok(());
        }
        let mut out = File::create(dest)?;
        std::io::copy(&mut self.open_object(hash)?, &mut out)?;
        out.flush()?;
        Ok(())
    }

    /// One file of a scan. Taken from what is remembered when it still looks
    /// as it did then, read and hashed otherwise.
    fn scanned(
        &self,
        key: &str,
        path: &Path,
        meta: Option<&fs::Metadata>,
        seen: &HashMap<String, Seen>,
        store_objects: bool,
    ) -> Result<Option<Scanned>> {
        let look = meta.map(look);
        if let (Some(look), Some(was)) = (&look, seen.get(key)) {
            let same = look.modified == Some(was.modified)
                && look.size == was.size
                && look.changed == was.changed
                && was.modified.saturating_add(TOO_FRESH) <= was.at;
            if same {
                let entry = Entry {
                    hash: was.hash.clone(),
                    size: was.size,
                    exec: look.exec,
                    mode: look.mode,
                };
                return Ok(Some((key.to_string(), entry, Some(was.clone()), true)));
            }
        }
        // when this file is read, taken before the read. it was the moment
        // the whole scan began: a scan of new files takes many seconds, and a
        // file made just before it was read long after it was made, yet was
        // held too fresh to trust and read again by the next save point.
        let at = now_ns();
        // listed a moment ago and gone now: a temporary file of an editor,
        // a build or a watcher. it is not in the folder, so it is not in the
        // save point. failing here failed the person's whole message.
        let read = || {
            hash_file(path).and_then(|(hash, size)| {
                if store_objects {
                    self.keep_object(path, &hash)?;
                }
                Ok((hash, size))
            })
        };
        // another program may hold a file for a moment: a virus scanner, an
        // editor that is saving, a build. it is asked for again a few times
        // before the save point is given up on, which fails the person's
        // whole message.
        let mut stored = read();
        for _ in 0..8 {
            if !stored.as_ref().is_err_and(held_elsewhere) {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(60));
            stored = read();
        }
        let (hash, size) = match stored {
            Ok(found) => found,
            Err(error) if gone(&error) => return Ok(None),
            Err(error) => {
                return Err(error.context(format!(
                    "a save point could not be taken because `{key}` cannot be read. Close the program that has it open, or list it in .gitignore so that save points leave it out"
                )))
            }
        };
        self.hashed.fetch_add(1, Ordering::Relaxed);
        // remembered only when it was stored, and only as the listing showed
        // it: a file that grew while it was read is read again next time
        let remember = match &look {
            Some(look) if store_objects && look.size == size => {
                look.modified.map(|modified| Seen {
                    size,
                    modified,
                    changed: look.changed,
                    at,
                    hash: hash.clone(),
                })
            }
            _ => None,
        };
        let (exec, mode) = match &look {
            Some(look) => (look.exec, look.mode),
            None => (is_exec(path), mode_of(path)),
        };
        Ok(Some((
            key.to_string(),
            Entry {
                hash,
                size,
                exec,
                mode,
            },
            remember,
            false,
        )))
    }

    /// Whether a save point of `workspace` would hold a file at `path`,
    /// given as the tools take it: false for one an ignore file leaves out.
    /// What no save point holds, no undo brings back.
    pub fn holds(&self, workspace: &Path, path: &str) -> bool {
        let parts: Vec<&str> = path
            .split(['/', '\\'])
            .filter(|part| !part.is_empty() && *part != ".")
            .collect();
        if parts
            .iter()
            .any(|part| *part == ".git" || *part == STORE_DIR)
        {
            return false;
        }
        if self.track_ignored {
            return true;
        }
        // the nearest ignore file that speaks of it decides, as in a walk
        for depth in (0..parts.len()).rev() {
            let dir = parts[..depth]
                .iter()
                .fold(workspace.to_path_buf(), |dir, part| dir.join(part));
            let below: PathBuf = parts[depth..].iter().collect();
            for name in [".ignore", ".gitignore"] {
                let file = dir.join(name);
                if !file.is_file() {
                    continue;
                }
                let (rules, _) = ignore::gitignore::Gitignore::new(&file);
                match rules.matched_path_or_any_parents(&below, false) {
                    ignore::Match::Ignore(_) => return false,
                    ignore::Match::Whitelist(_) => return true,
                    ignore::Match::None => {}
                }
            }
        }
        true
    }

    /// The store that lives inside a workspace, at `<workspace>/.ibexx`.
    pub fn for_workspace(workspace: &Path) -> Result<Self> {
        Self::kept_in(workspace.join(STORE_DIR), workspace)
    }

    /// The store of `workspace`, kept at `data`: where
    /// [`crate::home::project_data`] says, outside the folder.
    pub fn kept_in(data: impl Into<PathBuf>, workspace: &Path) -> Result<Self> {
        let mut store = Self::open(data)?;
        store.own = Some(workspace.to_path_buf());
        Ok(store)
    }

    /// Also track files matched by `.gitignore`, so a restore puts every file
    /// back. A climb uses this; `run`/`undo` keep the default, which leaves
    /// ignored build caches alone.
    pub fn tracking_ignored(mut self, yes: bool) -> Self {
        self.track_ignored = yes;
        self
    }

    /// Keep what is remembered of the workspace's files in the person's own
    /// Ibexx folder, so that a program started later does not read every
    /// file again.
    ///
    /// It is kept there and nowhere else. It used to lie in the store, in the
    /// project: a project that arrived from somewhere else could then say of
    /// its own files what they hold, and a save point took its word. An
    /// undo wrote back content that was never in the file.
    pub fn remembering_for(mut self, home: Option<&Path>, workspace: &Path) -> Self {
        self.memory = home.map(|home| crate::allowed::project_dir(home, workspace));
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn object_path(&self, hash: &str) -> PathBuf {
        self.root.join("objects").join(&hash[..2]).join(&hash[2..])
    }

    /// Where the content `hash` names lies when it is kept compressed.
    fn packed_path(&self, hash: &str) -> PathBuf {
        self.root
            .join("objects")
            .join(&hash[..2])
            .join(format!("{}.z", &hash[2..]))
    }

    fn manifest_path(&self, id: &str) -> PathBuf {
        self.root.join("snapshots").join(format!("{id}.json"))
    }

    /// Describe the workspace as it is now. With `store_objects`, also copy
    /// any file contents the store does not have yet.
    pub fn scan(&self, workspace: &Path, store_objects: bool) -> Result<Manifest> {
        self.scan_as(workspace, store_objects, self.track_ignored)
    }

    /// Describe every file in a folder, the ignored and the large ones too,
    /// whatever this store tracks. For a helper's copy of a project: what
    /// its ignore rules say now may be the helper's own doing, and a file
    /// they hide is still in the copy.
    pub fn scan_whole(&self, folder: &Path) -> Result<Manifest> {
        self.scan_as(folder, false, true)
    }

    fn scan_as(&self, workspace: &Path, store_objects: bool, whole: bool) -> Result<Manifest> {
        let mut files = walk(workspace, whole)?;
        // an everyday save point, not a climb's: too big, too many, or only in
        // the cloud is left out, by what the listing says and before anything
        // is read
        let mut skipped = BTreeSet::new();
        if !whole {
            files.retain(|(key, _, meta)| {
                let out = meta.as_ref().is_some_and(left_out);
                if out {
                    skipped.insert(key.clone());
                }
                !out
            });
            if files.len() > MAX_SAVED_FILES {
                return Err(TooManyFiles { found: files.len() }.into());
            }
        }
        let seen = self.remembered(workspace);
        // on several threads: opening a file is most of what a scan costs,
        // and the first save point of a project stores every file in it
        let threads = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .min(8)
            .min(files.len().div_ceil(32))
            .max(1);
        // every thread takes the next file off one list. each had a run of
        // the listing to itself before: the files to read are often side by
        // side in it (one folder a build wrote, the newest of a checkout),
        // and one or two threads then did all the reading.
        let next_file = AtomicUsize::new(0);
        let scanned: Vec<Result<Vec<Scanned>>> = thread::scope(|scope| {
            let seen = &seen;
            let files = &files;
            let next_file = &next_file;
            let handles: Vec<_> = (0..threads)
                .map(|_| {
                    scope.spawn(move || {
                        let mut found = Vec::new();
                        while let Some((key, path, meta)) =
                            files.get(next_file.fetch_add(1, Ordering::Relaxed))
                        {
                            if let Some(one) =
                                self.scanned(key, path, meta.as_ref(), seen, store_objects)?
                            {
                                found.push(one);
                            }
                        }
                        Ok(found)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("scan thread panicked"))
                .collect()
        });
        let mut manifest = Manifest {
            skipped,
            ..Manifest::default()
        };
        let mut next = HashMap::with_capacity(files.len());
        let mut changed = false;
        let mut failed = None;
        for part in scanned {
            match part {
                Ok(part) => {
                    for (key, entry, remember, from_memory) in part {
                        changed |= !from_memory;
                        if let Some(remember) = remember {
                            next.insert(key.clone(), remember);
                        }
                        manifest.files.insert(key, entry);
                    }
                }
                Err(error) => failed = failed.or(Some(error)),
            }
        }
        if let Some(error) = failed {
            self.remember(workspace, seen, false);
            return Err(error);
        }
        if store_objects {
            changed |= next.len() != seen.len();
            self.remember(workspace, next, changed);
        } else {
            // a scan that stored nothing does not speak for the store
            self.remember(workspace, seen, false);
        }
        Ok(manifest)
    }

    /// Take a save point. Returns its id.
    pub fn snapshot(&self, workspace: &Path) -> Result<String> {
        let manifest = self.scan(workspace, true)?;
        self.record(&manifest)
    }

    /// A save point of the workspace that also holds every file `target`
    /// names and that is there now, whether or not an ignore file leaves it
    /// out today. Taken before a restore to `target`: the restore writes
    /// over those files, so the backup has to hold them. A file that was put
    /// on the ignore list after the save point was written over by an undo,
    /// and the backup that "kept what was there" did not have it.
    fn snapshot_with(&self, workspace: &Path, target: &Manifest) -> Result<String> {
        let mut manifest = self.scan(workspace, true)?;
        for key in target.files.keys() {
            if manifest.files.contains_key(key) {
                continue;
            }
            let path = workspace.join(key);
            // a link is not followed: what it points at is not this folder's
            let is_file = path
                .symlink_metadata()
                .map(|meta| meta.is_file())
                .unwrap_or(false);
            if !is_file {
                continue;
            }
            let (hash, size) = hash_file(&path)?;
            self.keep_object(&path, &hash)?;
            manifest.files.insert(
                key.clone(),
                Entry {
                    hash,
                    size,
                    exec: is_exec(&path),
                    mode: mode_of(&path),
                },
            );
        }
        self.record(&manifest)
    }

    /// Write a save point's record under the name of what it says.
    fn record(&self, manifest: &Manifest) -> Result<String> {
        let json = serde_json::to_vec(manifest)?;
        let id = to_hex(&Sha256::digest(&json));
        let path = self.manifest_path(&id);
        // also when a record of that name is there and says something else:
        // a folder can arrive with one, filed under the name its clean
        // state will have
        if fs::read(&path).ok().as_deref() != Some(json.as_slice()) {
            // Written under another name first: a run killed half-way must not
            // leave a torn save point that is then taken for a finished one.
            let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
            fs::write(&tmp, &json)?;
            fs::rename(&tmp, &path)?;
        }
        Ok(id)
    }

    /// Expand a unique id prefix to the full id.
    pub fn resolve(&self, prefix: &str) -> Result<String> {
        if prefix.is_empty() {
            bail!("empty snapshot id");
        }
        let mut matches = Vec::new();
        for dent in fs::read_dir(self.root.join("snapshots"))? {
            let name = dent?.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".json") {
                if id.starts_with(prefix) {
                    matches.push(id.to_string());
                }
            }
        }
        match matches.len() {
            0 => bail!("no snapshot matches `{prefix}`"),
            1 => Ok(matches.remove(0)),
            n => bail!("`{prefix}` matches {n} snapshots; give more characters"),
        }
    }

    pub fn manifest(&self, id: &str) -> Result<Manifest> {
        // an id is the hex of a hash. anything else could be a path, and
        // would be read as one.
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("no snapshot `{id}`");
        }
        let path = self.manifest_path(id);
        let bytes = fs::read(&path).with_context(|| {
            format!("no save point `{id}`: it was never taken here, or it was cleared after {KEEP_DAYS} days")
        })?;
        // a save point is named after what it says. one that says something
        // else was changed after it was taken, or was never taken here.
        if to_hex(&Sha256::digest(&bytes)) != id {
            bail!("snapshot `{id}` is not the one its name says: its record was changed after it was taken");
        }
        let manifest: Manifest = serde_json::from_slice(&bytes)?;
        // a save point is a file on disk, and a project can arrive with a
        // `.ibexx` folder somebody else made. what it names is checked
        // before anything is written or removed on its word.
        if let Some(key) = manifest.skipped.iter().find(|key| !key_stays_inside(key)) {
            bail!(
                "snapshot `{id}` names `{key}`, which is not a file of the folder it was taken of"
            );
        }
        for (key, entry) in &manifest.files {
            if !key_stays_inside(key) {
                bail!("snapshot `{id}` names `{key}`, which is not a file of the folder it was taken of");
            }
            if entry.hash.len() != 64 || !entry.hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                bail!("snapshot `{id}` holds an entry for `{key}` that is not a stored file");
            }
        }
        Ok(manifest)
    }

    fn write_entry(&self, entry: &Entry, dest: &Path) -> Result<()> {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        match dest.symlink_metadata() {
            // a link stands where the file belongs. the link goes, and what
            // it points at is left alone: a copy would be written through it.
            Ok(meta) if meta.file_type().is_symlink() => fs::remove_file(dest)
                .or_else(|_| fs::remove_dir(dest))
                .with_context(|| format!("removing the link {}", dest.display()))?,
            // a folder stands where the file belongs
            Ok(meta) if meta.is_dir() => {
                fs::remove_dir_all(dest).with_context(|| format!("removing {}", dest.display()))?
            }
            // a file stays until its replacement is whole: it is written
            // beside it and put in its place in one step
            Ok(_) | Err(_) => {}
        }
        let name = dest.file_name().unwrap_or_default().to_string_lossy();
        let fresh = dest.with_file_name(format!(".{name}.ibexx-restore"));
        let made = (|| -> Result<()> {
            self.copy_object(&entry.hash, &fresh)
                .with_context(|| format!("writing {}", dest.display()))?;
            // what was written is what the save point named, or it does not stay
            if !hash_file(&fresh).is_ok_and(|(found, _)| found == entry.hash) {
                bail!(
                    "the store holds other content under the name of what {} was: it was not put back",
                    dest.display()
                );
            }
            set_mode(&fresh, entry)?;
            // put back now, so changed now. where a copy keeps the time of
            // what it copied, the file came back with the time it had when it
            // was stored: older than what had been built since, and a build
            // that goes by times did not take it up again.
            if let Ok(file) = File::options().write(true).open(&fresh) {
                let _ = file.set_modified(SystemTime::now());
            }
            patiently(|| fs::rename(&fresh, dest))
                .with_context(|| format!("rewriting {}", dest.display()))?;
            Ok(())
        })();
        if made.is_err() {
            let _ = fs::remove_file(&fresh);
        }
        made
    }

    /// Fork: write a snapshot out as a fresh workspace at `dest`, which must
    /// be empty or absent. Returns the number of files written.
    pub fn materialize(&self, id: &str, dest: &Path) -> Result<usize> {
        if dest.exists() && fs::read_dir(dest)?.next().is_some() {
            bail!("{} already exists and is not empty", dest.display());
        }
        fs::create_dir_all(dest)?;
        let manifest = self.manifest(id)?;
        let files: Vec<(&String, &Entry)> = manifest.files.iter().collect();
        // by several hands at once: one after another, 5,000 files took five
        // seconds here, nearly all of it the making of each file
        let hands = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(COPY_HANDS)
            .min(files.len() / COPY_SHARE + 1);
        if hands <= 1 {
            for (key, entry) in &files {
                self.write_entry(entry, &dest.join(key))?;
            }
            return Ok(files.len());
        }
        let share = files.len().div_ceil(hands);
        std::thread::scope(|scope| {
            let writing: Vec<_> = files
                .chunks(share)
                .map(|part| {
                    scope.spawn(move || -> Result<()> {
                        for (key, entry) in part {
                            self.write_entry(entry, &dest.join(key))?;
                        }
                        Ok(())
                    })
                })
                .collect();
            // every hand is waited for, and the first failure is the one said
            let mut failed = None;
            for hand in writing {
                let done = hand
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("writing the files out failed")));
                if let (Err(error), None) = (done, &failed) {
                    failed = Some(error);
                }
            }
            failed.map_or(Ok(()), Err)
        })?;
        Ok(files.len())
    }

    /// Undo: make the workspace match a snapshot. Ignored files are left
    /// alone, and so are files that were ignored when the snapshot was taken.
    /// Returns what had to change to get there.
    pub fn restore(&self, id: &str, workspace: &Path) -> Result<Diff> {
        let target = self.manifest(id)?;
        let current = self.scan(workspace, false)?;
        let mut diff = Self::diff(&current, &target);
        if !self.track_ignored {
            // a file that is in the workspace and not in the snapshot was
            // either made since, or it was there all along and ignored, and
            // so never stored. the second kind must stay: deleting it would
            // lose it for good. the rules that say which is which are the
            // ones the snapshot itself holds, not today's: an agent that
            // tidied `.gitignore` had its person's `local.env` deleted by undo.
            let then = self.ignored_then(&target, workspace)?;
            diff.removed.retain(|key| {
                let path = workspace.join(key);
                !then.iter().any(|(root, rules)| {
                    path.starts_with(root)
                        && rules.matched_path_or_any_parents(&path, false).is_ignore()
                })
            });
        }
        for key in diff.added.iter().chain(diff.changed.iter()) {
            if !lands_inside(workspace, &workspace.join(key)) {
                bail!("`{key}` would be written outside the folder, through a link in it. Nothing was changed.");
            }
            // every file it takes is in the store, or nothing starts: one
            // found missing half way left the folder half put back
            if !self.has_object(&target.files[key].hash) {
                bail!("the store no longer holds what `{key}` was in save point `{id}`. Nothing was changed.");
            }
        }
        // what has to go goes first, so that a file can take the place of a
        // folder and a folder the place of a file
        for key in &diff.removed {
            let path = workspace.join(key);
            if path.is_dir() {
                continue;
            }
            patiently(|| fs::remove_file(&path))
                .with_context(|| format!("removing {}", path.display()))?;
            let mut dir = path.parent();
            while let Some(d) = dir {
                if d == workspace || fs::remove_dir(d).is_err() {
                    break;
                }
                dir = d.parent();
            }
        }
        for key in diff.added.iter().chain(diff.changed.iter()) {
            let dest = workspace.join(key);
            // a file standing where one of the folders on the way belongs
            let mut above = dest.parent();
            while let Some(dir) = above {
                if dir == workspace {
                    break;
                }
                // or a link: the file would be written through it, onto
                // whatever it points at. a folder replaced by a link to
                // another folder had that folder's file written over.
                let link = dir
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.file_type().is_symlink());
                if link {
                    fs::remove_file(dir)
                        .or_else(|_| fs::remove_dir(dir))
                        .with_context(|| format!("removing the link {}", dir.display()))?;
                } else if dir.is_file() {
                    fs::remove_file(dir).with_context(|| format!("removing {}", dir.display()))?;
                }
                above = dir.parent();
            }
            self.write_entry(&target.files[key], &dest)?;
        }
        Ok(diff)
    }

    /// The files that differ from a save point: what was added, removed and
    /// changed to get from it to the folder as it is now.
    pub fn changed_since(&self, id: &str, workspace: &Path) -> Result<Diff> {
        let then = self.manifest(id)?;
        let now = self.scan(workspace, false)?;
        Ok(Self::diff(&then, &now))
    }

    /// One file as it is now, held against what it was at a save point.
    /// The name a save point knows a file by, from a path as a person or a
    /// model spells it: `./src/a.rs`, `src\a.rs` on Windows, or other
    /// letters than the file has there. Looked up as spelt, a changed file
    /// was "not a file of this folder", or was shown as wholly new.
    pub fn key_for(&self, id: &str, path: &str) -> String {
        let steps: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
        let plain = path
            .split(steps)
            .filter(|part| !part.is_empty() && *part != ".")
            .collect::<Vec<_>>()
            .join("/");
        if cfg!(windows) {
            // one file there, whatever the case of its letters
            if let Ok(manifest) = self.manifest(id) {
                if let Some(known) = manifest
                    .files
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case(&plain))
                {
                    return known.clone();
                }
            }
        }
        plain
    }

    pub fn file_change(&self, id: &str, workspace: &Path, key: &str) -> Result<FileChange> {
        let key = &self.key_for(id, key);
        let path = workspace.join(key);
        if !key_stays_inside(key) || !lands_inside(workspace, &path) {
            bail!("`{key}` is not a file of this folder");
        }
        let was = self.manifest(id)?.files.get(key).cloned();
        // a link is not followed: what it points at is not this folder's
        let is_file = path
            .symlink_metadata()
            .map(|meta| meta.is_file())
            .unwrap_or(false);
        // too long to show line by line: told apart by what they hash to,
        // and not read into memory. both sides of a file of gigabytes were
        // read whole before their length was looked at.
        let now_len = match is_file {
            true => fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0),
            false => 0,
        };
        let long = |len: u64| len > MAX_COMPARED as u64;
        if long(now_len) || was.as_ref().is_some_and(|entry| long(entry.size)) {
            let state = match (&was, is_file) {
                (None, false) => bail!("there is no `{key}` here, now or at that save point"),
                (None, true) => "added",
                (Some(_), false) => "removed",
                (Some(entry), true) if hash_file(&path)?.0 == entry.hash => "same",
                _ => "changed",
            };
            return Ok(FileChange {
                path: key.to_string(),
                state: state.to_string(),
                binary: true,
                added: 0,
                removed: 0,
                hunks: Vec::new(),
            });
        }
        let before = match &was {
            Some(entry) => Some(
                self.read_object(&entry.hash)
                    .with_context(|| format!("reading `{key}` as it was at the save point"))?,
            ),
            None => None,
        };
        let after = match is_file {
            true => Some(fs::read(&path).with_context(|| format!("reading {}", path.display()))?),
            false => None,
        };
        let state = match (&before, &after) {
            (None, None) => bail!("there is no `{key}` here, now or at that save point"),
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            (Some(before), Some(after)) if before == after => "same",
            _ => "changed",
        };
        let as_text = |bytes: &Option<Vec<u8>>| match bytes {
            None => Some(String::new()),
            Some(bytes) if bytes.len() <= MAX_COMPARED && !bytes.contains(&0) => {
                String::from_utf8(bytes.clone()).ok()
            }
            Some(_) => None,
        };
        let mut change = FileChange {
            path: key.to_string(),
            state: state.to_string(),
            binary: true,
            added: 0,
            removed: 0,
            hunks: Vec::new(),
        };
        if let (Some(before), Some(after)) = (as_text(&before), as_text(&after)) {
            let lines = crate::diff::lines(&before, &after);
            change.binary = false;
            change.added = lines
                .iter()
                .filter(|line| matches!(line, crate::diff::Line::Added(_)))
                .count();
            change.removed = lines
                .iter()
                .filter(|line| matches!(line, crate::diff::Line::Removed(_)))
                .count();
            change.hunks = crate::diff::hunks(&lines, 3);
        }
        Ok(change)
    }

    /// A file's text as it was at a save point: `None` when it was not
    /// there, or is not text. For reading what a change took away.
    pub fn text_then(&self, id: &str, key: &str) -> Result<Option<String>> {
        let key = self.key_for(id, key);
        let Some(entry) = self.manifest(id)?.files.get(&key).cloned() else {
            return Ok(None);
        };
        if entry.size > MAX_COMPARED as u64 {
            return Ok(None);
        }
        let bytes = self.read_object(&entry.hash)?;
        Ok((!bytes.contains(&0))
            .then(|| String::from_utf8(bytes).ok())
            .flatten())
    }

    /// [`Store::restore`] for a person's undo: what is in the folder now is
    /// kept as a save point of its own first, so the undo can be taken back.
    pub fn restore_keeping(&self, id: &str, workspace: &Path) -> Result<Undone> {
        // read first: a save point that cannot be used costs nothing
        let target = self.manifest(id)?;
        let kept = self.snapshot_with(workspace, &target)?;
        let diff = self.restore(id, workspace).with_context(|| {
            format!("the files as they were before this are kept as save point {kept}")
        })?;
        Ok(Undone { kept, diff })
    }

    /// The ignore rules as a snapshot held them: one set for each
    /// `.gitignore` or `.ignore` in it, with the folder it speaks for.
    fn ignored_then(
        &self,
        target: &Manifest,
        workspace: &Path,
    ) -> Result<Vec<(PathBuf, ignore::gitignore::Gitignore)>> {
        let mut out = Vec::new();
        for (key, entry) in &target.files {
            let name = key.rsplit('/').next().unwrap_or(key);
            if name != ".gitignore" && name != ".ignore" {
                continue;
            }
            let root = match Path::new(key).parent() {
                Some(dir) => workspace.join(dir),
                None => workspace.to_path_buf(),
            };
            let text = self.read_object(&entry.hash).unwrap_or_default();
            let mut builder = ignore::gitignore::GitignoreBuilder::new(&root);
            for line in String::from_utf8_lossy(&text).lines() {
                // a line that is not a rule is skipped, as git skips it
                let _ = builder.add_line(None, line);
            }
            out.push((root, builder.build()?));
        }
        Ok(out)
    }

    /// Of `keys`, the files an ignore file leaves out: one in the folder as
    /// it is now, or one that save point `id` held. Each side of a change
    /// has its own. A cache folder that brings its own ignore file, as
    /// pytest's does, is gone from the folder once the version before it is
    /// put back, and then only the save point still says what it was.
    pub fn left_out(&self, id: &str, workspace: &Path, keys: &[&str]) -> Result<HashSet<String>> {
        let mut then = self.ignored_then(&self.manifest(id)?, workspace)?;
        let mut now = Vec::new();
        let mut looked: HashSet<PathBuf> = HashSet::new();
        for key in keys {
            // every folder above it, up to the workspace itself
            let mut above = Path::new(key).parent();
            while let Some(below) = above {
                let dir = match below.as_os_str().is_empty() {
                    true => workspace.to_path_buf(),
                    false => workspace.join(below),
                };
                // the folders above one already looked at were looked at with it
                if !looked.insert(dir.clone()) {
                    break;
                }
                for name in [".ignore", ".gitignore"] {
                    let file = dir.join(name);
                    if file.is_file() {
                        let (rules, _) = ignore::gitignore::Gitignore::new(&file);
                        now.push((dir.clone(), rules));
                    }
                }
                above = below.parent();
            }
        }
        // the nearest ignore file that speaks of a path decides, as in a walk
        let nearest_first = |rules: &mut Vec<(PathBuf, ignore::gitignore::Gitignore)>| {
            rules.sort_by_key(|(root, _)| std::cmp::Reverse(root.components().count()));
        };
        nearest_first(&mut then);
        nearest_first(&mut now);
        let leaves_out = |files: &[(PathBuf, ignore::gitignore::Gitignore)], path: &Path| {
            for (root, rules) in files {
                if !path.starts_with(root) {
                    continue;
                }
                match rules.matched_path_or_any_parents(path, false) {
                    ignore::Match::Ignore(_) => return true,
                    ignore::Match::Whitelist(_) => return false,
                    ignore::Match::None => {}
                }
            }
            false
        };
        Ok(keys
            .iter()
            .filter(|key| {
                let path = workspace.join(key);
                leaves_out(&now, &path) || leaves_out(&then, &path)
            })
            .map(|key| key.to_string())
            .collect())
    }

    /// Clear save points older than [`KEEP_DAYS`], the newest kept whatever
    /// its age, and then the stored files no save point names any more.
    /// Done at most once a day; says how many save points went.
    ///
    /// A stored file is cleared only when no save point left names it and it
    /// is a day old: another program may be taking a save point that is
    /// about to name it. What is remembered of the folder's files is
    /// forgotten when any stored file goes, since it would vouch for content
    /// that is no longer here.
    pub fn tidy(&self, workspace: &Path) -> Result<usize> {
        let marker = self.root.join("tidied");
        let now = SystemTime::now();
        let age = |path: &Path| {
            fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| now.duration_since(at).ok())
        };
        if age(&marker).is_some_and(|since| since < Duration::from_secs(24 * 60 * 60)) {
            return Ok(0);
        }
        let keep = Duration::from_secs(KEEP_DAYS * 24 * 60 * 60);
        let mut records: Vec<(PathBuf, Duration)> = Vec::new();
        for entry in fs::read_dir(self.root.join("snapshots"))? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                records.push((path.clone(), age(&path).unwrap_or_default()));
            }
        }
        // the newest stays, so a folder left alone for months can still be put back once
        records.sort_by_key(|(_, since)| *since);
        let mut cleared = 0;
        for (path, since) in records.iter().skip(1) {
            if *since > keep && fs::remove_file(path).is_ok() {
                cleared += 1;
            }
        }
        // every stored file a save point still names. one that cannot be read
        // stops the clearing of files: what it names is not known.
        let mut named: HashSet<String> = HashSet::new();
        for entry in fs::read_dir(self.root.join("snapshots"))? {
            let path = entry?.path();
            let Some(id) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".json"))
            else {
                continue;
            };
            match self.manifest(id) {
                Ok(manifest) => named.extend(manifest.files.into_values().map(|entry| entry.hash)),
                Err(_) => {
                    fs::write(&marker, "")?;
                    return Ok(cleared);
                }
            }
        }
        let mut gone = false;
        for dir in fs::read_dir(self.root.join("objects"))? {
            let dir = dir?.path();
            let Some(head) = dir
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if !dir.is_dir() || head.len() != 2 {
                continue;
            }
            for file in fs::read_dir(&dir)? {
                let path = file?.path();
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                // what is on its way in is left to the program bringing it
                if name.starts_with('.') {
                    continue;
                }
                let hash = format!("{head}{}", name.trim_end_matches(".z"));
                let old = age(&path).is_some_and(|since| since > SPARE_NEW_OBJECTS);
                if !named.contains(&hash) && old && fs::remove_file(&path).is_ok() {
                    gone = true;
                }
            }
        }
        if gone {
            self.seen.lock().expect("seen lock").remove(workspace);
            if let Some(file) = self.seen_file(workspace) {
                let _ = fs::remove_file(file);
            }
        }
        fs::write(&marker, "")?;
        Ok(cleared)
    }

    /// What it takes to get from `from` to `to`.
    pub fn diff(from: &Manifest, to: &Manifest) -> Diff {
        let mut diff = Diff::default();
        // a file left out on either side is left as it is: what it held is
        // not known, so undo neither writes it nor removes it
        let left = |key: &String| from.skipped.contains(key) || to.skipped.contains(key);
        for (key, entry) in &to.files {
            if left(key) {
                continue;
            }
            match from.files.get(key) {
                None => diff.added.push(key.clone()),
                Some(old) if old != entry => diff.changed.push(key.clone()),
                Some(_) => {}
            }
        }
        for key in from.files.keys() {
            if !to.files.contains_key(key) && !left(key) {
                diff.removed.push(key.clone());
            }
        }
        diff
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_is_gone_by_the_time_it_is_read_is_left_out_of_the_save_point() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let store = Store::for_workspace(&ws).unwrap();
        // listed by the walk, removed before the scan came to it
        let found = store
            .scanned(
                "gone.tmp",
                &ws.join("gone.tmp"),
                None,
                &HashMap::new(),
                true,
            )
            .expect("a vanished file failed the whole save point");
        assert!(found.is_none());
    }
}
