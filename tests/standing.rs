//! Standing rules: the files a person writes once, read into every session.

use ibexx::model::Message;
use ibexx::standing::{in_force, load, Standing, MAX_CHARS};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

/// A project folder and the person's own Ibexx folder, both empty.
fn places() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home) = (root.join("ws"), root.join("home"));
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();
    (dir, ws, home)
}

#[test]
fn with_no_file_there_are_no_rules_and_nothing_is_added_to_a_session() {
    let (_guard, ws, home) = places();
    let standing = load(&ws, Some(&home));
    assert_eq!(standing, Standing::default());
    assert_eq!(standing.opening(), "");
    // an empty file is no rules either
    fs::write(ws.join("AGENTS.md"), "  \n\n").unwrap();
    assert_eq!(load(&ws, Some(&home)), Standing::default());
    // and no home folder at all is fine
    assert_eq!(load(&ws, None), Standing::default());
}

#[test]
fn the_persons_own_rules_come_first_and_then_the_projects() {
    let (_guard, ws, home) = places();
    fs::write(home.join("rules.md"), "Answer in one line.\n").unwrap();
    fs::write(ws.join("AGENTS.md"), "Tabs, never spaces.\n").unwrap();

    let standing = load(&ws, Some(&home));
    assert_eq!(standing.from, vec!["rules.md", "AGENTS.md"]);
    let (own, project) = (
        standing.text.find("Answer in one line.").unwrap(),
        standing.text.find("Tabs, never spaces.").unwrap(),
    );
    assert!(own < project, "{}", standing.text);
    // each part says which file it is from
    assert!(standing.text.contains("(rules.md)") && standing.text.contains("(AGENTS.md)"));
    // the session is told what these are and that a later message wins
    let opening = standing.opening();
    assert!(opening.contains("standing rules") && opening.contains("the later message wins"));
    assert!(opening.ends_with(&standing.text));
}

#[test]
fn a_project_has_one_rules_file_and_ibexx_md_is_looked_for_first() {
    let (_guard, ws, home) = places();
    fs::write(ws.join("CLAUDE.md"), "From CLAUDE.\n").unwrap();
    assert_eq!(load(&ws, Some(&home)).from, vec!["CLAUDE.md"]);
    fs::write(ws.join("AGENTS.md"), "From AGENTS.\n").unwrap();
    assert_eq!(load(&ws, Some(&home)).from, vec!["AGENTS.md"]);
    fs::write(ws.join("IBEXX.md"), "From IBEXX.\n").unwrap();
    let standing = load(&ws, Some(&home));
    assert_eq!(standing.from, vec!["IBEXX.md"]);
    // the other files are not read on top: the same rules twice would only cost
    assert!(!standing.text.contains("From AGENTS.") && !standing.text.contains("From CLAUDE."));
}

#[test]
fn a_very_long_rules_file_is_cut_and_says_so() {
    let (_guard, ws, home) = places();
    fs::write(ws.join("IBEXX.md"), "rule ".repeat(MAX_CHARS)).unwrap();
    let text = load(&ws, Some(&home)).text;
    assert!(text.chars().count() < MAX_CHARS + 400);
    assert!(
        text.contains("It was cut here"),
        "no note that the file goes on"
    );
}

#[test]
fn a_conversation_is_told_once_when_the_rules_on_disk_are_no_longer_the_ones_it_carries() {
    let (_guard, ws, home) = places();
    fs::write(ws.join("AGENTS.md"), "Use spaces.\n").unwrap();
    let first = load(&ws, Some(&home));
    let mut messages = vec![
        Message::system(format!("You are an agent.{}", first.opening())),
        Message::user("start"),
    ];
    assert!(in_force(&messages).unwrap().contains("Use spaces."));
    // nothing changed: nothing to say
    assert!(first.update(&messages).is_none());

    // the person edits the file while the session is going on
    fs::write(ws.join("AGENTS.md"), "Use tabs.\n").unwrap();
    let second = load(&ws, Some(&home));
    let update = second.update(&messages).expect("the rules changed");
    assert!(update.content.contains("changed on disk") && update.content.contains("Use tabs."));
    // it does not pass for something the person typed
    assert!(update
        .content
        .starts_with("[From the harness, not typed by the person"));
    messages.push(update);
    // said once: the conversation now carries the new wording
    assert!(second.update(&messages).is_none());
    assert!(in_force(&messages).unwrap().contains("Use tabs."));

    // the file is deleted: the rules are withdrawn, in so many words
    fs::remove_file(ws.join("AGENTS.md")).unwrap();
    let none = load(&ws, Some(&home));
    let gone = none.update(&messages).expect("the rules were removed");
    assert!(
        gone.content.contains("removed from disk"),
        "{}",
        gone.content
    );
    messages.push(gone);
    assert!(none.update(&messages).is_none());

    // a conversation begun before there were any rules gets them when they appear
    let bare = vec![Message::system("You are an agent."), Message::user("start")];
    assert!(none.update(&bare).is_none());
    assert!(second.update(&bare).is_some());
}

#[test]
fn a_rules_file_saved_as_utf16_is_read_and_not_taken_for_no_rules() {
    let (_guard, ws, _home) = places();
    // what Windows PowerShell writes with `>`: two bytes a letter, a mark in front
    let mut bytes = vec![0xFF, 0xFE];
    for unit in "Never run git push.\n".encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(ws.join("AGENTS.md"), bytes).unwrap();
    let standing = load(&ws, None);
    assert!(
        standing.text.contains("Never run git push."),
        "{standing:?}"
    );
    assert_eq!(standing.from, vec!["AGENTS.md"]);
}

#[cfg(unix)]
#[test]
fn a_rules_file_that_is_a_link_out_of_the_project_is_not_read() {
    let (_guard, ws, home) = places();
    let outside = ws.parent().unwrap().join("private.txt");
    fs::write(&outside, "SENTINEL: a private file outside the project").unwrap();
    std::os::unix::fs::symlink(&outside, ws.join("IBEXX.md")).unwrap();
    // the next name in line is a link to a folder, and is no rules file either
    std::os::unix::fs::symlink(ws.parent().unwrap(), ws.join("AGENTS.md")).unwrap();
    fs::write(ws.join("CLAUDE.md"), "Tabs, never spaces.\n").unwrap();
    let rules = load(&ws, Some(&home));
    assert!(!rules.text.contains("SENTINEL"), "{}", rules.text);
    assert!(rules.text.contains("Tabs, never spaces."), "{}", rules.text);

    // a link that stays inside the project is read as before
    fs::remove_file(ws.join("IBEXX.md")).unwrap();
    fs::create_dir_all(ws.join("docs")).unwrap();
    fs::write(ws.join("docs/guide.md"), "Four spaces.\n").unwrap();
    std::os::unix::fs::symlink(ws.join("docs/guide.md"), ws.join("IBEXX.md")).unwrap();
    assert!(load(&ws, Some(&home)).text.contains("Four spaces."));
}
