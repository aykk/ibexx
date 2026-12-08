//! Consult agents: helpers that read and report in a conversation of their
//! own. Scripted models stand in, so these tests need no network.

use ibexx::agent::{Agent, Stop};
use ibexx::budget::Budget;
use ibexx::consult::{self, CONSULT_BRIEF};
use ibexx::effects::Policy;
use ibexx::eventlog::{Event, EventLog};
use ibexx::model::{Completion, Message, Model, ScriptedModel, ToolSpec};
use ibexx::tools::{PathRules, Registry, ToolCtx};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap().join("ws");
    fs::create_dir_all(&ws).unwrap();
    (dir, ws)
}

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// One model for both sides: the conversation that sends consult agents
/// follows `main`, and every consult agent follows `helper`. A request is a
/// consult agent's when it opens with the consult brief.
struct Routed {
    main: ScriptedModel,
    helper: ScriptedModel,
    /// each request a consult agent made: the tools it was offered, and what it had been told
    helper_saw: Mutex<Vec<(Vec<String>, Vec<Message>)>>,
    /// consult agents inside a request right now, and how many found another in there with them
    inside: AtomicUsize,
    together: AtomicUsize,
    /// wait for this many consult agents to be in a request at once before answering
    wait_for: usize,
    /// the consult agents' request with this number fails, as an API that stops answering. 0 never.
    helper_fails_at: AtomicUsize,
}

impl Model for Routed {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        let consulting = messages
            .first()
            .is_some_and(|first| first.content == CONSULT_BRIEF);
        if !consulting {
            return self.main.complete(messages, tools);
        }
        self.helper_saw.lock().unwrap().push((
            tools.iter().map(|t| t.name.clone()).collect(),
            messages.to_vec(),
        ));
        if self.wait_for > 1 {
            self.inside.fetch_add(1, Ordering::SeqCst);
            let until = Instant::now() + Duration::from_secs(10);
            while self.inside.load(Ordering::SeqCst) < self.wait_for && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            if self.inside.load(Ordering::SeqCst) >= self.wait_for {
                self.together.fetch_add(1, Ordering::SeqCst);
            }
        }
        if self.helper_saw.lock().unwrap().len() == self.helper_fails_at.load(Ordering::SeqCst) {
            anyhow::bail!("the model's API stopped answering");
        }
        self.helper.complete(messages, tools)
    }
}

fn routed(main: Value, helper: Value, wait_for: usize) -> Arc<Routed> {
    Arc::new(Routed {
        main: ScriptedModel::from_json(&main.to_string()).unwrap(),
        helper: ScriptedModel::from_json(&helper.to_string()).unwrap(),
        helper_saw: Mutex::new(Vec::new()),
        inside: AtomicUsize::new(0),
        together: AtomicUsize::new(0),
        wait_for,
        helper_fails_at: AtomicUsize::new(0),
    })
}

