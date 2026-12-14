//! What changed in a file since a save point, line by line.

use ibexx::diff::{hunks, lines, unified, Line};
use ibexx::snapshot::{FileChange, Store};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

fn same(text: &str) -> Line {
    Line::Same(text.to_string())
}
fn added(text: &str) -> Line {
    Line::Added(text.to_string())
}
fn removed(text: &str) -> Line {
    Line::Removed(text.to_string())
}

/// Put a comparison back together: the text it came from, and the one it led to.
fn rebuilt(lines: &[Line]) -> (String, String) {
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for line in lines {
        match line {
            Line::Same(text) => {
                before.push(text.as_str());
                after.push(text.as_str());
            }
            Line::Removed(text) => before.push(text.as_str()),
            Line::Added(text) => after.push(text.as_str()),
        }
    }
    (before.join("\n"), after.join("\n"))
}

#[test]
fn a_comparison_marks_what_was_added_and_removed_and_no_more() {
    assert_eq!(
        lines("one\ntwo\nthree", "one\n2\nthree"),
        vec![same("one"), removed("two"), added("2"), same("three")]
    );
    assert_eq!(
        lines("a\nb\nc", "a\nb\nc\nd"),
        vec![same("a"), same("b"), same("c"), added("d")]
    );
    assert_eq!(
        lines("a\nb\nc", "b\nc"),
        vec![removed("a"), same("b"), same("c")]
    );
    assert_eq!(lines("", "new"), vec![added("new")]);
    assert_eq!(lines("old", ""), vec![removed("old")]);
    assert!(lines("x\ny", "x\ny")
        .iter()
        .all(|line| matches!(line, Line::Same(_))));
    // a line moved is a line taken out and put in: the fewest marks there can be
    let moved = lines("a\nb\nc\nd\ne", "a\nd\nb\nc\ne");
    let marks = moved
        .iter()
        .filter(|line| !matches!(line, Line::Same(_)))
        .count();
    assert_eq!(marks, 2, "{moved:?}");
}

#[test]
fn any_comparison_can_be_put_back_together_into_both_texts() {
    // made-up texts that share some lines and not others, by a fixed rule
    let text = |seed: u64, count: u64| -> String {
        (0..count)
            .map(|n| format!("line {}", (n * seed + n / 3) % 17))
            .collect::<Vec<_>>()
            .join("\n")
    };
    for (seed_a, seed_b, count) in [(3, 5, 40), (7, 7, 60), (2, 11, 25), (13, 4, 80), (1, 1, 10)] {
        let (before, after) = (text(seed_a, count), text(seed_b, count + seed_a));
        let compared = lines(&before, &after);
        assert_eq!(rebuilt(&compared), (before, after));
    }
    // two texts with nothing in common, longer than the search goes: still whole
    let before: String = (0..1500).map(|n| format!("old {n}\n")).collect();
    let after: String = (0..1500).map(|n| format!("new {n}\n")).collect();
    let compared = lines(&before, &after);
    assert_eq!(
        rebuilt(&compared),
        (before.trim_end().to_string(), after.trim_end().to_string())
    );
}

#[test]
fn only_the_changed_parts_are_shown_with_a_few_lines_around_them() {
    let before: Vec<String> = (1..=30).map(|n| format!("line {n}")).collect();
    let mut after = before.clone();
    after[4] = "line five".to_string();
    after[24] = "line twenty-five".to_string();
    let compared = lines(&before.join("\n"), &after.join("\n"));
    let parts = hunks(&compared, 2);
    assert_eq!(parts.len(), 2);
    assert_eq!((parts[0].before_start, parts[0].after_start), (3, 3));
    assert_eq!(
        parts[0].lines,
        vec![
            same("line 3"),
            same("line 4"),
            removed("line 5"),
            added("line five"),
            same("line 6"),
            same("line 7"),
        ]
    );
    assert_eq!(parts[1].before_start, 23);
    // two changes close together are one part
    after[6] = "line seven".to_string();
    let compared = lines(&before.join("\n"), &after.join("\n"));
    assert_eq!(hunks(&compared, 2).len(), 2);
    // as a terminal shows it
    let text = unified("src/a.txt", &parts[..1]);
    assert!(
        text.starts_with("--- a/src/a.txt\n+++ b/src/a.txt\n@@ -3,5 +3,5 @@\n line 3\n line 4\n-line 5\n+line five\n"),
        "{text}"
    );
}

