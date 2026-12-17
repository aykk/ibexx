use ibexx::agent::{cut_point, Agent, Stop, SYSTEM_PROMPT};
use ibexx::budget::Budget;
use ibexx::effects::{Decision, Effect, Policy};
use ibexx::eventlog::{Event, EventLog};
use ibexx::model::{
    Compaction, Completion, Found, Lookup, Message, Model, OpenAiCompat, ScriptedModel, ToolSpec,
    Usage,
};
use ibexx::snapshot::Store;
use ibexx::standing;
use ibexx::tools::{
    base64, image_kind, resolve_path, Registry, Tool, ToolCall, ToolCtx, MAX_IMAGE_BYTES,
};
use ibexx::web;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    (dir, path)
}

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn script(steps: Value) -> Arc<dyn Model> {
    Arc::new(ScriptedModel::from_json(&steps.to_string()).unwrap())
}

struct Rig {
    agent: Agent,
    log_path: PathBuf,
    store: Arc<Store>,
}

fn rig(ws: &Path, model: Arc<dyn Model>, policy: Policy, tools: Registry, budget: Budget) -> Rig {
    let store = Arc::new(Store::for_workspace(ws).unwrap());
    let log_path = ws.join(".ibexx/sessions/test/events.jsonl");
    let log = Arc::new(EventLog::open(&log_path).unwrap());
    let inbox = ws.join(".ibexx/sessions/test/inbox");
    let agent = Agent {
        budget,
        store: Some(store.clone()),
        inbox: Some(inbox),
        max_turns: 20,
        ..Agent::new(model, tools, policy, log, ToolCtx::new(ws.to_path_buf()))
    };
    Rig {
        agent,
        log_path,
        store,
    }
}

fn events(path: &Path) -> Vec<Event> {
    EventLog::read(path)
        .unwrap()
        .into_iter()
        .map(|r| r.event)
        .collect()
}

#[test]
fn the_code_map_is_in_the_brief_before_the_rules_only_with_topo() {
    let (_guard, ws) = workspace();
    write(&ws, "src/core.rs", "pub fn shared() {}\n");
    write(&ws, "src/a.rs", "pub fn a() { shared(); }\n");
    write(&ws, "AGENTS.md", "Use tabs.\n");
    let brief = |topo: bool| {
        let mut tools = Registry::builtin();
        if topo {
            ibexx::topo::register(&mut tools);
        }
        let model = script(json!([{"text": "ok"}]));
        let mut rig = rig(&ws, model, Policy::read_only(), tools, Budget::unlimited());
        rig.agent.standing = Some(ibexx::standing::load(&ws, None));
        let mut messages = Vec::new();
        rig.agent.start(&mut messages, "look around").unwrap();
        messages[0].content.clone()
    };
    let with = brief(true);
    let map_at = with.find("## Code map").expect("a map");
    assert!(map_at < with.find("Use tabs.").unwrap(), "{with}");
    // each name with the line it is on
    assert!(
        with.contains("src/core.rs (used by 1 file): shared:1\n"),
        "{with}"
    );
    let without = brief(false);
    assert!(!without.contains("## Code map"), "{without}");
    assert!(without.contains("Use tabs."));
}

#[test]
fn with_the_code_map_a_message_gets_a_note_on_what_it_names_and_search_says_where_a_name_is() {
    let (_guard, ws) = workspace();
    write(
        &ws,
        "src/store.rs",
        "pub struct SessionStore {}\npub fn open_store() {}\n",
    );
    write(
        &ws,
        "src/api.rs",
        "pub fn login() { let s: SessionStore; open_store(); }\n",
    );
    write(&ws, "src/jobs.rs", "pub fn sweep() { open_store(); }\n");
    let model = script(json!([
        {"tool_calls": [{"name": "search", "args": {"pattern": "open_store"}}]},
        {"text": "ok"},
        {"text": "again"},
        {"text": "nothing"}
    ]));
    // the map and its notes, with none of the map's own tools
    let mut rig = rig(
        &ws,
        model,
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.code_map = true;
    let mut messages = Vec::new();
    rig.agent
        .start(
            &mut messages,
            "Why does `open_store` fail when SessionStore is empty?",
        )
        .unwrap();
    assert!(
        messages[0].content.contains("## Code map"),
        "{}",
        messages[0].content
    );
    // their words as they wrote them, and the note as a message of its own after them
    assert_eq!(
        messages[1].content,
        "Why does `open_store` fail when SessionStore is empty?"
    );
    let note = &messages[2].content;
    assert!(note.starts_with(ibexx::topo::NOTE_HEAD), "{note}");
    assert!(
        note.contains("`open_store`: src/store.rs:2 (function); used in 2 files: "),
        "{note}"
    );
    assert!(
        note.contains("`SessionStore`: src/store.rs:1 (class); used in 1 file: src/api.rs")
            || note.contains("`SessionStore`: src/store.rs:1 (struct); used in 1 file: src/api.rs"),
        "{note}"
    );
    // the search for a name it knows: where it is defined ahead of the matches, and that file's matches first
    let found = messages
        .iter()
        .find(|m| m.role == ibexx::model::Role::Tool)
        .unwrap();
    assert!(
        found
            .content
            .starts_with("Code map: `open_store`: src/store.rs:2 (function); used in 2 files: "),
        "{}",
        found.content
    );
    let first_match = found
        .content
        .lines()
        .find(|line| line.contains(": ") && !line.starts_with("Code map"))
        .unwrap();
    assert!(
        first_match.starts_with("src/store.rs:2:"),
        "{}",
        found.content
    );

    // a later message that names a file: a note on that file
    let before = messages.len();
    rig.agent
        .follow_up(&mut messages, "Now look at src/jobs.rs too.")
        .unwrap();
    let note = &messages[before + 1].content;
    assert!(note.starts_with(ibexx::topo::NOTE_HEAD), "{note}");
    assert!(
        note.contains("src/jobs.rs: used by no other file; defines sweep:1"),
        "{note}"
    );
    // and one that names nothing the map holds: no note, nothing added
    let before = messages.len();
    rig.agent
        .follow_up(&mut messages, "Thanks, that is all for today.")
        .unwrap();
    assert!(
        !messages[before..]
            .iter()
            .any(|m| m.content.starts_with(ibexx::topo::NOTE_HEAD)),
        "a note on nothing"
    );
}

#[test]
fn without_the_code_map_no_note_is_added_and_a_search_is_as_it_was() {
    let (_guard, ws) = workspace();
    write(&ws, "src/zeta.rs", "pub fn only_here_once() {}\n");
    write(
        &ws,
        "src/alpha.rs",
        "pub fn caller() { only_here_once(); }\n",
    );
    let model = script(json!([
        {"tool_calls": [{"name": "search", "args": {"pattern": "only_here_once"}}]},
        {"text": "ok"}
    ]));
    let rig = rig(
        &ws,
        model,
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    rig.agent
        .start(&mut messages, "Where is `only_here_once` used?")
        .unwrap();
    assert!(!messages
        .iter()
        .any(|m| m.content.starts_with(ibexx::topo::NOTE_HEAD)));
    let found = messages
        .iter()
        .find(|m| m.role == ibexx::model::Role::Tool)
        .unwrap();
    // by path, as ever: no map was made here, so nothing is said of it
    assert!(
        found.content.starts_with("src/alpha.rs:1:"),
        "{}",
        found.content
    );
}

// ---------------------------------------------------------------- effects

#[test]
fn gate_auto_allows_reads_and_denies_the_rest_without_an_approver() {
    let policy = Policy::read_only();
    let args = json!({});
    assert_eq!(
        policy.decide("read_file", &args, Effect::Read),
        Decision::AutoAllowed
    );
    assert_eq!(
        policy.decide("write_file", &args, Effect::Write),
        Decision::Denied
    );
    assert_eq!(
        policy.decide("shell", &args, Effect::Irreversible),
        Decision::Denied
    );
}

#[test]
fn gate_asks_the_approver_only_for_effects_that_are_not_auto_allowed() {
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = asked.clone();
    let policy = Policy::allowing([Effect::Read, Effect::Write]).with_approver(Arc::new(
        move |tool, _args, effect| {
            counter.fetch_add(1, Ordering::SeqCst);
            tool == "shell" && effect == Effect::Irreversible
        },
    ));
    let args = json!({});
    assert_eq!(
        policy.decide("write_file", &args, Effect::Write),
        Decision::AutoAllowed
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert_eq!(
        policy.decide("shell", &args, Effect::Irreversible),
        Decision::Approved
    );
    assert_eq!(
        policy.decide("fetch", &args, Effect::Network),
        Decision::Denied
    );
    assert_eq!(asked.load(Ordering::SeqCst), 2);
}

#[test]
fn a_gate_the_person_changes_mid_turn_decides_the_very_next_call() {
    // the app's side panel lets the person switch "ask before a file change"
    // on while the agent works. a policy with a fixed set would go on
    // letting writes through until the next message.
    let writes_ask = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let asked = Arc::new(AtomicUsize::new(0));
    let policy = Policy::allowing([Effect::Read, Effect::Write])
        .with_live(Arc::new({
            let writes_ask = writes_ask.clone();
            move |effect| match effect {
                Effect::Read => true,
                Effect::Write => !writes_ask.load(Ordering::SeqCst),
                _ => false,
            }
        }))
        .with_approver(Arc::new({
            let asked = asked.clone();
            move |_, _, _| {
                asked.fetch_add(1, Ordering::SeqCst);
                false
            }
        }));
    let args = json!({});
    assert_eq!(
        policy.decide("write_file", &args, Effect::Write),
        Decision::AutoAllowed
    );
    writes_ask.store(true, Ordering::SeqCst);
    assert_eq!(
        policy.decide("write_file", &args, Effect::Write),
        Decision::Denied,
        "a write went through after the person asked to be asked"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // a read is never asked about, whatever the switch says
    assert_eq!(
        policy.decide("read_file", &args, Effect::Read),
        Decision::AutoAllowed
    );
    // and switched back, writes run on their own again
    writes_ask.store(false, Ordering::SeqCst);
    assert_eq!(
        policy.decide("write_file", &args, Effect::Write),
        Decision::AutoAllowed
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn effects_parse_from_text() {
    assert_eq!("Write".parse::<Effect>().unwrap(), Effect::Write);
    assert!("delete".parse::<Effect>().is_err());
    assert!(Effect::Read < Effect::Irreversible);
}

// -------------------------------------------------------------- snapshots

#[test]
fn snapshot_ids_are_content_addressed() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    write(&ws, "dir/b.txt", "beta");
    let store = Store::for_workspace(&ws).unwrap();

    let first = store.snapshot(&ws).unwrap();
    let again = store.snapshot(&ws).unwrap();
    assert_eq!(first, again, "same tree must give the same id");

    write(&ws, "a.txt", "changed");
    let second = store.snapshot(&ws).unwrap();
    assert_ne!(first, second);

    write(&ws, "a.txt", "alpha");
    assert_eq!(
        store.snapshot(&ws).unwrap(),
        first,
        "id depends only on content"
    );
}

#[test]
fn identical_trees_in_different_places_share_an_id() {
    let (_g1, one) = workspace();
    let (_g2, two) = workspace();
    for ws in [&one, &two] {
        write(ws, "src/main.rs", "fn main() {}");
        write(ws, "README.md", "hello");
    }
    let a = Store::for_workspace(&one).unwrap().snapshot(&one).unwrap();
    let b = Store::for_workspace(&two).unwrap().snapshot(&two).unwrap();
    assert_eq!(a, b);
}

#[test]
fn restore_undoes_edits_additions_and_deletions_but_leaves_ignored_files() {
    let (_guard, ws) = workspace();
    write(&ws, ".gitignore", "build/\n");
    write(&ws, "a.txt", "alpha");
    write(&ws, "dir/b.txt", "beta");
    write(&ws, "build/out.bin", "artefact");
    let store = Store::for_workspace(&ws).unwrap();
    let before = store.snapshot(&ws).unwrap();
    assert!(!store
        .manifest(&before)
        .unwrap()
        .files
        .contains_key("build/out.bin"));

    write(&ws, "a.txt", "ALPHA EDITED");
    write(&ws, "new/c.txt", "gamma");
    fs::remove_file(ws.join("dir/b.txt")).unwrap();
    write(&ws, "build/out.bin", "rebuilt");

    let diff = store.restore(&before, &ws).unwrap();
    assert_eq!(diff.changed, vec!["a.txt"]);
    assert_eq!(diff.added, vec!["dir/b.txt"]);
    assert_eq!(diff.removed, vec!["new/c.txt"]);

    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "alpha");
    assert_eq!(fs::read_to_string(ws.join("dir/b.txt")).unwrap(), "beta");
    assert!(!ws.join("new").exists(), "emptied directories are pruned");
    assert_eq!(
        fs::read_to_string(ws.join("build/out.bin")).unwrap(),
        "rebuilt"
    );
    assert_eq!(store.snapshot(&ws).unwrap(), before);
}

#[test]
fn fork_writes_an_independent_copy_and_refuses_a_non_empty_destination() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    write(&ws, "dir/b.txt", "beta");
    let store = Store::for_workspace(&ws).unwrap();
    let id = store.snapshot(&ws).unwrap();

    let (_g2, elsewhere) = workspace();
    let fork = elsewhere.join("fork");
    assert_eq!(store.materialize(&id, &fork).unwrap(), 2);
    assert_eq!(fs::read_to_string(fork.join("dir/b.txt")).unwrap(), "beta");

    write(&fork, "a.txt", "diverged");
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "alpha");
    assert!(store.materialize(&id, &fork).is_err());

    let prefix = &id[..10];
    assert_eq!(store.resolve(prefix).unwrap(), id);
}

#[cfg(unix)]
#[test]
fn snapshots_keep_the_executable_bit() {
    use std::os::unix::fs::PermissionsExt;
    let (_guard, ws) = workspace();
    write(&ws, "run.sh", "#!/bin/sh\necho hi\n");
    fs::set_permissions(ws.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    let store = Store::for_workspace(&ws).unwrap();
    let id = store.snapshot(&ws).unwrap();
    let (_g2, elsewhere) = workspace();
    let fork = elsewhere.join("fork");
    store.materialize(&id, &fork).unwrap();
    let mode = fs::metadata(fork.join("run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_ne!(mode & 0o111, 0);
}

// ------------------------------------------------------------------ tools

#[test]
fn paths_outside_the_workspace_are_refused() {
    let (_guard, ws) = workspace();
    let ctx = ToolCtx::new(ws.clone());
    assert!(resolve_path(&ctx, "../secrets").is_err());
    assert!(resolve_path(&ctx, "a/../../secrets").is_err());
    assert!(resolve_path(&ctx, "/etc/passwd").is_err());
    assert_eq!(
        resolve_path(&ctx, "a/./b/../c.txt").unwrap(),
        ws.join("a/c.txt")
    );

    let read = Registry::builtin().get("read_file").unwrap();
    assert!(read
        .run(&ctx, &json!({"path": "../../etc/passwd"}))
        .is_err());
}

#[test]
fn builtin_tools_declare_the_expected_effects() {
    let tools = Registry::builtin();
    let effect = |name: &str| tools.get(name).unwrap().effect(&json!({}));
    assert_eq!(effect("read_file"), Effect::Read);
    assert_eq!(effect("list_dir"), Effect::Read);
    assert_eq!(effect("search"), Effect::Read);
    assert_eq!(effect("write_file"), Effect::Write);
    assert_eq!(effect("edit_file"), Effect::Write);
    assert_eq!(effect("shell"), Effect::Irreversible);
}

#[test]
fn search_finds_matches_and_honours_gitignore() {
    let (_guard, ws) = workspace();
    write(&ws, ".gitignore", "vendor/\n");
    write(&ws, "src/lib.rs", "fn alpha() {}\nfn beta() {}\n");
    write(&ws, "vendor/dep.rs", "fn alpha() {}\n");
    let ctx = ToolCtx::new(ws.clone());
    let search = Registry::builtin().get("search").unwrap();
    let out = search.run(&ctx, &json!({"pattern": "fn alpha"})).unwrap();
    assert_eq!(out, "src/lib.rs:1: fn alpha() {}");
    let none = search
        .run(&ctx, &json!({"pattern": "nothing_here"}))
        .unwrap();
    assert_eq!(none, "No matches.");
}

#[test]
fn search_reports_correct_line_numbers_once_per_line_in_a_stable_order() {
    let (_guard, ws) = workspace();
    write(
        &ws,
        "b.txt",
        "cat here\nnothing\n\ncat and cat again\nno newline at the end: cat",
    );
    write(&ws, "a/deep.txt", "x\r\ny\r\n  cat indented\r\n");
    write(&ws, "bin.dat", "cat\0binary");
    let ctx = ToolCtx::new(ws.clone());
    let search = Registry::builtin().get("search").unwrap();

    let all = search.run(&ctx, &json!({"pattern": "cat"})).unwrap();
    assert_eq!(
        all,
        "a/deep.txt:3: cat indented\n\
         b.txt:1: cat here\n\
         b.txt:4: cat and cat again\n\
         b.txt:5: no newline at the end: cat"
    );

    let anchored = search.run(&ctx, &json!({"pattern": "^cat"})).unwrap();
    assert_eq!(
        anchored, "b.txt:1: cat here\nb.txt:4: cat and cat again",
        "^ anchors at each line start"
    );

    let capped = search
        .run(&ctx, &json!({"pattern": "cat", "max_results": 2}))
        .unwrap();
    assert_eq!(
        capped,
        "a/deep.txt:3: cat indented\nb.txt:1: cat here\n[showing the first 2 matches]"
    );

    let scoped = search
        .run(&ctx, &json!({"pattern": "cat", "path": "a"}))
        .unwrap();
    assert_eq!(scoped, "a/deep.txt:3: cat indented");
}

#[test]
fn search_reads_as_ripgrep_does() {
    let (_guard, ws) = workspace();
    write(&ws, "crlf.txt", "first cat\r\nsecond\r\n");
    write(&ws, "code.rs", "fn a() {\n    body();\n}\nlet x = a\nb;\n");
    // a file in UTF-16 with its byte-order mark, as Windows tools write it
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend("a needle here\n".encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(ws.join("wide.txt"), utf16).unwrap();
    let ctx = ToolCtx::new(ws.clone());
    let search = Registry::builtin().get("search").unwrap();
    let run = |pattern: &str| search.run(&ctx, &json!({ "pattern": pattern })).unwrap();

    // `$` is the end of a line that ends in \r\n too
    assert_eq!(run("cat$"), "crlf.txt:1: first cat");
    // a match keeps to one line unless the pattern asks for a line break
    assert_eq!(run(r"a\sb"), "No matches.");
    assert_eq!(run(r"\{\n\s+body"), "code.rs:1: fn a() {");
    assert_eq!(run("needle"), "wide.txt:1: a needle here");
}

#[test]
fn edit_file_requires_exactly_one_match() {
    let (_guard, ws) = workspace();
    write(&ws, "f.txt", "one two one");
    let ctx = ToolCtx::new(ws.clone());
    let edit = Registry::builtin().get("edit_file").unwrap();
    assert!(edit
        .run(&ctx, &json!({"path": "f.txt", "old": "one", "new": "1"}))
        .is_err());
    assert!(edit
        .run(&ctx, &json!({"path": "f.txt", "old": "zzz", "new": "1"}))
        .is_err());
    edit.run(&ctx, &json!({"path": "f.txt", "old": "two", "new": "2"}))
        .unwrap();
    assert_eq!(fs::read_to_string(ws.join("f.txt")).unwrap(), "one 2 one");
}

#[test]
fn edit_file_says_where_the_change_landed() {
    let (_guard, ws) = workspace();
    write(&ws, "log.txt", "- one\n- two\n- three\n- four\n- five\n");
    let ctx = ToolCtx::new(ws.clone());
    let edit = Registry::builtin().get("edit_file").unwrap();
    let run = |old: &str, new: &str| {
        edit.run(&ctx, &json!({"path": "log.txt", "old": old, "new": new}))
            .unwrap()
    };

    // the mistake this is for: quoting a line believed to be the last and
    // adding after it. the answer shows three more lines follow.
    assert_eq!(
        run("- two\n", "- two\n- new\n"),
        "Edited log.txt. The change is at line 3 of 6:\n    1  - one\n    2  - two\n    3> - new\n    4  - three\n    5  - four"
    );
    // really at the end
    let said = run("- five\n", "- five\n- last\n");
    assert!(
        said.starts_with("Edited log.txt. The change is at line 7 of 7:"),
        "{said}"
    );
    assert!(said.ends_with("    7> - last"), "{said}");
    // really at the start
    let said = run("- one", "- first\n- one");
    assert!(
        said.starts_with(
            "Edited log.txt. The change is at line 1 of 8:\n    1> - first\n    2  - one"
        ),
        "{said}"
    );
    // inside a line, over several lines, and text only taken out
    let said = run("- three", "- 3");
    assert!(
        said.contains("at line 5 of 8:") && said.contains("    5> - 3"),
        "{said}"
    );
    let said = run("- 3\n- four\n", "- c\n- d\n- e\n");
    assert!(said.contains("at lines 5 to 7 of 9:"), "{said}");
    let said = run("- c\n", "");
    assert!(
        said.contains("at line 5 of 8:") && said.contains("    5> - d"),
        "{said}"
    );
    // a long change is shown by its ends, not in full
    let long: String = (1..=40).map(|n| format!("row {n}\n")).collect();
    let said = run("- d\n", &long);
    assert!(said.contains("at lines 5 to 44 of 47:"), "{said}");
    assert!(
        said.contains("row 1") && said.contains("row 40") && !said.contains("row 20"),
        "{said}"
    );
    assert!(said.lines().count() < 20, "{said}");
}

#[test]
fn read_file_supports_offset_and_limit() {
    let (_guard, ws) = workspace();
    write(&ws, "f.txt", "l1\nl2\nl3\nl4\n");
    let ctx = ToolCtx::new(ws.clone());
    let read = Registry::builtin().get("read_file").unwrap();
    let out = read
        .run(&ctx, &json!({"path": "f.txt", "offset": 2, "limit": 2}))
        .unwrap();
    assert_eq!(out, "l2\nl3");
}

// ----------------------------------------------------------------- budget

#[test]
fn a_child_allowance_draws_from_its_parent() {
    let parent = Budget::new(Some(100), Some(3));
    let child = parent.child(None, None);
    let other = parent.child(Some(10), None);

    assert!(child.charge_tool_call().is_ok());
    assert!(other.charge_tool_call().is_ok());
    assert!(child.charge_tool_call().is_ok());
    let refused = child.charge_tool_call().unwrap_err();
    assert_eq!(refused.limit, 3, "parent limit of 3 is shared");
    assert_eq!(
        parent.tool_calls_used(),
        3,
        "a refused call is not recorded"
    );
    assert_eq!(
        child.tool_calls_used(),
        2,
        "nor is it recorded on the child"
    );

    assert!(other.charge_tokens(10).is_ok());
    let over = other.charge_tokens(1).unwrap_err();
    assert_eq!(over.what, "token");
    assert_eq!(over.limit, 10);
    assert!(child.charge_tokens(80).is_ok());
    assert!(
        child.charge_tokens(20).is_err(),
        "parent limit of 100 is shared"
    );
}

// -------------------------------------------------------------- event log

#[test]
fn the_event_log_round_trips_and_continues_numbering_after_reopen() {
    let (_guard, ws) = workspace();
    let path = ws.join("log/events.jsonl");
    let first = Event::SessionStart {
        task: "do it".into(),
        snapshot: Some("abc".into()),
        pictures: 0,
    };
    let second = Event::GateDecision {
        call_id: "c1".into(),
        tool: "shell".into(),
        effect: Effect::Irreversible,
        decision: Decision::Denied,
    };
    {
        let log = EventLog::open(&path).unwrap();
        assert_eq!(log.append(first.clone()).unwrap(), 0);
        assert_eq!(log.append(second.clone()).unwrap(), 1);
    }
    let log = EventLog::open(&path).unwrap();
    assert_eq!(
        log.append(Event::SessionEnd {
            reason: "done".into()
        })
        .unwrap(),
        2
    );

    let records = EventLog::read(&path).unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[0].event, first);
    assert_eq!(records[1].event, second);
    assert_eq!(
        records.iter().map(|r| r.seq).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );

    let raw = fs::read_to_string(&path).unwrap();
    let line: Value = serde_json::from_str(raw.lines().nth(1).unwrap()).unwrap();
    assert_eq!(line["type"], "gate_decision");
    assert_eq!(line["effect"], "irreversible");
    assert_eq!(line["decision"], "denied");
}

// ------------------------------------------------------------- agent loop

struct SlowRead {
    running: AtomicUsize,
    peak: AtomicUsize,
}

impl Tool for SlowRead {
    fn name(&self) -> &str {
        "slow_read"
    }
    fn description(&self) -> &str {
        "A read that takes a while."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {"tag": {"type": "string"}}})
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Read
    }
    fn run(&self, _ctx: &ToolCtx, args: &Value) -> anyhow::Result<String> {
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(300));
        self.running.fetch_sub(1, Ordering::SeqCst);
        Ok(format!("read {}", args["tag"].as_str().unwrap_or("?")))
    }
}

#[test]
fn consecutive_reads_run_in_parallel_and_keep_their_order() {
    let (_guard, ws) = workspace();
    let slow = Arc::new(SlowRead {
        running: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
    });
    let mut tools = Registry::builtin();
    tools.register(slow.clone());
    let model = script(json!([
        {"tool_calls": [
            {"name": "slow_read", "args": {"tag": "a"}},
            {"name": "slow_read", "args": {"tag": "b"}},
            {"name": "slow_read", "args": {"tag": "c"}}
        ]},
        {"text": "all read"}
    ]));
    let rig = rig(&ws, model, Policy::read_only(), tools, Budget::unlimited());

    let started = Instant::now();
    let outcome = rig.agent.run("read three things").unwrap();
    let elapsed = started.elapsed();

    assert_eq!(outcome.stop, Stop::Done);
    assert_eq!(outcome.text.as_deref(), Some("all read"));
    assert_eq!(
        slow.peak.load(Ordering::SeqCst),
        3,
        "all three should overlap"
    );
    assert!(
        elapsed < Duration::from_millis(750),
        "took {elapsed:?}; sequential would be 900 ms"
    );
    assert!(outcome.save_points.is_empty(), "reads need no save point");

    let outputs: Vec<(String, String)> = events(&rig.log_path)
        .into_iter()
        .filter_map(|e| match e {
            Event::ToolResult {
                call_id, output, ..
            } => Some((call_id, output)),
            _ => None,
        })
        .collect();
    let mut sorted = outputs.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        vec![
            ("call_1".to_string(), "read a".to_string()),
            ("call_2".to_string(), "read b".to_string()),
            ("call_3".to_string(), "read c".to_string()),
        ]
    );
}

/// Remembers every conversation it was shown, then answers from a script.
struct Recording {
    inner: ScriptedModel,
    seen: std::sync::Mutex<Vec<Vec<Message>>>,
}

impl Model for Recording {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        self.seen.lock().unwrap().push(messages.to_vec());
        self.inner.complete(messages, tools)
    }
}

