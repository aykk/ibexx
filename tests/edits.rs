//! The edit tool when the quote is near but not exact: found with other
//! spaces at the line starts and ends when that is one place, refused when it
//! is several, and pointed at the nearest line when it is nowhere.

use ibexx::tools::{Registry, ToolCtx};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap();
    (dir, ws)
}

fn edit(ws: &Path, args: Value) -> Result<String, String> {
    let mut ctx = ToolCtx::new(ws.to_path_buf());
    ctx.home = None;
    Registry::builtin()
        .get("edit_file")
        .unwrap()
        .run(&ctx, &args)
        .map_err(|error| format!("{error:#}"))
}

#[test]
fn a_quote_with_other_indentation_is_found_once_and_the_new_lines_sit_as_the_files_do() {
    let (_dir, ws) = workspace();
    fs::write(
        ws.join("a.py"),
        "class A:\n    def f(self):\n        return 1\n\n    def g(self):\n        return 2\n",
    )
    .unwrap();
    // quoted from memory, without the class's indentation
    let said = edit(
        &ws,
        json!({"path": "a.py", "old": "def f(self):\n    return 1", "new": "def f(self):\n    # one\n    return 1"}),
    )
    .unwrap();
    assert!(said.contains("matched once with other spaces"), "{said}");
    assert_eq!(
        fs::read_to_string(ws.join("a.py")).unwrap(),
        "class A:\n    def f(self):\n        # one\n        return 1\n\n    def g(self):\n        return 2\n"
    );
}

#[test]
fn trailing_spaces_and_windows_line_endings_do_not_stop_a_match() {
    let (_dir, ws) = workspace();
    fs::write(ws.join("b.txt"), "first   \r\nsecond\r\nthird\r\n").unwrap();
    edit(
        &ws,
        json!({"path": "b.txt", "old": "first\nsecond", "new": "first\nsecond, changed"}),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(ws.join("b.txt")).unwrap(),
        "first\r\nsecond, changed\r\nthird\r\n"
    );
}

#[test]
fn a_loose_quote_found_in_two_places_changes_nothing() {
    let (_dir, ws) = workspace();
    let text = "if a:\n    x = 1\nif b:\n        x = 1\n";
    fs::write(ws.join("c.py"), text).unwrap();
    let error = edit(
        &ws,
        json!({"path": "c.py", "old": "x = 1 ", "new": "x = 2"}),
    )
    .unwrap_err();
    assert!(error.contains("found 2 times"), "{error}");
    assert_eq!(fs::read_to_string(ws.join("c.py")).unwrap(), text);
}

#[test]
fn a_quote_found_nowhere_points_at_the_nearest_line() {
    let (_dir, ws) = workspace();
    fs::write(ws.join("d.rs"), "fn main() {\n    let total = a - b;\n}\n").unwrap();
    let error = edit(
        &ws,
        json!({"path": "d.rs", "old": "let total = a - b;\n    println!(\"{total}\");", "new": "x"}),
    )
    .unwrap_err();
    assert!(error.contains("not found"), "{error}");
    assert!(error.contains("line 2"), "{error}");
    // and an exact quote is still taken as it is
    edit(&ws, json!({"path": "d.rs", "old": "a - b", "new": "a + b"})).unwrap();
    assert!(fs::read_to_string(ws.join("d.rs"))
        .unwrap()
        .contains("a + b"));
}

#[test]
fn several_edits_to_one_file_are_made_in_one_call_and_in_order() {
    let (_dir, ws) = workspace();
    fs::write(ws.join("a.py"), "a = 1\nb = 2\nc = 3\n").unwrap();
    let said = edit(
        &ws,
        json!({"path": "a.py", "edits": [
            {"old": "a = 1", "new": "a = 10"},
            {"old": "c = 3", "new": "c = 30"},
            // made on what the first one left: it quotes the first one's new text
            {"old": "a = 10\nb = 2", "new": "a = 10\nb = 20"}
        ]}),
    )
    .unwrap();
    assert!(said.starts_with("Made 3 edits in a.py."), "{said}");
    assert_eq!(
        fs::read_to_string(ws.join("a.py")).unwrap(),
        "a = 10\nb = 20\nc = 30\n"
    );
    // one edit given as a list is one edit, said as one
    let said = edit(
        &ws,
        json!({"path": "a.py", "edits": [{"old": "c = 30", "new": "c = 3"}]}),
    )
    .unwrap();
    assert!(said.starts_with("Edited a.py."), "{said}");
}

#[test]
fn one_edit_of_several_that_does_not_fit_leaves_the_file_as_it_was() {
    let (_dir, ws) = workspace();
    let before = "a = 1\nb = 2\nc = 3\n";
    fs::write(ws.join("a.py"), before).unwrap();
    // the first fits and the second does not: neither is made
    let why = edit(
        &ws,
        json!({"path": "a.py", "edits": [
            {"old": "a = 1", "new": "a = 10"},
            {"old": "no such line", "new": "x"}
        ]}),
    )
    .unwrap_err();
    assert!(
        why.contains("edit 2 of 2") && why.contains("None of the 2 edits was made"),
        "{why}"
    );
    assert_eq!(fs::read_to_string(ws.join("a.py")).unwrap(), before);
    // an edit that names no `new`
    let why = edit(&ws, json!({"path": "a.py", "edits": [{"old": "a = 1"}]})).unwrap_err();
    assert!(why.contains("edit 1 of 1: missing string `new`"), "{why}");
    // both ways of giving an edit in one call
    let why = edit(
        &ws,
        json!({"path": "a.py", "old": "a = 1", "new": "x", "edits": [{"old": "b = 2", "new": "y"}]}),
    )
    .unwrap_err();
    assert!(why.contains("not both"), "{why}");
    assert_eq!(fs::read_to_string(ws.join("a.py")).unwrap(), before);
}
