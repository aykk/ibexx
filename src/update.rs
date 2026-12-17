//! Keeping the command line current. `ibexx update` puts the latest release in
//! the place of the program that runs it, checked first against the
//! release's own checksums; on Windows the grammars file comes along. Once a
//! day at most, a line says when a newer release is out.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Where releases are read from.
pub const API: &str = "https://api.github.com/repos/aykk/ibexx";
/// How long a look at the latest release is good for.
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// No release file is larger than this; a download that runs past it stops.
const MAX_DOWNLOAD: u64 = 256 * 1024 * 1024;
/// What is said when there is no build to update to.
const FROM_SOURCE: &str = "cargo install --git https://github.com/aykk/ibexx ibexx";
/// The file of what was looked up, in the person's Ibexx folder.
const SEEN_FILE: &str = "update.json";

/// The grammars file a split build reads, beside the program.
#[cfg(windows)]
const GRAMMARS: &str = "ibexx_grammars.dll";
#[cfg(target_os = "macos")]
const GRAMMARS: &str = "libibexx_grammars.dylib";
#[cfg(not(any(windows, target_os = "macos")))]
const GRAMMARS: &str = "libibexx_grammars.so";

/// Where releases are read from: `IBEXX_UPDATE_API` names another, for a
/// mirror, or for a test.
fn api() -> String {
    std::env::var("IBEXX_UPDATE_API")
        .ok()
        .filter(|given| !given.is_empty())
        .unwrap_or_else(|| API.to_string())
}

fn client(read_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(read_secs))
        .user_agent(&format!("ibexx/{}", env!("CARGO_PKG_VERSION")))
        .build()
}

/// A release: its version and its files, each with where to get it.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub files: Vec<(String, String)>,
}

/// The latest release.
pub fn latest(api: &str, read_secs: u64) -> Result<Release> {
    let body: Value = client(read_secs)
        .get(&format!("{api}/releases/latest"))
        .set("accept", "application/vnd.github+json")
        .call()
        .context("asking for the latest release")?
        .into_json()
        .context("reading the latest release")?;
    let version = body["tag_name"]
        .as_str()
        .ok_or_else(|| anyhow!("the latest release has no version"))?
        .trim_start_matches('v')
        .to_string();
    let files = body["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|asset| {
            Some((
                asset["name"].as_str()?.to_string(),
                asset["browser_download_url"].as_str()?.to_string(),
            ))
        })
        .collect();
    Ok(Release { version, files })
}

/// Whether `latest` is a later version than `current`, its first three numbers
/// compared in order.
pub fn newer(latest: &str, current: &str) -> bool {
    let numbers = |version: &str| -> Option<Vec<u64>> {
        let parts: Vec<u64> = version
            .trim_start_matches('v')
            .split(['.', '-', '+'])
            .take(3)
            .map(|part| part.parse().ok())
            .collect::<Option<_>>()?;
        (parts.len() == 3).then_some(parts)
    };
    matches!((numbers(latest), numbers(current)), (Some(a), Some(b)) if a > b)
}

/// The release file for a machine, by its system and chip as Rust names
/// them: on Windows a zip of the program and its grammars, or the program
/// alone in a release from before the zip; elsewhere the program alone.
/// Windows on Arm runs the x64 build when there is none of its own.
pub fn file_for(version: &str, os: &str, arch: &str, names: &[String]) -> Option<String> {
    let windows = |chip: &str| format!("ibexx-{version}-windows-{chip}");
    let wanted: Vec<String> = match (os, arch) {
        ("windows", "aarch64") => vec![
            windows("arm64") + ".zip",
            windows("x64") + ".zip",
            windows("x64") + ".exe",
        ],
        ("windows", _) => vec![windows("x64") + ".zip", windows("x64") + ".exe"],
        ("macos", _) => vec![format!("ibexx-{version}-macos")],
        ("linux", "x86_64") => vec![format!("ibexx-{version}-linux-x64")],
        ("linux", "aarch64") => vec![format!("ibexx-{version}-linux-arm64")],
        _ => Vec::new(),
    };
    wanted.into_iter().find(|name| names.contains(name))
}

/// The checksum a release's SHA256SUMS lists for `name`, in lower case.
pub fn listed_sum(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let sum = parts.next()?;
        let file = parts.next()?.trim_start_matches('*');
        (file == name).then(|| sum.to_ascii_lowercase())
    })
}