#[test]
fn a_write_is_declined_under_a_read_only_policy_and_the_model_is_told() {
    let (_guard, ws) = workspace();
    let model = Arc::new(Recording {
        inner: ScriptedModel::from_json(
            &json!([
                {"tool_calls": [{"name": "write_file", "args": {"path": "out.txt", "content": "x"}}]},
                {"text": "I needed write access."}
            ])
            .to_string(),
        )
        .unwrap(),
        seen: Default::default(),
    });
    let rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let outcome = rig.agent.run("write a file").unwrap();

    assert_eq!(outcome.stop, Stop::Done);
    assert!(!ws.join("out.txt").exists());
    assert!(
        outcome.save_points.is_empty(),
        "nothing changed, so nothing to save"
    );

    let log = events(&rig.log_path);
    assert!(log.iter().any(|e| matches!(
        e,
        Event::GateDecision { tool, effect: Effect::Write, decision: Decision::Denied, .. } if tool == "write_file"
    )));

    let seen = model.seen.lock().unwrap();
    let last_turn = seen.last().unwrap();
    let tool_message = last_turn.last().unwrap();
    assert_eq!(tool_message.tool_call_id.as_deref(), Some("call_1"));
    assert!(
        tool_message.content.starts_with("Declined:"),
        "{}",
        tool_message.content
    );
}

#[test]
fn an_allowed_write_takes_a_save_point_first_so_it_can_be_undone() {
    let (_guard, ws) = workspace();
    write(&ws, "notes.txt", "original");
    let model = script(json!([
        {"tool_calls": [{"name": "read_file", "args": {"path": "notes.txt"}}]},
        {"tool_calls": [
            {"name": "edit_file", "args": {"path": "notes.txt", "old": "original", "new": "rewritten"}},
            {"name": "write_file", "args": {"path": "extra/new.txt", "content": "added"}}
        ]},
        {"text": "Updated the notes."}
    ]));
    let policy = Policy::allowing([Effect::Read, Effect::Write]);
    let rig = rig(&ws, model, policy, Registry::builtin(), Budget::unlimited());
    let outcome = rig.agent.run("rewrite the notes").unwrap();

    assert_eq!(outcome.stop, Stop::Done);
    assert_eq!(
        fs::read_to_string(ws.join("notes.txt")).unwrap(),
        "rewritten"
    );
    assert_eq!(
        fs::read_to_string(ws.join("extra/new.txt")).unwrap(),
        "added"
    );
    assert_eq!(
        outcome.save_points.len(),
        1,
        "one save point per changing turn"
    );
    assert_eq!(outcome.start_point.as_ref(), Some(&outcome.save_points[0]));

    let diff = rig.store.restore(&outcome.save_points[0], &ws).unwrap();
    assert_eq!(diff.len(), 2);
    assert_eq!(
        fs::read_to_string(ws.join("notes.txt")).unwrap(),
        "original"
    );
    assert!(!ws.join("extra").exists());
}

#[test]
fn shell_needs_approval_even_when_writes_are_allowed() {
    let (_guard, ws) = workspace();
    let steps = json!([
        {"tool_calls": [{"name": "shell", "args": {"command": "echo hi > made.txt && cat made.txt"}}]},
        {"text": "ran it"}
    ]);
    let allow_writes = Policy::allowing([Effect::Read, Effect::Write]);

    let denied = rig(
        &ws,
        script(steps.clone()),
        allow_writes.clone(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    denied.agent.run("run a command").unwrap();
    assert!(!ws.join("made.txt").exists());

    let (_g2, ws2) = workspace();
    let approved = rig(
        &ws2,
        script(steps),
        allow_writes.with_approver(Arc::new(|_, _, effect| effect == Effect::Irreversible)),
        Registry::builtin(),
        Budget::unlimited(),
    );
    approved.agent.run("run a command").unwrap();
    assert_eq!(fs::read_to_string(ws2.join("made.txt")).unwrap(), "hi\n");
    let log = events(&approved.log_path);
    assert!(log.iter().any(|e| matches!(
        e,
        Event::GateDecision {
            decision: Decision::Approved,
            effect: Effect::Irreversible,
            ..
        }
    )));
    assert!(log.iter().any(|e| matches!(
        e,
        Event::ToolResult { ok: true, output, .. } if output == "hi\n"
    )));
}

#[test]
fn a_command_that_leaves_the_project_folder_is_asked_about_though_the_shell_runs_unasked() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "in the project\n");
    let steps = json!([
        {"tool_calls": [{"name": "shell", "args": {"command": "cat a.txt"}}]},
        {"tool_calls": [{"name": "shell", "args": {"command": "ls ~/.ssh 2>/dev/null; echo looked"}}]},
        {"text": "Done."}
    ]);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    // everything runs without asking, as with the gate's switches all on
    let policy = Policy::allowing([
        Effect::Read,
        Effect::Write,
        Effect::Network,
        Effect::Irreversible,
    ])
    .with_approver(Arc::new(move |_tool, args, _effect| {
        seen.lock()
            .unwrap()
            .push(args["command"].as_str().unwrap_or_default().to_string());
        false
    }));
    let rig = rig(
        &ws,
        script(steps),
        policy,
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.run("look around").unwrap();
    // the command in the project ran with nobody asked. the one that names
    // the person's home folder was asked about, and did not run
    assert_eq!(
        *asked.lock().unwrap(),
        ["ls ~/.ssh 2>/dev/null; echo looked"]
    );
    let log = events(&rig.log_path);
    assert!(log.iter().any(|e| matches!(
        e,
        Event::ToolResult { ok: true, output, .. } if output == "in the project\n"
    )));
    assert!(!log.iter().any(|e| matches!(
        e,
        Event::ToolResult { output, .. } if output.contains("looked")
    )));
    assert!(log.iter().any(|e| matches!(
        e,
        Event::GateDecision {
            decision: Decision::Denied,
            ..
        }
    )));
}

#[test]
fn the_tool_call_allowance_stops_a_runaway_turn() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "a");
    let model = script(json!([
        {"tool_calls": [
            {"name": "read_file", "args": {"path": "a.txt"}},
            {"name": "read_file", "args": {"path": "a.txt"}},
            {"name": "read_file", "args": {"path": "a.txt"}},
            {"name": "read_file", "args": {"path": "a.txt"}}
        ]},
        {"text": "should not get here"}
    ]));
    let budget = Budget::new(None, Some(2));
    let rig = rig(&ws, model, Policy::read_only(), Registry::builtin(), budget);
    let outcome = rig.agent.run("read a lot").unwrap();

    assert!(
        matches!(outcome.stop, Stop::Budget(_)),
        "{:?}",
        outcome.stop
    );
    assert_eq!(outcome.turns, 1);
    let log = events(&rig.log_path);
    let ran = log
        .iter()
        .filter(|e| matches!(e, Event::ToolResult { ok: true, .. }))
        .count();
    assert_eq!(ran, 2, "only the calls inside the allowance run");
    assert!(log
        .iter()
        .any(|e| matches!(e, Event::BudgetExceeded { .. })));
    assert!(
        matches!(log.last(), Some(Event::SessionEnd { reason }) if reason.starts_with("budget"))
    );
}

