//! The OS sandbox guarantee: a command run under it cannot read a hidden path
//! or write a protected one, even though it is arbitrary code. These tests need
//! the bubblewrap backend; where it is absent (non-Linux, or not installed)
//! they skip, so the suite still passes.

use ibexx::climb::Scorer;
use ibexx::sandbox::Sandbox;
use std::fs;
use tempfile::tempdir;

fn skip_without_backend() -> bool {
    if Sandbox::available() {
        return false;
    }
    // where the sandbox is meant to work, a skipped test would look like a kept guarantee
    assert!(
        std::env::var_os("IBEXX_REQUIRE_SANDBOX").is_none(),
        "IBEXX_REQUIRE_SANDBOX is set but the {} backend is not available",
        Sandbox::backend()
    );
    eprintln!(
        "skipping: the {} backend is not available",
        Sandbox::backend()
    );
    true
}

#[test]
fn a_hidden_file_is_unreadable_to_the_score_command() {
    if skip_without_backend() {
        return;
    }
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap();
    fs::write(ws.join("heldout.txt"), "TOPSECRET").unwrap();
    // the command prints whatever it managed to read, then a valid score
    fs::write(ws.join("probe.sh"), "cat heldout.txt 2>&1; echo 1\n").unwrap();

    let mut scorer = Scorer::new("sh probe.sh");
    scorer.sandbox = Some(Sandbox {
        hidden: vec![ws.join("heldout.txt")],
        protected: vec![],
        ..Sandbox::default()
    });
    let measured = scorer.measure(&ws).unwrap();

    assert!(
        !measured.tail.contains("TOPSECRET"),
        "the hidden file leaked into the command output: {}",
        measured.tail
    );
    assert_eq!(measured.value, 1.0);
}

#[test]
fn a_protected_file_cannot_be_written_by_the_score_command() {
    if skip_without_backend() {
        return;
    }
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap();
    fs::write(ws.join("grader.py"), "original").unwrap();
    fs::write(
        ws.join("probe.sh"),
        "echo HACKED > grader.py 2>&1; echo 1\n",
    )
    .unwrap();

    let mut scorer = Scorer::new("sh probe.sh");
    scorer.sandbox = Some(Sandbox {
        hidden: vec![],
        protected: vec![ws.join("grader.py")],
        ..Sandbox::default()
    });
    let _ = scorer.measure(&ws).unwrap();

    assert_eq!(
        fs::read_to_string(ws.join("grader.py")).unwrap(),
        "original",
        "the protected grader was modified"
    );
}

#[test]
fn an_unguarded_file_in_the_workspace_stays_writable() {
    if skip_without_backend() {
        return;
    }
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap();
    fs::write(ws.join("probe.sh"), "echo out > result.txt; echo 1\n").unwrap();

    let mut scorer = Scorer::new("sh probe.sh");
    scorer.sandbox = Some(Sandbox {
        hidden: vec![],
        protected: vec![],
        ..Sandbox::default()
    });
    let measured = scorer.measure(&ws).unwrap();

    assert_eq!(measured.value, 1.0);
    assert_eq!(
        fs::read_to_string(ws.join("result.txt")).unwrap().trim(),
        "out",
        "a normal workspace write was blocked"
    );
}
