//! What Ibexx writes for a folder is kept in the person's Ibexx folder, not
//! in the folder. A `.ibexx` an earlier version left in a folder is moved
//! there the first time, whole.

use ibexx::home::project_data_in;
use ibexx::snapshot::Store;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

fn places() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home) = (root.join("ws"), root.join("home"));
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();
    (dir, ws, home)
}

#[test]
fn a_folders_data_is_kept_in_the_ibexx_folder_and_none_in_the_folder() {
    let (_dir, ws, home) = places();
    let data = project_data_in(Some(&home), &ws);
    assert!(data.starts_with(&home), "{}", data.display());
    fs::write(ws.join("a.txt"), "a").unwrap();
    let store = Store::kept_in(&data, &ws).unwrap();
    store.snapshot(&ws).unwrap();
    assert!(
        !ws.join(".ibexx").exists(),
        "a store was made in the folder"
    );
    assert!(data.join("snapshots").is_dir());
    // another folder has data of its own
    let other = ws.parent().unwrap().join("other");
    fs::create_dir_all(&other).unwrap();
    assert_ne!(project_data_in(Some(&home), &other), data);
}

#[test]
fn a_store_an_earlier_version_left_in_the_folder_is_moved_whole_and_still_restores() {
    let (_dir, ws, home) = places();
    fs::write(ws.join("a.txt"), "then").unwrap();
    // as earlier versions kept it: inside the folder
    let old = Store::for_workspace(&ws).unwrap();
    let id = old.snapshot(&ws).unwrap();
    fs::create_dir_all(ws.join(".ibexx/sessions/0000000000001-1")).unwrap();
    fs::write(ws.join(".ibexx/sessions/0000000000001-1/events.jsonl"), "").unwrap();
    drop(old);

    let data = project_data_in(Some(&home), &ws);
    assert!(
        !ws.join(".ibexx").exists(),
        "the old store stayed in the folder"
    );
    assert!(data.join("sessions/0000000000001-1/events.jsonl").is_file());
    fs::write(ws.join("a.txt"), "now").unwrap();
    Store::kept_in(&data, &ws)
        .unwrap()
        .restore(&id, &ws)
        .unwrap();
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "then");
    // asked again, it is where it was put
    assert_eq!(project_data_in(Some(&home), &ws), data);
}

#[test]
fn a_store_that_arrives_after_the_folder_has_one_is_left_where_it_is() {
    let (_dir, ws, home) = places();
    let data = project_data_in(Some(&home), &ws);
    fs::create_dir_all(data.join("sessions")).unwrap();
    fs::create_dir_all(ws.join(".ibexx/sessions/9999999999999-1")).unwrap();
    assert_eq!(project_data_in(Some(&home), &ws), data);
    assert!(ws.join(".ibexx/sessions/9999999999999-1").is_dir());
    assert!(!data.join("sessions/9999999999999-1").exists());
}

#[test]
fn with_no_ibexx_folder_the_folder_keeps_its_own() {
    let (_dir, ws, _home) = places();
    assert_eq!(project_data_in(None, &ws), ws.join(".ibexx"));
}
