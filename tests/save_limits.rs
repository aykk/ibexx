//! The limits of an everyday save point: big files and files only in the
//! cloud are left out and left alone by undo, a folder of too many files gets
//! none, what is stored is compressed, and old save points are cleared.

use ibexx::agent::{Agent, Stop};
use ibexx::effects::{Effect, Policy};
use ibexx::eventlog::{Event, EventLog};
use ibexx::model::ScriptedModel;
use ibexx::snapshot::{Store, TooManyFiles, MAX_SAVED_FILES, MAX_STORED_BYTES};
use ibexx::tools::{Registry, ToolCtx};
use serde_json::json;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    (dir, path)
}

fn big(path: &Path) {
    fs::write(path, vec![b'x'; MAX_STORED_BYTES as usize + 1]).unwrap();
}

fn aged(path: &Path, days: u64) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60))
        .unwrap();
}

fn object_file(store: &Store, hash: &str, packed: bool) -> PathBuf {
    let name = if packed {
        format!("{}.z", &hash[2..])
    } else {
        hash[2..].to_string()
    };
    store.root().join("objects").join(&hash[..2]).join(name)
}

#[test]
fn a_big_file_is_left_out_named_as_such_and_left_alone_by_undo() {
    let (_dir, ws) = workspace();
    fs::write(ws.join("small.txt"), "then").unwrap();
    big(&ws.join("video.bin"));
    let store = Store::for_workspace(&ws).unwrap();
    let id = store.snapshot(&ws).unwrap();
    let manifest = store.manifest(&id).unwrap();
    assert!(manifest.files.contains_key("small.txt"));
    assert!(
        !manifest.files.contains_key("video.bin"),
        "a big file was stored"
    );
    assert!(manifest.skipped.contains("video.bin"));

    // the big file changes, another big one is made, a third shrinks below the limit
    fs::write(ws.join("small.txt"), "now").unwrap();
    big(&ws.join("made-since.bin"));
    fs::write(ws.join("video.bin"), "shrunk").unwrap();
    let diff = store.changed_since(&id, &ws).unwrap();
    assert_eq!(diff.changed, vec!["small.txt".to_string()]);
    assert!(diff.added.is_empty() && diff.removed.is_empty(), "{diff:?}");

    store.restore(&id, &ws).unwrap();
    assert_eq!(fs::read_to_string(ws.join("small.txt")).unwrap(), "then");
    assert_eq!(
        fs::read_to_string(ws.join("video.bin")).unwrap(),
        "shrunk",
        "undo touched a file the save point left out"
    );
    assert!(
        ws.join("made-since.bin").exists(),
        "undo deleted a big file nobody could have saved"
    );
}

