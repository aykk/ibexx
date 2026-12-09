//! The goal loop: a failed check goes back to the agent, a fresh reviewer's
//! FAIL does too, a stronger model takes over after the same failure twice,
//! and the loop ends when the rounds run out.

use ibexx::agent::Agent;
use ibexx::effects::{Effect, Policy};
use ibexx::eventlog::{Event, EventLog};
use ibexx::goal::{verdict, GoalLoop};
use ibexx::model::{Model, ScriptedModel};
use ibexx::snapshot::Store;
use ibexx::tools::{Registry, ToolCtx};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

struct Rig {
    _dir: TempDir,
    ws: PathBuf,
    data: PathBuf,
    log: PathBuf,
    store: Arc<Store>,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, data) = (root.join("ws"), root.join("data"));
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("value.txt"), "0").unwrap();
    let store = Arc::new(Store::kept_in(&data, &ws).unwrap());
    Rig {
        log: root.join("events.jsonl"),
        _dir: dir,
        ws,
        data,
        store,
    }
}

fn script(steps: Value) -> Arc<dyn Model> {
    Arc::new(ScriptedModel::from_json(&steps.to_string()).unwrap())
}

fn agent(rig: &Rig, model: Arc<dyn Model>) -> Agent {
    let mut ctx = ToolCtx::new(rig.ws.clone()).with_data(rig.data.clone());
    ctx.home = None;
    Agent {
        store: Some(rig.store.clone()),
        max_turns: 10,
        ..Agent::new(
            model,
            Registry::builtin(),
            Policy::allowing([Effect::Read, Effect::Write]),
            Arc::new(EventLog::open(&rig.log).unwrap()),
            ctx,
        )
    }
}

fn writes(value: &str, said: &str) -> [Value; 2] {
    [
        json!({"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": value}}]}),
        json!({"text": said}),
    ]
}

/// passes when value.txt holds 2, and says what it holds when not
const WANTS_TWO: &str =
    r#"test "$(cat value.txt)" = 2 || { echo "value is $(cat value.txt), want 2"; exit 1; }"#;

