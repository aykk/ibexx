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
