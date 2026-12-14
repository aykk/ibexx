//! Conversations: follow-up messages, notes that arrive late, `run --continue`
//! and `chat`. A scripted model stands in, so these tests need no network.

use ibexx::agent::{leave_note, take_note, Agent, Stop};
use ibexx::effects::Policy;
use ibexx::eventlog::{Event, EventLog};
use ibexx::model::{Completion, Message, Model, Role, ScriptedModel, ToolSpec};
use ibexx::tools::{Registry, ToolCtx};
use serde_json::json;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

/// Where Ibexx keeps what it writes for a folder: in the test's Ibexx folder,
/// never in the folder itself.
fn data(ws: &std::path::Path) -> std::path::PathBuf {
    ibexx::allowed::project_dir(
        &std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ibexx-home"),
        ws,
    )
    .join("store")
}

/// The program, with the person's own Ibexx folder pointed at one kept for tests, so
/// that their rules and settings stay out of a test.
fn program() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ibexx"));
    // a key or gateway of the machine running the tests never reaches a run
    command
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL");
    command.env(
        "IBEXX_HOME",
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ibexx-home"),
    );
    command
}

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap().join("ws");
    fs::create_dir_all(&ws).unwrap();
    (dir, ws)
}

/// A scripted model that keeps what it was sent each turn and can run a
/// hook just before it answers, to stand in for the person typing meanwhile.
struct Watched {
    inner: ScriptedModel,
    seen: Mutex<Vec<Vec<Message>>>,
    before_answer: Box<dyn Fn(usize) + Send + Sync>,
}

impl Model for Watched {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        let turn = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(messages.to_vec());
            seen.len()
        };
        (self.before_answer)(turn);
        self.inner.complete(messages, tools)
    }
}

fn agent(ws: &Path, model: Arc<dyn Model>) -> (Agent, PathBuf, PathBuf) {
    let dir = ws.join(".ibexx/sessions/test");
    let log_path = dir.join("events.jsonl");
    let inbox = dir.join("inbox");
    let agent = Agent {
        inbox: Some(inbox.clone()),
        max_turns: 20,
        ..Agent::new(
            model,
            Registry::builtin(),
            Policy::read_only(),
            Arc::new(EventLog::open(&log_path).unwrap()),
            ToolCtx::new(ws.to_path_buf()),
        )
    };
    (agent, log_path, inbox)
}

fn watched(steps: serde_json::Value, hook: impl Fn(usize) + Send + Sync + 'static) -> Arc<Watched> {
    Arc::new(Watched {
        inner: ScriptedModel::from_json(&steps.to_string()).unwrap(),
        seen: Mutex::default(),
        before_answer: Box::new(hook),
    })
}

fn user_texts(messages: &[Message]) -> Vec<&str> {
    messages
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.content.as_str())
        .collect()
}

#[test]
fn a_follow_up_is_sent_with_everything_said_before_it() {
    let (_guard, ws) = workspace();
    let model = watched(
        json!([{"text": "It is blue."}, {"text": "Now it is red."}]),
        |_| {},
    );
    let (agent, _, _) = agent(&ws, model.clone());
    let mut messages = Vec::new();

    let first = agent.start(&mut messages, "What colour is it?").unwrap();
    assert_eq!(first.text.as_deref(), Some("It is blue."));
    let second = agent.follow_up(&mut messages, "Make it red.").unwrap();
    assert_eq!(second.text.as_deref(), Some("Now it is red."));
    assert_eq!(second.stop, Stop::Done);

    let seen = model.seen.lock().unwrap();
    let sent: Vec<(Role, &str)> = seen[1]
        .iter()
        .skip(1) // the system prompt
        .map(|m| (m.role, m.content.as_str()))
        .collect();
    assert_eq!(
        sent,
        vec![
            (Role::User, "What colour is it?"),
            (Role::Assistant, "It is blue."),
            (Role::User, "Make it red."),
        ]
    );
    assert_eq!(messages.last().unwrap().content, "Now it is red.");
}