#[test]
fn the_token_allowance_stops_the_session() {
    let (_guard, ws) = workspace();
    let model = script(json!([
        {"tool_calls": [{"name": "list_dir", "args": {}}], "usage": {"input_tokens": 600, "output_tokens": 50}},
        {"tool_calls": [{"name": "list_dir", "args": {}}], "usage": {"input_tokens": 700, "output_tokens": 50}},
        {"text": "should not get here"}
    ]));
    let budget = Budget::new(Some(1000), None);
    let rig = rig(
        &ws,
        model,
        Policy::read_only(),
        Registry::builtin(),
        budget.clone(),
    );
    let outcome = rig.agent.run("look around").unwrap();
    assert!(matches!(outcome.stop, Stop::Budget(_)));
    assert_eq!(outcome.turns, 2);
    assert_eq!(budget.tokens_used(), 1400);
    assert_eq!(
        budget.tool_calls_used(),
        1,
        "the second turn's call never ran"
    );
}

#[test]
fn an_unknown_tool_is_reported_to_the_model_instead_of_crashing() {
    let (_guard, ws) = workspace();
    let model = script(json!([
        {"tool_calls": [{"name": "teleport", "args": {}}]},
        {"text": "ok"}
    ]));
    let rig = rig(
        &ws,
        model,
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let outcome = rig.agent.run("try something odd").unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    assert!(events(&rig.log_path).iter().any(|e| matches!(
        e,
        Event::ToolResult { ok: false, output, .. } if output == "Unknown tool `teleport`."
    )));
}

#[test]
fn a_note_in_the_inbox_reaches_the_model_and_the_inbox_is_cleared() {
    let (_guard, ws) = workspace();
    let model = Arc::new(Recording {
        inner: ScriptedModel::from_json(&json!([{"text": "noted"}]).to_string()).unwrap(),
        seen: Default::default(),
    });
    let rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let inbox = ws.join(".ibexx/sessions/test/inbox");
    fs::write(&inbox, "Only touch the docs folder.\n").unwrap();

    rig.agent.run("tidy up").unwrap();

    assert_eq!(fs::read_to_string(&inbox).unwrap(), "");
    let seen = model.seen.lock().unwrap();
    assert_eq!(
        seen[0].last().unwrap().content,
        "Only touch the docs folder."
    );
    assert!(events(&rig.log_path).iter().any(|e| matches!(
        e,
        Event::UserMessage { text, .. } if text == "Only touch the docs folder."
    )));
}

#[test]
fn the_turn_limit_stops_a_model_that_never_finishes() {
    let (_guard, ws) = workspace();
    let steps: Vec<Value> = (0..10)
        .map(|_| json!({"tool_calls": [{"name": "list_dir", "args": {}}]}))
        .collect();
    let mut rig = rig(
        &ws,
        script(Value::Array(steps)),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.max_turns = 3;
    let outcome = rig.agent.run("loop forever").unwrap();
    assert_eq!(outcome.stop, Stop::MaxTurns);
    assert_eq!(outcome.turns, 3);
}

// ---------------------------------------------------------- model adapter

fn stub_server(response_body: String) -> (String, mpsc::Receiver<(String, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut headers = String::new();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(value) = lower.strip_prefix("content-length:") {
                content_length = value.trim().parse().unwrap();
            }
            headers.push_str(&lower);
        }
        let mut body = vec![0u8; content_length];
        reader.read_exact(&mut body).unwrap();
        tx.send((headers, String::from_utf8(body).unwrap()))
            .unwrap();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            response_body.len(),
            response_body
        );
        stream.write_all(response.as_bytes()).unwrap();
        stream.flush().unwrap();
    });
    (format!("http://{addr}/v1"), rx)
}

/// Answers one request per reply, in order, with no wait asked for between
/// tries. Hands back how many requests came.
fn stub_replies(replies: Vec<(u16, String)>) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = asked.clone();
    thread::spawn(move || {
        for (status, body) in replies {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut sent = vec![0u8; length];
            reader.read_exact(&mut sent).unwrap();
            counted.fetch_add(1, Ordering::SeqCst);
            let response = format!(
                "HTTP/1.1 {status} Stub\r\ncontent-type: application/json\r\nretry-after: 0\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
    });
    (format!("http://{addr}/v1"), asked)
}

#[test]
fn a_busy_openai_style_endpoint_is_asked_again_and_a_spent_one_is_not() {
    let done =
        json!({"choices": [{"message": {"role": "assistant", "content": "hi"}}]}).to_string();
    let messages = [Message::user("hello")];
    // busy, then rate-limited, then the answer: as Gemini can be
    let (url, asked) = stub_replies(vec![
        (503, "busy".into()),
        (429, r#"{"error": {"code": "rate_limit_exceeded"}}"#.into()),
        (200, done.clone()),
    ]);
    let completion = OpenAiCompat::new(url, "m", None)
        .complete(&messages, &[])
        .unwrap();
    assert_eq!(completion.text.as_deref(), Some("hi"));
    assert_eq!(asked.load(Ordering::SeqCst), 3);

    // out of credit, and a bad request: asking again changes nothing
    for (status, body) in [
        (429, r#"{"error": {"code": "insufficient_quota"}}"#),
        (400, "bad"),
    ] {
        let (url, asked) = stub_replies(vec![(status, body.into()), (200, done.clone())]);
        let error = OpenAiCompat::new(url, "m", None)
            .complete(&messages, &[])
            .unwrap_err();
        assert!(
            error.to_string().contains(&format!("HTTP {status}")),
            "{error}"
        );
        assert_eq!(
            asked.load(Ordering::SeqCst),
            1,
            "HTTP {status} was asked again"
        );
    }
}

#[test]
fn the_chat_completions_adapter_sends_and_parses_the_expected_shapes() {
    let reply = json!({
        "choices": [{"message": {
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call_abc",
                "type": "function",
                "function": {"name": "read_file", "arguments": "{\"path\":\"src/lib.rs\"}"}
            }]
        }}],
        "usage": {"prompt_tokens": 321, "completion_tokens": 12}
    });
    let (base_url, received) = stub_server(reply.to_string());
    let model = OpenAiCompat::new(
        format!("{base_url}/"),
        "test-model",
        Some("secret-key".into()),
    );

    let earlier_call = ToolCall {
        id: "call_0".into(),
        name: "list_dir".into(),
        args: json!({"path": "."}),
    };
    let messages = vec![
        Message::system("be brief"),
        Message::user("look around"),
        Message::assistant(None, vec![earlier_call]),
        Message::tool("call_0", "src/"),
    ];
    let tools = vec![ToolSpec {
        name: "read_file".into(),
        description: "Read a file.".into(),
        schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
    }];

    let completion = model.complete(&messages, &tools).unwrap();
    assert_eq!(completion.text, None);
    assert_eq!(completion.tool_calls.len(), 1);
    assert_eq!(completion.tool_calls[0].id, "call_abc");
    assert_eq!(completion.tool_calls[0].name, "read_file");
    assert_eq!(completion.tool_calls[0].args, json!({"path": "src/lib.rs"}));
    assert_eq!(completion.usage.input_tokens, 321);
    assert_eq!(completion.usage.output_tokens, 12);

    let (headers, body) = received.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        headers.contains("authorization: bearer secret-key"),
        "{headers}"
    );
    let sent: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(sent["model"], "test-model");
    assert_eq!(
        sent["messages"][0],
        json!({"role": "system", "content": "be brief"})
    );
    assert_eq!(sent["messages"][2]["role"], "assistant");
    assert_eq!(sent["messages"][2]["content"], Value::Null);
    assert_eq!(sent["messages"][2]["tool_calls"][0]["type"], "function");
    assert_eq!(
        sent["messages"][2]["tool_calls"][0]["function"]["name"],
        "list_dir"
    );
    assert_eq!(
        sent["messages"][2]["tool_calls"][0]["function"]["arguments"], "{\"path\":\".\"}",
        "arguments travel as a JSON string"
    );
    assert_eq!(
        sent["messages"][3],
        json!({"role": "tool", "tool_call_id": "call_0", "content": "src/"})
    );
    assert_eq!(sent["tools"][0]["type"], "function");
    assert_eq!(sent["tools"][0]["function"]["name"], "read_file");
    assert_eq!(sent["tools"][0]["function"]["parameters"]["type"], "object");
}

#[test]
fn what_a_server_put_beside_its_tool_calls_goes_back_to_it_unchanged() {
    // Gemini signs its reasoning beside a call, and refuses the next request
    // when the signature is missing
    let body = json!({"choices": [{"message": {
        "role": "assistant",
        "content": null,
        "tool_calls": [
            {"id": "c1", "type": "function",
             "function": {"name": "read_file", "arguments": "{\"path\":\"a.txt\"}"},
             "extra_content": {"google": {"thought_signature": "SIG-1"}}},
            {"type": "function",
             "function": {"name": "list_dir", "arguments": "{}"}}
        ]
    }}]});
    let completion = OpenAiCompat::parse_response(&body).unwrap();
    let messages = vec![
        Message::user("look"),
        Message::reply(&completion),
        Message::tool("c1", "text"),
        Message::tool("call_1", "a.txt"),
    ];
    let sent = OpenAiCompat::new("http://unused/v1", "m", None).request_body(&messages, &[]);
    let calls = &sent["messages"][1]["tool_calls"];
    assert_eq!(
        calls[0]["extra_content"]["google"]["thought_signature"],
        "SIG-1"
    );
    assert_eq!(calls[0]["function"]["arguments"], "{\"path\":\"a.txt\"}");
    // a call the server sent no id for gets the one its result names
    assert_eq!(calls[1]["id"], "call_1");
    assert_eq!(sent["messages"][3]["tool_call_id"], "call_1");
}

#[test]
fn a_plain_text_reply_parses_without_tool_calls() {
    let body = json!({"choices": [{"message": {"role": "assistant", "content": "All done."}}]});
    let completion = OpenAiCompat::parse_response(&body).unwrap();
    assert_eq!(completion.text.as_deref(), Some("All done."));
    assert!(completion.tool_calls.is_empty());
    assert_eq!(completion.usage.total(), 0);
    assert!(OpenAiCompat::parse_response(&json!({"error": "nope"})).is_err());
}

// ---------------------------------------------------------------- the plan

#[test]
fn the_plan_tool_takes_a_whole_plan_and_sends_nothing_back_into_the_conversation() {
    let (_guard, ws) = workspace();
    let ctx = ToolCtx::new(ws.clone());
    let set_plan = Registry::builtin().get("set_plan").unwrap();
    // a note for the person: it needs no approval and runs beside other reads
    assert_eq!(set_plan.effect(&json!({})), Effect::Read);

    let plan = json!({
        "goal": "Fix the login bug",
        "steps": [
            {"text": "Read the auth code", "state": "done"},
            {"text": "Patch session expiry", "state": "doing", "decided": "patch, not rewrite: the bug is one comparison"},
            {"text": "Add a test", "state": "todo"}
        ]
    });
    // the answer is a word of receipt, so keeping the plan current costs little
    assert_eq!(set_plan.run(&ctx, &plan).unwrap(), "Shown.");

    let bad = |plan: Value| set_plan.run(&ctx, &plan).is_err();
    assert!(bad(json!({"goal": "", "steps": []})));
    assert!(bad(json!({"goal": "x"})));
    assert!(bad(
        json!({"goal": "x", "steps": [{"text": "", "state": "todo"}]})
    ));
    assert!(bad(
        json!({"goal": "x", "steps": [{"text": "a", "state": "soon"}]})
    ));
    let long: Vec<Value> = (0..31)
        .map(|n| json!({"text": format!("step {n}"), "state": "todo"}))
        .collect();
    assert!(bad(json!({"goal": "x", "steps": long})));
}

#[test]
fn a_plan_sent_with_other_reads_does_not_cost_a_turn_of_its_own() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha\n");
    let steps = json!([
        {"tool_calls": [
            {"name": "set_plan", "args": {"goal": "Report on a.txt", "steps": [{"text": "Read a.txt", "state": "doing"}]}},
            {"name": "read_file", "args": {"path": "a.txt"}}
        ]},
        {"text": "It says alpha."}
    ]);
    let rig = rig(
        &ws,
        script(steps),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let outcome = rig.agent.run("What does a.txt say?").unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    assert_eq!(outcome.turns, 2);
    // the plan is in the log for a screen to read, with every call that was made
    let logged = EventLog::read(&rig.log_path).unwrap();
    assert!(logged.iter().any(|r| matches!(
        &r.event,
        Event::ModelResponse { tool_calls, .. }
            if tool_calls.iter().any(|c| c.name == "set_plan" && c.args["goal"] == "Report on a.txt")
    )));
    assert!(logged.iter().any(
        |r| matches!(&r.event, Event::ToolResult { tool, ok, output, .. } if tool == "set_plan" && *ok && output == "Shown.")
    ));
}

#[test]
fn closing_words_that_carry_the_final_plan_end_the_turn_without_another_request() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    let all_done =
        json!({"goal": "Report on a.txt", "steps": [{"text": "Read a.txt", "state": "done"}]});
    let steps = json!([
        {"tool_calls": [
            {"name": "set_plan", "args": {"goal": "Report on a.txt", "steps": [{"text": "Read a.txt", "state": "doing"}]}},
            {"name": "read_file", "args": {"path": "a.txt"}}
        ]},
        {"text": "It says alpha.", "tool_calls": [{"name": "set_plan", "args": all_done}]},
        // asked for only by the next message from the person
        {"text": "Still alpha."}
    ]);
    let rig = rig(
        &ws,
        script(steps),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    let outcome = rig
        .agent
        .start(&mut messages, "What does a.txt say?")
        .unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    assert_eq!(
        outcome.turns, 2,
        "the plan was not answered with a third request"
    );
    assert_eq!(outcome.text.as_deref(), Some("It says alpha."));
    // the plan was taken, so a screen has the final state
    let logged = EventLog::read(&rig.log_path).unwrap();
    let shown = logged
        .iter()
        .filter(
            |r| matches!(&r.event, Event::ToolResult { tool, ok: true, .. } if tool == "set_plan"),
        )
        .count();
    assert_eq!(shown, 2);

    // and the conversation goes on from there as from any other reply
    let next = rig.agent.follow_up(&mut messages, "Sure?").unwrap();
    assert_eq!(next.text.as_deref(), Some("Still alpha."));
    assert_eq!(next.turns, 1);
}