fn download(url: &str) -> Result<Vec<u8>> {
    let response = client(300)
        .get(url)
        .call()
        .with_context(|| format!("downloading {url}"))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_DOWNLOAD)
        .read_to_end(&mut bytes)
        .with_context(|| format!("downloading {url}"))?;
    Ok(bytes)
}

/// What an update came to.
#[derive(Debug, PartialEq)]
pub enum Updated {
    /// This is the latest release already.
    Latest(String),
    /// From one version to another.
    To { from: String, to: String },
}

/// Put the latest release in the place of `program`, the file that runs.
/// Nothing is changed unless every file it needs downloaded whole and
/// matched the release's checksum.
pub fn update(program: &Path) -> Result<Updated> {
    let current = env!("CARGO_PKG_VERSION");
    let release = latest(&api(), 30)?;
    if !newer(&release.version, current) {
        return Ok(Updated::Latest(current.to_string()));
    }
    let to = release.version.clone();
    let names: Vec<String> = release.files.iter().map(|(name, _)| name.clone()).collect();
    let name =
        file_for(&to, std::env::consts::OS, std::env::consts::ARCH, &names).ok_or_else(|| {
            anyhow!(
            "Ibexx {to} has no build for this machine ({} {}). Build it from source: {FROM_SOURCE}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
        })?;
    let url = |wanted: &str| {
        release
            .files
            .iter()
            .find(|(name, _)| name == wanted)
            .map(|(_, url)| url.clone())
            .ok_or_else(|| anyhow!("Ibexx {to} lists no {wanted}"))
    };
    let bytes = download(&url(&name)?)?;
    let sums = String::from_utf8_lossy(&download(&url("SHA256SUMS.txt")?)?).into_owned();
    let got: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if listed_sum(&sums, &name).as_deref() != Some(got.as_str()) {
        bail!("the download does not match the release's checksum. Nothing was changed.");
    }

    let dir = program
        .parent()
        .ok_or_else(|| anyhow!("the program's folder is not known"))?;
    let program_name = program
        .file_name()
        .ok_or_else(|| anyhow!("the program's name is not known"))?;
    // laid out beside the program, so each file goes into place in one move
    let staged = dir.join(format!(".ibexx-update-{}", std::process::id()));
    fs::create_dir_all(&staged).map_err(|error| {
        anyhow!(
            "{} cannot be written to ({error}). Run the install line again, or update the way you installed it",
            dir.display()
        )
    })?;
    let placed = (|| -> Result<()> {
        let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
        if name.ends_with(".zip") {
            let zip = staged.join(&name);
            fs::write(&zip, &bytes)?;
            unzip(&zip, &staged)?;
            let inside = staged.join(format!("ibexx-{to}"));
            moves.push((inside.join("ibexx.exe"), dir.join(program_name)));
            if inside.join(GRAMMARS).is_file() {
                moves.push((inside.join(GRAMMARS), dir.join(GRAMMARS)));
            }
        } else {
            let new = staged.join("ibexx");
            fs::write(&new, &bytes)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&new, fs::Permissions::from_mode(0o755))?;
            }
            moves.push((new, dir.join(program_name)));
        }
        for (from, _) in &moves {
            if !from.is_file() {
                bail!("the release's zip has no {}", from.display());
            }
        }
        for (from, into) in moves {
            put_in_place(&from, &into)?;
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&staged);
    placed?;
    Ok(Updated::To {
        from: current.to_string(),
        to,
    })
}

/// Open a zip with the system's own `tar`, which reads zips on Windows 10 and
/// later. The one in System32 by name: Git's `tar` may come first on the
/// PATH, and it does not read them.
fn unzip(zip: &Path, into: &Path) -> Result<()> {
    let tar = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join("tar.exe"))
        .filter(|tar| tar.is_file())
        .unwrap_or_else(|| PathBuf::from("tar"));
    let mut command = Command::new(tar);
    command
        .arg("-xf")
        .arg(zip)
        .arg("-C")
        .arg(into)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let out = crate::tools::windowless(&mut command)
        .output()
        .context("opening the release's zip")?;
    if !out.status.success() {
        bail!(
            "the release's zip did not open: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Move `new` to `target`. A program that runs cannot be written over on
/// Windows, but it can be moved aside: the old one becomes `<name>.old`,
/// taken away the next time Ibexx starts.
fn put_in_place(new: &Path, target: &Path) -> Result<()> {
    if cfg!(windows) && target.exists() {
        let aside = set_aside(target);
        let _ = fs::remove_file(&aside);
        fs::rename(target, &aside).with_context(|| format!("moving {} aside", target.display()))?;
    }
    fs::rename(new, target).with_context(|| format!("putting {} in place", target.display()))
}

fn set_aside(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!("{name}.old"))
}

/// Take away what an update set aside, now that it no longer runs.
pub fn tidy(program: &Path) {
    if !cfg!(windows) {
        return;
    }
    if let Some(dir) = program.parent() {
        for name in [program.file_name().unwrap_or_default(), GRAMMARS.as_ref()] {
            let _ = fs::remove_file(set_aside(&dir.join(name)));
        }
    }
}

/// What was last looked up, kept between runs.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    /// when the latest release was last asked for
    pub checked_ms: u64,
    /// its version then
    pub latest: Option<String>,
    /// when the person was last told of it
    pub told_ms: u64,
}

/// The newer release to tell of now: one later than `current` was seen and
/// nobody was told in the last day.
fn due<'a>(seen: &'a Seen, now_ms: u64, current: &str) -> Option<&'a str> {
    let latest = seen.latest.as_deref()?;
    (newer(latest, current) && now_ms.saturating_sub(seen.told_ms) >= DAY_MS).then_some(latest)
}