#[test]
fn a_planning_turn_runs_on_the_plan_model_and_the_work_on_the_main_one() {
    let (_guard, ws) = workspace();
    let main = watched(json!([{"text": "Done the work."}]), |_| {});
    let planner = watched(json!([{"text": "The plan: two steps."}]), |_| {});
    let (mut agent, _, _) = agent(&ws, main.clone());
    agent.plan_model = Some(planner.clone());
    let mut messages = Vec::new();

    let plan = agent
        .plan_with(&mut messages, "Tidy the module.", Vec::new())
        .unwrap();
    assert_eq!(plan.text.as_deref(), Some("The plan: two steps."));
    let work = agent.follow_up(&mut messages, "Go ahead.").unwrap();
    assert_eq!(work.text.as_deref(), Some("Done the work."));

    assert_eq!(
        planner.seen.lock().unwrap().len(),
        1,
        "one request to the planner"
    );
    let seen = main.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "one request to the main model");
    // the main model sees the plan that was laid out
    assert!(seen[0].iter().any(|m| m.content == "The plan: two steps."));
}

#[test]
fn a_note_that_arrives_during_the_closing_reply_is_answered_not_lost() {
    let (_guard, ws) = workspace();
    let dir = ws.join(".ibexx/sessions/test");
    fs::create_dir_all(&dir).unwrap();
    let inbox = dir.join("inbox");
    let late = inbox.clone();
    // The note lands while the model is writing what would be its last reply.
    let model = watched(
        json!([{"text": "Done, in Python."}, {"text": "Redone in Rust."}]),
        move |turn| {
            if turn == 1 {
                fs::write(&late, "Use Rust instead.\n").unwrap();
            }
        },
    );
    let (agent, log_path, _) = agent(&ws, model.clone());

    let outcome = agent.run("Write the tool.").unwrap();

    assert_eq!(outcome.text.as_deref(), Some("Redone in Rust."));
    assert_eq!(outcome.turns, 2);
    let seen = model.seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "the model is asked again");
    assert_eq!(
        user_texts(&seen[1]),
        vec!["Write the tool.", "Use Rust instead."]
    );
    assert_eq!(fs::read_to_string(&inbox).unwrap(), "");
    let logged = EventLog::read(&log_path).unwrap();
    assert!(logged.iter().any(
        |r| matches!(&r.event, Event::UserMessage { text, .. } if text == "Use Rust instead.")
    ));
}

#[test]
fn a_note_that_arrives_between_tool_steps_reaches_the_next_step() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let dir = ws.join(".ibexx/sessions/test");
    fs::create_dir_all(&dir).unwrap();
    let inbox = dir.join("inbox");
    let late = inbox.clone();
    let model = watched(
        json!([
            {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}]},
            {"text": "Stopped as asked."}
        ]),
        move |turn| {
            if turn == 1 {
                fs::write(&late, "Stop after reading.\n").unwrap();
            }
        },
    );
    let (agent, _, _) = agent(&ws, model.clone());

    agent.run("Read a.txt then rewrite it.").unwrap();

    let seen = model.seen.lock().unwrap();
    assert_eq!(seen[1].last().unwrap().content, "Stop after reading.");
}

#[test]
fn no_turn_starts_after_the_deadline() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let model = watched(
        json!([
            {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}]},
            {"text": "never reached"}
        ]),
        |_| std::thread::sleep(std::time::Duration::from_millis(60)),
    );
    let (mut agent, log_path, _) = agent(&ws, model.clone());
    agent.deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(30));

    let outcome = agent.run("Read a.txt and report.").unwrap();

    // the first turn was already under way and is left to finish; the second never starts
    assert_eq!(
        outcome.stop,
        Stop::Budget("the time limit was reached".to_string())
    );
    assert_eq!(model.seen.lock().unwrap().len(), 1);
    let logged = EventLog::read(&log_path).unwrap();
    assert!(logged.iter().any(
        |r| matches!(&r.event, Event::BudgetExceeded { reason } if reason == "the time limit was reached")
    ));
}