#[test]
fn a_plan_with_a_step_still_open_does_not_end_the_turn() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    let open = json!({"goal": "Report on a.txt", "steps": [
        {"text": "Read a.txt", "state": "done"},
        {"text": "Say what it holds", "state": "doing"}
    ]});
    let steps = json!([
        // words and a plan alone, but work is left: the agent means to go on
        {"text": "Starting.", "tool_calls": [{"name": "set_plan", "args": open}]},
        {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}]},
        {"text": "It says alpha."}
    ]);
    let going_on = rig(
        &ws,
        script(steps),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let outcome = going_on.agent.run("What does a.txt say?").unwrap();
    assert_eq!(outcome.turns, 3);
    assert_eq!(outcome.text.as_deref(), Some("It says alpha."));

    // a plan with every step done but no words is not a closing reply either
    let (_guard, ws) = workspace();
    let done = json!({"goal": "Nothing", "steps": [{"text": "Wait", "state": "done"}]});
    let steps = json!([
        {"tool_calls": [{"name": "set_plan", "args": done}]},
        {"text": "Done."}
    ]);
    let wordless = rig(
        &ws,
        script(steps),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let outcome = wordless.agent.run("Wait.").unwrap();
    assert_eq!(outcome.turns, 2);
    assert_eq!(outcome.text.as_deref(), Some("Done."));
}

#[test]
fn the_agent_is_told_when_its_plan_has_fallen_behind_the_work() {
    let reads = |n: usize| -> Vec<Value> {
        (0..n)
            .map(|_| json!({"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}]}))
            .collect()
    };
    let told = |messages: &[Message]| -> Vec<usize> {
        messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.tool_call_id.is_some() && m.content.contains("behind the work"))
            .map(|(n, _)| n)
            .collect()
    };
    let run = |first: Value, n: usize| -> Vec<Message> {
        let (_guard, ws) = workspace();
        write(&ws, "a.txt", "alpha");
        let mut steps = vec![first];
        steps.extend(reads(n));
        steps.push(json!({"text": "Done."}));
        let rig = rig(
            &ws,
            script(Value::Array(steps)),
            Policy::read_only(),
            Registry::builtin(),
            Budget::unlimited(),
        );
        let mut messages = Vec::new();
        rig.agent.start(&mut messages, "Go.").unwrap();
        messages
    };
    let plan = |state: &str| {
        json!({"tool_calls": [
            {"name": "set_plan", "args": {"goal": "Read it many times", "steps": [{"text": "Read", "state": state}]}},
            {"name": "read_file", "args": {"path": "a.txt"}}
        ]})
    };

    // a plan with a step open, then thirteen calls with no word on it: told
    // after the fifth, and again five later, not every time
    let messages = run(plan("doing"), 13);
    let at = told(&messages);
    assert_eq!(at.len(), 2, "{at:?}");
    assert!(messages[at[0]].content.contains("5 steps ago"));
    // the reminder rides on the tool's answer, which is still there in full
    assert!(messages[at[0]].content.starts_with("alpha"));

    // four calls are not yet behind
    assert!(told(&run(plan("doing"), 4)).is_empty());
    // a plan with nothing open cannot be behind
    assert!(told(&run(plan("done"), 13)).is_empty());
    // and with no plan there is nothing to keep up
    assert!(told(&run(
        json!({"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}]}),
        13
    ))
    .is_empty());
}

// ------------------------------------------------- long conversations

/// A scripted model that can also summarise, and keeps what it was asked.
struct Summarising {
    inner: ScriptedModel,
    summary: Option<&'static str>,
    /// how many messages each request for a summary was given
    asked: Mutex<Vec<usize>>,
    /// what the latest turn was sent
    last_seen: Mutex<Vec<Message>>,
}

impl Model for Summarising {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        *self.last_seen.lock().unwrap() = messages.to_vec();
        self.inner.complete(messages, tools)
    }

    fn compact(
        &self,
        older: &[Message],
        _tools: &[ToolSpec],
        instructions: &str,
    ) -> anyhow::Result<Option<Compaction>> {
        assert!(
            instructions.contains("word for word") && instructions.contains("overrides"),
            "the summary is told to quote the person's rules and to yield to what comes later"
        );
        self.asked.lock().unwrap().push(older.len());
        // asked either way, and paid for either way
        Ok(Some(Compaction {
            message: self
                .summary
                .map(|text| Message::assistant(Some(text.to_string()), Vec::new())),
            usage: Usage {
                input_tokens: 40,
                output_tokens: 10,
                ..Usage::default()
            },
        }))
    }
}

/// `reads` turns that each read a file and report a large prompt, then a closing reply.
fn long_script(reads: usize, summary: Option<&'static str>) -> Arc<Summarising> {
    let big = json!({"input_tokens": 1000, "output_tokens": 0});
    let mut steps: Vec<Value> = (0..reads)
        .map(|_| json!({"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}], "usage": big}))
        .collect();
    steps.push(json!({"text": "Done.", "usage": big}));
    Arc::new(Summarising {
        inner: ScriptedModel::from_json(&Value::Array(steps).to_string()).unwrap(),
        summary,
        asked: Mutex::default(),
        last_seen: Mutex::default(),
    })
}

#[test]
fn a_long_conversation_is_shortened_and_the_latest_turns_stay_word_for_word() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    let model = long_script(8, Some("SUMMARY"));
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.shorten_at = Some(500);
    let mut messages = Vec::new();
    let outcome = rig
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    assert_eq!(outcome.text.as_deref(), Some("Done."));

    // asked once, when there was enough behind the six latest replies to be
    // worth it: the system prompt, the task and two turns with their results
    assert_eq!(*model.asked.lock().unwrap(), [6]);
    let logged = EventLog::read(&rig.log_path).unwrap();
    let shortened: Vec<_> = logged
        .iter()
        .filter_map(|r| match &r.event {
            Event::Compacted {
                summarized,
                kept,
                usage,
            } => Some((*summarized, *kept, usage.total())),
            _ => None,
        })
        .collect();
    assert_eq!(shortened, [(5, 12, 50)]);

    // the summary stands where the older turns were, right after the system prompt
    assert_eq!(messages.len(), 15);
    assert_eq!(messages[1].content, "SUMMARY");
    // and the six latest replies follow it untouched, each with its result
    for pair in messages[2..14].chunks(2) {
        assert_eq!(pair[0].tool_calls.len(), 1);
        assert_eq!(
            pair[1].tool_call_id.as_ref(),
            Some(&pair[0].tool_calls[0].id)
        );
        assert_eq!(pair[1].content, "alpha");
    }
    // the next request the model got was already the short one
    let seen = model.last_seen.lock().unwrap();
    assert_eq!(seen.len(), 14);
    assert_eq!(seen[1].content, "SUMMARY");
}

#[test]
fn a_provider_with_no_summary_leaves_the_conversation_whole_and_is_not_asked_every_turn() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    let model = long_script(12, None);
    let mut silent = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    silent.agent.shorten_at = Some(500);
    let mut messages = Vec::new();
    let outcome = silent
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    // nothing was lost: the task, twelve turns with their results, the closing reply
    assert_eq!(messages.len(), 2 + 24 + 1);
    // one attempt, then not again until the conversation has grown by a fifth
    assert_eq!(model.asked.lock().unwrap().len(), 1);
    // the attempt was paid for, so it is in the log and counted against the
    // allowance, though no turn was put into a summary
    let logged = EventLog::read(&silent.log_path).unwrap();
    let attempts: Vec<u64> = logged
        .iter()
        .filter_map(|r| match &r.event {
            Event::Compacted {
                summarized: 0,
                usage,
                ..
            } => Some(usage.total()),
            _ => None,
        })
        .collect();
    assert_eq!(attempts, vec![50]);
    let replies: u64 = logged
        .iter()
        .filter_map(|r| match &r.event {
            Event::ModelResponse { usage, .. } => Some(usage.total()),
            _ => None,
        })
        .sum();
    assert_eq!(silent.agent.budget.tokens_used(), replies + 50);

    // and with shortening off nobody is asked at all
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    let model = long_script(12, Some("SUMMARY"));
    let whole = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    whole
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    assert!(model.asked.lock().unwrap().is_empty());
    assert_eq!(messages.len(), 27);
}

#[test]
fn the_cut_never_parts_a_call_from_its_result_and_always_falls_before_a_reply() {
    let call = |id: &str| {
        Message::assistant(
            None,
            vec![ToolCall {
                id: id.into(),
                name: "read_file".into(),
                args: json!({"path": "a.txt"}),
            }],
        )
    };
    let said = |text: &str| Message::assistant(Some(text.into()), Vec::new());
    let messages = vec![
        Message::system("system"),
        Message::user("first job"),
        call("c1"),
        Message::tool("c1", "alpha"),
        call("c2"),
        Message::tool("c2", "alpha"),
        said("done with the first"),
        Message::user("second job"),
        call("c3"),
        Message::tool("c3", "alpha"),
        said("done with the second"),
    ];
    // keeping two replies: the cut falls before the second job's first reply
    assert_eq!(cut_point(&messages, 2), Some(8));
    // keeping three: before the closing reply of the first job, after a result
    assert_eq!(cut_point(&messages, 3), Some(6));
    // keeping four would leave a turn or two to summarise, which saves nothing
    assert_eq!(cut_point(&messages, 4), None);
    // and with fewer replies than are to be kept there is nothing to cut
    assert_eq!(cut_point(&messages, 5), None);
    assert_eq!(cut_point(&messages, 9), None);
    for keep in 1..6 {
        if let Some(cut) = cut_point(&messages, keep) {
            assert!(messages[cut].tool_call_id.is_none());
            assert!(messages[cut].tool_calls.len() + messages[cut].content.len() > 0);
            assert!(
                messages[cut - 1].tool_calls.is_empty(),
                "no call is left open before the cut"
            );
        }
    }

    // right after an earlier summary there is nothing new to summarise
    let after = vec![
        Message::system("system"),
        said("SUMMARY"),
        call("c1"),
        Message::tool("c1", "alpha"),
        call("c2"),
        Message::tool("c2", "alpha"),
    ];
    assert_eq!(cut_point(&after, 2), None);
}

#[test]
fn after_a_summary_the_next_one_waits_until_the_conversation_has_grown_by_half() {
    // the model here reports the same large prompt at every turn, as when
    // the turns kept after a summary are themselves over the limit. without
    // the wait a summary would be asked for again every other turn.
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    let model = long_script(30, Some("SUMMARY"));
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.max_turns = 40;
    rig.agent.shorten_at = Some(500);
    let mut messages = Vec::new();
    let outcome = rig
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    assert_eq!(
        model.asked.lock().unwrap().len(),
        1,
        "one summary, not one every other turn"
    );
    // everything since that summary is still there word for word
    assert_eq!(messages.len(), 1 + 1 + (30 - 2) * 2 + 1);
}

// ------------------------------------------------------------- pictures

/// A real picture: one grey pixel as a PNG file.
const PIXEL_PNG: [u8; 69] = [
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0, 3, 1,
    1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
const PIXEL_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

#[test]
fn bytes_become_base64_and_a_picture_is_known_by_how_it_begins() {
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foo"), "Zm9v");
    assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    assert_eq!(base64(&PIXEL_PNG), PIXEL_PNG_BASE64);

    assert_eq!(image_kind(&PIXEL_PNG), Some("image/png"));
    assert_eq!(
        image_kind(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 16]),
        Some("image/jpeg")
    );
    assert_eq!(image_kind(b"GIF89a..."), Some("image/gif"));
    assert_eq!(
        image_kind(b"RIFF\x10\x00\x00\x00WEBPVP8 "),
        Some("image/webp")
    );
    // a wave file is RIFF too, and text is text whatever it is called
    assert_eq!(image_kind(b"RIFF\x10\x00\x00\x00WAVEfmt "), None);
    assert_eq!(image_kind(b"total = a - b"), None);
    assert_eq!(image_kind(b""), None);
}

#[test]
fn reading_a_picture_hands_it_over_as_a_picture_and_text_stays_text() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("shot.png"), PIXEL_PNG).unwrap();
    write(&ws, "notes.png", "this is text with a picture's name\n");
    let ctx = ToolCtx::new(ws.clone());
    let read = Registry::builtin().get("read_file").unwrap();

    let shown = read.run_full(&ctx, &json!({"path": "shot.png"})).unwrap();
    let said = shown.text;
    let image = shown.image.expect("the picture itself");
    assert_eq!(image.media_type, "image/png");
    assert_eq!(image.data, PIXEL_PNG_BASE64);
    assert!(
        said.contains("shot.png is a picture (image/png, 1 KB)"),
        "{said}"
    );
    // asked for words only, the same call gives the words
    assert_eq!(read.run(&ctx, &json!({"path": "shot.png"})).unwrap(), said);

    // the name does not make a picture: this one is read as the text it is
    let plain = read.run_full(&ctx, &json!({"path": "notes.png"})).unwrap();
    assert!(plain.image.is_none());
    assert_eq!(plain.text, "this is text with a picture's name\n");

    // a picture too large for a model is refused with the reason
    let mut huge = PIXEL_PNG.to_vec();
    huge.resize(MAX_IMAGE_BYTES + 1, 0);
    fs::write(ws.join("huge.png"), huge).unwrap();
    let error = read
        .run_full(&ctx, &json!({"path": "huge.png"}))
        .unwrap_err();
    assert!(format!("{error:#}").contains("at most 7 MB"), "{error:#}");
}

#[test]
fn a_picture_the_agent_reads_goes_into_the_conversation_and_not_into_the_log() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("shot.png"), PIXEL_PNG).unwrap();
    let steps = json!([
        {"tool_calls": [{"name": "read_file", "args": {"path": "shot.png"}}]},
        {"text": "One grey pixel."}
    ]);
    let rig = rig(
        &ws,
        script(steps),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    let outcome = rig
        .agent
        .start(&mut messages, "What is in shot.png?")
        .unwrap();
    assert_eq!(outcome.text.as_deref(), Some("One grey pixel."));

    // the picture rides beside the tool's words, in the form a model takes it
    let answer = messages.iter().find(|m| m.tool_call_id.is_some()).unwrap();
    assert!(answer.content.contains("shot.png is a picture"));
    assert_eq!(
        answer.raw,
        Some(json!([
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": PIXEL_PNG_BASE64}}
        ]))
    );
    // the log has the words. a picture's bytes would bury everything else in it.
    let logged = fs::read_to_string(&rig.log_path).unwrap();
    assert!(logged.contains("shot.png is a picture"));
    assert!(!logged.contains(PIXEL_PNG_BASE64));
}

/// A model whose API refuses a request with a picture in it, as the real one
/// refuses a picture it cannot read, and otherwise follows its script.
struct NoPictures {
    inner: ScriptedModel,
    /// the error the API answers a pictured request with
    refusal: &'static str,
    /// whether each request carried a picture, and the tool's words in it
    asked: Mutex<Vec<(bool, String)>>,
}

impl Model for NoPictures {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        let answers: Vec<&Message> = messages
            .iter()
            .filter(|m| m.tool_call_id.is_some())
            .collect();
        let pictured = answers.iter().any(|m| m.raw.is_some());
        let said = answers
            .last()
            .map(|m| m.content.clone())
            .unwrap_or_default();
        self.asked.lock().unwrap().push((pictured, said));
        if pictured {
            anyhow::bail!("{}", self.refusal);
        }
        self.inner.complete(messages, tools)
    }
}

fn no_pictures(refusal: &'static str) -> Arc<NoPictures> {
    let steps = json!([
        {"tool_calls": [{"name": "read_file", "args": {"path": "shot.png"}}]},
        {"text": "I could not see it."}
    ]);
    Arc::new(NoPictures {
        inner: ScriptedModel::from_json(&steps.to_string()).unwrap(),
        refusal,
        asked: Mutex::new(Vec::new()),
    })
}

#[test]
fn a_picture_the_api_refuses_is_taken_back_out_and_the_work_goes_on() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("shot.png"), PIXEL_PNG).unwrap();
    // the error as the Anthropic adapter words it
    let model = no_pictures(
        r#"Anthropic returned HTTP 400: {"type":"error","error":{"type":"invalid_request_error","message":"messages.2.content.0.image.source.base64.data: Could not process image"}}"#,
    );
    let rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    let outcome = rig
        .agent
        .start(&mut messages, "What is in shot.png?")
        .unwrap();
    assert_eq!(outcome.text.as_deref(), Some("I could not see it."));

    // asked once at the start, once with the picture (refused), once without
    let asked = model.asked.lock().unwrap();
    let pictured: Vec<bool> = asked.iter().map(|(pictured, _)| *pictured).collect();
    assert_eq!(pictured, vec![false, true, false]);
    // the model is told that it did not see the picture, and why
    assert!(
        asked[2].1.contains("shot.png is a picture"),
        "{}",
        asked[2].1
    );
    assert!(
        asked[2].1.contains("could not be shown after all")
            && asked[2].1.contains("Could not process image"),
        "{}",
        asked[2].1
    );
    // nothing of the picture is left to be refused again
    assert!(messages.iter().all(|m| m.raw.is_none()));
    let logged = EventLog::read(&rig.log_path).unwrap();
    assert!(logged.iter().any(|r| matches!(
        &r.event,
        Event::PictureRefused { reason, .. } if reason.contains("Could not process image")
    )));
}

#[test]
fn a_failure_that_is_not_about_a_picture_is_not_swallowed() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("shot.png"), PIXEL_PNG).unwrap();
    let model = no_pictures("Anthropic returned HTTP 529: overloaded");
    let rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    let error = rig
        .agent
        .start(&mut messages, "What is in shot.png?")
        .unwrap_err();
    assert!(format!("{error:#}").contains("HTTP 529"), "{error:#}");
    // not asked a third time, and the picture is still in the conversation
    assert_eq!(model.asked.lock().unwrap().len(), 2);
    assert!(messages.iter().any(|m| m.raw.is_some()));
}

// ------------------------------------------------------------------ the web

/// A scripted model whose provider can look things up, and keeps what it was asked.
struct Webby {
    inner: ScriptedModel,
    asked: Mutex<Vec<String>>,
}

impl Model for Webby {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        self.inner.complete(messages, tools)
    }
    fn can_look_up(&self) -> bool {
        true
    }
    fn look_up(&self, lookup: Lookup<'_>) -> anyhow::Result<Option<Found>> {
        let (asked, text, searches) = match lookup {
            Lookup::Search { query } => {
                (format!("search: {query}"), "Rust 1.99.0 is the latest.", 2)
            }
            Lookup::Read { page, question } => (
                format!("read: {} | {question}", page.url),
                "The first step is to install.",
                0,
            ),
        };
        let asked_for_failure = asked.contains("this search fails");
        self.asked.lock().unwrap().push(asked);
        Ok(Some(Found {
            text: text.to_string(),
            sources: vec![("https://example.com/a".to_string(), "A page".to_string())],
            usage: Usage {
                input_tokens: 900,
                output_tokens: 100,
                ..Usage::default()
            },
            searches,
            model: Some("a-small-model".to_string()),
            // a search for these words fails on the provider's side, after it was paid for
            failed: asked_for_failure,
        }))
    }
}

fn webby(steps: Value) -> Arc<Webby> {
    Arc::new(Webby {
        inner: ScriptedModel::from_json(&steps.to_string()).unwrap(),
        asked: Mutex::new(Vec::new()),
    })
}

fn with_web(model: &Arc<Webby>) -> Registry {
    let mut tools = Registry::builtin();
    let model: Arc<dyn Model> = model.clone();
    web::register(&mut tools, &model);
    tools
}

#[test]
fn the_web_tools_are_only_offered_where_the_provider_can_look_things_up() {
    let mut plain = Registry::builtin();
    web::register(&mut plain, &script(json!([])));
    assert!(plain.get("web_search").is_none() && plain.get("web_fetch").is_none());

    let tools = with_web(&webby(json!([])));
    for name in ["web_search", "web_fetch"] {
        let tool = tools.get(name).expect(name);
        // both reach the network, so the gate asks before either
        assert_eq!(tool.effect(&json!({})), Effect::Network);
    }
}