/// The line to show now, when there is a release to tell of.
pub fn notice(seen: &Seen, now_ms: u64, current: &str) -> Option<String> {
    due(seen, now_ms, current).map(|latest| {
        format!("ibexx: Ibexx {latest} is out (this is {current}). `ibexx update` installs it.")
    })
}

/// The question a chat starts with in its place: the person is there to answer it.
pub fn question(seen: &Seen, now_ms: u64, current: &str) -> Option<String> {
    due(seen, now_ms, current).map(|latest| {
        format!("ibexx: Ibexx {latest} is out (this is {current}). Update now? [y/N] ")
    })
}

/// Whether an answer to [`question`] is a yes. Anything else, an empty line
/// among them, is a no.
pub fn yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// What the start of a command did about a newer release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    Nothing,
    /// a line, or a question answered no
    Told,
    /// asked, and the person said yes
    UpdateNow,
}

/// Said at the start of a command, once a day at most: a newer release is
/// out, from what was looked up before. A day after the last look, it looks
/// again on a thread of its own, for the next time; nothing waits on it.
/// Not when `"update_check": false` is in the settings, nor when standard
/// error is not a terminal: a script or a test is not told, and asks nothing.
/// With `ask`, as a chat starts, and someone at the keyboard to answer, the
/// line is a question instead: a yes is for the caller to act on.
pub fn check(home: Option<&Path>, ask: bool) -> Said {
    let Some(home) = home else {
        return Said::Nothing;
    };
    if !std::io::stderr().is_terminal() {
        return Said::Nothing;
    }
    if crate::settings::load(Some(home)).is_ok_and(|set| set.update_check == Some(false)) {
        return Said::Nothing;
    }
    let file = home.join(SEEN_FILE);
    let mut seen: Seen = fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let now = crate::eventlog::now_ms();
    let current = env!("CARGO_PKG_VERSION");
    let mut said = Said::Nothing;
    if let Some(asked) =
        question(&seen, now, current).filter(|_| ask && std::io::stdin().is_terminal())
    {
        eprint!("{asked}");
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        said = if yes(&answer) {
            Said::UpdateNow
        } else {
            Said::Told
        };
        seen.told_ms = now;
        keep(&file, &seen);
    } else if let Some(line) = notice(&seen, now, current) {
        eprintln!("{line}");
        said = Said::Told;
        seen.told_ms = now;
        keep(&file, &seen);
    }
    if now.saturating_sub(seen.checked_ms) >= DAY_MS {
        std::thread::spawn(move || {
            if let Ok(release) = latest(&api(), 5) {
                seen.checked_ms = crate::eventlog::now_ms();
                seen.latest = Some(release.version);
                keep(&file, &seen);
            }
        });
    }
    said
}

