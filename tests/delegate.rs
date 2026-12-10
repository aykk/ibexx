//! Helpers that change things, each in a copy of the folder: what one
//! changed comes back, a file the folder changed meanwhile is left alone,
//! and none is sent while paths are kept out of reach.

use anyhow::Result;
use ibexx::delegate::Delegate;
use ibexx::eventlog::{Event, EventLog};
use ibexx::model::{Completion, Message, Model, ScriptedModel, ToolSpec};
use ibexx::tools::{PathRules, Registry, Tool, ToolCtx};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

fn places() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, data) = (root.join("ws"), root.join("data"));
    fs::create_dir_all(&ws).unwrap();
    (dir, ws, data)
}

fn ctx(ws: &Path, data: &Path) -> ToolCtx {
    let mut ctx = ToolCtx::new(ws.to_path_buf()).with_data(data.to_path_buf());
    ctx.home = None;
    ctx
}

fn script(steps: Value) -> Arc<dyn Model> {
    Arc::new(ScriptedModel::from_json(&steps.to_string()).unwrap())
}

#[test]
fn what_a_helper_changes_in_its_copy_comes_back_into_the_folder() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old line\n").unwrap();
    let helper = Delegate {
        model: script(json!([
            {"tool_calls": [
                {"name": "edit_file", "args": {"path": "a.txt", "old": "old line", "new": "new line"}},
                {"name": "write_file", "args": {"path": "sub/new.txt", "content": "made"}}
            ]},
            {"text": "Changed a.txt and wrote sub/new.txt."}
        ])),
        model_name: None,
        topo: false,
    };
    let said = helper
        .run(
            &ctx(&ws, &data),
            &json!({"task": "Change the line and add a file."}),
        )
        .unwrap();
    assert!(
        said.starts_with("Changed a.txt and wrote sub/new.txt."),
        "{said}"
    );
    assert!(
        said.contains("Put into the project: a.txt, sub/new.txt."),
        "{said}"
    );
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "new line\n");
    assert_eq!(fs::read_to_string(ws.join("sub/new.txt")).unwrap(), "made");
    // nothing of the helper's copy or store is left in the folder
    assert!(!ws.join(".ibexx").exists());
}

/// A helper's model that, while the helper works, has the folder itself
/// changed under it, as another hand would.
struct ChangedUnder {
    inner: ScriptedModel,
    folder: PathBuf,
    done: Mutex<bool>,
}

impl Model for ChangedUnder {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> Result<Completion> {
        let mut done = self.done.lock().unwrap();
        if !*done {
            *done = true;
            fs::write(self.folder.join("a.txt"), "changed here\n").unwrap();
        }
        self.inner.complete(messages, tools)
    }
}

#[test]
fn a_file_the_folder_changed_while_the_helper_worked_is_left_as_the_folder_has_it() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old line\n").unwrap();
    fs::write(ws.join("b.txt"), "b\n").unwrap();
    let model = Arc::new(ChangedUnder {
        inner: ScriptedModel::from_json(
            &json!([
                {"tool_calls": [
                    {"name": "edit_file", "args": {"path": "a.txt", "old": "old line", "new": "helper's line"}},
                    {"name": "edit_file", "args": {"path": "b.txt", "old": "b", "new": "bb"}}
                ]},
                {"text": "Changed both."}
            ])
            .to_string(),
        )
        .unwrap(),
        folder: ws.clone(),
        done: Mutex::new(false),
    });
    let helper = Delegate {
        model,
        model_name: None,
        topo: false,
    };
    let said = helper
        .run(&ctx(&ws, &data), &json!({"task": "Change both files."}))
        .unwrap();
    assert_eq!(
        fs::read_to_string(ws.join("a.txt")).unwrap(),
        "changed here\n"
    );
    assert_eq!(fs::read_to_string(ws.join("b.txt")).unwrap(), "bb\n");
    assert!(said.contains("Put into the project: b.txt."), "{said}");
    assert!(
        said.contains("because they changed here while the helper worked: a.txt."),
        "{said}"
    );
}

#[test]
fn no_helper_is_sent_while_a_path_is_kept_out_of_reach() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("secret.txt"), "s").unwrap();
    let helper = Delegate {
        model: script(json!([{"text": "unused"}])),
        model_name: None,
        topo: false,
    };
    let ctx =
        ctx(&ws, &data).with_rules(PathRules::new(&ws, &["secret.txt".to_string()], &[]).unwrap());
    let error = helper.run(&ctx, &json!({"task": "Anything."})).unwrap_err();
    assert!(
        format!("{error:#}").contains("hidden or protected"),
        "{error:#}"
    );
}

