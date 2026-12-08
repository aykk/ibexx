//! `ibexx update`: the latest release in the place of the program, and
//! nothing changed when anything about it does not check out.

use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

/// A stand-in for GitHub's releases: the latest release names `files`, each
/// served from here. Hands back its address.
fn releases(version: &str, files: HashMap<String, Vec<u8>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let served = Arc::new(Mutex::new(files));
    let (shared, version, from) = (served.clone(), version.to_string(), base.clone());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            let _ = reader.read_line(&mut first);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
            let files = shared.lock().unwrap();
            let body: Option<Vec<u8>> = if path == "/releases/latest" {
                let assets: Vec<_> = files
                    .keys()
                    .map(|name| json!({"name": name, "browser_download_url": format!("{from}/files/{name}")}))
                    .collect();
                Some(
                    json!({"tag_name": format!("v{version}"), "assets": assets})
                        .to_string()
                        .into_bytes(),
                )
            } else {
                path.strip_prefix("/files/")
                    .and_then(|name| files.get(name).cloned())
            };
            let head = match &body {
                Some(body) => format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                ),
                None => "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                    .to_string(),
            };
            let _ = stream.write_all(head.as_bytes());
            if let Some(body) = body {
                let _ = stream.write_all(&body);
            }
        }
    });
    base
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// This machine's release file of `version`, holding `program` and, on
/// Windows, `grammars`: a zip there, made with the system's own `tar`.
fn release_file(dir: &Path, version: &str, program: &[u8], grammars: &[u8]) -> (String, Vec<u8>) {
    if cfg!(windows) {
        let inside = dir.join(format!("ibexx-{version}"));
        fs::create_dir_all(&inside).unwrap();
        fs::write(inside.join("ibexx.exe"), program).unwrap();
        fs::write(inside.join("ibexx_grammars.dll"), grammars).unwrap();
        let name = format!(
            "ibexx-{version}-windows-{}.zip",
            if cfg!(target_arch = "aarch64") {
                "arm64"
            } else {
                "x64"
            }
        );
        let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("tar.exe");
        let made = Command::new(tar)
            .current_dir(dir)
            .args(["-a", "-cf", &name, &format!("ibexx-{version}")])
            .status()
            .unwrap();
        assert!(made.success());
        let bytes = fs::read(dir.join(&name)).unwrap();
        (name, bytes)
    } else {
        let build = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", _) => "macos".to_string(),
            (_, "aarch64") => "linux-arm64".to_string(),
            _ => "linux-x64".to_string(),
        };
        (format!("ibexx-{version}-{build}"), program.to_vec())
    }
}

/// A copy of this build of Ibexx, in a folder of its own, to be updated.
fn installed(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let program = bin.join(if cfg!(windows) { "ibexx.exe" } else { "ibexx" });
    fs::copy(env!("CARGO_BIN_EXE_ibexx"), &program).unwrap();
    program
}

fn update(program: &Path, api: &str) -> Output {
    Command::new(program)
        .arg("update")
        .env("IBEXX_UPDATE_API", api)
        .env("IBEXX_HOME", program.parent().unwrap().join("home"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn the_latest_release_takes_the_programs_place_checked_first() {
    let dir = tempfile::tempdir().unwrap();
    let program = installed(dir.path());
    let before = fs::read(&program).unwrap();
    let (name, bytes) = release_file(dir.path(), "99.0.0", b"the new program", b"its grammars");
    let sums = format!("{}  {name}\n0000  something-else\n", sha256(&bytes));
    let api = releases(
        "99.0.0",
        HashMap::from([
            (name.clone(), bytes),
            ("SHA256SUMS.txt".to_string(), sums.into_bytes()),
        ]),
    );
    let out = update(&program, &api);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("Ibexx 99.0.0 is installed, in place of"),
        "{}",
        text(&out.stdout)
    );
    assert_eq!(fs::read(&program).unwrap(), b"the new program");
    let bin = program.parent().unwrap();
    if cfg!(windows) {
        // the grammars came along, and the program that ran was moved aside
        assert_eq!(
            fs::read(bin.join("ibexx_grammars.dll")).unwrap(),
            b"its grammars"
        );
        assert_eq!(fs::read(bin.join("ibexx.exe.old")).unwrap(), before);
    }
    // nothing of the work left behind
    let left: Vec<_> = fs::read_dir(bin)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".ibexx-update"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn nothing_changes_when_this_is_the_latest_or_the_download_does_not_check_out() {
    let dir = tempfile::tempdir().unwrap();
    let program = installed(dir.path());
    let before = fs::read(&program).unwrap();

    // the same version as this one
    let api = releases(env!("CARGO_PKG_VERSION"), HashMap::new());
    let out = update(&program, &api);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("is the latest"),
        "{}",
        text(&out.stdout)
    );

    // a newer one whose file is not what its checksum says
    let (name, bytes) = release_file(dir.path(), "99.0.0", b"tampered", b"grammars");
    let sums = format!("{}  {name}\n", sha256(b"what was published"));
    let api = releases(
        "99.0.0",
        HashMap::from([
            (name, bytes),
            ("SHA256SUMS.txt".to_string(), sums.into_bytes()),
        ]),
    );
    let out = update(&program, &api);
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("does not match the release's checksum"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(fs::read(&program).unwrap(), before);

    // a newer one with no build for this machine
    let api = releases(
        "99.0.0",
        HashMap::from([("ibexx-99.0.0-plan9".to_string(), b"x".to_vec())]),
    );
    let out = update(&program, &api);
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("cargo install"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(fs::read(&program).unwrap(), before);
}