fn project() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap().join("ws");
    fs::create_dir_all(&ws).unwrap();
    (dir, ws)
}

#[test]
fn a_file_is_compared_with_what_it_was_at_a_save_point() {
    let (_guard, ws) = project();
    fs::write(ws.join("kept.txt"), "one\ntwo\n").unwrap();
    fs::write(ws.join("gone.txt"), "was here\n").unwrap();
    fs::write(ws.join("same.txt"), "untouched\n").unwrap();
    fs::write(ws.join("data.bin"), [0u8, 1, 2, 3]).unwrap();
    let store = Store::for_workspace(&ws).unwrap();
    let id = store.snapshot(&ws).unwrap();
    fs::write(ws.join("kept.txt"), "one\n2\n").unwrap();
    fs::remove_file(ws.join("gone.txt")).unwrap();
    fs::write(ws.join("new.txt"), "made since\n").unwrap();
    fs::write(ws.join("data.bin"), [9u8, 0, 9]).unwrap();

    let kept = store.file_change(&id, &ws, "kept.txt").unwrap();
    assert_eq!(
        (kept.state.as_str(), kept.added, kept.removed),
        ("changed", 1, 1)
    );
    assert_eq!(
        kept.hunks[0].lines,
        vec![same("one"), removed("two"), added("2")]
    );
    let gone = store.file_change(&id, &ws, "gone.txt").unwrap();
    assert_eq!((gone.state.as_str(), gone.removed), ("removed", 1));
    let new = store.file_change(&id, &ws, "new.txt").unwrap();
    assert_eq!((new.state.as_str(), new.added), ("added", 1));
    let same_file = store.file_change(&id, &ws, "same.txt").unwrap();
    assert_eq!(same_file.state, "same");
    assert!(same_file.hunks.is_empty());
    // not text: said, not shown
    let data: FileChange = store.file_change(&id, &ws, "data.bin").unwrap();
    assert!(data.binary && data.hunks.is_empty());
    assert_eq!(data.state, "changed");

    // a name that leads out of the folder is not looked at
    assert!(store.file_change(&id, &ws, "../outside.txt").is_err());
    assert!(store
        .file_change(&id, &ws, ".ibexx/sessions/x/events.jsonl")
        .is_err());
}

fn ibexx(ws: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(ws)
        .args(args)
        .env(
            "IBEXX_HOME",
            std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ibexx-home"),
        )
        .stdin(Stdio::null())
        .output()
        .expect("ibexx should start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn the_diff_command_shows_what_the_last_session_changed() {
    let (_guard, ws) = project();
    fs::write(ws.join("calc.txt"), "total = a - b\nprint(total)\n").unwrap();
    let script = ws.parent().unwrap().join("script.json");
    fs::write(
        &script,
        r#"[
          {"tool_calls": [
            {"name": "edit_file", "args": {"path": "calc.txt", "old": "a - b", "new": "a + b"}},
            {"name": "write_file", "args": {"path": "NOTES.md", "content": "fixed the sign\n"}}]},
          {"text": "Fixed."}
        ]"#,
    )
    .unwrap();
    // nothing to compare with yet
    let none = ibexx(&ws, &["diff"]);
    assert!(!none.status.success());
    let run = ibexx(
        &ws,
        &[
            "run",
            "fix it",
            "--script",
            script.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));

    let shown = text(&ibexx(&ws, &["diff"]).stdout);
    assert!(shown.contains("--- a/calc.txt\n+++ b/calc.txt"), "{shown}");
    assert!(
        shown.contains("-total = a - b\n+total = a + b\n print(total)"),
        "{shown}"
    );
    assert!(shown.contains("+fixed the sign"), "{shown}");
    assert!(shown.contains("2 files changed"), "{shown}");
    // one file only
    let one = text(&ibexx(&ws, &["diff", "NOTES.md"]).stdout);
    assert!(
        one.contains("+fixed the sign") && !one.contains("calc.txt"),
        "{one}"
    );

    // put back: nothing differs
    assert!(ibexx(&ws, &["undo"]).status.success());
    let after = text(&ibexx(&ws, &["diff"]).stdout);
    assert!(after.contains("Nothing has changed"), "{after}");
}