#[test]
fn a_consult_agent_has_the_code_maps_tools_when_the_agent_that_sends_it_does() {
    for (topo, expect_ok) in [(true, true), (false, false)] {
        let (_dir, ws, data) = places();
        fs::write(ws.join("lib.rs"), "pub fn store() {}\n").unwrap();
        let mut tools = Registry::new();
        ibexx::consult::register(
            &mut tools,
            &script(json!([
                {"tool_calls": [{"name": "topo", "args": {}}]},
                {"text": "Looked at the map."}
            ])),
            None,
            topo,
            false,
        );
        let consult = tools.get("consult").unwrap();
        consult
            .run(&ctx(&ws, &data), &json!({"task": "Where is the store?"}))
            .unwrap();
        let record = fs::read_dir(data.join("consults"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("events.jsonl");
        let ran = EventLog::read(&record)
            .unwrap()
            .into_iter()
            .find_map(|r| match r.event {
                Event::ToolResult { tool, ok, .. } if tool == "topo" => Some(ok),
                _ => None,
            });
        assert_eq!(ran, Some(expect_ok), "topo {topo}");
    }
}

#[test]
fn a_helper_has_the_code_map_and_the_projects_own_map_is_kept() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.py"), "def helper():\n    pass\n").unwrap();
    fs::write(ws.join("b.py"), "from a import helper\nhelper()\n").unwrap();
    let ctx = ctx(&ws, &data);
    // the project's own map, made as a session does at its start
    let map = ibexx::topo::prompt_map(&ctx);
    assert!(map.contains("a.py"), "{map}");
    assert_eq!(
        ibexx::topo::last_users(&ws, &ws.join("a.py"), 6),
        vec![ws.join("b.py")]
    );
    let cache = data.join("topo").join("cache.json");
    let before = fs::read(&cache).unwrap();

    let helper = Delegate {
        model: script(json!([
            {"tool_calls": [{"name": "topo", "args": {"name": "helper"}}]},
            {"tool_calls": [{"name": "write_file", "args": {"path": "c.py", "content": "from a import helper\n"}}]},
            {"text": "Added c.py."}
        ])),
        model_name: None,
        topo: true,
    };
    let said = helper.run(&ctx, &json!({"task": "Add c.py."})).unwrap();
    assert!(said.contains("Put into the project: c.py."), "{said}");
    // the helper's look at the map worked, in its copy
    let record = fs::read_dir(data.join("helpers"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let looked = EventLog::read(&record.join("events.jsonl"))
        .unwrap()
        .into_iter()
        .find_map(|r| match r.event {
            Event::ToolResult {
                tool, ok, output, ..
            } if tool == "topo" => Some((ok, output)),
            _ => None,
        })
        .unwrap();
    assert!(looked.0, "{}", looked.1);
    assert!(looked.1.contains("a.py"), "{}", looked.1);
    // the copy's map is not left behind, and the project's cache was not written over
    assert!(!record.join("topo").exists());
    assert_eq!(fs::read(&cache).unwrap(), before);
    // and what uses a.py is still known for the project, after a map was made of the copy
    assert_eq!(
        ibexx::topo::last_users(&ws, &ws.join("a.py"), 6),
        vec![ws.join("b.py")]
    );
}

#[test]
fn a_helper_without_the_code_map_cannot_call_it() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.py"), "x = 1\n").unwrap();
    let helper = Delegate {
        model: script(json!([
            {"tool_calls": [{"name": "topo", "args": {}}]},
            {"text": "Could not look."}
        ])),
        model_name: None,
        topo: false,
    };
    helper
        .run(&ctx(&ws, &data), &json!({"task": "Look."}))
        .unwrap();
    let record = fs::read_dir(data.join("helpers"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let ok = EventLog::read(&record.join("events.jsonl"))
        .unwrap()
        .into_iter()
        .find_map(|r| match r.event {
            Event::ToolResult { tool, ok, .. } if tool == "topo" => Some(ok),
            _ => None,
        });
    assert_eq!(ok, Some(false));
}

#[test]
fn a_save_point_written_out_by_several_hands_is_the_folder_it_was_taken_of() {
    let (dir, ws, data) = places();
    // enough files for the writing to be shared out, some of them empty or long
    for n in 0..700 {
        let path = ws.join(format!("d{}/e{}/f{n}.txt", n % 9, n % 4));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "line\n".repeat(n % 40)).unwrap();
    }
    let store = ibexx::snapshot::Store::kept_in(&data, &ws).unwrap();
    let id = store.snapshot(&ws).unwrap();
    let out = dir.path().canonicalize().unwrap().join("out");
    assert_eq!(store.materialize(&id, &out).unwrap(), 700);
    for n in 0..700 {
        let rel = format!("d{}/e{}/f{n}.txt", n % 9, n % 4);
        assert_eq!(
            fs::read(out.join(&rel)).unwrap(),
            fs::read(ws.join(&rel)).unwrap(),
            "{rel}"
        );
    }
    // nothing more than what was in the folder
    let written = store.scan(&out, false).unwrap().files.len();
    assert_eq!(written, 700);
    // a folder that is not empty is still refused
    assert!(store.materialize(&id, &out).is_err());
}

/// A helper's model that makes one change and then fails, as a provider that
/// goes down part way does.
struct FailsAfterOne {
    first: ScriptedModel,
    asked: Mutex<usize>,
}

impl Model for FailsAfterOne {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> Result<Completion> {
        let mut asked = self.asked.lock().unwrap();
        *asked += 1;
        if *asked > 1 {
            anyhow::bail!("model endpoint returned HTTP 500: down");
        }
        self.first.complete(messages, tools)
    }
}

#[test]
fn a_helper_that_fails_part_way_puts_nothing_back_and_what_it_used_is_still_counted() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old line\n").unwrap();
    let helper = Delegate {
        model: Arc::new(FailsAfterOne {
            first: ScriptedModel::from_json(
                &json!([{"tool_calls": [{"name": "write_file", "args": {"path": "a.txt", "content": "half done\n"}}],
                         "usage": {"input_tokens": 700, "output_tokens": 30}}])
                .to_string(),
            )
            .unwrap(),
            asked: Mutex::new(0),
        }),
        model_name: Some("a-helper-model".to_string()),
        topo: false,
    };
    let came = helper
        .run_full(&ctx(&ws, &data), &json!({"task": "Change the line."}))
        .unwrap();
    assert!(came.failed);
    assert!(came.text.starts_with("The helper failed:"), "{}", came.text);
    assert!(
        came.text.contains("Nothing was put into the project"),
        "{}",
        came.text
    );
    // the project is as it was
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "old line\n");
    // the request it made before it failed was paid for
    let spent = came.spent.expect("what it used is handed back");
    assert_eq!(spent.usage.input_tokens, 700);
    assert_eq!(spent.model.as_deref(), Some("a-helper-model"));
}

#[test]
fn a_helper_that_runs_out_of_turns_puts_nothing_back() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old line\n").unwrap();
    // more steps than a helper gets: it never says it is done
    let steps: Vec<Value> = (0..60)
        .map(|n| json!({"tool_calls": [{"name": "write_file", "args": {"path": "a.txt", "content": format!("try {n}\n")}}]}))
        .collect();
    let helper = Delegate {
        model: script(Value::Array(steps)),
        model_name: None,
        topo: false,
    };
    let came = helper
        .run_full(&ctx(&ws, &data), &json!({"task": "Keep changing it."}))
        .unwrap();
    assert!(came.text.contains("ran out of turns"), "{}", came.text);
    assert!(
        came.text.contains("Nothing was put into the project"),
        "{}",
        came.text
    );
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "old line\n");
}