fn goal(checks: &[&str]) -> GoalLoop {
    GoalLoop {
        checks: checks.iter().map(|c| c.to_string()).collect(),
        timeout: Duration::from_secs(60),
        sandbox: None,
        review: None,
        rounds: 5,
        escalate: None,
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
fn a_failed_check_goes_back_to_the_agent_until_it_passes() {
    let rig = rig();
    let steps: Vec<Value> = writes("1", "Done.")
        .into_iter()
        .chain(writes("2", "Fixed it."))
        .collect();
    let mut agent = agent(&rig, script(Value::Array(steps)));
    let mut messages = Vec::new();
    let reached = goal(&[WANTS_TWO])
        .run(
            &mut agent,
            &mut messages,
            "Make value.txt hold 2.",
            false,
            Some(&rig.store),
        )
        .unwrap();
    assert!(reached.met, "{}", reached.why);
    assert_eq!(reached.rounds, 2);
    assert_eq!(fs::read_to_string(rig.ws.join("value.txt")).unwrap(), "2");
    assert!(reached.start_point.is_some());
    // what the check printed is what the agent was told
    let told = format!("{messages:?}").contains("value is 1, want 2");
    assert!(told, "the check's output did not reach the agent");
    let checks: Vec<(usize, bool, String)> = events(&rig.log)
        .into_iter()
        .filter_map(|e| match e {
            Event::Check {
                round,
                passed,
                tail,
                ..
            } => Some((round, passed, tail)),
            _ => None,
        })
        .collect();
    assert_eq!(checks.len(), 2);
    assert_eq!((checks[0].0, checks[0].1), (1, false));
    assert!(checks[0].2.contains("value is 1, want 2"));
    assert_eq!((checks[1].0, checks[1].1), (2, true));
}

#[test]
fn a_fresh_reviewers_fail_goes_back_and_its_pass_ends_the_loop() {
    let rig = rig();
    let steps: Vec<Value> = writes("2", "Done.")
        .into_iter()
        .chain(writes("2\n", "Added the line break."))
        .collect();
    let mut agent = agent(&rig, script(Value::Array(steps)));
    let reviewer = script(json!([
        {"text": "FAIL: value.txt has no line break at the end."},
        {"text": "PASS"}
    ]));
    let mut looped = goal(&[]);
    looped.review = Some(("a-reviewer".to_string(), reviewer));
    let mut messages = Vec::new();
    let reached = looped
        .run(
            &mut agent,
            &mut messages,
            "Make value.txt hold 2.",
            false,
            Some(&rig.store),
        )
        .unwrap();
    assert!(reached.met, "{}", reached.why);
    assert_eq!(reached.rounds, 2);
    let reviews: Vec<(usize, bool, String)> = events(&rig.log)
        .into_iter()
        .filter_map(|e| match e {
            Event::Review {
                round,
                passed,
                said,
            } => Some((round, passed, said)),
            _ => None,
        })
        .collect();
    assert_eq!(
        reviews,
        vec![
            (
                1,
                false,
                "value.txt has no line break at the end.".to_string()
            ),
            (2, true, String::new())
        ]
    );
    // what each review used is priced at the reviewer's model
    let spent = events(&rig.log)
        .into_iter()
        .filter(|e| matches!(e, Event::ToolSpent { tool, model, .. } if tool == "review" && model.as_deref() == Some("a-reviewer")))
        .count();
    assert_eq!(spent, 2);
    // the reviewer was shown what changed, and had seen none of the conversation
    let first = fs::read_dir(rig.data.join("reviews"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .min()
        .unwrap();
    let asked = events(&first.join("events.jsonl"))
        .into_iter()
        .find_map(|e| match e {
            Event::UserMessage { text, .. } => Some(text),
            _ => None,
        })
        .unwrap();
    assert!(asked.contains("Make value.txt hold 2."), "{asked}");
    assert!(asked.contains("value.txt"), "{asked}");
    assert!(asked.contains("+2"), "{asked}");
    assert!(!asked.contains("Done."), "{asked}");
}

#[test]
fn the_loop_ends_when_the_rounds_run_out() {
    let rig = rig();
    let steps: Vec<Value> = writes("1", "Done.")
        .into_iter()
        .chain(writes("1", "Done again."))
        .collect();
    let mut agent = agent(&rig, script(Value::Array(steps)));
    let mut looped = goal(&[WANTS_TWO]);
    looped.rounds = 2;
    let reached = looped
        .run(
            &mut agent,
            &mut Vec::new(),
            "Make value.txt hold 2.",
            false,
            Some(&rig.store),
        )
        .unwrap();
    assert!(!reached.met);
    assert_eq!(reached.rounds, 2);
    assert!(
        reached.why.contains("failed after 2 round(s)"),
        "{}",
        reached.why
    );
}

#[test]
fn the_same_failure_twice_hands_the_work_to_the_stronger_model() {
    let rig = rig();
    let steps: Vec<Value> = writes("1", "Done.")
        .into_iter()
        .chain(writes("1", "Done again."))
        .collect();
    let mut agent = agent(&rig, script(Value::Array(steps)));
    let mut looped = goal(&[WANTS_TWO]);
    looped.escalate = Some((
        "stronger".to_string(),
        script(Value::Array(writes("2", "Fixed it.").to_vec())),
    ));
    let reached = looped
        .run(
            &mut agent,
            &mut Vec::new(),
            "Make value.txt hold 2.",
            false,
            Some(&rig.store),
        )
        .unwrap();
    assert!(reached.met, "{}", reached.why);
    assert_eq!(reached.rounds, 3);
    assert!(events(&rig.log)
        .iter()
        .any(|e| matches!(e, Event::Model { name } if name == "stronger")));
}

#[test]
fn a_reviewers_verdict_is_read_from_its_first_line() {
    assert_eq!(verdict("PASS"), (true, String::new()));
    assert_eq!(
        verdict("\n**PASS**\nlooks right"),
        (true, "looks right".to_string())
    );
    assert_eq!(
        verdict("FAIL: no tests.\n- src/a.rs:3 unused"),
        (false, "no tests.\n- src/a.rs:3 unused".to_string())
    );
    assert_eq!(verdict("FAIL"), (false, "It gave no reason.".to_string()));
    let (passed, said) = verdict("I think it is mostly fine.");
    assert!(!passed);
    assert!(
        said.starts_with("It did not answer PASS or FAIL."),
        "{said}"
    );
}

#[test]
fn run_until_a_check_passes_from_the_command_line() {
    let rig = rig();
    let home = rig.data.parent().unwrap().join("home");
    let script_file = rig.data.parent().unwrap().join("script.json");
    let steps: Vec<Value> = writes("1", "Done.")
        .into_iter()
        .chain(writes("2", "Fixed it."))
        .collect();
    fs::write(&script_file, Value::Array(steps).to_string()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env("IBEXX_HOME", &home)
        .arg("--workspace")
        .arg(&rig.ws)
        .args(["run", "Make value.txt hold 2.", "--script"])
        .arg(&script_file)
        .args(["--allow", "read,write", "--until", WANTS_TWO])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("round 1: `"), "{stderr}");
    assert!(
        stderr.contains("failed (exit 1), back to the agent"),
        "{stderr}"
    );
    assert!(stderr.contains("goal met in 2 round(s)."), "{stderr}");
    assert_eq!(fs::read_to_string(rig.ws.join("value.txt")).unwrap(), "2");
}