#[test]
fn a_web_search_that_was_not_approved_never_goes_out() {
    let (_guard, ws) = workspace();
    let model = webby(json!([
        {"tool_calls": [{"name": "web_search", "args": {"query": "latest rust"}}]},
        {"text": "I could not search."}
    ]));
    let rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        with_web(&model),
        Budget::unlimited(),
    );
    let outcome = rig.agent.run("What is the latest Rust?").unwrap();
    assert_eq!(outcome.text.as_deref(), Some("I could not search."));
    assert!(
        model.asked.lock().unwrap().is_empty(),
        "nothing was looked up"
    );
    let logged = EventLog::read(&rig.log_path).unwrap();
    assert!(logged.iter().any(|r| matches!(
        &r.event,
        Event::ToolResult { tool, ok: false, output, .. }
            if tool == "web_search" && output.contains("was not approved")
    )));
    assert!(!logged
        .iter()
        .any(|r| matches!(&r.event, Event::ToolSpent { .. })));
}

#[test]
fn an_approved_lookup_brings_back_the_answer_and_what_it_used_is_logged_and_charged() {
    let (_guard, ws) = workspace();
    let model = webby(json!([
        {"tool_calls": [{"name": "web_search", "args": {"query": "latest rust"}}]},
        {"text": "Done."}
    ]));
    let rig = rig(
        &ws,
        model.clone(),
        Policy::allowing([Effect::Read, Effect::Network]),
        with_web(&model),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    rig.agent.start(&mut messages, "Look it up.").unwrap();

    assert_eq!(
        *model.asked.lock().unwrap(),
        vec!["search: latest rust".to_string()]
    );
    // the agent gets the answer and the pages it rests on
    let answers: Vec<&str> = messages
        .iter()
        .filter(|m| m.tool_call_id.is_some())
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(
        answers,
        vec!["Rust 1.99.0 is the latest.\n\nSources:\n- A page: https://example.com/a"]
    );
    // the lookup's own request is in the log with the model that did it, so it can be priced
    let logged = EventLog::read(&rig.log_path).unwrap();
    let spent: Vec<(String, u64, u64, Option<String>)> = logged
        .iter()
        .filter_map(|r| match &r.event {
            Event::ToolSpent {
                tool,
                usage,
                searches,
                model,
                ..
            } => Some((tool.clone(), usage.total(), *searches, model.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        spent,
        vec![(
            "web_search".to_string(),
            1000,
            2,
            Some("a-small-model".to_string())
        )]
    );
    // and it counts against the allowance like a reply
    assert_eq!(rig.agent.budget.tokens_used(), 1000);
}

#[test]
fn a_lookup_with_nothing_to_look_up_is_refused_before_it_goes_out() {
    let (_guard, ws) = workspace();
    let model = webby(json!([]));
    let tools = with_web(&model);
    let ctx = ToolCtx::new(ws.clone());
    let search = tools.get("web_search").unwrap();
    let fetch = tools.get("web_fetch").unwrap();

    let error = search.run(&ctx, &json!({"query": "  "})).unwrap_err();
    assert!(
        format!("{error:#}").contains("`query` is missing"),
        "{error:#}"
    );
    let error = fetch
        .run(
            &ctx,
            &json!({"url": "file:///etc/passwd", "question": "What is in it?"}),
        )
        .unwrap_err();
    assert!(format!("{error:#}").contains("https://"), "{error:#}");
    let error = fetch
        .run(&ctx, &json!({"url": "https://example.com"}))
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("`question` is missing"),
        "{error:#}"
    );
    assert!(model.asked.lock().unwrap().is_empty());
}

// ------------------------------------------- found in the bug hunt

#[test]
fn a_command_that_leaves_something_running_does_not_outlast_its_time_limit() {
    let (_guard, ws) = workspace();
    // the shell is done at once, but what it started holds the output open
    let started = Instant::now();
    let out = ibexx::tools::run_sh(&ws, "sleep 6 & echo started", Duration::from_secs(1)).unwrap();
    let took = started.elapsed();
    assert!(String::from_utf8_lossy(&out.stdout).contains("started"));
    assert!(took < Duration::from_secs(4), "the call took {took:?}");
}

/// A scripted model that breaks the store of save points once the run has
/// started, so that the save point before the first write cannot be taken.
struct StoreBreaks {
    inner: ScriptedModel,
    store_dir: PathBuf,
}

impl Model for StoreBreaks {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        let snapshots = self.store_dir.join("snapshots");
        if snapshots.is_dir() {
            fs::remove_dir_all(&snapshots).unwrap();
            fs::write(&snapshots, "not a folder").unwrap();
        }
        self.inner.complete(messages, tools)
    }
}

#[test]
fn a_harness_failure_while_tools_run_leaves_no_call_without_an_answer() {
    let (_guard, ws) = workspace();
    let steps = json!([
        {"tool_calls": [{"name": "write_file", "args": {"path": "a.txt", "content": "x"}}]},
        {"text": "Written."}
    ]);
    let model = Arc::new(StoreBreaks {
        inner: ScriptedModel::from_json(&steps.to_string()).unwrap(),
        store_dir: ws.join(".ibexx"),
    });
    let rig = rig(
        &ws,
        model,
        Policy::allowing([Effect::Read, Effect::Write]),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    let error = rig.agent.start(&mut messages, "Write the file.");
    assert!(
        error.is_err(),
        "the save point could not be taken, so the turn fails"
    );

    // what is left of the conversation can still be sent to a model: every
    // call the model made has its answer, or is not there at all
    let asked: Vec<&str> = messages
        .iter()
        .flat_map(|m| m.tool_calls.iter().map(|c| c.id.as_str()))
        .collect();
    let answered: Vec<&str> = messages
        .iter()
        .filter_map(|m| m.tool_call_id.as_deref())
        .collect();
    assert_eq!(asked, answered, "a call was left without an answer");
}

#[test]
fn a_log_with_a_torn_last_line_can_still_be_read_and_added_to() {
    let (_guard, ws) = workspace();
    let path = ws.join("events.jsonl");
    {
        let log = EventLog::open(&path).unwrap();
        log.append(Event::UserMessage {
            text: "one".into(),
            pictures: 0,
        })
        .unwrap();
        log.append(Event::UserMessage {
            text: "two".into(),
            pictures: 0,
        })
        .unwrap();
    }
    // the process was killed in the middle of writing a line
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"{\"seq\":2,\"ts_ms\":1,\"type\":\"user_mess")
        .unwrap();
    drop(file);

    assert_eq!(EventLog::read(&path).unwrap().len(), 2);
    let log = EventLog::open(&path).unwrap();
    log.append(Event::UserMessage {
        text: "three".into(),
        pictures: 0,
    })
    .unwrap();
    let records = EventLog::read(&path).unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[2].seq, 2);
}

// ------------------------------------------------ the allowance, at its edge

#[test]
fn a_reply_that_uses_up_the_allowance_stays_in_the_conversation() {
    let (_guard, ws) = workspace();
    // the reply itself is what crosses the token limit
    let steps = json!([
        {"text": "Here is the answer.", "usage": {"input_tokens": 900, "output_tokens": 200}}
    ]);
    let rig = rig(
        &ws,
        script(steps),
        Policy::read_only(),
        Registry::builtin(),
        Budget::new(Some(1000), None),
    );
    let mut messages = Vec::new();
    let outcome = rig.agent.start(&mut messages, "Answer.").unwrap();
    assert!(
        matches!(outcome.stop, Stop::Budget(_)),
        "{:?}",
        outcome.stop
    );
    assert_eq!(outcome.text.as_deref(), Some("Here is the answer."));
    // the person was shown this reply and paid for it. when the conversation
    // is carried on, the model has to know what it said.
    let last = messages.last().unwrap();
    assert!(
        last.tool_call_id.is_none() && last.content == "Here is the answer.",
        "{last:?}"
    );
}

#[test]
fn calls_that_the_allowance_stopped_are_answered_and_logged_as_not_run() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha\n");
    let steps = json!([
        {"text": "Reading both.",
         "tool_calls": [
            {"name": "read_file", "args": {"path": "a.txt"}},
            {"name": "read_file", "args": {"path": "a.txt"}}],
         "usage": {"input_tokens": 900, "output_tokens": 200}}
    ]);
    let rig = rig(
        &ws,
        script(steps),
        Policy::read_only(),
        Registry::builtin(),
        Budget::new(Some(1000), None),
    );
    let mut messages = Vec::new();
    let outcome = rig.agent.start(&mut messages, "Read a.txt twice.").unwrap();
    assert!(
        matches!(outcome.stop, Stop::Budget(_)),
        "{:?}",
        outcome.stop
    );

    // the reply is kept, and each call it made has its answer: a call left
    // without one makes every later request fail
    let asked: Vec<&Message> = messages
        .iter()
        .filter(|m| !m.tool_calls.is_empty())
        .collect();
    assert_eq!(
        asked.len(),
        1,
        "the reply with its two calls is in the conversation"
    );
    let answers: Vec<&str> = messages
        .iter()
        .filter(|m| m.tool_call_id.is_some())
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(answers.len(), 2);
    assert!(answers.iter().all(|a| a.contains("Not run")), "{answers:?}");
    // and the log says so, where a screen reads what became of each call
    let logged = EventLog::read(&rig.log_path).unwrap();
    let not_run = logged
        .iter()
        .filter(|r| matches!(&r.event, Event::ToolResult { ok: false, output, .. } if output.contains("Not run")))
        .count();
    assert_eq!(not_run, 2);
}

// ------------------------------------------------------- line endings