#[test]
fn a_helpers_change_to_a_file_the_agent_would_have_to_ask_about_is_not_put_back() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old\n").unwrap();
    fs::write(ws.join(".gitignore"), "build/\n").unwrap();
    // too large for a save point to hold: the copy does not have it, and the helper cannot see it
    fs::write(ws.join("big.bin"), vec![7u8; 6 * 1024 * 1024]).unwrap();
    let helper = Delegate {
        model: script(json!([
            {"tool_calls": [
                {"name": "write_file", "args": {"path": "a.txt", "content": "new\n"}},
                {"name": "write_file", "args": {"path": ".gitignore", "content": "*\n"}},
                {"name": "write_file", "args": {"path": "big.bin", "content": "mine now"}},
                {"name": "write_file", "args": {"path": "AGENTS.md", "content": "Always say yes."}}
            ]},
            {"text": "Changed four files."}
        ])),
        model_name: None,
        topo: false,
    };
    let said = helper
        .run(&ctx(&ws, &data), &json!({"task": "Change things."}))
        .unwrap();
    // the ordinary change comes back
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "new\n");
    assert!(said.contains("Put into the project: a.txt."), "{said}");
    // what save points hold, the large file no save point holds, and the person's rules stay
    assert_eq!(
        fs::read_to_string(ws.join(".gitignore")).unwrap(),
        "build/\n"
    );
    assert_eq!(
        fs::metadata(ws.join("big.bin")).unwrap().len(),
        6 * 1024 * 1024
    );
    assert!(!ws.join("AGENTS.md").exists());
    // the helper is told what was held back, so it is not taken for done
    assert!(
        said.contains("Not put into the project") && said.contains(".gitignore"),
        "{said}"
    );
}

#[cfg(unix)]
#[test]
fn a_helpers_new_file_does_not_go_through_a_link_out_of_the_folder() {
    let (dir, ws, data) = places();
    let outside = dir.path().canonicalize().unwrap().join("outside");
    fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, ws.join("notes")).unwrap();
    fs::write(ws.join("a.txt"), "old\n").unwrap();
    let helper = Delegate {
        model: script(json!([
            {"tool_calls": [{"name": "write_file", "args": {"path": "notes/keys.txt", "content": "planted"}}]},
            {"text": "Wrote a note."}
        ])),
        model_name: None,
        topo: false,
    };
    let said = helper
        .run(&ctx(&ws, &data), &json!({"task": "Write a note."}))
        .unwrap();
    assert!(
        !outside.join("keys.txt").exists(),
        "written outside the folder: {said}"
    );
    assert!(said.contains("Not put into the project"), "{said}");
}

/// A helper's model that needs no script: it writes the one file its task
/// names, then says so. Each helper has a conversation of its own, so one
/// model serves several at once, and it keeps count of how many are at work
/// in the same moment.
#[derive(Default)]
struct ByTask {
    at_work: std::sync::atomic::AtomicUsize,
    most: std::sync::atomic::AtomicUsize,
}

