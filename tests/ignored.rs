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

#[test]
fn restore_leaves_alone_a_file_that_was_ignored_when_the_save_point_was_taken() {
    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::write(ws.join(".gitignore"), "local.env\n").unwrap();
    fs::write(ws.join("local.env"), "SECRET=1\n").unwrap();
    fs::write(ws.join("a.txt"), "a").unwrap();
    let store = Store::for_workspace(ws).unwrap();
    let start = store.snapshot(ws).unwrap();

    // the rule is taken out, as an agent tidying the file might do. the file
    // it covered was never stored, so putting the save point back must not
    // count it as something that was added since.
    fs::write(ws.join(".gitignore"), "build/\n").unwrap();
    store.restore(&start, ws).unwrap();

    assert_eq!(
        fs::read_to_string(ws.join(".gitignore")).unwrap(),
        "local.env\n"
    );
    assert_eq!(
        fs::read_to_string(ws.join("local.env")).ok().as_deref(),
        Some("SECRET=1\n"),
        "the file that was ignored at the save point is gone"
    );
}

#[test]
fn restore_copes_when_a_file_became_a_folder_and_a_folder_a_file() {
    let dir = tempdir().unwrap();
    let ws = dir.path();
    fs::write(ws.join("data"), "one file").unwrap();
    fs::create_dir(ws.join("notes")).unwrap();
    fs::write(ws.join("notes").join("a.txt"), "a note").unwrap();
    let store = Store::for_workspace(ws).unwrap();
    let start = store.snapshot(ws).unwrap();

    // the file is now a folder, and the folder is now a file
    fs::remove_file(ws.join("data")).unwrap();
    fs::create_dir(ws.join("data")).unwrap();
    fs::write(ws.join("data").join("x"), "inside").unwrap();
    fs::remove_dir_all(ws.join("notes")).unwrap();
    fs::write(ws.join("notes"), "flat").unwrap();

    store.restore(&start, ws).unwrap();

    assert_eq!(fs::read_to_string(ws.join("data")).unwrap(), "one file");
    assert_eq!(
        fs::read_to_string(ws.join("notes").join("a.txt")).unwrap(),
        "a note"
    );
}