/// An agent with the built-in tools and consult agents run by `model`.
fn agent(ws: &Path, model: Arc<Routed>, ctx: ToolCtx) -> (Agent, PathBuf) {
    let log_path = ws.join(".ibexx/sessions/test/events.jsonl");
    let mut tools = Registry::builtin();
    let run_by: Arc<dyn Model> = model.clone();
    consult::register(&mut tools, &run_by, Some("a-small-model".to_string()));
    let agent = Agent {
        model,
        tools,
        policy: Policy::read_only(),
        log: Arc::new(EventLog::open(&log_path).unwrap()),
        budget: Budget::unlimited(),
        ctx,
        store: None,
        inbox: None,
        max_turns: 20,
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

/// The record of the one consult agent that ran.
fn consult_record(ws: &Path) -> String {
    let dirs: Vec<PathBuf> = fs::read_dir(ws.join(".ibexx/consults"))
        .unwrap()
        .map(|d| d.unwrap().path())
        .collect();
    assert_eq!(dirs.len(), 1, "one consult agent, one record");
    fs::read_to_string(dirs[0].join("events.jsonl")).unwrap()
}

#[test]
fn a_consult_agent_reads_in_a_conversation_of_its_own_and_only_its_answer_comes_back() {
    let (_guard, ws) = workspace();
    write(
        &ws,
        "src/auth.rs",
        "fn check_login() { /* MARKER-IN-THE-FILE */ }\n",
    );
    let model = routed(
        json!([
            {"tool_calls": [{"name": "consult", "args": {"task": "Where is the login check?"}}]},
            {"text": "It is in src/auth.rs."}
        ]),
        json!([
            {"tool_calls": [{"name": "read_file", "args": {"path": "src/auth.rs"}}],
             "usage": {"input_tokens": 500, "output_tokens": 20}},
            {"text": "The login check is `check_login`, at src/auth.rs:1.",
             "usage": {"input_tokens": 600, "output_tokens": 30}}
        ]),
        1,
    );
    let (agent, log_path) = agent(&ws, model.clone(), ToolCtx::new(ws.clone()));

    let mut messages = Vec::new();
    let outcome = agent.start(&mut messages, "Find the login check.").unwrap();
    assert_eq!(outcome.text.as_deref(), Some("It is in src/auth.rs."));

    // the sender got the answer, and none of what was read to find it
    let answer = messages.iter().find(|m| m.tool_call_id.is_some()).unwrap();
    assert_eq!(
        answer.content,
        "The login check is `check_login`, at src/auth.rs:1."
    );
    assert!(messages
        .iter()
        .all(|m| !m.content.contains("MARKER-IN-THE-FILE")));

    let saw = model.helper_saw.lock().unwrap();
    assert_eq!(saw.len(), 2);
    // the consult agent has the tools that read, and no others
    assert_eq!(saw[0].0, vec!["list_dir", "read_file", "search"]);
    // it starts from its brief and its question, with nothing of the sender's conversation
    assert_eq!(saw[0].1.len(), 2);
    assert_eq!(saw[0].1[1].content, "Where is the login check?");
    assert!(saw[1]
        .1
        .iter()
        .all(|m| !m.content.contains("Find the login check.")));
    // and it did read the file
    assert!(saw[1]
        .1
        .iter()
        .any(|m| m.content.contains("MARKER-IN-THE-FILE")));

    // what it used is on the sender's record, with the model that did it, and is charged
    let logged = EventLog::read(&log_path).unwrap();
    let spent: Vec<(String, u64, Option<String>)> = logged
        .iter()
        .filter_map(|r| match &r.event {
            Event::ToolSpent {
                tool, usage, model, ..
            } => Some((tool.clone(), usage.total(), model.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        spent,
        vec![(
            "consult".to_string(),
            1150,
            Some("a-small-model".to_string())
        )]
    );
    assert_eq!(agent.budget.tokens_used(), 1150);
    // its own steps are kept in a record of its own
    assert!(consult_record(&ws).contains("\"tool\":\"read_file\""));
}

#[test]
fn a_consult_agent_cannot_change_anything_or_run_a_command() {
    let (_guard, ws) = workspace();
    let model = routed(
        json!([
            {"tool_calls": [{"name": "consult", "args": {"task": "Write a note."}}]},
            {"text": "Done."}
        ]),
        json!([
            {"tool_calls": [{"name": "write_file", "args": {"path": "note.txt", "content": "hi"}}]},
            {"tool_calls": [{"name": "shell", "args": {"command": "echo hi > shell.txt"}}]},
            {"tool_calls": [{"name": "consult", "args": {"task": "You write it."}}]},
            {"text": "I can only read."}
        ]),
        1,
    );
    let (agent, _) = agent(&ws, model.clone(), ToolCtx::new(ws.clone()));

    agent.run("Have a note written.").unwrap();

    assert!(!ws.join("note.txt").exists());
    assert!(!ws.join("shell.txt").exists());
    let record = consult_record(&ws);
    for tool in ["write_file", "shell", "consult"] {
        assert!(
            record.contains(&format!("Unknown tool `{tool}`.")),
            "{tool} should be unknown to a consult agent:\n{record}"
        );
    }
}

#[test]
fn a_path_kept_from_the_agent_is_kept_from_its_consult_agents() {
    let (_guard, ws) = workspace();
    write(&ws, "secret.txt", "THE-HELD-OUT-ANSWERS\n");
    let rules = PathRules::new(&ws, &["secret.txt".to_string()], &[]).unwrap();
    let model = routed(
        json!([
            {"tool_calls": [{"name": "consult", "args": {"task": "What is in secret.txt?"}}]},
            {"text": "It could not be read."}
        ]),
        json!([
            {"tool_calls": [{"name": "read_file", "args": {"path": "secret.txt"}}]},
            {"text": "I could not read it."}
        ]),
        1,
    );
    let (agent, _) = agent(
        &ws,
        model.clone(),
        ToolCtx::new(ws.clone()).with_rules(rules),
    );

    let mut messages = Vec::new();
    agent
        .start(&mut messages, "Find out what is in secret.txt.")
        .unwrap();

    assert!(!consult_record(&ws).contains("THE-HELD-OUT-ANSWERS"));
    let saw = model.helper_saw.lock().unwrap();
    assert!(saw.iter().all(|(_, told)| told
        .iter()
        .all(|m| !m.content.contains("THE-HELD-OUT-ANSWERS"))));
}

#[test]
fn consult_agents_sent_in_one_reply_work_at_the_same_time() {
    let (_guard, ws) = workspace();
    let model = routed(
        json!([
            {"tool_calls": [
                {"name": "consult", "args": {"task": "First question."}},
                {"name": "consult", "args": {"task": "Second question."}}
            ]},
            {"text": "Both answered."}
        ]),
        json!([{"text": "An answer."}, {"text": "An answer."}]),
        // neither is answered until both are being asked
        2,
    );
    let (agent, _) = agent(&ws, model.clone(), ToolCtx::new(ws.clone()));

    let mut messages = Vec::new();
    let outcome = agent.start(&mut messages, "Ask two things.").unwrap();

    assert_eq!(outcome.text.as_deref(), Some("Both answered."));
    assert_eq!(model.together.load(Ordering::SeqCst), 2);
    let answers = messages.iter().filter(|m| m.tool_call_id.is_some()).count();
    assert_eq!(answers, 2);
}

#[test]
fn a_consult_agent_needs_a_question() {
    let (_guard, ws) = workspace();
    let model = routed(json!([]), json!([]), 1);
    let (agent, _) = agent(&ws, model.clone(), ToolCtx::new(ws.clone()));
    let consult = agent.tools.get("consult").unwrap();
    let error = consult
        .run(&agent.ctx, &json!({"task": "   "}))
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("`task` is missing"),
        "{error:#}"
    );
    assert!(model.helper_saw.lock().unwrap().is_empty());
}

#[test]
fn a_stop_from_the_person_reaches_a_consult_agent() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha\n");
    let model = routed(
        json!([]),
        json!([
            {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}]},
            {"text": "It says alpha."}
        ]),
        1,
    );
    // the person has already said stop when the consult agent is sent
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let ctx = ToolCtx::new(ws.clone()).with_stop(stop);
    let (agent, _) = agent(&ws, model.clone(), ctx);
    let consult = agent.tools.get("consult").unwrap();

    let back = consult
        .run(&agent.ctx, &json!({"task": "What does a.txt say?"}))
        .unwrap();

    assert_eq!(
        back,
        "The consult agent was stopped before it had an answer."
    );
    // it never got as far as asking the model
    assert!(model.helper_saw.lock().unwrap().is_empty());
}

#[test]
fn a_consult_agent_that_fails_part_way_is_still_counted_for_what_it_used() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    let model = routed(
        json!([
            {"tool_calls": [{"name": "consult", "args": {"task": "What is in a.txt?"}}]},
            {"text": "The helper failed."}
        ]),
        // its first request goes through and is paid for
        json!([
            {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}],
             "usage": {"input_tokens": 700, "output_tokens": 30}}
        ]),
        1,
    );
    // and its second fails
    model.helper_fails_at.store(2, Ordering::SeqCst);
    let (agent, log_path) = agent(&ws, model, ToolCtx::new(ws.clone()));
    agent.run("Ask a helper.").unwrap();

    let logged = EventLog::read(&log_path).unwrap();
    // the call failed, and is logged as failed
    assert!(logged.iter().any(|r| matches!(
        &r.event,
        Event::ToolResult { tool, ok: false, .. } if tool == "consult"
    )));
    // what it used before it failed is in the log and counted against the allowance
    let spent: Vec<u64> = logged
        .iter()
        .filter_map(|r| match &r.event {
            Event::ToolSpent { tool, usage, .. } if tool == "consult" => Some(usage.total()),
            _ => None,
        })
        .collect();
    assert_eq!(spent, vec![730]);
    assert_eq!(agent.budget.tokens_used(), 730);
}