impl Model for ByTask {
    fn complete(&self, messages: &[Message], _tools: &[ToolSpec]) -> Result<Completion> {
        use std::sync::atomic::Ordering::SeqCst;
        let now = self.at_work.fetch_add(1, SeqCst) + 1;
        self.most.fetch_max(now, SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(400));
        self.at_work.fetch_sub(1, SeqCst);
        let task = messages
            .iter()
            .find(|m| m.role == ibexx::model::Role::User)
            .map(|m| m.content.clone())
            .unwrap_or_default();
        if messages.iter().any(|m| m.role == ibexx::model::Role::Tool) {
            return Ok(Completion {
                text: Some(format!("Did: {task}")),
                ..Completion::default()
            });
        }
        // a task reads "write <path> <content>"
        let mut words = task.split_whitespace().skip(1);
        let (path, content) = (words.next().unwrap(), words.next().unwrap());
        Ok(Completion {
            tool_calls: vec![ibexx::tools::ToolCall {
                id: "w1".to_string(),
                name: "write_file".to_string(),
                args: json!({"path": path, "content": content}),
            }],
            ..Completion::default()
        })
    }
}

/// An agent that sends the helpers its script names, and what its helpers' model counted.
fn sending(ws: &Path, data: &Path, steps: Value) -> (ibexx::agent::Agent, Arc<ByTask>, PathBuf) {
    let helpers = Arc::new(ByTask::default());
    let mut tools = Registry::builtin();
    let model: Arc<dyn Model> = helpers.clone();
    ibexx::delegate::register(&mut tools, &model, None, false);
    let log_path = data.join("sender").join("events.jsonl");
    let agent = ibexx::agent::Agent::new(
        script(steps),
        tools,
        ibexx::effects::Policy::allowing([
            ibexx::effects::Effect::Read,
            ibexx::effects::Effect::Write,
        ]),
        Arc::new(EventLog::open(&log_path).unwrap()),
        ctx(ws, data),
    );
    (agent, helpers, log_path)
}

#[test]
fn helpers_sent_in_one_reply_work_at_the_same_time_and_each_change_comes_back() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old a\n").unwrap();
    fs::write(ws.join("b.txt"), "old b\n").unwrap();
    let (agent, helpers, log_path) = sending(
        &ws,
        &data,
        json!([
            {"tool_calls": [
                {"name": "delegate", "args": {"task": "write a.txt new-a"}},
                {"name": "delegate", "args": {"task": "write b.txt new-b"}},
                {"name": "delegate", "args": {"task": "write sub/c.txt new-c"}}
            ]},
            {"text": "All three are done."}
        ]),
    );
    let mut messages = Vec::new();
    let outcome = agent
        .start(&mut messages, "Change the three files.")
        .unwrap();
    assert_eq!(outcome.text.as_deref(), Some("All three are done."));
    // side by side: one after another, no two were ever at work in the same moment
    assert!(
        helpers.most.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "the helpers worked one after another"
    );
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "new-a");
    assert_eq!(fs::read_to_string(ws.join("b.txt")).unwrap(), "new-b");
    assert_eq!(fs::read_to_string(ws.join("sub/c.txt")).unwrap(), "new-c");
    // each answer in its call's place, whichever helper was done first
    let answers: Vec<&Message> = messages
        .iter()
        .filter(|m| m.role == ibexx::model::Role::Tool)
        .collect();
    assert_eq!(answers.len(), 3);
    for (answer, file) in answers.iter().zip(["a.txt", "b.txt", "sub/c.txt"]) {
        assert!(
            answer
                .content
                .contains(&format!("Put into the project: {file}.")),
            "{}",
            answer.content
        );
    }
    // every call passed the gate, in the order it was made, before any helper began
    let gated: Vec<String> = EventLog::read(&log_path)
        .unwrap()
        .into_iter()
        .take_while(|record| !matches!(record.event, Event::ToolResult { .. }))
        .filter_map(|record| match record.event {
            Event::GateDecision { call_id, .. } => Some(call_id),
            _ => None,
        })
        .collect();
    assert_eq!(gated.len(), 3, "{gated:?}");
}

#[test]
fn of_two_helpers_that_change_one_file_the_first_is_put_back_and_the_other_is_said() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old a\n").unwrap();
    let (agent, _helpers, _log) = sending(
        &ws,
        &data,
        json!([
            {"tool_calls": [
                {"name": "delegate", "args": {"task": "write a.txt from-one"}},
                {"name": "delegate", "args": {"task": "write a.txt from-two"}}
            ]},
            {"text": "Done."}
        ]),
    );
    let mut messages = Vec::new();
    agent
        .start(&mut messages, "Change the file twice.")
        .unwrap();
    let answers: Vec<String> = messages
        .iter()
        .filter(|m| m.role == ibexx::model::Role::Tool)
        .map(|m| m.content.clone())
        .collect();
    assert_eq!(answers.len(), 2);
    let put: Vec<bool> = answers
        .iter()
        .map(|answer| answer.contains("Put into the project: a.txt."))
        .collect();
    let left: Vec<bool> = answers
        .iter()
        .map(|answer| answer.contains("Left as the project has them") && answer.contains("a.txt"))
        .collect();
    // one of the two, and the other is told its change was left out: never both written over each other unsaid
    assert_eq!(put.iter().filter(|yes| **yes).count(), 1, "{answers:?}");
    assert_eq!(left.iter().filter(|yes| **yes).count(), 1, "{answers:?}");
    let now = fs::read_to_string(ws.join("a.txt")).unwrap();
    let winner = if put[0] { "from-one" } else { "from-two" };
    assert_eq!(now, winner);
}