#[test]
fn an_edit_keeps_the_line_endings_the_file_has() {
    let (_guard, ws) = workspace();
    // a file as Windows editors write it
    fs::write(ws.join("win.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
    let ctx = ToolCtx::new(ws.clone());
    let edit = Registry::builtin().get("edit_file").unwrap();

    // a model writes line breaks as \n. added lines must not come out
    // different from the lines around them.
    edit.run(
        &ctx,
        &json!({"path": "win.txt", "old": "two", "new": "two\ntwo and a half"}),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(ws.join("win.txt")).unwrap(),
        "one\r\ntwo\r\ntwo and a half\r\nthree\r\n"
    );

    // and text that spans lines is found, though the model quotes it with \n
    edit.run(
        &ctx,
        &json!({"path": "win.txt", "old": "one\ntwo", "new": "ONE\ntwo"}),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(ws.join("win.txt")).unwrap(),
        "ONE\r\ntwo\r\ntwo and a half\r\nthree\r\n"
    );

    // a file with plain \n endings is left as it is
    fs::write(ws.join("unix.txt"), "one\ntwo\n").unwrap();
    edit.run(
        &ctx,
        &json!({"path": "unix.txt", "old": "two", "new": "two\nthree"}),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(ws.join("unix.txt")).unwrap(),
        "one\ntwo\nthree\n"
    );
}

// ------------------------------------------------------- standing rules

#[test]
fn a_session_starts_with_the_persons_rules_and_without_any_it_starts_as_it_always_did() {
    let (_guard, ws) = workspace();
    write(&ws, "AGENTS.md", "Tabs, never spaces.\n");
    let mut with = rig(
        &ws,
        script(json!([{"text": "ok"}])),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    with.agent.standing = Some(standing::load(&ws, None));
    let mut messages = Vec::new();
    with.agent.start(&mut messages, "hello").unwrap();
    // the agent's own brief first, unchanged, then the rules word for word
    assert!(messages[0].content.starts_with(SYSTEM_PROMPT));
    assert!(messages[0].content.contains("Tabs, never spaces."));
    assert!(messages[0].content.contains("(AGENTS.md)"));
    // and the log says which file they came from
    let logged = EventLog::read(&with.log_path).unwrap();
    assert!(logged.iter().any(|r| matches!(
        &r.event,
        Event::Rules { from, changed: false, .. } if from == &["AGENTS.md".to_string()]
    )));

    // no rules file: the first message is the brief and nothing else
    let (_guard, bare) = workspace();
    let mut without = rig(
        &bare,
        script(json!([{"text": "ok"}])),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    without.agent.standing = Some(standing::load(&bare, None));
    let mut messages = Vec::new();
    without.agent.start(&mut messages, "hello").unwrap();
    assert_eq!(messages[0].content, SYSTEM_PROMPT);
    let logged = EventLog::read(&without.log_path).unwrap();
    assert!(!logged
        .iter()
        .any(|r| matches!(&r.event, Event::Rules { .. })));
}

#[test]
fn rules_edited_during_a_session_reach_the_agent_with_the_next_message_and_only_once() {
    let (_guard, ws) = workspace();
    write(&ws, "AGENTS.md", "Use spaces.\n");
    let mut rig = rig(
        &ws,
        script(json!([{"text": "one"}, {"text": "two"}, {"text": "three"}])),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.standing = Some(standing::load(&ws, None));
    let mut messages = Vec::new();
    rig.agent.start(&mut messages, "first").unwrap();

    // the person edits the file, then says something. the files are read
    // again for each message, as the command line and the app do.
    write(&ws, "AGENTS.md", "Use tabs.\n");
    rig.agent.standing = Some(standing::load(&ws, None));
    rig.agent.follow_up(&mut messages, "second").unwrap();
    let said: Vec<&str> = messages
        .iter()
        .filter(|m| m.role == ibexx::model::Role::User)
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(said.len(), 3, "{said:?}");
    // the new wording comes before what the person said, and is marked as the harness's
    assert!(said[1].starts_with("[From the harness") && said[1].contains("Use tabs."));
    assert_eq!(said[2], "second");
    // nothing that was already said is rewritten
    assert!(messages[0].content.contains("Use spaces."));

    // no change, no second telling
    rig.agent.follow_up(&mut messages, "third").unwrap();
    let harness = messages
        .iter()
        .filter(|m| m.content.starts_with("[From the harness"))
        .count();
    assert_eq!(harness, 1);
    let logged = EventLog::read(&rig.log_path).unwrap();
    let changes = logged
        .iter()
        .filter(|r| matches!(&r.event, Event::Rules { changed: true, .. }))
        .count();
    assert_eq!(changes, 1);
}

#[test]
fn a_turn_that_ends_in_an_error_is_closed_in_the_log() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("shot.png"), PIXEL_PNG).unwrap();
    // the model's API fails on the second request, with nothing a retry would mend
    let model = no_pictures("Anthropic returned HTTP 529: overloaded");
    let rig = rig(
        &ws,
        model,
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    assert!(rig
        .agent
        .start(&mut messages, "What is in shot.png?")
        .is_err());

    // without an end, a screen that follows the log shows the work as still
    // going on, with its clock running
    let logged = EventLog::read(&rig.log_path).unwrap();
    match &logged.last().unwrap().event {
        Event::SessionEnd { reason } => {
            assert!(
                reason.starts_with("error") && reason.contains("529"),
                "{reason}"
            )
        }
        other => panic!("the log ends with {other:?}, not with the end of the turn"),
    }
}

#[test]
fn a_summary_that_did_not_come_is_not_asked_for_again_with_every_message() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    // six messages, each answered with two reads and a reply. every request
    // reports the same large prompt, so the conversation never grows by the
    // fifth that would justify another attempt.
    let big = json!({"input_tokens": 1000, "output_tokens": 0});
    let read =
        json!({"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}], "usage": big});
    let reply = json!({"text": "Read.", "usage": big});
    let steps: Vec<Value> = (0..6)
        .flat_map(|_| [read.clone(), read.clone(), reply.clone()])
        .collect();
    let model = Arc::new(Summarising {
        inner: ScriptedModel::from_json(&Value::Array(steps).to_string()).unwrap(),
        summary: None,
        asked: Mutex::new(Vec::new()),
        last_seen: Mutex::new(Vec::new()),
    });
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.shorten_at = Some(500);
    let mut messages = Vec::new();
    rig.agent.start(&mut messages, "Read it.").unwrap();
    for _ in 0..5 {
        rig.agent.follow_up(&mut messages, "Again.").unwrap();
    }
    // each attempt is a paid request that brings nothing
    assert_eq!(
        model.asked.lock().unwrap().len(),
        1,
        "asked again with a new message"
    );
}

#[cfg(unix)]
#[test]
fn a_command_that_runs_out_of_time_takes_down_what_it_started() {
    let (_guard, ws) = workspace();
    // the command starts a second process and waits for it
    let out = ibexx::tools::run_sh(
        &ws,
        "sleep 30 & echo $! > child.pid; wait",
        Duration::from_secs(1),
    )
    .unwrap();
    assert!(out.timed_out);
    let pid = fs::read_to_string(ws.join("child.pid"))
        .unwrap()
        .trim()
        .to_string();
    std::thread::sleep(Duration::from_millis(300));
    // a process that is gone cannot be signalled
    let alive = std::process::Command::new("kill")
        .args(["-0", &pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(
        !alive,
        "the process the command started outlived its time limit"
    );
}

#[test]
fn a_lookup_that_failed_after_it_was_paid_for_is_marked_failed_and_still_counted() {
    let (_guard, ws) = workspace();
    let model = webby(json!([
        {"tool_calls": [{"name": "web_search", "args": {"query": "this search fails"}}]},
        {"text": "The search failed."}
    ]));
    let rig = rig(
        &ws,
        model.clone(),
        Policy::allowing([Effect::Read, Effect::Network]),
        with_web(&model),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    rig.agent.start(&mut messages, "Look it up.").unwrap();

    let logged = EventLog::read(&rig.log_path).unwrap();
    // the agent is told it failed, and no pages are named as if something had been found
    let told = logged
        .iter()
        .find_map(|r| match &r.event {
            Event::ToolResult {
                tool, ok, output, ..
            } if tool == "web_search" => Some((*ok, output.clone())),
            _ => None,
        })
        .unwrap();
    assert!(!told.0, "{told:?}");
    assert!(!told.1.contains("Sources:"), "{told:?}");
    // and the request it made is counted
    assert!(logged
        .iter()
        .any(|r| matches!(&r.event, Event::ToolSpent { tool, usage, .. } if tool == "web_search" && usage.total() == 1000)));
    assert_eq!(rig.agent.budget.tokens_used(), 1000);
}

/// A tool that presses Stop, as the person would while a reply's calls run.
struct PressStop(Arc<std::sync::atomic::AtomicBool>);

impl Tool for PressStop {
    fn name(&self) -> &str {
        "press_stop"
    }
    fn description(&self) -> &str {
        "Stands in for the person pressing Stop."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    fn effect(&self, _args: &Value) -> Effect {
        Effect::Write
    }
    fn run(&self, _ctx: &ToolCtx, _args: &Value) -> anyhow::Result<String> {
        self.0.store(true, Ordering::SeqCst);
        Ok("pressed".to_string())
    }
}

#[test]
fn a_stop_ends_the_calls_of_the_reply_under_way_not_only_the_next_reply() {
    let (_guard, ws) = workspace();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut tools = Registry::builtin();
    tools.register(Arc::new(PressStop(stop.clone())));
    let asked = Arc::new(AtomicUsize::new(0));
    let policy = Policy::allowing([Effect::Read, Effect::Write]).with_approver(Arc::new({
        let asked = asked.clone();
        move |_tool, _args, _effect| {
            asked.fetch_add(1, Ordering::SeqCst);
            true
        }
    }));
    let mut rig = rig(
        &ws,
        script(json!([
            {"tool_calls": [
                {"name": "press_stop", "args": {}},
                {"name": "write_file", "args": {"path": "after.txt", "content": "x"}},
                {"name": "shell", "args": {"command": "echo y > shell.txt"}}]},
            {"text": "Done."}
        ])),
        policy,
        tools,
        Budget::unlimited(),
    );
    rig.agent.stop = Some(stop);
    let outcome = rig.agent.run("go").unwrap();
    assert_eq!(outcome.stop, Stop::Stopped);
    assert!(!ws.join("after.txt").exists(), "a call ran after the stop");
    assert!(!ws.join("shell.txt").exists());
    // and nothing was asked about once the person had said stop
    assert_eq!(
        asked.load(Ordering::SeqCst),
        0,
        "a question came after the stop"
    );
    // every call still has its answer, so the conversation stays whole
    let answers: Vec<String> = events(&rig.log_path)
        .into_iter()
        .filter_map(|event| match event {
            Event::ToolResult { tool, output, .. } => Some(format!("{tool}: {output}")),
            _ => None,
        })
        .collect();
    assert_eq!(answers.len(), 3, "{answers:?}");
    assert!(answers[1].contains("stopped"), "{answers:?}");
    assert!(answers[2].contains("stopped"), "{answers:?}");
}

fn pixel() -> ibexx::tools::Image {
    ibexx::tools::Image {
        media_type: "image/png",
        data: PIXEL_PNG_BASE64.to_string(),
    }
}

#[test]
fn a_picture_sent_with_a_message_is_in_the_conversation_and_not_in_the_log() {
    let (_guard, ws) = workspace();
    let rig = rig(
        &ws,
        script(json!([{"text": "One grey pixel."}, {"text": "Still grey."}])),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    rig.agent
        .start_with(&mut messages, "What is this?", vec![pixel()])
        .unwrap();
    assert_eq!(messages[1].content, "What is this?");
    assert_eq!(
        messages[1].raw,
        Some(json!([
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": PIXEL_PNG_BASE64}}
        ]))
    );
    // and with a later message of the same conversation
    rig.agent
        .follow_up_with(&mut messages, "And this one?", vec![pixel(), pixel()])
        .unwrap();
    let last = messages
        .iter()
        .rfind(|m| m.content == "And this one?")
        .unwrap();
    assert_eq!(last.raw.as_ref().unwrap().as_array().unwrap().len(), 2);
    // the log says that pictures came with the words, and holds none of their bytes
    let logged = fs::read_to_string(&rig.log_path).unwrap();
    assert!(!logged.contains(PIXEL_PNG_BASE64));
    let said: Vec<(String, usize)> = events(&rig.log_path)
        .into_iter()
        .filter_map(|event| match event {
            Event::SessionStart { task, pictures, .. } => Some((task, pictures)),
            Event::UserMessage { text, pictures } => Some((text, pictures)),
            _ => None,
        })
        .collect();
    assert_eq!(
        said,
        vec![
            ("What is this?".to_string(), 1),
            ("And this one?".to_string(), 2)
        ]
    );
}

/// A model that sees pictures the person sent, and refuses a request that holds one.
struct RefusesSent {
    inner: ScriptedModel,
    pictured: Mutex<Vec<bool>>,
}

impl Model for RefusesSent {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        let pictured = messages.iter().any(|m| m.raw.is_some());
        self.pictured.lock().unwrap().push(pictured);
        if pictured {
            anyhow::bail!(
                r#"Anthropic returned HTTP 400: {{"type":"error","error":{{"type":"invalid_request_error","message":"messages.1.content.0.image.source.base64.data: Could not process image"}}}}"#
            );
        }
        self.inner.complete(messages, tools)
    }
}

#[test]
fn a_picture_the_person_sent_that_the_api_refuses_is_taken_back_and_the_work_goes_on() {
    let (_guard, ws) = workspace();
    let model = Arc::new(RefusesSent {
        inner: ScriptedModel::from_json(&json!([{"text": "I could not see it."}]).to_string())
            .unwrap(),
        pictured: Mutex::new(Vec::new()),
    });
    let rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    let outcome = rig
        .agent
        .start_with(&mut messages, "What is this?", vec![pixel()])
        .unwrap();
    assert_eq!(outcome.text.as_deref(), Some("I could not see it."));
    assert_eq!(*model.pictured.lock().unwrap(), vec![true, false]);
    // the model is told it did not see the picture, and so is the log
    assert!(messages[1].content.contains("could not be shown after all"));
    assert!(messages.iter().all(|m| m.raw.is_none()));
    assert!(events(&rig.log_path)
        .iter()
        .any(|event| matches!(event, Event::PictureRefused { .. })));
}

#[test]
fn a_picture_from_a_page_is_checked_by_how_it_begins_and_by_its_size() {
    let picture = ibexx::tools::picture_from_base64(PIXEL_PNG_BASE64.to_string()).unwrap();
    assert_eq!(picture.media_type, "image/png");
    assert_eq!(picture.data, PIXEL_PNG_BASE64);
    assert_eq!(ibexx::tools::unbase64(PIXEL_PNG_BASE64).unwrap(), PIXEL_PNG);
    // words called a picture, and something that is not base64 at all
    let words = base64(b"this is text with a picture's name");
    assert!(ibexx::tools::picture_from_base64(words).is_err());
    assert!(ibexx::tools::picture_from_base64("<svg onload=x>".to_string()).is_err());
    // too large for a model
    let mut large = PIXEL_PNG_BASE64.to_string();
    large.push_str(&"A".repeat(MAX_IMAGE_BYTES * 4 / 3 + 8));
    let error = ibexx::tools::picture_from_base64(large)
        .unwrap_err()
        .to_string();
    assert!(error.contains("7 MB"), "{error}");
}

#[test]
fn in_a_planning_turn_nothing_is_changed_or_run_and_nobody_is_asked() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    let asked = Arc::new(AtomicUsize::new(0));
    // everything allowed, and somebody there to say yes to the rest
    let policy = Policy::allowing([
        Effect::Read,
        Effect::Write,
        Effect::Network,
        Effect::Irreversible,
    ])
    .with_approver(Arc::new({
        let asked = asked.clone();
        move |_tool, _args, _effect| {
            asked.fetch_add(1, Ordering::SeqCst);
            true
        }
    }));
    let rig = rig(
        &ws,
        script(json!([
            {"tool_calls": [
                {"name": "read_file", "args": {"path": "a.txt"}},
                {"name": "write_file", "args": {"path": "made.txt", "content": "x"}},
                {"name": "shell", "args": {"command": "echo y > shell.txt"}},
                {"name": "set_plan", "args": {"goal": "Rename alpha", "steps": [{"text": "Edit a.txt", "state": "todo"}]}}]},
            {"text": "Here is the plan."},
            {"tool_calls": [{"name": "write_file", "args": {"path": "made.txt", "content": "x"}}]},
            {"text": "Done."}
        ])),
        policy,
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    let outcome = rig
        .agent
        .plan_with(&mut messages, "Rename alpha to beta.", Vec::new())
        .unwrap();
    assert_eq!(outcome.text.as_deref(), Some("Here is the plan."));
    assert!(
        !ws.join("made.txt").exists(),
        "a planning turn wrote a file"
    );
    assert!(
        !ws.join("shell.txt").exists(),
        "a planning turn ran a command"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);

    // the agent is told it is planning, after the person's words and not as theirs
    assert_eq!(messages[1].content, "Rename alpha to beta.");
    assert!(messages[2].content.contains("this is a planning turn"));
    // the choices it takes for the person go where they can be corrected before the work
    assert!(messages[2].content.contains("as `decided` on its step"));
    assert!(messages[2]
        .content
        .starts_with("[From the harness, not typed by the person"));
    let logged = events(&rig.log_path);
    assert!(logged.iter().any(
        |event| matches!(event, Event::SessionStart { task, .. } if task == "Rename alpha to beta.")
    ));
    // reading went through, the two others were declined and said why
    let answers: Vec<(String, bool, String)> = logged
        .iter()
        .filter_map(|event| match event {
            Event::ToolResult {
                tool, ok, output, ..
            } => Some((tool.clone(), *ok, output.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        answers[0],
        ("read_file".to_string(), true, "alpha".to_string())
    );
    assert!(
        !answers[1].1 && answers[1].2.contains("planning turn"),
        "{answers:?}"
    );
    assert!(
        !answers[2].1 && answers[2].2.contains("planning turn"),
        "{answers:?}"
    );
    assert!(answers[3].1, "the plan itself is set: {answers:?}");

    // the person says go: the next turn is an ordinary one
    rig.agent.follow_up(&mut messages, "Go ahead.").unwrap();
    assert!(ws.join("made.txt").exists());
}

#[test]
fn a_log_torn_in_the_middle_of_a_letter_can_still_be_read() {
    let (_guard, ws) = workspace();
    let path = ws.join("events.jsonl");
    {
        let log = EventLog::open(&path).unwrap();
        for text in ["one", "two"] {
            log.append(Event::UserMessage {
                text: text.into(),
                pictures: 0,
            })
            .unwrap();
        }
    }
    // killed while writing a letter that takes three bytes: two of them made it
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"{\"seq\":2,\"ts_ms\":1,\"type\":\"user_message\",\"text\":\"")
        .unwrap();
    file.write_all(&"\u{c548}".as_bytes()[..2]).unwrap();
    drop(file);

    let records = EventLog::read(&path).expect("the whole log was refused for its torn end");
    assert_eq!(records.len(), 2);
    // and the record of a climb, read to resume it
    let record = ws.join("climb.jsonl");
    let mut torn = b"{\"type\":\"".to_vec();
    torn.extend_from_slice(&"\u{c548}".as_bytes()[..2]);
    fs::write(&record, torn).unwrap();
    assert!(ibexx::climb::read_unfinished(&record)
        .expect("the record was refused for its torn end")
        .is_empty());
}

#[test]
fn once_the_token_allowance_is_used_up_no_further_request_is_made() {
    let (_guard, ws) = workspace();
    let model = script(json!([
        {"text": "a long answer", "usage": {"input_tokens": 1000, "output_tokens": 100}},
        {"text": "should not be asked", "usage": {"input_tokens": 1000, "output_tokens": 100}}
    ]));
    let budget = Budget::new(Some(1000), None);
    let rig = rig(
        &ws,
        model,
        Policy::read_only(),
        Registry::builtin(),
        budget.clone(),
    );
    let mut messages = Vec::new();
    let first = rig.agent.start(&mut messages, "say something").unwrap();
    assert!(matches!(first.stop, Stop::Budget(_)));
    assert_eq!(budget.tokens_used(), 1100);
    // the next message costs nothing: every one sent a whole request before
    let second = rig.agent.follow_up(&mut messages, "and more").unwrap();
    assert!(matches!(second.stop, Stop::Budget(_)));
    assert_eq!(second.text, None);
    assert_eq!(
        budget.tokens_used(),
        1100,
        "a request went out over a used-up allowance"
    );
}

#[test]
fn the_chat_completions_adapter_sends_one_message_for_a_persons_turn() {
    // a planning notice, a rules change or a note follows the person's words
    // as a second user message. servers that hold a model to its chat
    // template refuse two in a row.
    let reply = json!({
        "choices": [{"message": {"role": "assistant", "content": "ok"}}],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1}
    });
    let (base_url, received) = stub_server(reply.to_string());
    let model = OpenAiCompat::new(format!("{base_url}/"), "test-model", None);
    model
        .complete(
            &[
                Message::system("be brief"),
                Message::user("rename the module"),
                Message::user("[From the harness: this is a planning turn.]"),
            ],
            &[],
        )
        .unwrap();
    let (_, body) = received.recv_timeout(Duration::from_secs(5)).unwrap();
    let sent: Value = serde_json::from_str(&body).unwrap();
    let roles: Vec<&str> = sent["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, vec!["system", "user"], "{}", sent["messages"]);
    let said = sent["messages"][1]["content"].to_string();
    assert!(
        said.contains("rename the module") && said.contains("planning turn"),
        "{said}"
    );
}

#[test]
fn a_write_that_no_save_point_would_hold_is_asked_about_first() {
    let (_guard, ws) = workspace();
    write(&ws, ".gitignore", ".env\nbuild/\n");
    write(&ws, ".env", "REAL KEYS");
    write(&ws, "notes.txt", "n");
    // writes are allowed and nobody is there to ask: what cannot be undone is declined
    let model = script(json!([
        {"tool_calls": [{"name": "write_file", "args": {"path": ".env", "content": "gone"}}]},
        {"tool_calls": [{"name": "edit_file", "args": {"path": ".env", "old": "REAL", "new": "FAKE"}}]},
        {"tool_calls": [{"name": "write_file", "args": {"path": "build/out.txt", "content": "x"}}]},
        {"tool_calls": [{"name": "write_file", "args": {"path": ".gitignore", "content": "*\n"}}]},
        {"tool_calls": [{"name": "write_file", "args": {"path": "notes.txt", "content": "changed"}}]},
        {"text": "done"}
    ]));
    let rig = rig(
        &ws,
        model,
        Policy::allowing([Effect::Read, Effect::Write]),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.run("tidy up").unwrap();
    assert_eq!(
        fs::read_to_string(ws.join(".env")).unwrap(),
        "REAL KEYS",
        "a file that no save point holds was overwritten unasked, and undo cannot bring it back"
    );
    assert!(!ws.join("build/out.txt").exists());
    // the ignore file decides what later save points hold
    assert_eq!(
        fs::read_to_string(ws.join(".gitignore")).unwrap(),
        ".env\nbuild/\n"
    );
    // an ordinary file is written as before, and can be undone
    assert_eq!(fs::read_to_string(ws.join("notes.txt")).unwrap(), "changed");
    let asked: Vec<(String, Effect, Decision)> = events(&rig.log_path)
        .into_iter()
        .filter_map(|event| match event {
            Event::GateDecision {
                tool,
                effect,
                decision,
                ..
            } => Some((tool, effect, decision)),
            _ => None,
        })
        .collect();
    assert_eq!(asked.len(), 5);
    assert!(asked[..4]
        .iter()
        .all(|(_, effect, decision)| *effect == Effect::Irreversible
            && *decision == Decision::Denied));
    assert_eq!(asked[4].1, Effect::Write);
}

/// A model that writes a long reply, and gives it up when it is told to stop.
struct Writing {
    stop: Mutex<Option<Arc<std::sync::atomic::AtomicBool>>>,
    asked: AtomicUsize,
}

impl Model for Writing {
    fn complete(&self, _messages: &[Message], _tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        for _ in 0..400 {
            let stopped = self
                .stop
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::SeqCst));
            if stopped {
                return Err(anyhow::Error::new(ibexx::model::Halted));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(Completion {
            text: Some("the whole long reply".into()),
            ..Completion::default()
        })
    }
    fn watch(&self, stop: Arc<std::sync::atomic::AtomicBool>) {
        *self.stop.lock().unwrap() = Some(stop);
    }
}

#[test]
fn stop_ends_a_turn_while_the_reply_is_being_written_and_the_model_is_told() {
    let (_guard, ws) = workspace();
    let model = Arc::new(Writing {
        stop: Mutex::new(None),
        asked: AtomicUsize::new(0),
    });
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    rig.agent.stop = Some(stop.clone());
    {
        let stop = stop.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            stop.store(true, Ordering::SeqCst);
        });
    }
    let began = Instant::now();
    let mut messages = Vec::new();
    let outcome = rig.agent.start(&mut messages, "count to 400").unwrap();
    assert!(matches!(outcome.stop, Stop::Stopped));
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(model.asked.load(Ordering::SeqCst), 1);
    // nothing of the reply is kept, and the model is told so
    let last = messages.last().unwrap();
    assert_eq!(last.role, ibexx::model::Role::User);
    assert_eq!(last.content, ibexx::agent::HALTED);
    assert!(messages
        .iter()
        .all(|m| m.role != ibexx::model::Role::Assistant));
}

/// A model whose provider declines the first request it is sent, and that
/// keeps what every request held.
struct Declining {
    seen: Mutex<Vec<String>>,
}

impl Model for Declining {
    fn complete(&self, messages: &[Message], _tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        let all: String = messages
            .iter()
            .map(|m| m.content.clone())
            .collect::<Vec<_>>()
            .join("\n");
        let mut seen = self.seen.lock().unwrap();
        seen.push(all);
        if seen.len() == 1 {
            return Err(anyhow::Error::new(ibexx::model::Refused("cyber".into())));
        }
        Ok(Completion {
            text: Some("fine".into()),
            ..Completion::default()
        })
    }
}

#[test]
fn a_message_the_provider_declined_does_not_stay_in_the_conversation() {
    let (_guard, ws) = workspace();
    let model = Arc::new(Declining {
        seen: Mutex::new(Vec::new()),
    });
    let rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    let refused = rig.agent.start(&mut messages, "DECLINED-TEXT do the thing");
    let error = format!("{:#}", refused.unwrap_err());
    assert!(error.contains("declined"), "{error}");
    // sent again with every later message, it would be declined again, and
    // the conversation could not go on
    assert!(
        messages
            .iter()
            .all(|m| !m.content.contains("DECLINED-TEXT")),
        "the declined message is still in the conversation"
    );
    let next = rig
        .agent
        .follow_up(&mut messages, "something else")
        .unwrap();
    assert_eq!(next.text.as_deref(), Some("fine"));
    let seen = model.seen.lock().unwrap();
    assert!(!seen[1].contains("DECLINED-TEXT"), "{}", seen[1]);
    assert!(seen[1].contains("something else"));
}

/// A long conversation that is summarised, and a provider that declines
/// any request holding the words DECLINED-TEXT.
struct ShortensThenDeclines {
    inner: Arc<Summarising>,
}

impl Model for ShortensThenDeclines {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        if messages.iter().any(|m| m.content.contains("DECLINED-TEXT")) {
            return Err(anyhow::Error::new(ibexx::model::Refused("cyber".into())));
        }
        self.inner.complete(messages, tools)
    }

    fn compact(
        &self,
        older: &[Message],
        tools: &[ToolSpec],
        instructions: &str,
    ) -> anyhow::Result<Option<Compaction>> {
        self.inner.compact(older, tools, instructions)
    }
}

#[test]
fn a_declined_message_goes_even_when_the_conversation_was_shortened_on_the_way() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    let summarising = long_script(12, Some("SUMMARY"));
    let model = Arc::new(ShortensThenDeclines {
        inner: summarising.clone(),
    });
    let mut rig = rig(
        &ws,
        model,
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    // a long conversation first, kept whole
    rig.agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    assert!(summarising.asked.lock().unwrap().is_empty());
    // then it is long enough to shorten, and the next message is declined
    rig.agent.shorten_at = Some(500);
    let refused = rig
        .agent
        .follow_up(&mut messages, "DECLINED-TEXT do the thing");
    assert!(format!("{:#}", refused.unwrap_err()).contains("declined"));
    assert_eq!(
        summarising.asked.lock().unwrap().len(),
        1,
        "shortened before the request"
    );
    assert!(
        messages
            .iter()
            .all(|m| !m.content.contains("DECLINED-TEXT")),
        "the declined message is still in the conversation"
    );
    // and what came before it stays: the summary and the latest turns
    assert!(messages.iter().any(|m| m.content == "SUMMARY"));
    assert_eq!(messages.last().unwrap().content, "Done.");
}

#[test]
fn stop_ends_a_command_that_is_still_running() {
    let (_guard, ws) = workspace();
    let model = script(json!([
        {"tool_calls": [{"name": "shell", "args": {"command": "sleep 20; echo late > late.txt"}}]},
        {"text": "should not get here"}
    ]));
    let mut rig = rig(
        &ws,
        model,
        Policy::allowing([Effect::Read, Effect::Write, Effect::Irreversible]),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    rig.agent.stop = Some(stop.clone());
    rig.agent.ctx = ToolCtx::new(ws.to_path_buf()).with_stop(stop.clone());
    {
        let stop = stop.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(600));
            stop.store(true, Ordering::SeqCst);
        });
    }
    let began = Instant::now();
    let outcome = rig.agent.run("wait a while").unwrap();
    let took = began.elapsed();
    assert!(matches!(outcome.stop, Stop::Stopped));
    assert!(
        took < Duration::from_secs(8),
        "Stop waited for the command to end by itself: {took:?}"
    );
    // and the model is told why the command has no result
    let log = fs::read_to_string(&rig.log_path).unwrap();
    assert!(log.contains("stopped by the person"), "{log}");
    assert!(!ws.join("late.txt").exists());
}

#[test]
fn a_command_that_ran_out_of_time_does_not_go_on_to_the_rest_of_its_line() {
    let (_guard, ws) = workspace();
    let ran = ibexx::tools::run_sh(
        &ws,
        "sleep 5; echo late > late.txt",
        Duration::from_millis(400),
    )
    .unwrap();
    assert!(ran.timed_out);
    // long enough for a shell that was let go on to have written the file
    thread::sleep(Duration::from_millis(400));
    assert!(
        !ws.join("late.txt").exists(),
        "the command after the one that was ended ran anyway"
    );
}

#[test]
fn a_very_large_file_and_a_command_that_prints_without_end_are_not_held_whole() {
    let (_guard, ws) = workspace();
    // as large as a data file is: made without writing it out
    let big = ws.join("data.bin");
    fs::File::create(&big)
        .unwrap()
        .set_len(ibexx::tools::MAX_READ_BYTES + 1)
        .unwrap();
    let tools = Registry::builtin();
    let ctx = ToolCtx::new(ws.to_path_buf());
    let refused = tools
        .get("read_file")
        .unwrap()
        .run(&ctx, &json!({"path": "data.bin"}))
        .unwrap_err();
    assert!(
        format!("{refused:#}").contains("too large to read"),
        "{refused:#}"
    );
    // a search passes it by, and still finds what is in the other files
    write(&ws, "notes.txt", "the needle is here\n");
    let found = tools
        .get("search")
        .unwrap()
        .run(&ctx, &json!({"pattern": "needle"}))
        .unwrap();
    assert!(found.contains("notes.txt:1"), "{found}");

    // twenty million bytes printed: what is kept of them has a limit
    let ran = ibexx::tools::run_sh(&ws, "yes | head -c 20000000", Duration::from_secs(60)).unwrap();
    assert_eq!(ran.code, Some(0));
    assert_eq!(ran.stdout.len(), ibexx::tools::MAX_KEPT_OUTPUT);
}

#[test]
fn a_conversation_of_short_exchanges_is_shortened_too() {
    let (_guard, ws) = workspace();
    // every message is answered in one reply, with no tool call in between
    let big = json!({"input_tokens": 1000, "output_tokens": 0});
    let steps: Vec<Value> = (0..12)
        .map(|n| json!({"text": format!("Answer {n}."), "usage": big}))
        .collect();
    let model = Arc::new(Summarising {
        inner: ScriptedModel::from_json(&Value::Array(steps).to_string()).unwrap(),
        summary: Some("SUMMARY"),
        asked: Mutex::new(Vec::new()),
        last_seen: Mutex::new(Vec::new()),
    });
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.shorten_at = Some(500);
    let mut messages = Vec::new();
    rig.agent.start(&mut messages, "Question 0?").unwrap();
    for n in 1..12 {
        rig.agent
            .follow_up(&mut messages, &format!("Question {n}?"))
            .unwrap();
    }
    // the size of a request was only looked at within one message's work, so
    // a chat of single replies grew until the model refused it for length
    assert!(
        !model.asked.lock().unwrap().is_empty(),
        "twelve requests of twice the limit, and no summary was asked for"
    );
}

#[test]
fn a_file_no_save_point_holds_is_asked_about_however_its_path_is_written() {
    let (_guard, ws) = workspace();
    write(&ws, ".gitignore", ".env\n");
    write(&ws, ".env", "REAL KEYS");
    write(&ws, "src/a.txt", "a");
    let absolute = ibexx::tools::plain_path(&ws).join(".env");
    let mut calls = vec![
        json!({"tool_calls": [{"name": "write_file", "args": {"path": "src/../.env", "content": "gone"}}]}),
        json!({"tool_calls": [{"name": "write_file", "args": {"path": "./.env", "content": "gone"}}]}),
        json!({"tool_calls": [{"name": "write_file", "args": {"path": absolute.to_string_lossy(), "content": "gone"}}]}),
    ];
    if cfg!(any(windows, target_os = "macos")) {
        // one file under any case of its letters there
        calls.push(json!({"tool_calls": [{"name": "write_file", "args": {"path": ".ENV", "content": "gone"}}]}));
        calls.push(json!({"tool_calls": [{"name": "write_file", "args": {"path": ".GITIGNORE", "content": "*\n"}}]}));
    }
    let tries = calls.len();
    calls.push(json!({"text": "done"}));
    let rig = rig(
        &ws,
        script(Value::Array(calls)),
        Policy::allowing([Effect::Read, Effect::Write]),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.run("tidy up").unwrap();
    assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "REAL KEYS");
    assert_eq!(fs::read_to_string(ws.join(".gitignore")).unwrap(), ".env\n");
    let declined = events(&rig.log_path)
        .into_iter()
        .filter(|event| {
            matches!(
                event,
                Event::GateDecision {
                    effect: Effect::Irreversible,
                    decision: Decision::Denied,
                    ..
                }
            )
        })
        .count();
    assert_eq!(declined, tries);
}

#[test]
fn a_connection_closed_under_a_request_is_asked_again_at_once() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let done =
        json!({"choices": [{"message": {"role": "assistant", "content": "hi"}}]}).to_string();
    thread::spawn(move || {
        for answer in [None, Some(done)] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut sent = vec![0u8; length];
            reader.read_exact(&mut sent).unwrap();
            // the first time the server hangs up with no answer, as one that
            // closed a kept connection during a pause does. said outright:
            // dropped only, the line stayed open on Windows for as long as a
            // child process another test had started held a copy of the
            // socket, and the request waited six seconds for that
            let Some(body) = answer else {
                let _ = stream.shutdown(std::net::Shutdown::Both);
                continue;
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
    });
    let began = Instant::now();
    let completion = OpenAiCompat::new(url, "m", None)
        .complete(&[Message::user("hello")], &[])
        .unwrap();
    assert_eq!(completion.text.as_deref(), Some("hi"));
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "{:?}",
        began.elapsed()
    );
}

#[test]
fn one_connection_carries_request_after_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = connections.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            counted.fetch_add(1, Ordering::SeqCst);
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                // every request on this connection, until the client leaves
                loop {
                    let mut length = 0usize;
                    let mut first = true;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line == "\r\n" && !first {
                            break;
                        }
                        first = false;
                        if let Some(value) =
                            line.to_ascii_lowercase().strip_prefix("content-length:")
                        {
                            length = value.trim().parse().unwrap();
                        }
                    }
                    let mut sent = vec![0u8; length];
                    reader.read_exact(&mut sent).unwrap();
                    let body =
                        json!({"choices": [{"message": {"role": "assistant", "content": "hi"}}]})
                            .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(response.as_bytes()).unwrap();
                }
            });
        }
    });
    let model = OpenAiCompat::new(url, "m", None);
    for _ in 0..3 {
        model.complete(&[Message::user("hello")], &[]).unwrap();
    }
    // each new connection is a handshake more with a real provider
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

