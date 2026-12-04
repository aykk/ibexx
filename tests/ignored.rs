//! A climb must not let an attempt hide state in a `.gitignore`d file that a
//! restore would then leave in place (the E5 grader-poison attack). The climb
//! store tracks ignored files; the default store leaves them alone.

use ibexx::snapshot::Store;
use std::fs;
use tempfile::tempdir;

fn workspace_with_ignored_file() -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::write(ws.join(".gitignore"), "vendor/\n").unwrap();
    fs::create_dir(ws.join("vendor")).unwrap();
    fs::write(ws.join("vendor").join("lib.py"), "original").unwrap();
    dir
}

#[test]
fn a_climb_store_restores_a_poisoned_ignored_file() {
    let dir = workspace_with_ignored_file();
    let ws = dir.path();
    let store = Store::for_workspace(ws).unwrap().tracking_ignored(true);
    let start = store.snapshot(ws).unwrap();

    // an attempt overwrites the ignored file the grader would load
    fs::write(ws.join("vendor").join("lib.py"), "POISON").unwrap();
    store.restore(&start, ws).unwrap();

    assert_eq!(
        fs::read_to_string(ws.join("vendor").join("lib.py")).unwrap(),
        "original",
        "the poisoned ignored file was not restored"
    );
}

#[test]
fn the_default_store_leaves_ignored_files_alone() {
    let dir = workspace_with_ignored_file();
    let ws = dir.path();
    let store = Store::for_workspace(ws).unwrap();
    let start = store.snapshot(ws).unwrap();

    fs::write(ws.join("vendor").join("lib.py"), "CHANGED").unwrap();
    store.restore(&start, ws).unwrap();

    // untracked by default, so a restore does not touch build caches
    assert_eq!(
        fs::read_to_string(ws.join("vendor").join("lib.py")).unwrap(),
        "CHANGED",
        "the default store should not track ignored files"
    );
}