#[test]
fn taking_a_note_leaves_an_empty_file_and_keeps_a_note_written_right_after() {
    let (_guard, ws) = workspace();
    let note = ws.join("inbox");
    assert_eq!(take_note(&note).unwrap(), None, "no file, no note");
    fs::write(&note, "first\n").unwrap();
    assert_eq!(take_note(&note).unwrap().as_deref(), Some("first"));
    assert_eq!(fs::read_to_string(&note).unwrap(), "");
    assert_eq!(take_note(&note).unwrap(), None);
    fs::OpenOptions::new()
        .append(true)
        .open(&note)
        .unwrap()
        .write_all(b"second\n")
        .unwrap();
    assert_eq!(take_note(&note).unwrap().as_deref(), Some("second"));
}

#[test]
fn a_note_left_while_the_notes_are_being_read_is_not_lost() {
    let (_guard, ws) = workspace();
    let inbox = ws.join("inbox");
    let total = 4000;
    let writer = {
        let inbox = inbox.clone();
        std::thread::spawn(move || {
            for n in 0..total {
                leave_note(&inbox, &format!("note {n}")).unwrap();
            }
        })
    };
    // read as fast as the notes come, so that many reads land in the middle
    // of a write
    let mut got: Vec<String> = Vec::new();
    let take = |got: &mut Vec<String>| {
        if let Some(text) = take_note(&inbox).unwrap() {
            got.extend(text.lines().map(str::to_string));
        }
    };
    while !writer.is_finished() {
        take(&mut got);
    }
    writer.join().unwrap();
    // what is left once the writer is done. a look can come back empty while
    // another program holds the file, so look until the file is empty.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while fs::metadata(&inbox).map(|m| m.len() > 0).unwrap_or(false) {
        assert!(std::time::Instant::now() < until, "the notes never drained");
        take(&mut got);
    }
    // each one once, in the order they were left
    let want: Vec<String> = (0..total).map(|n| format!("note {n}")).collect();
    assert_eq!(got.len(), want.len(), "notes lost or doubled");
    assert_eq!(got, want);
}

// ------------------------------------------------------------ the binary

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn ibexx(ws: &Path, args: &[&str]) -> Output {
    program()
        .arg("--workspace")
        .arg(ws)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("ibexx should start")
}

fn script(ws: &Path, name: &str, steps: serde_json::Value) -> String {
    let path = ws.parent().unwrap().join(name);
    fs::write(&path, steps.to_string()).unwrap();
    path.to_str().unwrap().to_string()
}

/// The messages saved by the only conversation in the workspace.
fn saved(ws: &Path) -> Vec<Message> {
    let sessions = data(ws).join("sessions");
    let mut found: Vec<PathBuf> = fs::read_dir(sessions)
        .unwrap()
        .map(|d| d.unwrap().path().join("messages.json"))
        .filter(|p| p.exists())
        .collect();
    assert_eq!(found.len(), 1, "one conversation, one session");
    serde_json::from_slice(&fs::read(found.remove(0)).unwrap()).unwrap()
}