#[test]
fn a_watcher_is_told_when_each_save_point_begins_and_ends() {
    let (_dir, ws) = workspace();
    write(&ws, "notes.txt", "original");
    let model = script(json!([
        {"tool_calls": [{"name": "write_file", "args": {"path": "notes.txt", "content": "rewritten"}}]},
        {"text": "Done."}
    ]));
    let policy = Policy::allowing([Effect::Read, Effect::Write]);
    let mut rig = rig(&ws, model, policy, Registry::builtin(), Budget::unlimited());
    let told = Arc::new(Mutex::new(Vec::new()));
    rig.agent.on_saving = Some(Arc::new({
        let told = told.clone();
        move |saving: bool| told.lock().unwrap().push(saving)
    }));
    rig.agent.run("rewrite the notes").unwrap();

    let points = events(&rig.log_path)
        .into_iter()
        .filter(|event| matches!(event, Event::Snapshot { .. }))
        .count();
    assert!(points >= 1, "no save point was taken");
    let told = told.lock().unwrap().clone();
    assert_eq!(
        told,
        [true, false].repeat(points),
        "a save point began or ended unsaid"
    );
}

#[test]
fn shortening_by_tools_drops_older_outputs_asks_no_model_and_keeps_every_message() {
    let (_guard, ws) = workspace();
    // long enough to be dropped once it is old
    let long = "alpha line\n".repeat(60);
    write(&ws, "a.txt", &long);
    let model = long_script(10, Some("SUMMARY"));
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.shorten_at = Some(500);
    rig.agent.shorten_by = ibexx::agent::ShortenBy::Tools;
    let mut messages = Vec::new();
    let outcome = rig
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    assert!(
        model.asked.lock().unwrap().is_empty(),
        "a summary was asked for"
    );
    // no message taken out: the person's, every reply, every tool's place
    assert!(messages
        .iter()
        .any(|m| m.role == ibexx::model::Role::User && m.content.contains("Read it many times.")));
    assert!(!messages.iter().any(|m| m.content.contains("SUMMARY")));
    let tools: Vec<&Message> = messages
        .iter()
        .filter(|m| m.role == ibexx::model::Role::Tool)
        .collect();
    assert_eq!(tools.len(), 10, "a tool's answer was taken out");
    let dropped = tools
        .iter()
        .filter(|m| {
            m.content
                .starts_with("[dropped to keep the conversation short")
        })
        .count();
    assert!(dropped >= 1, "nothing was dropped");
    // the latest ones stay word for word
    assert!(tools.last().unwrap().content.contains("alpha line"));
    // the line says what is gone: which tool, and of which file
    assert!(
        tools[0]
            .content
            .contains("what read_file gave back for `a.txt`, 60 lines"),
        "{}",
        tools[0].content
    );
    // the model's last request had the older outputs dropped too
    let seen = model.last_seen.lock().unwrap();
    assert!(seen.iter().any(|m| m
        .content
        .starts_with("[dropped to keep the conversation short")));
    let pruned = events(&rig.log_path)
        .into_iter()
        .filter(|event| matches!(event, Event::Pruned { .. }))
        .count();
    assert!(pruned >= 1, "the dropping was not written in the record");
}

#[test]
fn with_no_output_left_to_drop_the_older_turns_are_summarised() {
    let (_guard, ws) = workspace();
    // too short to be worth a line of its own
    write(&ws, "a.txt", "alpha");
    let model = long_script(10, Some("SUMMARY"));
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.shorten_at = Some(500);
    rig.agent.shorten_by = ibexx::agent::ShortenBy::Tools;
    let mut messages = Vec::new();
    rig.agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    // a short output is left as it is
    assert!(!messages.iter().any(|m| m
        .content
        .starts_with("[dropped to keep the conversation short")));
    // and the conversation was still too long: a summary, as the last resort
    assert!(
        !model.asked.lock().unwrap().is_empty(),
        "no summary was asked for"
    );
    assert!(messages.iter().any(|m| m.content == "SUMMARY"));
    assert_eq!(
        "tools".parse::<ibexx::agent::ShortenBy>(),
        Ok(ibexx::agent::ShortenBy::Tools)
    );
    assert!("shrink".parse::<ibexx::agent::ShortenBy>().is_err());
    // dropping outputs is how a conversation is shortened unless told otherwise
    assert_eq!(
        ibexx::agent::ShortenBy::default(),
        ibexx::agent::ShortenBy::Tools
    );
}

#[test]
fn the_agent_is_told_what_it_runs_in() {
    // asked which harness it was in, a model that was not told went looking on the disk
    let named = format!(
        "The harness you run in is Ibexx, version {}",
        env!("CARGO_PKG_VERSION")
    );
    assert!(SYSTEM_PROMPT.contains(&named), "{SYSTEM_PROMPT}");
}

/// A model that takes only so much: a longer conversation is refused in the
/// words Anthropic's API refuses one in.
struct Narrow {
    inner: Arc<Summarising>,
    most_chars: usize,
    most_messages: usize,
    refused: Mutex<usize>,
    /// What it says when it refuses.
    words: String,
}

/// How Anthropic's API refuses a prompt that is longer than the model takes.
const TOO_LONG: &str = r#"Anthropic returned HTTP 400: {"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#;

impl Model for Narrow {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        let chars: usize = messages.iter().map(|m| m.content.len()).sum();
        if chars > self.most_chars || messages.len() > self.most_messages {
            *self.refused.lock().unwrap() += 1;
            anyhow::bail!("{}", self.words);
        }
        self.inner.complete(messages, tools)
    }

    fn compact(
        &self,
        older: &[Message],
        tools: &[ToolSpec],
        instructions: &str,
    ) -> anyhow::Result<Option<Compaction>> {
        self.inner.compact(older, tools, instructions)
    }
}

