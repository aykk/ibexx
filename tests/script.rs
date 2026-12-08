//! The `script` tool: a script's calls take the agent's own path, so the
//! gate and the log hold for each, and nothing but the script may call in.
//! These need Python 3; where it is missing they skip.

use ibexx::agent::Agent;
use ibexx::budget::Budget;
use ibexx::effects::{Effect, Policy};
use ibexx::eventlog::EventLog;
use ibexx::model::{Model, ScriptedModel};
use ibexx::snapshot::Store;
use ibexx::tools::{Registry, ToolCtx};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;

fn skip_without_python() -> bool {
    if ibexx::script::python().is_some() {
        return false;
    }
    eprintln!("skipping: no Python 3 here");
    true
}

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap();
    (dir, ws)
}

/// An agent with the script tool, whose model makes one script call and then ends.
fn agent_running(ws: &Path, code: &str, allow: &[Effect]) -> (Agent, PathBuf) {
    let steps = json!([
        {"tool_calls": [{"name": "script", "args": {"code": code}}]},
        {"text": "done"}
    ]);
    let model: Arc<dyn Model> = Arc::new(ScriptedModel::from_json(&steps.to_string()).unwrap());
    let mut tools = Registry::builtin();
    tools.register(Arc::new(ibexx::script::ScriptTool));
    let log_path = ws.join(".ibexx/sessions/test/events.jsonl");
    let agent = Agent {
        model,
        tools,
        policy: Policy::allowing(allow.iter().copied()),
        log: Arc::new(EventLog::open(&log_path).unwrap()),
        budget: Budget::unlimited(),
        ctx: ToolCtx::new(ws.to_path_buf()),
        store: Some(Arc::new(Store::for_workspace(ws).unwrap())),
        inbox: None,
        max_turns: 10,
        deadline: None,
        stop: None,
        on_text: None,
        shorten_at: None,
        keep: None,
        shorten_wait: Default::default(),
        last_size: Default::default(),
        shortened: Default::default(),
        planning: Default::default(),
        plan_model: None,
        hooks: None,
        aside: Default::default(),
        standing: None,
    };
    (agent, log_path)
}

fn events(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        // a record holds its event's fields beside its number and time
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect()
}

/// What the script call returned to the model.
fn script_result(events: &[Value]) -> String {
    events
        .iter()
        .find(|e| e["type"] == "tool_result" && e["tool"] == "script")
        .map(|e| e["output"].as_str().unwrap().to_string())
        .unwrap()
}

#[test]
fn a_scripts_calls_pass_the_gate_and_are_logged_like_the_agents_own() {
    if skip_without_python() {
        return;
    }
    let (_guard, ws) = workspace();
    fs::write(ws.join("notes.txt"), "alpha\nbeta\ngamma\n").unwrap();
    let code = r#"
text = tools.read_file(path="notes.txt")
print("lines:", len(text.splitlines()))
try:
    tools.write_file(path="new.txt", content="x")
    print("wrote")
except ToolError as e:
    print("refused:", str(e)[:40])
"#;
    // reads and scripts allowed, writes not
    let (agent, log) = agent_running(&ws, code, &[Effect::Read, Effect::Irreversible]);
    agent.run("count the lines").unwrap();
    let events = events(&log);
    let said = script_result(&events);
    assert!(said.contains("lines: 3"), "{said}");
    assert!(said.contains("refused: Declined: `write_file`"), "{said}");
    assert!(!ws.join("new.txt").exists());
    // each inner call went through the gate under its own id, beneath the script's
    let gates: Vec<(&str, &str)> = events
        .iter()
        .filter(|e| e["type"] == "gate_decision")
        .map(|e| (e["tool"].as_str().unwrap(), e["call_id"].as_str().unwrap()))
        .collect();
    assert_eq!(gates.len(), 3, "{gates:?}");
    assert_eq!(gates[0].0, "script");
    assert_eq!(gates[1].0, "read_file");
    assert!(
        gates[1].1.starts_with(gates[0].1) && gates[1].1.ends_with(".1"),
        "{gates:?}"
    );
    assert_eq!(gates[2].0, "write_file");
}

#[test]
fn nothing_without_the_token_can_call_a_tool() {
    if skip_without_python() {
        return;
    }
    let (_guard, ws) = workspace();
    fs::write(ws.join("secret.txt"), "NOT-FOR-STRANGERS").unwrap();
    let code = r#"
import json, os, urllib.request, urllib.error
req = urllib.request.Request(os.environ["IBEXX_API"],
    data=json.dumps({"name": "read_file", "args": {"path": "secret.txt"}}).encode(),
    headers={"Authorization": "Bearer guessed", "Content-Type": "application/json"})
try:
    urllib.request.urlopen(req)
    print("let in")
except urllib.error.HTTPError as e:
    print("turned away", e.code)
"#;
    let (agent, log) = agent_running(&ws, code, &[Effect::Read, Effect::Irreversible]);
    agent.run("try it").unwrap();
    let said = script_result(&events(&log));
    assert!(said.contains("turned away 403"), "{said}");
    assert!(!said.contains("NOT-FOR-STRANGERS"), "{said}");
}

#[test]
fn a_script_cannot_start_another() {
    if skip_without_python() {
        return;
    }
    let (_guard, ws) = workspace();
    let code = r#"
try:
    tools.script(code="print(1)")
except ToolError as e:
    print(e)
"#;
    let (agent, log) = agent_running(&ws, code, &[Effect::Read, Effect::Irreversible]);
    agent.run("nest").unwrap();
    let said = script_result(&events(&log));
    assert!(
        said.contains("A script cannot start another script."),
        "{said}"
    );
}

#[test]
fn a_script_is_asked_about_as_a_shell_command_is_and_is_off_unless_asked_for() {
    use ibexx::tools::Tool;
    assert_eq!(
        ibexx::script::ScriptTool.effect(&json!({})),
        Effect::Irreversible
    );
    assert!(Registry::builtin().get("script").is_none());
}