#[test]
fn a_save_point_with_nothing_left_out_is_written_as_before() {
    let (_dir, ws) = workspace();
    fs::write(ws.join("a.txt"), "a").unwrap();
    let store = Store::for_workspace(&ws).unwrap();
    let id = store.snapshot(&ws).unwrap();
    let text =
        fs::read_to_string(store.root().join("snapshots").join(format!("{id}.json"))).unwrap();
    // the record, and so the save point's name, is the one earlier versions wrote
    assert_eq!(
        text,
        format!(
            r#"{{"files":{{"a.txt":{{"hash":"{}","size":1,"exec":false{}}}}}}}"#,
            store.manifest(&id).unwrap().files["a.txt"].hash,
            store.manifest(&id).unwrap().files["a.txt"]
                .mode
                .map(|mode| format!(r#","mode":{mode}"#))
                .unwrap_or_default()
        )
    );
}

#[test]
fn a_climb_keeps_every_file_whatever_its_size() {
    let (_dir, ws) = workspace();
    big(&ws.join("weights.bin"));
    let store = Store::for_workspace(&ws).unwrap().tracking_ignored(true);
    let id = store.snapshot(&ws).unwrap();
    let manifest = store.manifest(&id).unwrap();
    assert!(manifest.files.contains_key("weights.bin"));
    assert!(manifest.skipped.is_empty());
}

#[cfg(windows)]
#[test]
fn a_file_only_in_the_cloud_is_left_out_and_not_read() {
    let (_dir, ws) = workspace();
    fs::write(ws.join("here.txt"), "here").unwrap();
    fs::write(ws.join("cloud.txt"), "in the cloud").unwrap();
    // marked as OneDrive marks a file whose content is online only
    let marked = std::process::Command::new("attrib")
        .arg("+O")
        .arg(ws.join("cloud.txt"))
        .status()
        .unwrap();
    assert!(marked.success());
    let store = Store::for_workspace(&ws).unwrap();
    let manifest = store.manifest(&store.snapshot(&ws).unwrap()).unwrap();
    let _ = std::process::Command::new("attrib")
        .arg("-O")
        .arg(ws.join("cloud.txt"))
        .status();
    assert!(manifest.files.contains_key("here.txt"));
    assert!(manifest.skipped.contains("cloud.txt"), "{manifest:?}");
}

#[test]
fn a_folder_of_too_many_files_gets_no_save_point_and_the_work_goes_on() {
    let (_dir, ws) = workspace();
    for n in 0..=MAX_SAVED_FILES {
        let dir = ws.join(format!("d{}", n / 1000));
        if n % 1000 == 0 {
            fs::create_dir_all(&dir).unwrap();
        }
        File::create(dir.join(format!("f{n}"))).unwrap();
    }
    let store = Arc::new(Store::for_workspace(&ws).unwrap());
    let error = store.snapshot(&ws).unwrap_err();
    assert_eq!(
        error.downcast_ref::<TooManyFiles>(),
        Some(&TooManyFiles {
            found: MAX_SAVED_FILES + 1
        })
    );

    // the agent says so once and does the work without
    let model = Arc::new(
        ScriptedModel::from_json(
            &json!([
                {"tool_calls": [{"name": "write_file", "args": {"path": "notes.txt", "content": "one"}}]},
                {"tool_calls": [{"name": "write_file", "args": {"path": "notes.txt", "content": "two"}}]},
                {"text": "Done."}
            ])
            .to_string(),
        )
        .unwrap(),
    );
    let log_path = ws.join(".ibexx/sessions/test/events.jsonl");
    let log = Arc::new(EventLog::open(&log_path).unwrap());
    let agent = Agent {
        store: Some(store),
        ..Agent::new(
            model,
            Registry::builtin(),
            Policy::allowing([Effect::Read, Effect::Write]),
            log,
            ToolCtx::new(ws.clone()),
        )
    };
    let outcome = agent.run("write the notes").unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    assert_eq!(fs::read_to_string(ws.join("notes.txt")).unwrap(), "two");
    let events: Vec<Event> = EventLog::read(&log_path)
        .unwrap()
        .into_iter()
        .map(|record| record.event)
        .collect();
    let off = events
        .iter()
        .filter(|event| matches!(event, Event::SavePointsOff { .. }))
        .count();
    assert_eq!(off, 1, "said more or less than once");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Snapshot { .. })),
        "a save point was recorded for a folder too big for one"
    );
}

