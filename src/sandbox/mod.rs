//! An optional OS sandbox for untrusted commands: the scoring command, the
//! held-out command, an external agent, and the built-in agent's own shell
//! when a path is hidden from it. Without it, those commands run as the
//! user and a hidden or protected path is only guarded against the file
//! tools, so code the agent writes and the scorer runs can still read the
//! held-out set or rewrite the grader. With it, the kernel's guarantee holds
//! against arbitrary code, not just the built-in tools.
//!
//! Backends: bubblewrap (`bwrap`) on Linux, Seatbelt (`sandbox-exec`) on
//! macOS. On Linux the command runs with the whole root bound read-only,
//! the workspace bound read-write on top, every protected path re-bound
//! read-only, and every hidden path replaced by an empty file or an empty
//! tmpfs. On macOS the same is said as rules that refuse: writing outside
//! the workspace, the writable paths and the temporary folders; writing a
//! protected path; reading or writing a hidden one. On Windows the command
//! runs as a second local account whose permissions say the same (see
//! `windows.rs`), once `ibexx sandbox setup` has made it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
pub mod windows;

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
    /// Paths that must not be visible at all, except where the workspace or
    /// a writable path lies beneath one: held-out data kept elsewhere, or the
    /// store a copy of the workspace sits in.
    pub masked: Vec<PathBuf>,
    /// Paths this command reads although another command of the same run is
    /// kept from them: the held-out data, for the held-out command. Only
    /// Windows is told anything by this. Elsewhere each command's sandbox is
    /// a view of its own; on Windows what one command is kept from, the
    /// account is kept from until it is let in again.
    pub open: Vec<PathBuf>,
}

impl Sandbox {
    /// True if the backend is usable on this machine.
    pub fn available() -> bool {
        if cfg!(target_os = "linux") {
            Command::new("bwrap")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        } else if cfg!(target_os = "macos") {
            Path::new(SANDBOX_EXEC).exists()
        } else {
            #[cfg(windows)]
            return windows::available();
            #[cfg(not(windows))]
            false
        }
    }

    /// The name of the backend, for messages.
    pub fn backend() -> &'static str {
        if cfg!(target_os = "macos") {
            "sandbox-exec"
        } else if cfg!(windows) {
            "the IbexxSandbox account"
        } else {
            "bubblewrap"
        }
    }

    /// How to get the backend, for a message that says it is missing.
    pub fn how_to_get() -> &'static str {
        if cfg!(target_os = "macos") {
            "it comes with macOS, at /usr/bin/sandbox-exec"
        } else if cfg!(windows) {
            "run `ibexx sandbox setup` once"
        } else {
            "install bubblewrap (bwrap)"
        }
    }

    /// In a process Ibexx started to run a sandboxed command on Windows: run
    /// it and give back its exit code. None everywhere else. Every program
    /// that sandboxes a command calls this first thing in `main`.
    pub fn launched() -> Option<i32> {
        #[cfg(windows)]
        return windows::launched();
        #[cfg(not(windows))]
        None
    }

    /// Build a [`Command`] that runs `command` under the sandbox, confined to
    /// `workspace`. The caller still sets stdio and the working directory.
    pub fn wrap(&self, workspace: &Path, command: &str) -> Command {
        #[cfg(windows)]
        return windows::wrap(self, workspace, command);
        #[allow(unreachable_code)]
        if cfg!(target_os = "macos") {
            let mut c = Command::new(SANDBOX_EXEC);
            c.arg("-p")
                .arg(self.profile(workspace))
                .arg("sh")
                .arg("-c")
                .arg(command)
                // its temporary files go to the one temporary folder it may write
                .env("TMPDIR", own_temp());
            return c;
        }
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
        // a path that is not there is left out: binding over it would make an
        // empty file of that name in the real workspace
        let there = |path: &&PathBuf| path.exists();
        // masks go first, so a workspace or writable path beneath one still shows.
        for path in self.masked.iter().filter(there) {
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
        for path in self.protected.iter().filter(there) {
            c.arg("--ro-bind").arg(path).arg(path);
        }
        // hidden: an empty file over a file, an empty tmpfs over a directory.
        for path in self.hidden.iter().filter(there) {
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

    /// The Seatbelt profile for macOS. Everything is allowed but what the
    /// rules refuse, and every rule refuses, so no rule has to win over
    /// another. Paths are written as the system resolves them: on macOS
    /// `/var` and `/tmp` lead to `/private`, and a rule on the short name
    /// would match nothing.
    pub fn profile(&self, workspace: &Path) -> String {
        let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let quoted = |path: &Path| {
            let text = real(path).to_string_lossy().into_owned();
            format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
        };
        let ws = quoted(workspace);
        let mut may_write = vec![format!("(subpath {ws})")];
        for path in &self.writable {
            may_write.push(format!("(subpath {})", quoted(path)));
        }
        // a temporary folder of its own, not the whole of the user's: the
        // workspace often sits in that, and so do other programs' files.
        // /tmp, which many tools write to by name, and the devices a shell
        // writes to (/dev/null, a terminal).
        may_write.push(format!("(subpath {})", quoted(&own_temp())));
        for path in ["/private/tmp", "/dev"] {
            may_write.push(format!("(subpath \"{path}\")"));
        }
        let mut profile = String::from("(version 1)\n(allow default)\n");
        profile.push_str(&format!(
            "(deny file-write* (require-not (require-any {})))\n",
            may_write.join(" ")
        ));
        for path in &self.protected {
            profile.push_str(&format!("(deny file-write* (subpath {}))\n", quoted(path)));
        }
        // masked: out of sight, but for the workspace or a writable path within
        let mut shown = vec![format!("(subpath {ws})")];
        for path in &self.writable {
            shown.push(format!("(subpath {})", quoted(path)));
        }
        for path in &self.masked {
            profile.push_str(&format!(
                "(deny file-read* file-write* (require-all (subpath {}) (require-not (require-any {}))))\n",
                quoted(path),
                shown.join(" ")
            ));
        }
        for path in &self.hidden {
            profile.push_str(&format!(
                "(deny file-read* file-write* (subpath {}))\n",
                quoted(path)
            ));
        }
        profile
    }
}

/// Where macOS keeps the Seatbelt command.
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// The one temporary folder a command in the macOS sandbox may write, made
/// when first needed.
fn own_temp() -> PathBuf {
    let dir = std::env::temp_dir().join("ibexx-sandbox");
    let _ = std::fs::create_dir_all(&dir);
    dir.canonicalize().unwrap_or(dir)
}
