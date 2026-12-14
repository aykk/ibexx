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
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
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

/// What each fresh reviewer of a run was asked, the first one first.
fn asked_of_reviewers(rig: &Rig) -> Vec<String> {
    let mut records: Vec<PathBuf> = fs::read_dir(rig.data.join("reviews"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    records.sort();
    records
        .iter()
        .map(|dir| {
            events(&dir.join("events.jsonl"))
                .into_iter()
                .find_map(|event| match event {
                    Event::UserMessage { text, .. } => Some(text),
                    _ => None,
                })
                .unwrap()
        })
        .collect()
}

#[test]
fn a_later_reviewer_is_told_what_the_rounds_before_came_to() {
    let rig = rig();
    let steps: Vec<Value> = writes("2", "Done.")
        .into_iter()
        .chain(writes("2\n", "Added the line break."))
        .collect();
    let mut agent = agent(&rig, script(Value::Array(steps)));
    let mut looped = goal(&[]);
    looped.review = Some((
        "a-reviewer".to_string(),
        script(json!([
            {"text": "FAIL: value.txt has no line break at the end."},
            {"text": "PASS"}
        ])),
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
    let asked = asked_of_reviewers(&rig);
    assert_eq!(asked.len(), 2);
    // the first has nothing before it to be told of
    assert!(!asked[0].contains("rounds before"), "{}", asked[0]);
    assert!(asked[1].contains("This is round 2."), "{}", asked[1]);
    assert!(
        asked[1].contains("- Round 1: the checks passed and the reviewer said FAIL: value.txt has no line break at the end."),
        "{}",
        asked[1]
    );
}

#[test]
fn the_reviewer_has_the_code_map_when_the_agent_it_reviews_does() {
    for (with_map, expect_ok) in [(true, true), (false, false)] {
        let rig = rig();
        fs::write(rig.ws.join("lib.rs"), "pub fn store() {}\n").unwrap();
        let mut agent = agent(&rig, script(json!([{"text": "Nothing to change."}])));
        if with_map {
            ibexx::topo::register(&mut agent.tools);
        }
        let mut looped = goal(&[]);
        looped.review = Some((
            "a-reviewer".to_string(),
            script(json!([
                {"tool_calls": [{"name": "topo", "args": {}}]},
                {"text": "PASS"}
            ])),
        ));
        looped
            .run(
                &mut agent,
                &mut Vec::new(),
                "Look.",
                false,
                Some(&rig.store),
            )
            .unwrap();
        let record = fs::read_dir(rig.data.join("reviews"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("events.jsonl");
        let ran = events(&record).into_iter().find_map(|event| match event {
            Event::ToolResult { tool, ok, .. } if tool == "topo" => Some(ok),
            _ => None,
        });
        assert_eq!(ran, Some(expect_ok), "with the map: {with_map}");
    }
}

#[test]
fn a_round_that_breaks_a_check_that_passed_is_undone() {
    let rig = rig();
    let steps = vec![
        // round 1: the check passes, the reviewer wants a line break
        json!({"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "2"}}]}),
        json!({"text": "Done."}),
        // round 2: breaks the check
        json!({"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "3"}}]}),
        json!({"text": "Changed it."}),
        // round 3: an edit that only fits the file as it was after round 1
        json!({"tool_calls": [{"name": "edit_file", "args": {"path": "value.txt", "old": "2", "new": "2\n"}}]}),
        json!({"text": "Added the line break."}),
    ];
    let mut agent = agent(&rig, script(Value::Array(steps)));
    let mut looped = goal(&[WANTS_TWO]);
    looped.review = Some((
        "a-reviewer".to_string(),
        script(json!([
            {"text": "FAIL: value.txt has no line break at the end."},
            {"text": "PASS"}
        ])),
    ));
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
    assert_eq!(reached.rounds, 3);
    // the edit of round 3 found the 2 of round 1: round 2's 3 was gone
    assert_eq!(fs::read_to_string(rig.ws.join("value.txt")).unwrap(), "2\n");
    let undone: Vec<(usize, String, String)> = events(&rig.log)
        .into_iter()
        .filter_map(|event| match event {
            Event::RoundUndone {
                round,
                command,
                kept,
                ..
            } => Some((round, command, kept)),
            _ => None,
        })
        .collect();
    assert_eq!(undone.len(), 1, "{undone:?}");
    assert_eq!(undone[0].0, 2);
    assert_eq!(undone[0].1, WANTS_TWO);
    // what round 2 had made is not lost: it is a save point of its own
    let kept = rig.store.manifest(&undone[0].2).unwrap();
    assert!(kept.files.contains_key("value.txt"));
    let told = format!("{messages:?}");
    assert!(told.contains("Those changes were undone"), "{told}");
    assert!(
        told.contains("What the reviewer asked for before still stands"),
        "{told}"
    );
    // the reviewer of round 3 is told of the round that was undone
    let asked = asked_of_reviewers(&rig);
    assert!(
        asked[1].contains("Round 2: the check")
            && asked[1].contains("that round's changes were undone"),
        "{}",
        asked[1]
    );
}

#[test]
fn a_check_that_never_passed_undoes_nothing() {
    let rig = rig();
    let steps: Vec<Value> = writes("1", "Done.")
        .into_iter()
        .chain(writes("2", "Fixed it."))
        .collect();
    let mut agent = agent(&rig, script(Value::Array(steps)));
    let reached = goal(&[WANTS_TWO])
        .run(
            &mut agent,
            &mut Vec::new(),
            "Make value.txt hold 2.",
            false,
            Some(&rig.store),
        )
        .unwrap();
    assert!(reached.met);
    assert!(!events(&rig.log)
        .iter()
        .any(|event| matches!(event, Event::RoundUndone { .. })));
}

#[test]
fn the_checks_a_project_comes_with_are_found_by_its_files() {
    use ibexx::goal::detect_checks;
    let dir = tempfile::tempdir().unwrap();
    let make = |name: &str, files: &[(&str, &str)]| {
        let root = dir.path().join(name);
        for (file, text) in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        root
    };
    assert_eq!(
        detect_checks(&make("rust", &[("Cargo.toml", "")])),
        ["cargo test"]
    );
    assert_eq!(
        detect_checks(&make("go", &[("go.mod", "")])),
        ["go test ./..."]
    );
    assert_eq!(
        detect_checks(&make(
            "web",
            &[
                (
                    "package.json",
                    r#"{"scripts": {"typecheck": "tsc", "test": "vitest run"}}"#
                ),
                ("pnpm-lock.yaml", ""),
                ("tsconfig.json", "{}")
            ]
        )),
        ["pnpm run typecheck", "pnpm run test"]
    );
    // the test line npm writes into a new project is no test
    assert_eq!(
        detect_checks(&make(
            "new",
            &[
                (
                    "package.json",
                    r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#
                ),
                ("tsconfig.json", "{}")
            ]
        )),
        ["npx --no-install tsc --noEmit"]
    );
    assert_eq!(
        detect_checks(&make(
            "py",
            &[("pyproject.toml", "[tool.pytest.ini_options]\n")]
        )),
        ["python -m pytest -q"]
    );
    assert_eq!(
        detect_checks(&make("py2", &[("setup.py", ""), ("tests/test_a.py", "")])),
        ["python -m pytest -q"]
    );
    assert!(detect_checks(&make("py3", &[("setup.py", "")])).is_empty());
    assert_eq!(
        detect_checks(&make(
            "made",
            &[("Makefile", "build:\n\tcc a.c\ntest:\n\t./run\n")]
        )),
        ["make test"]
    );
    // two kinds of project in one folder: the checks of both
    assert_eq!(
        detect_checks(&make(
            "both",
            &[("Cargo.toml", ""), ("go.mod", ""), ("Makefile", "test:\n")]
        )),
        ["cargo test", "go test ./..."]
    );
    assert!(detect_checks(&make("bare", &[("notes.txt", "")])).is_empty());
}

#[test]
fn until_auto_says_so_when_nothing_tells_how_the_folder_is_checked() {
    let rig = rig();
    let script_file = rig.data.parent().unwrap().join("script.json");
    fs::write(&script_file, r#"[{"text": "done"}]"#).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .env("IBEXX_HOME", rig.data.parent().unwrap().join("home"))
        .arg("--workspace")
        .arg(&rig.ws)
        .args(["run", "Anything.", "--script"])
        .arg(&script_file)
        .args(["--until", "auto"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--until auto found nothing"), "{stderr}");
}

#[test]
fn a_flag_of_the_loop_given_without_the_loop_is_refused() {
    let rig = rig();
    let script_file = rig.data.parent().unwrap().join("script.json");
    fs::write(&script_file, r#"[{"text": "done"}]"#).unwrap();
    let refused = |more: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_ibexx"))
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_BASE_URL")
            .env("IBEXX_HOME", rig.data.parent().unwrap().join("home"))
            .arg("--workspace")
            .arg(&rig.ws)
            .args(["run", "Anything.", "--script"])
            .arg(&script_file)
            .args(more)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{more:?} was taken");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    assert!(refused(&["--rounds", "3"]).contains("--rounds goes with --until or --review"));
    assert!(refused(&["--until-timeout", "30"]).contains("--until-timeout goes with --until"));
    assert!(refused(&["--until-timeout", "30", "--review"])
        .contains("--until-timeout goes with --until"));
}

#[test]
fn a_failed_checks_own_output_reaches_the_agent_past_a_page_of_warnings() {
    let rig = rig();
    let steps: Vec<Value> = writes("1", "Done.")
        .into_iter()
        .chain(writes("2", "Fixed it."))
        .collect();
    let mut agent = agent(&rig, script(Value::Array(steps)));
    // the failure on one output, a hundred lines of noise on the other, as a test runner does
    let noisy = r#"test "$(cat value.txt)" = 2 || { echo "FAILED tests::the_value_is_two"; i=0; while [ $i -lt 100 ]; do echo "warning: unused import $i" >&2; i=$((i+1)); done; exit 1; }"#;
    let mut messages = Vec::new();
    let reached = goal(&[noisy])
        .run(
            &mut agent,
            &mut messages,
            "Make value.txt hold 2.",
            false,
            Some(&rig.store),
        )
        .unwrap();
    assert!(reached.met, "{}", reached.why);
    let told = format!("{messages:?}");
    assert!(
        told.contains("FAILED tests::the_value_is_two"),
        "the failure itself did not reach the agent"
    );
    assert!(told.contains("warning: unused import 99"));
}

#[test]
fn a_stop_while_a_check_runs_ends_the_loop_and_undoes_nothing() {
    let rig = rig();
    // round 1 passes its check and the reviewer wants more; round 2 changes the file again
    let steps: Vec<Value> = writes("2", "Done.")
        .into_iter()
        .chain(writes("2\n", "Added the line break."))
        .collect();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // the person presses Stop as round 2's last reply comes in: the check
    // that follows is cut off, which without care reads as a check that failed
    let mut agent = agent(
        &rig,
        Arc::new(StopsAtReply {
            inner: ScriptedModel::from_json(&Value::Array(steps).to_string()).unwrap(),
            at: 4,
            asked: std::sync::Mutex::new(0),
            stop: stop.clone(),
        }),
    );
    agent.stop = Some(stop.clone());
    let mut looped = goal(&["grep -q 2 value.txt"]);
    looped.review = Some((
        "a-reviewer".to_string(),
        script(json!([{"text": "FAIL: no line break."}])),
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
    assert!(!reached.met);
    assert_eq!(reached.why, "it was stopped");
    assert_eq!(reached.rounds, 2);
    // round 2's work is still there: a stop is no failed check, and nothing is undone for it
    assert_eq!(fs::read_to_string(rig.ws.join("value.txt")).unwrap(), "2\n");
    let logged = events(&rig.log);
    assert!(!logged
        .iter()
        .any(|event| matches!(event, Event::RoundUndone { .. })));
    // and no failed check is on record for round 2
    assert!(!logged.iter().any(|event| matches!(
        event,
        Event::Check {
            round: 2,
            passed: false,
            ..
        }
    )));
}

/// A model that sets the person's Stop as one of its replies comes in.
struct StopsAtReply {
    inner: ScriptedModel,
    at: usize,
    asked: std::sync::Mutex<usize>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Model for StopsAtReply {
    fn complete(
        &self,
        messages: &[ibexx::model::Message],
        tools: &[ibexx::model::ToolSpec],
    ) -> anyhow::Result<ibexx::model::Completion> {
        let answer = self.inner.complete(messages, tools);
        let mut asked = self.asked.lock().unwrap();
        *asked += 1;
        if *asked == self.at {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        answer
    }
}

#[test]
fn a_reviewer_that_gives_no_verdict_ends_the_loop_without_a_round_for_nothing() {
    let rig = rig();
    let mut agent = agent(&rig, script(Value::Array(writes("2", "Done.").to_vec())));
    // it reads on and on, and never says PASS or FAIL
    let reading: Vec<Value> = (0..40)
        .map(|_| json!({"tool_calls": [{"name": "list_dir", "args": {}}]}))
        .collect();
    let mut looped = goal(&[WANTS_TWO]);
    looped.review = Some(("a-reviewer".to_string(), script(Value::Array(reading))));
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
    assert_eq!(reached.rounds, 1);
    assert!(reached.why.contains("gave no verdict"), "{}", reached.why);
    // no FAIL is on record for a verdict that was never given
    assert!(!events(&rig.log)
        .iter()
        .any(|event| matches!(event, Event::Review { .. })));
}

#[test]
fn a_message_that_carries_a_conversation_on_still_shows_the_reviewer_what_changed() {
    let rig = rig();
    let steps: Vec<Value> = writes("1", "First done.")
        .into_iter()
        .chain(writes("2", "Second done."))
        .collect();
    let mut agent = agent(&rig, script(Value::Array(steps)));
    let mut messages = Vec::new();
    agent
        .start(&mut messages, "Make value.txt hold 1.")
        .unwrap();
    let mut looped = goal(&[]);
    looped.review = Some(("a-reviewer".to_string(), script(json!([{"text": "PASS"}]))));
    let reached = looped
        .run(
            &mut agent,
            &mut messages,
            "Now make it hold 2.",
            true,
            Some(&rig.store),
        )
        .unwrap();
    assert!(reached.met, "{}", reached.why);
    let asked = asked_of_reviewers(&rig);
    assert!(!asked[0].contains("cannot be shown"), "{}", asked[0]);
    // what this message changed, from how it found the folder
    assert!(
        asked[0].contains("-1") && asked[0].contains("+2"),
        "{}",
        asked[0]
    );
}

#[test]
fn checks_that_cannot_be_meant_are_refused() {
    let rig = rig();
    let script_file = rig.data.parent().unwrap().join("script.json");
    fs::write(&script_file, r#"[{"text": "done"}]"#).unwrap();
    let refused = |more: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_ibexx"))
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_BASE_URL")
            .env("IBEXX_HOME", rig.data.parent().unwrap().join("home"))
            .arg("--workspace")
            .arg(&rig.ws)
            .args(["run", "Anything.", "--script"])
            .arg(&script_file)
            .args(more)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{more:?} was taken");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    assert!(refused(&["--until", ""]).contains("one given is empty"));
    assert!(refused(&["--until", "true", "--rounds", "0"]).contains("--rounds takes 1 or more"));
    assert!(refused(&["--until", "true", "--until-timeout", "0"]).contains("every check fails"));
    // `auto` twice is one set of checks, and this folder has none
    assert!(refused(&["--until", "auto", "--until", "auto"]).contains("--until auto found nothing"));
}

#[test]
fn a_picture_sent_with_the_task_goes_with_the_first_rounds_message() {
    let rig = rig();
    let steps: Vec<Value> = writes("1", "Done.")
        .into_iter()
        .chain(writes("2", "Fixed it."))
        .collect();
    let mut agent = agent(&rig, script(Value::Array(steps)));
    let mut messages = Vec::new();
    let picture = ibexx::tools::picture_from_base64("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==".to_string()).unwrap();
    let reached = goal(&[WANTS_TWO])
        .run_with(
            &mut agent,
            &mut messages,
            "Make value.txt hold what the picture shows.",
            vec![picture],
            false,
            Some(&rig.store),
        )
        .unwrap();
    assert!(reached.met, "{}", reached.why);
    // the task's own message carries it, once: the round after the failed check is words alone
    let with_pictures: Vec<&ibexx::model::Message> = messages
        .iter()
        .filter(|m| m.role == ibexx::model::Role::User && m.raw.is_some())
        .collect();
    assert_eq!(with_pictures.len(), 1);
    assert_eq!(
        with_pictures[0].content,
        "Make value.txt hold what the picture shows."
    );
    assert_eq!(with_pictures[0].raw.as_ref().unwrap()[0]["type"], "image");
    let logged = events(&rig.log).into_iter().find_map(|event| match event {
        Event::SessionStart { pictures, .. } => Some(pictures),
        _ => None,
    });
    assert_eq!(logged, Some(1));
}

#[test]
fn the_settings_file_says_the_rounds_where_the_flag_does_not() {
    let rig = rig();
    let home = rig.data.parent().unwrap().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("settings.json"), r#"{"rounds": 1}"#).unwrap();
    let script_file = rig.data.parent().unwrap().join("script.json");
    let steps: Vec<Value> = writes("1", "Done.")
        .into_iter()
        .chain(writes("2", "Fixed it."))
        .collect();
    fs::write(&script_file, Value::Array(steps).to_string()).unwrap();
    let run = |rounds: &[&str]| {
        fs::write(rig.ws.join("value.txt"), "0").unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_ibexx"))
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_BASE_URL")
            .env("IBEXX_HOME", &home)
            .arg("--workspace")
            .arg(&rig.ws)
            .args(["run", "Make value.txt hold 2.", "--script"])
            .arg(&script_file)
            .args(["--allow", "read,write", "--until", WANTS_TWO])
            .args(rounds)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    // one round by the file: the check fails and nothing goes back
    let by_file = run(&[]);
    assert!(!by_file.contains("goal met"), "{by_file}");
    assert!(by_file.contains("1 round"), "{by_file}");
    // the flag says otherwise for this run
    let by_flag = run(&["--rounds", "3"]);
    assert!(by_flag.contains("goal met in 2 round(s)."), "{by_flag}");
}
