//! Where Ibexx keeps what belongs to the person and not to one project:
//! their own rules, their settings, what they allowed for good.
//!
//! It lives in the person's home folder and never inside a project. A
//! project can be cloned from anywhere, and a file in it must not be able to
//! grant itself a permission or point the person's key at another server.

use std::path::PathBuf;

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