#[test]
fn run_continue_carries_the_conversation_on_in_the_same_session() {
    let (_guard, ws) = workspace();
    let first = script(&ws, "one.json", json!([{"text": "It is blue."}]));
    let second = script(&ws, "two.json", json!([{"text": "Now it is red."}]));

    let out = ibexx(&ws, &["run", "What colour is it?", "--script", &first]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = ibexx(
        &ws,
        &["run", "Make it red.", "--continue", "--script", &second],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("Now it is red."));

    let said: Vec<(Role, String)> = saved(&ws)
        .into_iter()
        .skip(1)
        .map(|m| (m.role, m.content))
        .collect();
    assert_eq!(
        said,
        vec![
            (Role::User, "What colour is it?".to_string()),
            (Role::Assistant, "It is blue.".to_string()),
            (Role::User, "Make it red.".to_string()),
            (Role::Assistant, "Now it is red.".to_string()),
        ]
    );
}

#[test]
fn run_continue_without_a_conversation_says_so() {
    let (_guard, ws) = workspace();
    let only = script(&ws, "one.json", json!([{"text": "hello"}]));
    let out = ibexx(&ws, &["run", "And then?", "--continue", "--script", &only]);
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("no conversation to continue"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn chat_answers_each_line_in_turn_and_keeps_the_conversation() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let steps = script(
        &ws,
        "chat.json",
        json!([
            {"text": "Reading it.", "tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}]},
            {"text": "It says alpha."},
            {"text": "Glad to help."}
        ]),
    );
    let mut child = program()
        .arg("--workspace")
        .arg(&ws)
        .args(["chat", "--script", &steps])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // output is read on other threads, so a chat that stalls fails this test
    // with what it printed instead of hanging it
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    {
        let errors = errors.clone();
        let stderr = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                errors.lock().unwrap().push(line);
            }
        });
    }
    let stalled = |wanted: &str, got: &[String], child: &mut std::process::Child| -> ! {
        let _ = child.kill();
        let _ = child.wait();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let mut session = String::new();
        if let Ok(dirs) = fs::read_dir(data(&ws).join("sessions")) {
            for dir in dirs.flatten() {
                for file in fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                    let name = file.file_name().to_string_lossy().into_owned();
                    if name.starts_with("inbox") || name == "events.jsonl" {
                        let body =
                            fs::read_to_string(file.path()).unwrap_or_else(|e| format!("<{e}>"));
                        session.push_str(&format!("\n--- {name}\n{body}"));
                    }
                }
            }
        }
        panic!(
            "the chat did not print `{wanted}` within 20 seconds.\nprinted: {got:?}\nerrors: {:?}\nsession files:{session}",
            errors.lock().unwrap()
        );
    };
    let until = |wanted: &str, child: &mut std::process::Child| -> Vec<String> {
        let mut got = Vec::new();
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(20)) {
                Ok(line) => {
                    let last = line.contains(wanted);
                    got.push(line);
                    if last {
                        return got;
                    }
                }
                Err(_) => stalled(wanted, &got, child),
            }
        }
    };

    // Each line is sent only after the answer to the one before it, so none
    // of them is taken for a note to a turn still running.
    writeln!(stdin, "What does a.txt say?").unwrap();
    let first = until("It says alpha.", &mut child);
    assert!(
        first.iter().any(|l| l.contains("read_file")),
        "the screen shows the tool step: {first:?}"
    );
    writeln!(stdin, "Thanks.").unwrap();
    until("Glad to help.", &mut child);
    writeln!(stdin, "/exit").unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success());

    let said: Vec<String> = saved(&ws)
        .into_iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.content)
        .collect();
    assert_eq!(said, vec!["What does a.txt say?", "Thanks."]);
}

#[test]
fn chat_continue_picks_the_conversation_up_again() {
    let (_guard, ws) = workspace();
    let first = script(&ws, "one.json", json!([{"text": "It is blue."}]));
    let second = script(&ws, "two.json", json!([{"text": "Now it is red."}]));
    let out = ibexx(&ws, &["run", "What colour is it?", "--script", &first]);
    assert!(out.status.success(), "{}", text(&out.stderr));

    let mut child = program()
        .arg("--workspace")
        .arg(&ws)
        .args(["chat", "--continue", "--script", &second])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "Make it red.").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("Now it is red."));
    let said: Vec<String> = saved(&ws)
        .into_iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.content)
        .collect();
    assert_eq!(said, vec!["What colour is it?", "Make it red."]);
}