#[test]
fn what_shrinks_is_stored_compressed_and_comes_back_whole() {
    let (_dir, ws) = workspace();
    let text = "the same line, again and again\n".repeat(4000);
    fs::write(ws.join("long.txt"), &text).unwrap();
    // bytes that do not repeat, as a compressed or encrypted file's do not
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let noise: Vec<u8> = (0..50_000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 56) as u8
        })
        .collect();
    fs::write(ws.join("noise.bin"), &noise).unwrap();
    let store = Store::for_workspace(&ws).unwrap();
    let id = store.snapshot(&ws).unwrap();
    let manifest = store.manifest(&id).unwrap();
    let long = &manifest.files["long.txt"].hash;
    let rough = &manifest.files["noise.bin"].hash;
    assert!(
        object_file(&store, long, true).is_file(),
        "text was not compressed"
    );
    assert!(!object_file(&store, long, false).exists());
    assert!(
        object_file(&store, rough, false).is_file(),
        "what does not shrink is kept as it is"
    );
    let packed = fs::metadata(object_file(&store, long, true)).unwrap().len();
    assert!(
        packed * 10 < text.len() as u64,
        "{packed} bytes for {}",
        text.len()
    );

    fs::write(ws.join("long.txt"), "rewritten").unwrap();
    let change = store.file_change(&id, &ws, "long.txt").unwrap();
    assert_eq!(change.state, "changed");
    store.restore(&id, &ws).unwrap();
    assert_eq!(fs::read_to_string(ws.join("long.txt")).unwrap(), text);
    assert_eq!(fs::read(ws.join("noise.bin")).unwrap(), noise);
    // and a fork of the folder from it
    let fork = ws.join("..").join(format!("fork-{}", std::process::id()));
    store.materialize(&id, &fork).unwrap();
    assert_eq!(fs::read_to_string(fork.join("long.txt")).unwrap(), text);
    fs::remove_dir_all(fork).unwrap();
}

#[test]
fn old_save_points_are_cleared_the_newest_kept_and_once_a_day() {
    let (_dir, ws) = workspace();
    let store = Store::for_workspace(&ws).unwrap();
    fs::write(ws.join("a.txt"), "first ".repeat(100)).unwrap();
    let first = store.snapshot(&ws).unwrap();
    let first_hash = store.manifest(&first).unwrap().files["a.txt"].hash.clone();
    fs::write(ws.join("a.txt"), "second ".repeat(100)).unwrap();
    let second = store.snapshot(&ws).unwrap();
    let record = |id: &str| store.root().join("snapshots").join(format!("{id}.json"));
    let stored = |hash: &str| {
        object_file(&store, hash, true).exists() || object_file(&store, hash, false).exists()
    };

    // both older than the time save points are kept; the first file's content two days old
    aged(&record(&first), 40);
    aged(&record(&second), 35);
    for packed in [true, false] {
        let path = object_file(&store, &first_hash, packed);
        if path.exists() {
            aged(&path, 2);
        }
    }
    assert_eq!(store.tidy(&ws).unwrap(), 1);
    assert!(!record(&first).exists(), "an old save point was kept");
    assert!(
        record(&second).exists(),
        "the newest save point was cleared"
    );
    assert!(!stored(&first_hash), "content no save point names was kept");
    let second_hash = &store.manifest(&second).unwrap().files["a.txt"].hash;
    assert!(stored(second_hash));
    store.restore(&second, &ws).unwrap();

    // a second look the same day does nothing
    fs::write(ws.join("a.txt"), "third").unwrap();
    let third = store.snapshot(&ws).unwrap();
    aged(&record(&second), 50);
    assert_eq!(store.tidy(&ws).unwrap(), 0);
    assert!(record(&second).exists() && record(&third).exists());

    // a save point that was cleared says so when it is asked for
    let error = store.restore(&first, &ws).unwrap_err().to_string();
    assert!(error.contains("cleared after 30 days"), "{error}");
}

#[test]
fn content_stored_moments_ago_is_not_cleared_even_when_no_save_point_names_it_yet() {
    let (_dir, ws) = workspace();
    let store = Store::for_workspace(&ws).unwrap();
    fs::write(ws.join("a.txt"), "kept ".repeat(100)).unwrap();
    let id = store.snapshot(&ws).unwrap();
    let hash = store.manifest(&id).unwrap().files["a.txt"].hash.clone();
    // the save point's record is gone, as if another program had not written it yet
    fs::remove_file(store.root().join("snapshots").join(format!("{id}.json"))).unwrap();
    store.tidy(&ws).unwrap();
    assert!(
        object_file(&store, &hash, true).exists() || object_file(&store, &hash, false).exists(),
        "a file stored a moment ago was cleared"
    );
}