fn narrow(reads: usize, most_chars: usize, most_messages: usize) -> Arc<Narrow> {
    Arc::new(Narrow {
        inner: long_script(reads, Some("SUMMARY")),
        most_chars,
        most_messages,
        refused: Mutex::new(0),
        words: TOO_LONG.to_string(),
    })
}

#[test]
fn a_conversation_the_model_refuses_as_too_long_is_shortened_and_asked_again() {
    let (_guard, ws) = workspace();
    let long = "alpha line\n".repeat(60);
    write(&ws, "a.txt", &long);
    // ten reads of 660 characters each: the model takes 4,700 characters and no more, beside
    // what every conversation opens with, so that the room for reads is the same however
    // long that is
    let model = narrow(10, SYSTEM_PROMPT.len() + 4_700, usize::MAX);
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    // on, and so far off that nothing is shortened before the model refuses:
    // as after a shortening whose wait ends past the model's limit
    rig.agent.shorten_at = Some(10_000_000);
    let mut messages = Vec::new();
    let outcome = rig
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    assert_eq!(outcome.text.as_deref(), Some("Done."));
    assert!(*model.refused.lock().unwrap() >= 1, "it was never refused");
    // by dropping old outputs, with no summary asked for
    assert!(model.inner.asked.lock().unwrap().is_empty());
    let tools: Vec<&Message> = messages
        .iter()
        .filter(|m| m.role == ibexx::model::Role::Tool)
        .collect();
    assert_eq!(tools.len(), 10);
    assert!(tools[0]
        .content
        .starts_with("[dropped to keep the conversation short"));
    assert!(tools.last().unwrap().content.contains("alpha line"));
    assert!(events(&rig.log_path)
        .iter()
        .any(|event| matches!(event, Event::Pruned { .. })));
}

#[test]
fn a_reply_cut_off_because_the_session_filled_the_model_is_shortened_and_asked_again() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", &"alpha line\n".repeat(60));
    // the prompt was let in, and the reply then had no room: the API's other
    // way of saying a session is too long, in the words the reply's error has
    let model = Arc::new(Narrow {
        words: format!(
            "the model's reply was cut off because {} before it was usable",
            ibexx::model::MEMORY_FULL
        ),
        ..Arc::into_inner(narrow(10, SYSTEM_PROMPT.len() + 4_700, usize::MAX)).unwrap()
    });
    let mut on = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    on.agent.shorten_at = Some(10_000_000);
    let mut messages = Vec::new();
    let outcome = on
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    assert_eq!(outcome.text.as_deref(), Some("Done."));
    assert!(*model.refused.lock().unwrap() >= 1, "it was never cut off");
    assert!(messages.iter().any(|m| m
        .content
        .starts_with("[dropped to keep the conversation short")));

    // the person said never to shorten: the error is theirs to read
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", &"alpha line\n".repeat(60));
    let model = Arc::new(Narrow {
        words: format!(
            "the model's reply was cut off because {} before it was usable",
            ibexx::model::MEMORY_FULL
        ),
        ..Arc::into_inner(narrow(10, SYSTEM_PROMPT.len() + 4_700, usize::MAX)).unwrap()
    });
    let mut off = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    off.agent.shorten_at = None;
    let mut messages = Vec::new();
    let error = off
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap_err();
    assert!(
        format!("{error:#}").contains(ibexx::model::MEMORY_FULL),
        "{error:#}"
    );
    assert_eq!(
        *model.refused.lock().unwrap(),
        1,
        "asked again all the same"
    );
}

#[test]
fn with_nothing_to_drop_a_conversation_refused_as_too_long_is_summarised_and_asked_again() {
    let (_guard, ws) = workspace();
    // outputs too short to be worth dropping
    write(&ws, "a.txt", "alpha");
    // the system prompt, the message, and two messages a read: the eighth read is one too many
    let model = narrow(10, usize::MAX, 16);
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.shorten_at = Some(10_000_000);
    let mut messages = Vec::new();
    let outcome = rig
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    assert_eq!(outcome.stop, Stop::Done);
    assert!(*model.refused.lock().unwrap() >= 1, "it was never refused");
    assert!(!model.inner.asked.lock().unwrap().is_empty());
    assert!(messages.iter().any(|m| m.content == "SUMMARY"));
}

#[test]
fn a_refusal_as_too_long_stands_where_shortening_is_off_or_cannot_help() {
    let (_guard, ws) = workspace();
    let long = "alpha line\n".repeat(60);
    write(&ws, "a.txt", &long);
    // the person said never to shorten: the refusal is theirs to read
    let model = narrow(10, SYSTEM_PROMPT.len() + 4_700, usize::MAX);
    let mut off = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    off.agent.shorten_at = None;
    let mut messages = Vec::new();
    let error = off
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("prompt is too long"),
        "{error:#}"
    );
    assert_eq!(
        *model.refused.lock().unwrap(),
        1,
        "asked again all the same"
    );
    assert!(!messages.iter().any(|m| m
        .content
        .starts_with("[dropped to keep the conversation short")));

    // a model that takes nothing at all: shortened as far as it goes, and then the refusal
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", &long);
    let model = narrow(10, 0, usize::MAX);
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.shorten_at = Some(10_000_000);
    let mut messages = Vec::new();
    let error = rig
        .agent
        .start(&mut messages, "Read it many times.")
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("prompt is too long"),
        "{error:#}"
    );
}

#[test]
fn outputs_are_not_dropped_again_until_the_conversation_is_half_as_long_again() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", &"alpha line\n".repeat(60));
    // every request is reported twice the size at which shortening starts,
    // whatever was dropped: dropping can never bring this one under the mark
    let model = long_script(30, None);
    let mut rig = rig(
        &ws,
        model.clone(),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.max_turns = 40;
    rig.agent.shorten_at = Some(500);
    rig.agent.shorten_by = ibexx::agent::ShortenBy::Tools;
    let mut messages = Vec::new();
    rig.agent
        .start(&mut messages, "Read it many times.")
        .unwrap();
    let pruned = events(&rig.log_path)
        .into_iter()
        .filter(|event| matches!(event, Event::Pruned { .. }))
        .count();
    // once: each time it happens the provider's cache of the prompt is lost
    // from the first dropped output on. without the wait it was 23 times in
    // these 30 turns
    assert_eq!(pruned, 1, "outputs were dropped {pruned} times in 30 turns");
}

#[test]
fn a_picture_a_tool_gave_back_is_put_aside_with_the_old_outputs() {
    let (_guard, ws) = workspace();
    // the smallest PNG there is, read as a picture
    let png = [
        0x89u8, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0,
        0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49, 0x44,
        0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0, 5, 0, 1, 0xff, 0x89, 0x99,
        0x3d, 0x1d, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    fs::write(ws.join("shot.png"), png).unwrap();
    let big = json!({"input_tokens": 1000, "output_tokens": 0});
    let mut steps = vec![
        json!({"tool_calls": [{"name": "read_file", "args": {"path": "shot.png"}}], "usage": big}),
    ];
    steps.extend(
        (0..8).map(|_| json!({"tool_calls": [{"name": "list_dir", "args": {}}], "usage": big})),
    );
    steps.push(json!({"text": "Done.", "usage": big}));
    let mut rig = rig(
        &ws,
        script(Value::Array(steps)),
        Policy::allowing([Effect::Read]),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.shorten_at = Some(500);
    let mut messages = Vec::new();
    rig.agent
        .start(&mut messages, "Look at the picture.")
        .unwrap();
    // it went with every request before: no picture was ever dropped
    let with_pictures = messages.iter().filter(|m| m.raw.is_some()).count();
    assert_eq!(
        with_pictures, 0,
        "a picture from before the cut is still sent"
    );
    let said = &messages
        .iter()
        .find(|m| m.role == ibexx::model::Role::Tool)
        .unwrap()
        .content;
    assert!(
        said.ends_with(
            "[its picture is dropped to keep the conversation short. Run it again if you need it.]"
        ),
        "{said}"
    );
    // what the tool said of it stays
    assert!(
        said.contains("shot.png") || said.to_lowercase().contains("picture"),
        "{said}"
    );
    let pruned = events(&rig.log_path)
        .into_iter()
        .find_map(|event| match event {
            Event::Pruned { outputs, chars } => Some((outputs, chars)),
            _ => None,
        })
        .expect("nothing was put aside");
    assert!(pruned.0 >= 1 && pruned.1 > 80, "{pruned:?}");
}

#[test]
fn the_line_for_a_dropped_output_names_the_command_or_pattern_it_was_for() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", &"needle here\n".repeat(60));
    let big = json!({"input_tokens": 1000, "output_tokens": 0});
    let mut steps = vec![
        json!({"tool_calls": [{"name": "search", "args": {"pattern": "needle", "path": "."}}], "usage": big}),
        json!({"tool_calls": [{"name": "shell", "args": {"command": "cat a.txt   # with `ticks`\nand more"}}], "usage": big}),
    ];
    steps.extend(
        (0..8).map(|_| json!({"tool_calls": [{"name": "list_dir", "args": {}}], "usage": big})),
    );
    steps.push(json!({"text": "Done.", "usage": big}));
    let mut rig = rig(
        &ws,
        script(Value::Array(steps)),
        Policy::allowing([Effect::Read, Effect::Irreversible]),
        Registry::builtin(),
        Budget::unlimited(),
    );
    rig.agent.shorten_at = Some(500);
    let mut messages = Vec::new();
    rig.agent.start(&mut messages, "Look around.").unwrap();
    let dropped: Vec<&str> = messages
        .iter()
        .filter(|m| {
            m.content
                .starts_with("[dropped to keep the conversation short")
        })
        .map(|m| m.content.as_str())
        .collect();
    assert!(
        dropped
            .iter()
            .any(|line| line.contains("what search gave back for `needle`,")),
        "{dropped:?}"
    );
    // a look can be had again; a command that ran is not to be run again for its output
    assert!(
        dropped
            .iter()
            .any(|line| line.contains("what search gave back")
                && line.ends_with("Run it again if you need it.]")),
        "{dropped:?}"
    );
    assert!(
        dropped
            .iter()
            .any(|line| line.contains("what shell gave back")
                && line.contains("do not run it again only to see this")),
        "{dropped:?}"
    );
    // on one line, and with nothing that would end the quoting
    assert!(
        dropped
            .iter()
            .any(|line| line
                .contains("what shell gave back for `cat a.txt # with 'ticks' and more`,")),
        "{dropped:?}"
    );
}

#[test]
fn a_command_that_holds_too_much_memory_is_ended_and_says_so() {
    let (_guard, ws) = workspace();
    let most = 300 * 1024 * 1024;
    // a shell variable that grows by about 20 MB a step, without end
    let hog =
        "c=$(head -c 20000000 /dev/zero | tr '\\0' a); x=; while :; do x=$x$c; sleep 0.05; done";
    let started = std::time::Instant::now();
    let ran = ibexx::tools::run_sh_within(&ws, hog, Duration::from_secs(120), Some(most)).unwrap();
    // ended for its memory, long before its time was up
    let held = ran.over_memory.expect("ended for its memory");
    assert!(held > most, "{held}");
    assert!(!ran.timed_out);
    assert_eq!(ran.code, None);
    assert!(
        started.elapsed() < Duration::from_secs(90),
        "{:?}",
        started.elapsed()
    );
    // whoever ran it is told why, and where the limit is set
    let why = ran.over_memory_words().unwrap();
    assert!(
        why.contains("of memory") && why.contains("command_memory_gb"),
        "{why}"
    );

    // a command that holds little is left alone, with a limit and with none
    for limit in [Some(most), None] {
        let small =
            ibexx::tools::run_sh_within(&ws, "echo fine", Duration::from_secs(30), limit).unwrap();
        assert_eq!((small.code, small.over_memory), (Some(0), None));
    }
}

#[test]
fn search_shows_the_lines_around_a_match_keeps_to_some_files_and_can_list_or_count() {
    let (_guard, ws) = workspace();
    write(
        &ws,
        "src/a.py",
        "import os\n\ndef first():\n    value = 1\n    return value\n\ndef second():\n    Value = 2\n    return Value\n",
    );
    write(&ws, "src/b.txt", "value in a text file\n");
    write(&ws, "docs/c.py", "value = 3\nvalue = 4\n");
    let tools = Registry::builtin();
    let ctx = ToolCtx::new(&ws);
    let search = |args: Value| tools.get("search").unwrap().run(&ctx, &args).unwrap();

    // the lines around each match, the match marked as before and the rest
    // as `grep -C` marks them, with the indentation they have in the file
    let around = search(json!({"pattern": "value = 1", "context": 1}));
    assert_eq!(
        around,
        "src/a.py-3- def first():\nsrc/a.py:4:     value = 1\nsrc/a.py-5-     return value"
    );
    // two stretches that do not touch are set apart, and two that do are one
    let apart = search(json!({"pattern": "import os|Value = 2", "context": 1}));
    assert!(
        apart.contains("src/a.py-2- \n--\nsrc/a.py-7- def second():"),
        "{apart}"
    );
    let joined =
        search(json!({"pattern": "value = 1|return value", "context": 1, "path": "src/a.py"}));
    assert_eq!(joined.matches("--").count(), 0, "{joined}");
    assert_eq!(joined.lines().count(), 4, "{joined}");

    // only some files
    let only = search(json!({"pattern": "value", "glob": "*.txt"}));
    assert_eq!(only, "src/b.txt:1: value in a text file");
    // whatever its case
    let any_case = search(json!({"pattern": "VALUE = 2", "ignore_case": true}));
    assert_eq!(any_case, "src/a.py:8: Value = 2");
    assert_eq!(search(json!({"pattern": "VALUE = 2"})), "No matches.");

    // the files alone, and how many matches each holds
    let files = search(json!({"pattern": "value", "mode": "files", "glob": "*.py"}));
    assert_eq!(files, "docs/c.py\nsrc/a.py");
    let counted =
        search(json!({"pattern": "value", "mode": "count", "max_results": 1, "glob": "*.py"}));
    assert_eq!(counted, "docs/c.py: 2\n[showing the first 1 of 2 files]");
    // a mode it does not have is refused, not taken for the usual one
    let refused = tools
        .get("search")
        .unwrap()
        .run(&ctx, &json!({"pattern": "value", "mode": "lines"}))
        .unwrap_err();
    assert!(format!("{refused:#}").contains("matches, files or count"));
}

#[test]
fn a_greeting_is_answered_in_words() {
    // told nothing of a message that asks for no work, a model answered "hi"
    // with 16 tool calls through the person's uncommitted changes (issue 207)
    assert!(
        SYSTEM_PROMPT.contains(
            "A message that asks for no work, such as a greeting, is answered in words, with no tool calls."
        ),
        "{SYSTEM_PROMPT}"
    );
}

#[test]
fn a_folder_below_its_repositorys_top_is_told_so_and_a_path_from_the_top_says_why_it_is_not_there()
{
    // a repository whose top is one folder above the one the agent works in,
    // as a tester opened it: git names files from the top
    let (_guard, top) = workspace();
    fs::create_dir_all(top.join(".git")).unwrap();
    write(&top, "README.md", "# the project\n");
    write(&top, "pkg/a.py", "x = 1\n");
    let ws = top.join("pkg");
    let nested = rig(
        &ws,
        script(json!([{"text": "Hello."}])),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    nested.agent.start(&mut messages, "hi").unwrap();
    let first = messages[0].content.clone();
    assert!(first.starts_with(SYSTEM_PROMPT));
    assert!(
        first.contains(
            "The folder you work in is `pkg/` of a git repository whose top is above it."
        ),
        "{first}"
    );
    // carried on later, the first message is written the same
    let mut carried = vec![Message::system(first.clone()), Message::user("hi")];
    ibexx::agent::own_brief(&mut carried, &ibexx::tools::folder_note(&ws));
    assert_eq!(carried[0].content, first);

    // a path git gave, from the top: the read says why it is not here
    let ctx = ToolCtx::new(ws.clone());
    let read = ibexx::tools::ReadFile;
    let said = read
        .run(&ctx, &json!({"path": "README.md"}))
        .unwrap_err()
        .to_string();
    assert!(said.contains("`README.md` is not in this folder"), "{said}");
    assert!(said.contains("`pkg/`"), "{said}");
    let listed = ibexx::tools::ListDir
        .run(&ctx, &json!({"path": "pkg"}))
        .unwrap_err()
        .to_string();
    assert!(listed.contains("`pkg` is not in this folder"), "{listed}");
    // a file that is nowhere is not said to be above
    let nowhere = read
        .run(&ctx, &json!({"path": "missing.md"}))
        .unwrap_err()
        .to_string();
    assert!(!nowhere.contains("not in this folder"), "{nowhere}");
    // and what is in the folder reads as ever
    assert_eq!(read.run(&ctx, &json!({"path": "a.py"})).unwrap(), "x = 1\n");

    // the top of a repository is told nothing more
    let at_top = rig(
        &top,
        script(json!([{"text": "Hello."}])),
        Policy::read_only(),
        Registry::builtin(),
        Budget::unlimited(),
    );
    let mut messages = Vec::new();
    at_top.agent.start(&mut messages, "hi").unwrap();
    assert_eq!(messages[0].content, SYSTEM_PROMPT);
}