#[test]
fn a_file_is_found_however_its_path_is_spelt() {
    let (_guard, ws) = project();
    fs::create_dir_all(ws.join("sub")).unwrap();
    fs::write(ws.join("sub/a.txt"), "one\n").unwrap();
    let store = Store::for_workspace(&ws).unwrap();
    let id = store.snapshot(&ws).unwrap();
    fs::write(ws.join("sub/a.txt"), "two\n").unwrap();
    // as a model copies it from a listing, and as a person types it on Windows
    let mut spellings = vec!["./sub/a.txt", "sub//a.txt", "sub/./a.txt"];
    if cfg!(windows) {
        spellings.extend([r"sub\a.txt", r".\sub\a.txt", "SUB/A.TXT"]);
    }
    for spelt in spellings {
        let change = store
            .file_change(&id, &ws, spelt)
            .unwrap_or_else(|error| panic!("`{spelt}`: {error:#}"));
        assert_eq!(
            change.state, "changed",
            "`{spelt}` was taken for another file"
        );
        assert_eq!((change.added, change.removed), (1, 1), "{spelt}");
    }
    // and on the command line, for what a session changed
    fs::write(ws.join("sub/a.txt"), "one\n").unwrap();
    let script = ws.parent().unwrap().join("spelt.json");
    fs::write(
        &script,
        r#"[{"tool_calls": [{"name": "write_file", "args": {"path": "sub/a.txt", "content": "two\n"}}]}, {"text": "Done."}]"#,
    )
    .unwrap();
    let run = ibexx(
        &ws,
        &[
            "run",
            "change it",
            "--script",
            script.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let typed = if cfg!(windows) {
        r".\sub\a.txt"
    } else {
        "./sub/a.txt"
    };
    let shown = ibexx(&ws, &["diff", typed]);
    let out = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(out.contains("-one") && out.contains("+two"), "{out}");
}

#[test]
fn a_side_with_no_lines_starts_at_zero_and_a_change_of_line_endings_alone_is_said() {
    use ibexx::diff::{hunks, lines, unified};
    // a new file, as `diff -u` writes it
    let added = unified("new.txt", &hunks(&lines("", "one\ntwo\nthree\n"), 3));
    assert!(added.contains("@@ -0,0 +1,3 @@"), "{added}");
    let emptied = unified("old.txt", &hunks(&lines("one\ntwo\n", ""), 3));
    assert!(emptied.contains("@@ -1,2 +0,0 @@"), "{emptied}");

    // the agent rewrote a file with other line endings: every line reads the same
    let (_guard, ws) = project();
    fs::write(ws.join("crlf.txt"), "a\r\nb\r\n").unwrap();
    let script = ws.parent().unwrap().join("endings.json");
    fs::write(
        &script,
        r#"[{"tool_calls": [{"name": "write_file", "args": {"path": "crlf.txt", "content": "a\nb\n"}}]}, {"text": "Done."}]"#,
    )
    .unwrap();
    let run = ibexx(
        &ws,
        &[
            "run",
            "rewrite it",
            "--script",
            script.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    assert!(run.status.success());
    let shown = String::from_utf8_lossy(&ibexx(&ws, &["diff"]).stdout).into_owned();
    assert!(
        shown.contains("crlf.txt") && shown.contains("line endings"),
        "a file that changed is listed with nothing to show for it: {shown}"
    );
}

#[test]
fn a_file_too_long_to_show_is_still_told_apart_from_what_it_was() {
    let (_guard, ws) = project();
    let long = "line\n".repeat(400_000);
    fs::write(ws.join("long.txt"), &long).unwrap();
    let store = Store::for_workspace(&ws).unwrap();
    let id = store.snapshot(&ws).unwrap();
    let same = store.file_change(&id, &ws, "long.txt").unwrap();
    assert_eq!((same.state.as_str(), same.binary), ("same", true));
    fs::write(ws.join("long.txt"), format!("{long}more\n")).unwrap();
    let changed = store.file_change(&id, &ws, "long.txt").unwrap();
    assert_eq!((changed.state.as_str(), changed.binary), ("changed", true));
    assert!(changed.hunks.is_empty());
}
