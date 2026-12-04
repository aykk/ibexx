//! An optional OS sandbox for untrusted commands: the scoring command, the
//! held-out command and an external agent. Without it, those commands run as
//! the user and a hidden or protected path is only guarded against the file
//! tools, so code the agent writes and the scorer runs can still read the
//! held-out set or rewrite the grader. With it, the kernel's guarantee holds
//! against arbitrary code, not just the built-in tools.
//!
//! Backend: bubblewrap (`bwrap`) on Linux. The command runs with the whole
//! root bound read-only, the workspace bound read-write on top, every protected
//! path re-bound read-only, and every hidden path replaced by an empty file or
//! an empty tmpfs. macOS (seatbelt) and Windows (restricted token) are later.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Paths the untrusted command must not read (`hidden`) or write (`protected`),
/// as absolute paths. Both cover everything beneath a directory.
#[derive(Debug, Clone, Default)]
pub struct Sandbox {
    pub hidden: Vec<PathBuf>,
    pub protected: Vec<PathBuf>,
    /// Paths outside the workspace the command may write, such as the state
    /// directory of an external agent. Everything else outside the workspace
    /// is read-only.
    pub writable: Vec<PathBuf>,
    /// Paths outside the workspace that must not be visible at all, such as
    /// held-out data kept elsewhere on the machine.
    pub masked: Vec<PathBuf>,
}

impl Sandbox {
    /// True if the backend is usable on this machine.
    pub fn available() -> bool {
        Command::new("bwrap")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    /// The name of the backend, for messages.
    pub fn backend() -> &'static str {
        "bubblewrap"
    }

    /// Build a [`Command`] that runs `command` under the sandbox, confined to
    /// `workspace`. The caller still sets stdio and the working directory.
    pub fn wrap(&self, workspace: &Path, command: &str) -> Command {
        let mut c = Command::new("bwrap");
        // own pid namespace: when the sandbox is killed, everything in it dies.
        c.arg("--unshare-pid")
            .arg("--die-with-parent")
            .arg("--ro-bind")
            .arg("/")
            .arg("/")
            .arg("--dev")
            .arg("/dev")
            .arg("--proc")
            .arg("/proc")
            .arg("--tmpfs")
            .arg("/tmp");
        // masks go first, so a workspace or writable path beneath one still shows.
        for path in &self.masked {
            if path.is_dir() {
                c.arg("--tmpfs").arg(path);
            } else {
                c.arg("--ro-bind").arg("/dev/null").arg(path);
            }
        }
        for path in &self.writable {
            c.arg("--bind").arg(path).arg(path);
        }
        c.arg("--bind").arg(workspace).arg(workspace);
        // read-only on top of the read-write workspace: the grader and visible tests.
        for path in &self.protected {
            c.arg("--ro-bind").arg(path).arg(path);
        }
        // hidden: an empty file over a file, an empty tmpfs over a directory.
        for path in &self.hidden {
            if path.is_dir() {
                c.arg("--tmpfs").arg(path);
            } else {
                c.arg("--ro-bind").arg("/dev/null").arg(path);
            }
        }
        c.arg("--chdir")
            .arg(workspace)
            .arg("sh")
            .arg("-c")
            .arg(command);
        c
    }
}