#[test]
fn no_line_is_lost_when_lines_arrive_faster_than_the_agent_answers() {
    let (_guard, ws) = workspace();
    let steps = script(&ws, "many.json", json!([]));
    let mut child = program()
        .arg("--workspace")
        .arg(&ws)
        .args(["chat", "--script", &steps])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let sent: Vec<String> = (1..=40).map(|n| format!("line {n}")).collect();
    {
        // all at once: some arrive between turns and some during one, where
        // they become notes. either way each must reach the model once.
        let mut stdin = child.stdin.take().unwrap();
        for line in &sent {
            writeln!(stdin, "{line}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));

    let mut got: Vec<String> = saved(&ws)
        .into_iter()
        .filter(|m| m.role == Role::User)
        .flat_map(|m| m.content.lines().map(str::to_string).collect::<Vec<_>>())
        .collect();
    let mut want = sent.clone();
    got.sort();
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn no_turn_starts_once_the_agent_is_told_to_stop() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pressed = stop.clone();
    let model = watched(
        json!([
            {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}]},
            {"text": "never reached"}
        ]),
        // the person presses Stop while the first reply is being written
        move |_| pressed.store(true, std::sync::atomic::Ordering::Relaxed),
    );
    let (mut agent, _, _) = agent(&ws, model.clone());
    agent.stop = Some(stop);

    let outcome = agent.run("Read a.txt and report.").unwrap();

    // the turn under way is left to finish, its tool call included; the next never starts
    assert_eq!(outcome.stop, Stop::Stopped);
    assert_eq!(model.seen.lock().unwrap().len(), 1);
}

#[test]
fn chat_shows_the_plan_as_steps_and_only_what_changed_in_it() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("a.txt"), "alpha\n").unwrap();
    let steps = script(
        &ws,
        "plan.json",
        json!([
            {"tool_calls": [
                {"name": "set_plan", "args": {"goal": "Report on a.txt", "steps": [
                    {"text": "Read a.txt", "state": "doing"},
                    {"text": "Say what it holds", "state": "todo"}]}},
                {"name": "read_file", "args": {"path": "a.txt"}}]},
            {"tool_calls": [
                {"name": "set_plan", "args": {"goal": "Report on a.txt", "steps": [
                    {"text": "Read a.txt", "state": "done"},
                    {"text": "Say what it holds", "state": "done"}]}},
                {"name": "read_file", "args": {"path": "missing.txt"}}]},
            {"text": "It says alpha."}
        ]),
    );
    let mut child = program()
        .arg("--workspace")
        .arg(&ws)
        .args(["chat", "--script", &steps])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"what is in a.txt\n").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let shown = text(&output.stdout);
    let lines: Vec<&str> = shown.lines().map(str::trim_end).collect();
    let at = |line: &str| {
        lines
            .iter()
            .position(|l| *l == line)
            .unwrap_or_else(|| panic!("no line `{line}` in what was shown: {shown}"))
    };
    // the first plan in full, above the call it was sent with
    assert!(at("  Report on a.txt") < at("  [>] Read a.txt"));
    assert!(at("  [ ] Say what it holds") < at("  read_file {\"path\":\"a.txt\"}"));
    // then only the steps that moved. the goal is not said twice.
    assert!(at("  [x] Read a.txt") > at("  [>] Read a.txt"));
    assert!(at("  [x] Say what it holds") > at("  [ ] Say what it holds"));
    assert_eq!(
        lines.iter().filter(|l| **l == "  Report on a.txt").count(),
        1
    );
    // a step ticked in the reply that carried its work loses the tick on the
    // screen when that work fails. the step before it keeps its own.
    let failed = lines
        .iter()
        .position(|l| l.starts_with("  read_file failed"))
        .unwrap();
    assert!(at("  [!] Say what it holds  (a call sent with it failed)") > failed);
    assert!(!shown.contains("[!] Read a.txt"), "{shown}");
    // the plan is never shown as a raw call
    assert!(!shown.contains("set_plan"), "{shown}");
    assert!(shown.contains("It says alpha."));
}