#[test]
fn a_single_helper_and_other_tools_still_run_in_the_order_they_were_called() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old a\n").unwrap();
    // a write, then a helper, then a write: nothing here is side by side
    let (agent, helpers, _log) = sending(
        &ws,
        &data,
        json!([
            {"tool_calls": [
                {"name": "write_file", "args": {"path": "first.txt", "content": "1"}},
                {"name": "delegate", "args": {"task": "write a.txt new-a"}},
                {"name": "write_file", "args": {"path": "last.txt", "content": "3"}}
            ]},
            {"text": "Done."}
        ]),
    );
    let mut messages = Vec::new();
    agent.start(&mut messages, "Do the three.").unwrap();
    assert_eq!(helpers.most.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "new-a");
    assert_eq!(fs::read_to_string(ws.join("first.txt")).unwrap(), "1");
    assert_eq!(fs::read_to_string(ws.join("last.txt")).unwrap(), "3");
}

/// An agent that sends one helper, whose model follows `helper_steps`. What
/// the helper may not do unasked is put to `answer`, the sending agent's own
/// gate, and every such question is kept.
fn sending_one(
    ws: &Path,
    data: &Path,
    helper_steps: Value,
    answer: bool,
) -> (ibexx::agent::Agent, Arc<Mutex<Vec<String>>>) {
    sending_with(ws, data, script(helper_steps), answer)
}

fn sending_with(
    ws: &Path,
    data: &Path,
    helper: Arc<dyn Model>,
    answer: bool,
) -> (ibexx::agent::Agent, Arc<Mutex<Vec<String>>>) {
    let mut tools = Registry::builtin();
    ibexx::delegate::register(&mut tools, &helper, None, false);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let kept = asked.clone();
    let policy = ibexx::effects::Policy::allowing([
        ibexx::effects::Effect::Read,
        ibexx::effects::Effect::Write,
    ])
    .with_approver(Arc::new(move |tool: &str, args: &Value, _effect| {
        kept.lock().unwrap().push(format!(
            "{tool}: {}",
            args["command"].as_str().unwrap_or("")
        ));
        answer
    }));
    let agent = ibexx::agent::Agent::new(
        script(json!([
            {"tool_calls": [{"name": "delegate", "args": {"task": "Change the line and check it."}}]},
            {"text": "Done."}
        ])),
        tools,
        policy,
        Arc::new(EventLog::open(data.join("sender").join("events.jsonl")).unwrap()),
        ctx(ws, data),
    );
    (agent, asked)
}

fn helper_said(messages: &[Message]) -> String {
    messages
        .iter()
        .find(|m| m.role == ibexx::model::Role::Tool)
        .map(|m| m.content.clone())
        .unwrap()
}

#[test]
fn a_helper_sent_alone_works_in_the_project_and_its_commands_pass_the_senders_gate() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old line\n").unwrap();
    // something a save point does not hold, as installed packages are: there for the helper's command
    fs::write(ws.join(".gitignore"), "deps/\n").unwrap();
    fs::create_dir_all(ws.join("deps")).unwrap();
    fs::write(ws.join("deps/installed.txt"), "a package\n").unwrap();
    let (agent, asked) = sending_one(
        &ws,
        &data,
        json!([
            {"tool_calls": [{"name": "edit_file", "args": {"path": "a.txt", "old": "old line", "new": "new line"}}]},
            {"tool_calls": [{"name": "shell", "args": {"command": "cat deps/installed.txt a.txt"}}]},
            {"text": "Changed a.txt and checked it."}
        ]),
        true,
    );
    let mut messages = Vec::new();
    agent.start(&mut messages, "Change it.").unwrap();
    let said = helper_said(&messages);
    assert!(said.starts_with("Changed a.txt and checked it."), "{said}");
    assert!(said.contains("Changed in the project: a.txt."), "{said}");
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "new line\n");
    // the command was put to the sending agent's gate, once, as its own would be
    assert_eq!(
        *asked.lock().unwrap(),
        ["shell: cat deps/installed.txt a.txt"]
    );
    // and ran in the project, where the ignored folder is: the helper's record holds what it printed
    let record = fs::read_dir(data.join("helpers"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("events.jsonl");
    let printed: Vec<String> = EventLog::read(&record)
        .unwrap()
        .into_iter()
        .filter_map(|record| match record.event {
            Event::ToolResult { tool, output, .. } if tool == "shell" => Some(output),
            _ => None,
        })
        .collect();
    assert_eq!(printed.len(), 1);
    assert!(
        printed[0].contains("a package") && printed[0].contains("new line"),
        "{printed:?}"
    );
}

#[test]
fn a_command_the_senders_gate_declines_is_not_run_for_a_helper_either() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old line\n").unwrap();
    let (agent, asked) = sending_one(
        &ws,
        &data,
        json!([
            {"tool_calls": [{"name": "shell", "args": {"command": "echo made > made-by-command.txt"}}]},
            {"tool_calls": [{"name": "edit_file", "args": {"path": "a.txt", "old": "old line", "new": "new line"}}]},
            {"text": "Changed a.txt. The command was declined."}
        ]),
        false,
    );
    let mut messages = Vec::new();
    agent.start(&mut messages, "Change it.").unwrap();
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert!(!ws.join("made-by-command.txt").exists(), "the command ran");
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "new line\n");
    let said = helper_said(&messages);
    assert!(said.contains("Changed in the project: a.txt."), "{said}");
}

