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

use anyhow::{bail, Context, Result};
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Directory inside a workspace that holds the store and the sessions.
pub const STORE_DIR: &str = ".ibexx";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub hash: String,
    pub size: u64,
    pub exec: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Workspace-relative path (forward slashes) to file entry.
    pub files: BTreeMap<String, Entry>,
}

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
    /// When true, snapshots also cover files matched by `.gitignore`.
    track_ignored: bool,
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn hash_file(path: &Path) -> Result<(String, u64)> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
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

#[cfg(unix)]
fn set_exec(path: &Path, exec: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if exec { 0o755 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_exec(_path: &Path, _exec: bool) -> Result<()> {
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
fn lands_inside(workspace: &Path, dest: &Path) -> bool {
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

fn walk(workspace: &Path, track_ignored: bool) -> Result<Vec<(String, PathBuf)>> {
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
        let dent = dent?;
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
        out.push((key, dent.path().to_path_buf()));
    }
    out.sort();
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
        Ok(Store {
            root,
            track_ignored: false,
        })
    }

    /// The store that lives inside a workspace, at `<workspace>/.ibexx`.
    pub fn for_workspace(workspace: &Path) -> Result<Self> {
        Self::open(workspace.join(STORE_DIR))
    }

    /// Also track files matched by `.gitignore`, so a restore puts every file
    /// back. A climb uses this; `run`/`undo` keep the default, which leaves
    /// ignored build caches alone.
    pub fn tracking_ignored(mut self, yes: bool) -> Self {
        self.track_ignored = yes;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn object_path(&self, hash: &str) -> PathBuf {
        self.root.join("objects").join(&hash[..2]).join(&hash[2..])
    }

    fn manifest_path(&self, id: &str) -> PathBuf {
        self.root.join("snapshots").join(format!("{id}.json"))
    }

    /// Describe the workspace as it is now. With `store_objects`, also copy
    /// any file contents the store does not have yet.
    pub fn scan(&self, workspace: &Path, store_objects: bool) -> Result<Manifest> {
        let mut manifest = Manifest::default();
        for (key, path) in walk(workspace, self.track_ignored)? {
            let (hash, size) = hash_file(&path)?;
            if store_objects {
                let object = self.object_path(&hash);
                if !object.exists() {
                    let dir = object.parent().expect("object path has a parent");
                    fs::create_dir_all(dir)?;
                    let tmp = dir.join(format!(".tmp-{}-{}", std::process::id(), &hash[2..10]));
                    fs::copy(&path, &tmp).with_context(|| format!("storing {}", path.display()))?;
                    fs::rename(&tmp, &object)?;
                }
            }
            manifest.files.insert(
                key,
                Entry {
                    hash,
                    size,
                    exec: is_exec(&path),
                },
            );
        }
        Ok(manifest)
    }

    /// Take a save point. Returns its id.
    pub fn snapshot(&self, workspace: &Path) -> Result<String> {
        let manifest = self.scan(workspace, true)?;
        let json = serde_json::to_vec(&manifest)?;
        let id = to_hex(&Sha256::digest(&json));
        let path = self.manifest_path(&id);
        if !path.exists() {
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
        let bytes = fs::read(&path).with_context(|| format!("no snapshot `{id}`"))?;
        let manifest: Manifest = serde_json::from_slice(&bytes)?;
        // a save point is a file on disk, and a project can arrive with a
        // `.ibexx` folder somebody else made. what it names is checked
        // before anything is written or removed on its word.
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
            Ok(_) => {
                fs::remove_file(dest).with_context(|| format!("rewriting {}", dest.display()))?
            }
            Err(_) => {}
        }
        fs::copy(self.object_path(&entry.hash), dest)
            .with_context(|| format!("writing {}", dest.display()))?;
        set_exec(dest, entry.exec)?;
        Ok(())
    }

    /// Fork: write a snapshot out as a fresh workspace at `dest`, which must
    /// be empty or absent. Returns the number of files written.
    pub fn materialize(&self, id: &str, dest: &Path) -> Result<usize> {
        if dest.exists() && fs::read_dir(dest)?.next().is_some() {
            bail!("{} already exists and is not empty", dest.display());
        }
        fs::create_dir_all(dest)?;
        let manifest = self.manifest(id)?;
        for (key, entry) in &manifest.files {
            self.write_entry(entry, &dest.join(key))?;
        }
        Ok(manifest.files.len())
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
        }
        // what has to go goes first, so that a file can take the place of a
        // folder and a folder the place of a file
        for key in &diff.removed {
            let path = workspace.join(key);
            if path.is_dir() {
                continue;
            }
            fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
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
                if dir.is_file() {
                    fs::remove_file(dir).with_context(|| format!("removing {}", dir.display()))?;
                }
                above = dir.parent();
            }
            self.write_entry(&target.files[key], &dest)?;
        }
        Ok(diff)
    }

    /// [`Store::restore`] for a person's undo: what is in the folder now is
    /// kept as a save point of its own first, so the undo can be taken back.
    pub fn restore_keeping(&self, id: &str, workspace: &Path) -> Result<Undone> {
        // read first: a save point that cannot be used costs nothing
        self.manifest(id)?;
        let kept = self.snapshot(workspace)?;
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
            let text = fs::read(self.object_path(&entry.hash)).unwrap_or_default();
            let mut builder = ignore::gitignore::GitignoreBuilder::new(&root);
            for line in String::from_utf8_lossy(&text).lines() {
                // a line that is not a rule is skipped, as git skips it
                let _ = builder.add_line(None, line);
            }
            out.push((root, builder.build()?));
        }
        Ok(out)
    }

    /// What it takes to get from `from` to `to`.
    pub fn diff(from: &Manifest, to: &Manifest) -> Diff {
        let mut diff = Diff::default();
        for (key, entry) in &to.files {
            match from.files.get(key) {
                None => diff.added.push(key.clone()),
                Some(old) if old != entry => diff.changed.push(key.clone()),
                Some(_) => {}
            }
        }
        for key in from.files.keys() {
            if !to.files.contains_key(key) {
                diff.removed.push(key.clone());
            }
        }
        diff
    }
}
