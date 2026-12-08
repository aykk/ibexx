//! Where Ibexx keeps what belongs to the person and not to one project:
//! their own rules, their settings, what they allowed for good.
//!
//! It lives in the person's home folder and never inside a project. A
//! project can be cloned from anywhere, and a file in it must not be able to
//! grant itself a permission or point the person's key at another server.

use crate::snapshot::STORE_DIR;
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The folder, usually `~/.ibexx`. `IBEXX_HOME` names another one, which is
/// how a test keeps the person's real files out of its run.
pub fn dir() -> Option<PathBuf> {
    if let Some(given) = std::env::var_os("IBEXX_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(given));
    }
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".ibexx"))
}

/// Where Ibexx keeps what it writes for one folder: the save points, the
/// sessions, the climbs and the code map. In the person's Ibexx folder, under
/// the folder's own key, so nothing is written into the folder itself; in
/// the folder's own `.ibexx` only when there is no Ibexx folder to keep it in.
///
/// A `.ibexx` an earlier version wrote into the folder is moved here the
/// first time, whole, so its sessions and save points carry on. One that
/// arrives later beside a store already here is left where it is.
pub fn project_data(workspace: &Path) -> PathBuf {
    project_data_in(dir().as_deref(), workspace)
}

/// [`project_data`], with the Ibexx folder given: a test names its own.
pub fn project_data_in(home: Option<&Path>, workspace: &Path) -> PathBuf {
    let legacy = workspace.join(STORE_DIR);
    let Some(home) = home else {
        return legacy;
    };
    let data = crate::allowed::project_dir(home, workspace).join("store");
    if !data.exists() && legacy.is_dir() {
        // one move at a time in this program; another program moving the
        // same folder at once finds it gone, or already here
        static MOVING: Mutex<()> = Mutex::new(());
        let _one = MOVING.lock().unwrap_or_else(|held| held.into_inner());
        if !data.exists() && legacy.is_dir() {
            if let Err(error) = move_whole(&legacy, &data) {
                eprintln!(
                    "Ibexx could not move {} to {}: {error:#}. It is read from there until it can.",
                    legacy.display(),
                    data.display()
                );
                return legacy;
            }
        }
    }
    data
}

/// Move a folder whole: renamed where both are on one drive, copied under
/// another name and then renamed into place where not, so a half-copied
/// store is never taken for the store. The old one goes last.
fn move_whole(from: &Path, to: &Path) -> Result<()> {
    let parent = to.parent().context("the store's folder has no parent")?;
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    let arriving = parent.join(format!(".store-arriving-{}", std::process::id()));
    let _ = fs::remove_dir_all(&arriving);
    copy_tree(from, &arriving)?;
    fs::rename(&arriving, to).with_context(|| format!("putting {} in place", to.display()))?;
    fs::remove_dir_all(from).with_context(|| format!("removing {}", from.display()))?;
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let dest = to.join(entry.file_name());
        // a link is not followed: what it points at is not the store's
        if kind.is_dir() {
            copy_tree(&entry.path(), &dest)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &dest)
                .with_context(|| format!("copying {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// The person's home folder, where other tools keep what they wrote down for
/// every project: their skills for Claude Code, Codex and Antigravity. None
/// when `IBEXX_HOME` names the Ibexx folder: a test or a measured run says
/// that to keep the person's real files out, and those skills are such files.
pub fn person() -> Option<PathBuf> {
    if std::env::var_os("IBEXX_HOME").is_some_and(|value| !value.is_empty()) {
        return None;
    }
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}