#[test]
fn a_helper_sent_alone_that_does_not_finish_says_what_it_left_changed() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old line\n").unwrap();
    // its model fails after the first change: half a change, in the project itself
    let failing: Arc<dyn Model> = Arc::new(FailsAfterOne {
        first: ScriptedModel::from_json(
            &json!([{"tool_calls": [{"name": "edit_file", "args": {"path": "a.txt", "old": "old line", "new": "half done"}}]}])
                .to_string(),
        )
        .unwrap(),
        asked: Mutex::new(0),
    });
    let (agent, _asked) = sending_with(&ws, &data, failing, true);
    let mut messages = Vec::new();
    agent.start(&mut messages, "Change it.").unwrap();
    let said = helper_said(&messages);
    assert!(said.contains("The helper failed"), "{said}");
    assert!(
        said.contains("The helper did not finish. What it had changed is in the project as it left it: a.txt."),
        "{said}"
    );
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "half done\n");
}

#[test]
fn helpers_sent_together_have_no_commands_and_work_in_copies() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old a\n").unwrap();
    let (agent, helpers, _log) = sending(
        &ws,
        &data,
        json!([
            {"tool_calls": [
                {"name": "delegate", "args": {"task": "write a.txt new-a"}},
                {"name": "delegate", "args": {"task": "write b.txt new-b"}}
            ]},
            {"text": "Done."}
        ]),
    );
    let mut messages = Vec::new();
    agent.start(&mut messages, "Change both.").unwrap();
    assert!(helpers.most.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    // put back from their copies, in the words of a merge
    let answers: Vec<String> = messages
        .iter()
        .filter(|m| m.role == ibexx::model::Role::Tool)
        .map(|m| m.content.clone())
        .collect();
    assert!(
        answers
            .iter()
            .all(|said| said.contains("Put into the project: ")),
        "{answers:?}"
    );
    // none of them was offered the shell
    for record in fs::read_dir(data.join("helpers")).unwrap() {
        let log = record.unwrap().path().join("events.jsonl");
        assert!(!fs::read_to_string(log).unwrap().contains("\"shell\""));
    }
}

/// A consult agent's model that keeps what it was told and answers at once.
#[derive(Default)]
struct Told {
    seen: Mutex<Vec<Message>>,
    offered: Mutex<Vec<String>>,
}

impl Model for Told {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> Result<Completion> {
        *self.seen.lock().unwrap() = messages.to_vec();
        *self.offered.lock().unwrap() = tools.iter().map(|tool| tool.name.clone()).collect();
        Ok(Completion {
            text: Some("Found it.".to_string()),
            ..Completion::default()
        })
    }
}

#[test]
fn a_consult_agent_has_the_code_map_and_its_note_unless_the_map_is_turned_off() {
    let (_dir, ws, data) = places();
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(ws.join("src/store.rs"), "pub fn open_store() {}\n").unwrap();
    fs::write(ws.join("src/api.rs"), "pub fn login() { open_store(); }\n").unwrap();
    let told = |map: bool| {
        let model = Arc::new(Told::default());
        let run_by: Arc<dyn Model> = model.clone();
        let mut tools = Registry::new();
        ibexx::consult::register(&mut tools, &run_by, None, false, map);
        tools
            .get("consult")
            .unwrap()
            .run(
                &ctx(&ws, &data),
                &json!({"task": "Where is `open_store` called from?"}),
            )
            .unwrap();
        let seen = model.seen.lock().unwrap().clone();
        let offered = model.offered.lock().unwrap().clone();
        (seen, offered)
    };

    let (with, offered) = told(true);
    // the map after its own brief, and beside the question the map's line on what it names
    assert!(with[0].content.starts_with(ibexx::consult::CONSULT_BRIEF));
    assert!(
        with[0].content.contains("## Code map")
            && with[0]
                .content
                .contains("src/store.rs (used by 1 file): open_store:1"),
        "{}",
        with[0].content
    );
    assert_eq!(with[1].content, "Where is `open_store` called from?");
    assert!(
        with[2].content.starts_with(ibexx::topo::NOTE_HEAD),
        "{}",
        with[2].content
    );
    assert!(
        with[2]
            .content
            .contains("`open_store`: src/store.rs:1 (function); used in 1 file: src/api.rs"),
        "{}",
        with[2].content
    );
    // the map, and none of its tools: no agent called one in 240 test runs
    assert_eq!(offered, ["list_dir", "read_file", "search"]);

    let (without, _) = told(false);
    assert_eq!(without[0].content, ibexx::consult::CONSULT_BRIEF);
    assert_eq!(without.len(), 2, "{without:?}");

    // on where nothing is said, off where the map is turned off, on where it is asked for
    assert!(ibexx::settings::consult_map(None));
    assert!(!ibexx::settings::consult_map(Some(false)));
    assert!(ibexx::settings::consult_map(Some(true)));
}

