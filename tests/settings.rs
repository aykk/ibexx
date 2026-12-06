//! The person's settings file: read from their Ibexx folder, filled in where
//! no flag speaks, and never taken half-understood.

use ibexx::settings::{load, Settings};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

fn places() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home) = (root.join("ws"), root.join("home"));
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();
    (dir, ws, home)
}

/// The program with the person's Ibexx folder at `home`.
fn ibexx(ws: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .arg("--workspace")
        .arg(ws)
        .args(args)
        .env("IBEXX_HOME", home)
        .stdin(Stdio::null())
        .output()
        .expect("ibexx should start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A script whose one step writes a file, which needs `write` to be allowed.
fn writing_script(root: &Path) -> String {
    let path = root.join("script.json");
    fs::write(
        &path,
        r#"[{"tool_calls": [{"name": "write_file", "args": {"path": "made.txt", "content": "x"}}]}, {"text": "Done."}]"#,
    )
    .unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn no_file_is_no_settings_and_a_file_is_read() {
    let (_guard, _ws, home) = places();
    assert_eq!(load(Some(&home)).unwrap(), Settings::default());
    assert_eq!(load(None).unwrap(), Settings::default());
    fs::write(home.join("settings.json"), "  ").unwrap();
    assert_eq!(load(Some(&home)).unwrap(), Settings::default());

    fs::write(
        home.join("settings.json"),
        r#"{"provider": "anthropic", "model": "claude-opus-5-5", "allow": ["read", "write"], "shorten_at": 100000}"#,
    )
    .unwrap();
    let set = load(Some(&home)).unwrap();
    assert_eq!(set.provider.as_deref(), Some("anthropic"));
    assert_eq!(set.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(
        set.allow,
        Some(vec!["read".to_string(), "write".to_string()])
    );
    assert_eq!(set.shorten_at, Some(100000));
}

#[test]
fn a_misspelt_key_or_broken_file_is_an_error_that_names_the_file() {
    let (_guard, ws, home) = places();
    // taken in silence, the person would think their default was set
    fs::write(
        home.join("settings.json"),
        r#"{"modle": "claude-opus-5-5"}"#,
    )
    .unwrap();
    let error = format!("{:#}", load(Some(&home)).unwrap_err());
    assert!(
        error.contains("settings.json") && error.contains("modle"),
        "{error}"
    );

    // and the program does not start a run on other defaults than were set
    let script = writing_script(ws.parent().unwrap());
    let out = ibexx(&ws, &home, &["run", "make it", "--script", &script]);
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("settings.json"),
        "{}",
        text(&out.stderr)
    );

    fs::write(home.join("settings.json"), "{not json").unwrap();
    assert!(format!("{:#}", load(Some(&home)).unwrap_err()).contains("settings.json"));
}

#[test]
fn what_runs_without_asking_comes_from_the_file_and_a_flag_wins_over_it() {
    let (_guard, ws, home) = places();
    let script = writing_script(ws.parent().unwrap());

    // without settings a run may only read, so the write is declined
    let plain = ibexx(&ws, &home, &["run", "make it", "--script", &script]);
    assert!(plain.status.success(), "{}", text(&plain.stderr));
    assert!(!ws.join("made.txt").exists());

    // the person allows writes once, in their file
    fs::write(
        home.join("settings.json"),
        r#"{"allow": ["read", "write"]}"#,
    )
    .unwrap();
    let set = ibexx(&ws, &home, &["run", "make it", "--script", &script]);
    assert!(set.status.success(), "{}", text(&set.stderr));
    assert!(
        ws.join("made.txt").exists(),
        "the file's `allow` was not used"
    );

    // for one run they say otherwise: the flag wins
    fs::remove_file(ws.join("made.txt")).unwrap();
    let flag = ibexx(
        &ws,
        &home,
        &["run", "make it", "--script", &script, "--allow", "read"],
    );
    assert!(flag.status.success(), "{}", text(&flag.stderr));
    assert!(
        !ws.join("made.txt").exists(),
        "the flag did not win over the file"
    );
}

#[test]
fn the_model_and_where_it_lives_come_from_the_file_as_a_pair() {
    let (_guard, ws, home) = places();
    // nothing listens at this address, so a run that uses it fails to connect
    fs::write(
        home.join("settings.json"),
        r#"{"base_url": "http://127.0.0.1:9/v1", "model": "from-the-file"}"#,
    )
    .unwrap();

    // no flags at all: the run goes to the file's endpoint, and fails there
    // instead of asking for --model
    let out = ibexx(&ws, &home, &["run", "hello"]);
    let said = text(&out.stderr);
    assert!(!out.status.success());
    assert!(!said.contains("give --script"), "{said}");
    assert!(
        said.contains("127.0.0.1:9") || said.contains("calling model endpoint"),
        "{said}"
    );

    // an endpoint named on the command line is never paired with the file's model
    let out = ibexx(
        &ws,
        &home,
        &["run", "hello", "--base-url", "http://127.0.0.1:9/other"],
    );
    assert!(
        text(&out.stderr).contains("give --script"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn the_settings_command_says_where_the_file_is_and_what_it_sets() {
    let (_guard, ws, home) = places();
    let none = text(&ibexx(&ws, &home, &["settings"]).stdout);
    assert!(
        none.contains("settings.json") && none.contains("not there yet"),
        "{none}"
    );
    // the example it shows is itself valid settings
    let example = &none[none.find('{').unwrap()..=none.rfind('}').unwrap()];
    serde_json::from_str::<Settings>(example).unwrap();

    fs::write(
        home.join("settings.json"),
        r#"{"model": "claude-haiku-5-5"}"#,
    )
    .unwrap();
    let some = text(&ibexx(&ws, &home, &["settings"]).stdout);
    assert!(
        some.contains("claude-haiku-5-5") && !some.contains("not there yet"),
        "{some}"
    );
}
