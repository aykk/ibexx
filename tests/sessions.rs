//! Picking a session to carry on: the list, and `--session`.

use ibexx::sessions::{ago, list, pick};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap().join("ws");
    fs::create_dir_all(&ws).unwrap();
    (dir, ws)
}

fn ibexx(ws: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .arg("--workspace")
        .arg(ws)
        .args(args)
        .env("IBEXX_HOME", std::env::temp_dir().join("ibexx-no-home"))
        .stdin(Stdio::null())
        .output()
        .expect("ibexx should start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A script that answers each message with these words, one reply a message.
fn replies(ws: &Path, name: &str, words: &[&str]) -> String {
    let steps: Vec<String> = words
        .iter()
        .map(|word| format!(r#"{{"text": "{word}"}}"#))
        .collect();
    let path = ws.parent().unwrap().join(name);
    fs::write(&path, format!("[{}]", steps.join(","))).unwrap();
    path.to_string_lossy().into_owned()
}

/// Two conversations: the first about tests, the second about docs. Entries
/// in a log are stamped to the millisecond, so a pause keeps their order sure.
fn two_sessions(ws: &Path) {
    let one = replies(ws, "one.json", &["Tests fixed."]);
    let two = replies(ws, "two.json", &["Docs written."]);
    assert!(
        ibexx(ws, &["run", "fix the failing tests", "--script", &one])
            .status
            .success()
    );
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert!(ibexx(ws, &["run", "write the docs", "--script", &two])
        .status
        .success());
    std::thread::sleep(std::time::Duration::from_millis(30));
}

#[test]
fn the_list_shows_what_each_session_began_with_most_recent_first() {
    let (_guard, ws) = workspace();
    assert!(list(&ws).is_empty());
    assert!(text(&ibexx(&ws, &["sessions"]).stdout).contains("no session to carry on"));

    two_sessions(&ws);
    let entries = list(&ws);
    let firsts: Vec<&str> = entries.iter().map(|e| e.first.as_str()).collect();
    assert_eq!(firsts, vec!["write the docs", "fix the failing tests"]);
    assert!(
        entries.iter().all(|e| e.last.is_none()),
        "one message each so far"
    );

    let shown = text(&ibexx(&ws, &["sessions"]).stdout);
    let (docs, tests) = (
        shown.find("1  just now").expect("the newest is first"),
        shown.find("2  just now").expect("the older is second"),
    );
    assert!(shown[docs..tests].contains("write the docs"), "{shown}");
    assert!(shown[tests..].contains("fix the failing tests"), "{shown}");
    assert!(shown.contains("--session <number>"), "{shown}");
}

#[test]
fn a_picked_session_is_carried_on_and_then_heads_the_list() {
    let (_guard, ws) = workspace();
    two_sessions(&ws);

    // the older one, by its number in the list
    let more = replies(&ws, "more.json", &["One more test added."]);
    let out = ibexx(
        &ws,
        &[
            "run",
            "--session",
            "2",
            "and add one more test",
            "--script",
            &more,
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout).trim(), "One more test added.");

    // it went into that session and no new one was made
    let entries = list(&ws);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].first, "fix the failing tests");
    assert_eq!(entries[0].last.as_deref(), Some("and add one more test"));
    let saved = fs::read_to_string(entries[0].dir.join("messages.json")).unwrap();
    assert!(saved.contains("fix the failing tests") && saved.contains("and add one more test"));
    assert!(!saved.contains("write the docs"));

    // worked in last, so --continue now means this one
    let again = replies(&ws, "again.json", &["Continued."]);
    let out = ibexx(&ws, &["run", "--continue", "go on", "--script", &again]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(list(&ws)[0].last.as_deref(), Some("go on"));
    assert_eq!(list(&ws)[0].first, "fix the failing tests");

    // and the list says what was said last
    let shown = text(&ibexx(&ws, &["sessions"]).stdout);
    assert!(shown.contains("last: go on"), "{shown}");
}

#[test]
fn a_session_is_picked_by_number_or_name_and_a_wrong_one_says_what_to_do() {
    let (_guard, ws) = workspace();
    let error = format!("{:#}", pick(&ws, "1").unwrap_err());
    assert!(error.contains("no session to carry on"), "{error}");

    two_sessions(&ws);
    let entries = list(&ws);
    assert_eq!(pick(&ws, "1").unwrap(), entries[0]);
    assert_eq!(pick(&ws, " 2 ").unwrap(), entries[1]);
    assert_eq!(pick(&ws, &entries[1].name).unwrap(), entries[1]);
    for wrong in ["0", "3", "nonsense"] {
        let error = format!("{:#}", pick(&ws, wrong).unwrap_err());
        assert!(error.contains("ibexx sessions"), "{wrong}: {error}");
    }
    let out = ibexx(
        &ws,
        &["run", "--session", "7", "hello", "--script", "unused.json"],
    );
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("no session `7`"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_log_with_no_conversation_in_it_is_not_offered() {
    let (_guard, ws) = workspace();
    two_sessions(&ws);
    // the run of an outside agent keeps a log, and nothing that could be carried on
    assert!(ibexx(&ws, &["run", "outside", "--agent", "echo done"])
        .status
        .success());
    assert_eq!(fs::read_dir(ws.join(".ibexx/sessions")).unwrap().count(), 3);
    assert_eq!(list(&ws).len(), 2);
}

#[test]
fn how_long_ago_reads_the_way_a_person_says_it() {
    let now = 10 * 24 * 60 * 60_000;
    assert_eq!(ago(now, now), "just now");
    assert_eq!(ago(now, now - 59_000), "just now");
    assert_eq!(ago(now, now - 5 * 60_000), "5 min ago");
    assert_eq!(ago(now, now - 3 * 60 * 60_000), "3 h ago");
    assert_eq!(ago(now, now - 2 * 24 * 60 * 60_000), "2 d ago");
    // a clock that went backwards is not a reason to fail
    assert_eq!(ago(now, now + 5_000), "just now");
}