fn keep(file: &Path, seen: &Seen) {
    let Ok(text) = serde_json::to_vec(seen) else {
        return;
    };
    let fresh = file.with_extension(format!("json.{}.tmp", std::process::id()));
    if fs::write(&fresh, text).is_ok() && fs::rename(&fresh, file).is_err() {
        let _ = fs::remove_file(&fresh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_newer_by_its_numbers_in_order() {
        assert!(newer("0.9.4", "0.9.3"));
        assert!(newer("v0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.9.3", "0.9.3"));
        assert!(!newer("0.9.2", "0.9.3"));
        // what cannot be read is never taken for newer
        assert!(!newer("latest", "0.9.3"));
        assert!(!newer("0.9", "0.9.3"));
        assert!(newer("0.9.4-beta", "0.9.3"));
    }

    #[test]
    fn each_machine_gets_its_own_file_and_arm_windows_falls_back() {
        let names: Vec<String> = [
            "ibexx-1.0.0-windows-x64.zip",
            "ibexx-1.0.0-macos",
            "ibexx-1.0.0-linux-x64",
            "SHA256SUMS.txt",
        ]
        .map(String::from)
        .to_vec();
        let pick = |os: &str, arch: &str| file_for("1.0.0", os, arch, &names);
        assert_eq!(
            pick("windows", "x86_64").as_deref(),
            Some("ibexx-1.0.0-windows-x64.zip")
        );
        assert_eq!(
            pick("windows", "aarch64").as_deref(),
            Some("ibexx-1.0.0-windows-x64.zip")
        );
        assert_eq!(
            pick("macos", "aarch64").as_deref(),
            Some("ibexx-1.0.0-macos")
        );
        assert_eq!(
            pick("linux", "x86_64").as_deref(),
            Some("ibexx-1.0.0-linux-x64")
        );
        assert_eq!(pick("linux", "aarch64"), None);
        assert_eq!(pick("freebsd", "x86_64"), None);
        // a release from before the zip
        let old = ["ibexx-0.9.3-windows-x64.exe".to_string()];
        assert_eq!(
            file_for("0.9.3", "windows", "x86_64", &old).as_deref(),
            Some("ibexx-0.9.3-windows-x64.exe")
        );
    }

    #[test]
    fn the_listed_checksum_is_found_by_its_file_name() {
        let sums = "AAAA  ibexx-1.0.0-macos\nbbbb *ibexx-1.0.0-linux-x64\n\ncccc  other";
        assert_eq!(
            listed_sum(sums, "ibexx-1.0.0-macos").as_deref(),
            Some("aaaa")
        );
        assert_eq!(
            listed_sum(sums, "ibexx-1.0.0-linux-x64").as_deref(),
            Some("bbbb")
        );
        assert_eq!(listed_sum(sums, "ibexx-1.0.0"), None);
    }

    #[test]
    fn a_newer_release_is_told_once_a_day() {
        let seen = Seen {
            checked_ms: 0,
            latest: Some("1.0.0".into()),
            told_ms: 0,
        };
        let line = notice(&seen, DAY_MS, "0.9.3").unwrap();
        assert!(
            line.contains("1.0.0") && line.contains("ibexx update"),
            "{line}"
        );
        // told an hour ago: not again
        let told = Seen {
            told_ms: DAY_MS,
            ..seen.clone()
        };
        assert_eq!(notice(&told, DAY_MS + 3_600_000, "0.9.3"), None);
        // the same version as this one, or nothing seen yet: nothing to say
        assert_eq!(notice(&seen, DAY_MS, "1.0.0"), None);
        assert_eq!(notice(&Seen::default(), DAY_MS, "0.9.3"), None);
    }

    #[test]
    fn a_chat_asks_once_a_day_and_only_a_yes_updates() {
        let seen = Seen {
            checked_ms: 0,
            latest: Some("1.0.0".into()),
            told_ms: 0,
        };
        assert_eq!(
            question(&seen, DAY_MS, "0.9.3").as_deref(),
            Some("ibexx: Ibexx 1.0.0 is out (this is 0.9.3). Update now? [y/N] ")
        );
        // asked an hour ago, or nothing newer: no question
        let told = Seen {
            told_ms: DAY_MS,
            ..seen.clone()
        };
        assert_eq!(question(&told, DAY_MS + 3_600_000, "0.9.3"), None);
        assert_eq!(question(&seen, DAY_MS, "1.0.0"), None);
        for answer in ["y\n", "Y\r\n", " yes ", "YES"] {
            assert!(yes(answer), "{answer:?}");
        }
        // Enter alone takes the default, which is no
        for answer in ["\n", "", "n", "no", "yep", "sure"] {
            assert!(!yes(answer), "{answer:?}");
        }
    }
}