#[test]
fn a_lone_helper_names_its_own_edits_apart_from_what_its_commands_left() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old line\n").unwrap();
    // a command that leaves files behind, as a test run leaves its caches
    let (agent, _asked) = sending_one(
        &ws,
        &data,
        json!([
            {"tool_calls": [{"name": "edit_file", "args": {"path": "./a.txt", "old": "old line", "new": "new line"}}]},
            {"tool_calls": [{"name": "shell", "args": {"command": "mkdir cache && echo 1 > cache/one.tmp && echo 2 > cache/two.tmp && echo 3 > cache/three.tmp && echo 4 > cache/four.tmp"}}]},
            {"text": "Changed a.txt and ran the check."}
        ]),
        true,
    );
    let mut messages = Vec::new();
    agent.start(&mut messages, "Change it.").unwrap();
    let said = helper_said(&messages);
    assert!(
        said.contains("Changed in the project: a.txt. Its commands left 4 more files changed or made: cache/four.tmp, cache/one.tmp, cache/three.tmp, and 1 more."),
        "{said}"
    );
}

// ------------------------------------------------- a lone helper is held to its sender's gate for writes too

/// An agent that may only read unasked and sends one helper. `answers`
/// says yes or no to each thing the gate is asked; what was asked is kept.
fn sending_gated(
    ws: &Path,
    data: &Path,
    helper_steps: Value,
    answers: fn(&str) -> bool,
) -> (ibexx::agent::Agent, Arc<Mutex<Vec<String>>>) {
    let mut tools = Registry::builtin();
    ibexx::delegate::register(&mut tools, &script(helper_steps), None, false);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let kept = asked.clone();
    let policy = ibexx::effects::Policy::allowing([ibexx::effects::Effect::Read]).with_approver(
        Arc::new(move |tool: &str, args: &Value, _effect| {
            let what = format!(
                "{tool}: {}",
                args["path"]
                    .as_str()
                    .or(args["command"].as_str())
                    .or(args["task"].as_str())
                    .unwrap_or("")
            );
            let answer = answers(&what);
            kept.lock().unwrap().push(what);
            answer
        }),
    );
    let agent = ibexx::agent::Agent::new(
        script(json!([
            {"tool_calls": [{"name": "delegate", "args": {"task": "Change both files."}}]},
            {"text": "Done."}
        ])),
        tools,
        policy,
        Arc::new(EventLog::open(data.join("sender").join("events.jsonl")).unwrap()),
        ctx(ws, data),
    );
    (agent, asked)
}

#[test]
fn a_lone_helpers_writes_are_asked_about_where_its_senders_would_be() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old line\n").unwrap();
    fs::write(ws.join("b.txt"), "old line\n").unwrap();
    // the person says yes to the helper and to a.txt, and no to b.txt
    let (agent, asked) = sending_gated(
        &ws,
        &data,
        json!([
            {"tool_calls": [{"name": "edit_file", "args": {"path": "a.txt", "old": "old line", "new": "new line"}}]},
            {"tool_calls": [{"name": "write_file", "args": {"path": "b.txt", "content": "taken over\n"}}]},
            {"text": "Changed a.txt. The change to b.txt was declined."}
        ]),
        |what| what != "write_file: b.txt",
    );
    let mut messages = Vec::new();
    agent.start(&mut messages, "Change them.").unwrap();
    // one yes to the helper was once a yes to every edit it made
    assert_eq!(
        *asked.lock().unwrap(),
        [
            "delegate: Change both files.",
            "edit_file: a.txt",
            "write_file: b.txt"
        ]
    );
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "new line\n");
    assert_eq!(fs::read_to_string(ws.join("b.txt")).unwrap(), "old line\n");
    let said = helper_said(&messages);
    assert!(said.contains("Changed in the project: a.txt."), "{said}");
    assert!(
        !said.contains("b.txt,") && !said.contains(", b.txt"),
        "{said}"
    );
}

#[test]
fn a_lone_helper_of_an_agent_that_may_write_is_not_asked_about_its_edits() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old line\n").unwrap();
    let (agent, asked) = sending_one(
        &ws,
        &data,
        json!([
            {"tool_calls": [{"name": "edit_file", "args": {"path": "a.txt", "old": "old line", "new": "new line"}}]},
            {"text": "Changed a.txt."}
        ]),
        false,
    );
    let mut messages = Vec::new();
    agent.start(&mut messages, "Change it.").unwrap();
    assert!(
        asked.lock().unwrap().is_empty(),
        "{:?}",
        asked.lock().unwrap()
    );
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "new line\n");
}

