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