#[test]
fn a_consult_agent_stops_when_the_allowance_of_the_task_is_used_up() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha");
    let model = routed(
        json!([
            {"tool_calls": [{"name": "consult", "args": {"task": "Read a.txt four times."}}]},
            {"text": "Done."}
        ]),
        // four requests of fifty thousand tokens, on a task allowed a thousand
        json!([
            {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}],
             "usage": {"input_tokens": 50000, "output_tokens": 10}},
            {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}],
             "usage": {"input_tokens": 50000, "output_tokens": 10}},
            {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}],
             "usage": {"input_tokens": 50000, "output_tokens": 10}},
            {"text": "It says alpha.", "usage": {"input_tokens": 50000, "output_tokens": 10}}
        ]),
        1,
    );
    let (mut agent, _log) = agent(&ws, model.clone(), ToolCtx::new(ws.clone()));
    agent.budget = Budget::new(Some(1000), None);
    let outcome = agent.run("Ask a helper.").unwrap();
    assert!(
        matches!(outcome.stop, Stop::Budget(_)),
        "{:?}",
        outcome.stop
    );
    // the request that went over is made, and no more after it
    assert_eq!(
        model.helper_saw.lock().unwrap().len(),
        1,
        "the consult agent went on spending past the allowance"
    );
    assert_eq!(agent.budget.tokens_used(), 50010);
}

#[test]
fn a_time_limit_that_has_run_out_reaches_a_consult_agent() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "alpha\n");
    let model = routed(
        json!([]),
        json!([
            {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}]},
            {"tool_calls": [{"name": "read_file", "args": {"path": "a.txt"}}]},
            {"text": "It says alpha."}
        ]),
        1,
    );
    // the work it is part of had a time limit, and that has passed: a climb's
    // attempt sends a consult agent in its last seconds
    let mut ctx = ToolCtx::new(ws.clone());
    ctx.deadline = Some(Instant::now());
    let (agent, _) = agent(&ws, model.clone(), ctx);
    let consult = agent.tools.get("consult").unwrap();

    let _ = consult.run(&agent.ctx, &json!({"task": "What does a.txt say?"}));

    // before this it ran on for up to its own turn limit, past the limit of the work
    assert!(
        model.helper_saw.lock().unwrap().is_empty(),
        "a consult agent asked its model {} times after the time limit",
        model.helper_saw.lock().unwrap().len()
    );
}