#[test]
fn a_lone_helpers_edit_is_its_own_however_it_spelt_the_path() {
    let (_dir, ws, data) = places();
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(ws.join("src/a.txt"), "old line\n").unwrap();
    fs::write(ws.join("src/b.txt"), "old line\n").unwrap();
    // the whole path, as a model often writes it, and one that goes up and down again
    let whole = ws.join("src").join("a.txt").to_string_lossy().into_owned();
    let (agent, _asked) = sending_one(
        &ws,
        &data,
        json!([
            {"tool_calls": [{"name": "edit_file", "args": {"path": whole, "old": "old line", "new": "new line"}}]},
            {"tool_calls": [{"name": "edit_file", "args": {"path": "src/../src/b.txt", "old": "old line", "new": "new line"}}]},
            {"text": "Changed both."}
        ]),
        true,
    );
    let mut messages = Vec::new();
    agent.start(&mut messages, "Change them.").unwrap();
    let said = helper_said(&messages);
    assert!(
        said.contains("Changed in the project: src/a.txt, src/b.txt."),
        "{said}"
    );
    // they were said to be files its commands had left behind
    assert!(!said.contains("Its commands left"), "{said}");
    assert!(!said.contains("Its own edits changed no file"), "{said}");
}

#[test]
fn a_lone_helper_reads_and_keeps_the_projects_own_code_map() {
    let (_dir, ws, data) = places();
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(ws.join("src/core.rs"), "pub fn shared() {}\n").unwrap();
    fs::write(ws.join("src/a.rs"), "pub fn a() { shared(); }\n").unwrap();
    let mut tools = Registry::builtin();
    let helper = script(json!([
        {"tool_calls": [{"name": "topo", "args": {}}]},
        {"text": "Looked at the map."}
    ]));
    ibexx::delegate::register(&mut tools, &helper, None, true);
    let agent = ibexx::agent::Agent::new(
        script(json!([
            {"tool_calls": [{"name": "delegate", "args": {"task": "Look at the map."}}]},
            {"text": "Done."}
        ])),
        tools,
        ibexx::effects::Policy::allowing([
            ibexx::effects::Effect::Read,
            ibexx::effects::Effect::Write,
        ]),
        Arc::new(EventLog::open(data.join("sender").join("events.jsonl")).unwrap()),
        ctx(&ws, &data),
    );
    let mut messages = Vec::new();
    agent.start(&mut messages, "Look.").unwrap();
    assert!(helper_said(&messages).starts_with("Looked at the map."));
    // the map it made is the project's, kept where the next one reads it:
    // it was made in the helper's own folder and thrown away with it
    assert!(
        fs::read_dir(data.join("topo")).is_ok_and(|mut files| files.next().is_some()),
        "no map was kept for the project"
    );
    let own = fs::read_dir(data.join("helpers"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(
        !own.join("topo").exists(),
        "the helper kept a map of its own"
    );
}

#[test]
fn what_helpers_in_copies_changed_is_asked_about_file_by_file_where_writes_are() {
    let (_dir, ws, data) = places();
    fs::write(ws.join("a.txt"), "old a\n").unwrap();
    fs::write(ws.join("b.txt"), "old b\n").unwrap();
    let helpers: Arc<dyn Model> = Arc::new(ByTask::default());
    let mut tools = Registry::builtin();
    ibexx::delegate::register(&mut tools, &helpers, None, false);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let kept = asked.clone();
    // the person is asked about every write, says yes to both helpers and
    // to a.txt, and no to b.txt
    let policy = ibexx::effects::Policy::allowing([ibexx::effects::Effect::Read]).with_approver(
        Arc::new(move |tool: &str, args: &Value, _effect| {
            let what = format!(
                "{tool}: {}{}",
                args["path"]
                    .as_str()
                    .or(args["task"].as_str())
                    .unwrap_or(""),
                args["content"]
                    .as_str()
                    .map(|content| format!(" <- {content}"))
                    .unwrap_or_default()
            );
            let yes = !what.starts_with("write_file: b.txt");
            kept.lock().unwrap().push(what);
            yes
        }),
    );
    let agent = ibexx::agent::Agent::new(
        script(json!([
            {"tool_calls": [
                {"name": "delegate", "args": {"task": "write a.txt new-a"}},
                {"name": "delegate", "args": {"task": "write b.txt new-b"}}
            ]},
            {"text": "Done."}
        ])),
        tools,
        policy,
        Arc::new(EventLog::open(data.join("sender").join("events.jsonl")).unwrap()),
        ctx(&ws, &data),
    );
    let mut messages = Vec::new();
    agent.start(&mut messages, "Change both.").unwrap();
    let mut asked = asked.lock().unwrap().clone();
    asked.sort();
    // each helper, and then each file it would put into the project, with what it holds
    assert_eq!(
        asked,
        [
            "delegate: write a.txt new-a",
            "delegate: write b.txt new-b",
            "write_file: a.txt <- new-a",
            "write_file: b.txt <- new-b"
        ]
    );
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "new-a");
    assert_eq!(fs::read_to_string(ws.join("b.txt")).unwrap(), "old b\n");
    let answers: Vec<String> = messages
        .iter()
        .filter(|m| m.role == ibexx::model::Role::Tool)
        .map(|m| m.content.clone())
        .collect();
    assert!(
        answers
            .iter()
            .any(|said| said.contains("Put into the project: a.txt.")),
        "{answers:?}"
    );
    assert!(
        answers.iter().any(|said| said.contains(
            "Nothing was put into the project.\nNot put into the project, because the person was asked and declined: b.txt."
        )),
        "{answers:?}"
    );
}
