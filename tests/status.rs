//! Where the work stands, as a screen shows it: the agent's plan held against
//! what the log says happened. The plan is the agent's word; a tick over a
//! failed step is the thing this is here to prevent.

use ibexx::effects::{Decision, Effect};
use ibexx::eventlog::{Event, Record};
use ibexx::model::Usage;
use ibexx::status::{State, Status, Tracker};
use ibexx::tools::ToolCall;
use serde_json::{json, Value};

fn call(id: &str, name: &str, args: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        args,
    }
}

/// A reply carrying a plan and, with it, other calls.
fn reply(plan: Value, others: &[&str]) -> Event {
    let mut tool_calls = vec![call("plan", "set_plan", plan)];
    tool_calls.extend(
        others
            .iter()
            .map(|id| call(id, "edit_file", json!({"path": "README.md"}))),
    );
    Event::ModelResponse {
        text: None,
        tool_calls,
        usage: Usage::default(),
        model: None,
        writing_ms: None,
    }
}

/// A reply with calls of the given tools on the given files, and maybe a plan.
fn calls(plan: Option<Value>, made: &[(&str, &str, &str)]) -> Event {
    let mut tool_calls: Vec<ToolCall> = plan
        .into_iter()
        .map(|p| call("plan", "set_plan", p))
        .collect();
    tool_calls.extend(
        made.iter()
            .map(|(id, tool, path)| call(id, tool, json!({"path": path}))),
    );
    Event::ModelResponse {
        text: None,
        tool_calls,
        usage: Usage::default(),
        model: None,
        writing_ms: None,
    }
}

fn result(id: &str, ok: bool) -> Event {
    Event::ToolResult {
        call_id: id.into(),
        tool: "edit_file".into(),
        ok,
        output: String::new(),
        ms: 1,
    }
}

fn plan(steps: &[(&str, &str)]) -> Value {
    json!({
        "goal": "Add a stats module",
        "steps": steps.iter().map(|(text, state)| json!({"text": text, "state": state})).collect::<Vec<_>>()
    })
}

fn step<'a>(status: &'a Status, text: &str) -> &'a ibexx::status::Step {
    status
        .steps
        .iter()
        .find(|s| s.text == text)
        .unwrap_or_else(|| panic!("no step `{text}` in {status:?}"))
}

#[test]
fn the_plan_is_shown_as_sent_with_the_time_each_step_was_in_hand() {
    let mut tracker = Tracker::new();
    let sent = json!({
        "goal": "  Add a   stats module ",
        "steps": [
            {"text": "Read the README", "state": "doing"},
            {"text": "Write stats.py", "state": "todo", "decided": "raise on empty input"},
            {"text": "", "state": "todo"}
        ]
    });
    assert!(tracker.take(&reply(sent, &[]), 1_000));
    let status = tracker.status();
    assert_eq!(status.goal, "Add a stats module");
    assert_eq!(status.steps.len(), 2, "a step with no text is not a step");
    assert_eq!(step(status, "Read the README").state, State::Doing);
    // a screen counts on from here while the step is in hand
    assert_eq!(step(status, "Read the README").since, Some(1_000));
    assert_eq!(
        step(status, "Write stats.py").decided.as_deref(),
        Some("raise on empty input")
    );

    // four seconds later the first step is done and the second in hand
    tracker.take(
        &reply(
            plan(&[("Read the README", "done"), ("Write stats.py", "doing")]),
            &[],
        ),
        5_000,
    );
    tracker.take(
        &reply(
            plan(&[("Read the README", "done"), ("Write stats.py", "done")]),
            &[],
        ),
        12_000,
    );
    let status = tracker.status();
    assert_eq!(step(status, "Read the README").ms, 4_000);
    assert_eq!(step(status, "Write stats.py").ms, 7_000);
    assert_eq!(
        step(status, "Write stats.py").since,
        None,
        "its clock has stopped"
    );
    // an event that changes nothing says so, so a screen need not redraw
    assert!(!tracker.take(&result("unknown", true), 13_000));
}

#[test]
fn a_step_called_done_beside_a_call_that_then_fails_is_not_shown_as_settled() {
    // the case from the first live run: the plan said the README step was
    // done in the same reply that carried the edit, and the edit failed
    let mut tracker = Tracker::new();
    tracker.take(
        &reply(
            plan(&[("Write stats.py", "done"), ("Edit the README", "done")]),
            &["w1", "e1"],
        ),
        1_000,
    );
    assert!(
        !step(tracker.status(), "Edit the README").unconfirmed,
        "nothing has failed yet"
    );
    tracker.take(&result("w1", true), 1_100);
    assert!(tracker.take(&result("e1", false), 1_200));
    let status = tracker.status();
    assert_eq!(step(status, "Edit the README").state, State::Done);
    assert!(step(status, "Edit the README").unconfirmed);
    assert!(
        step(status, "Write stats.py").unconfirmed,
        "it rode on the same reply"
    );

    // the agent tries again and says done again, having seen the failure
    tracker.take(
        &reply(
            plan(&[("Write stats.py", "done"), ("Edit the README", "done")]),
            &["e2"],
        ),
        2_000,
    );
    tracker.take(&result("e2", true), 2_100);
    let status = tracker.status();
    assert!(!step(status, "Edit the README").unconfirmed);
    assert!(!step(status, "Write stats.py").unconfirmed);
}

#[test]
fn saying_done_again_beside_another_failure_is_doubted_again() {
    let mut tracker = Tracker::new();
    tracker.take(&reply(plan(&[("Edit the README", "done")]), &["e1"]), 1_000);
    tracker.take(&result("e1", false), 1_100);
    tracker.take(&reply(plan(&[("Edit the README", "done")]), &["e2"]), 2_000);
    assert!(!step(tracker.status(), "Edit the README").unconfirmed);
    tracker.take(&result("e2", false), 2_100);
    assert!(step(tracker.status(), "Edit the README").unconfirmed);
}

#[test]
fn a_declined_call_counts_as_a_failed_one() {
    let mut tracker = Tracker::new();
    tracker.take(&reply(plan(&[("Run the tests", "done")]), &["s1"]), 1_000);
    tracker.take(
        &Event::GateDecision {
            call_id: "s1".into(),
            tool: "shell".into(),
            effect: Effect::Irreversible,
            decision: Decision::Denied,
        },
        1_100,
    );
    assert!(step(tracker.status(), "Run the tests").unconfirmed);

    // a step that was already settled before this reply is left alone
    let mut tracker = Tracker::new();
    tracker.take(&reply(plan(&[("Read the code", "done")]), &["r1"]), 1_000);
    tracker.take(&result("r1", true), 1_100);
    tracker.take(
        &reply(
            plan(&[("Read the code", "done"), ("Patch it", "doing")]),
            &["e1"],
        ),
        2_000,
    );
    tracker.take(&result("e1", false), 2_100);
    let status = tracker.status();
    assert!(!step(status, "Read the code").unconfirmed);
    assert!(
        !step(status, "Patch it").unconfirmed,
        "it was never called done"
    );
}

#[test]
fn a_step_left_in_hand_is_taken_as_done_only_when_the_agent_finished() {
    let ended = |reason: &str| {
        let mut tracker = Tracker::new();
        tracker.take(
            &reply(
                plan(&[("Write stats.py", "done"), ("Edit the README", "doing")]),
                &[],
            ),
            1_000,
        );
        tracker.take(
            &Event::SessionEnd {
                reason: reason.into(),
            },
            4_000,
        );
        tracker.status().clone()
    };
    let finished = ended("done");
    let left = step(&finished, "Edit the README");
    assert_eq!(left.state, State::Done);
    assert!(left.assumed, "the agent never said so");
    assert_eq!(left.ms, 3_000);
    assert!(!step(&finished, "Write stats.py").assumed);

    // stopped by the person: the step is still what the agent last said, and its clock stands
    let stopped = ended("stopped");
    let left = step(&stopped, "Edit the README");
    assert_eq!(left.state, State::Doing);
    assert!(!left.assumed);
    assert_eq!(left.ms, 3_000);
}

#[test]
fn the_clock_of_a_step_stands_while_nobody_works_and_runs_on_with_the_next_message() {
    let mut tracker = Tracker::new();
    tracker.take(&reply(plan(&[("Patch it", "doing")]), &[]), 1_000);
    tracker.take(
        &Event::SessionEnd {
            reason: "stopped".into(),
        },
        3_000,
    );
    // an hour passes before the person writes again
    tracker.take(
        &Event::UserMessage {
            text: "go on".into(),
            pictures: 0,
        },
        3_603_000,
    );
    tracker.take(&reply(plan(&[("Patch it", "done")]), &[]), 3_605_000);
    assert_eq!(step(tracker.status(), "Patch it").ms, 4_000);
}

#[test]
fn a_whole_log_gives_the_same_status_as_following_it_live() {
    let events = [
        (1_000, reply(plan(&[("Edit the README", "done")]), &["e1"])),
        (1_100, result("e1", false)),
        (
            2_000,
            Event::SessionEnd {
                reason: "done".into(),
            },
        ),
    ];
    let mut live = Tracker::new();
    let mut records = Vec::new();
    for (seq, (at, event)) in events.into_iter().enumerate() {
        live.take(&event, at);
        records.push(Record {
            seq: seq as u64,
            ts_ms: at,
            event,
        });
    }
    let replayed = Tracker::of(&records);
    assert_eq!(&replayed, live.status());
    assert!(step(&replayed, "Edit the README").unconfirmed);
    // what a screen is sent
    let sent = serde_json::to_value(&replayed).unwrap();
    assert_eq!(sent["steps"][0]["state"], "done");
    assert_eq!(sent["steps"][0]["unconfirmed"], true);
}

#[test]
fn a_failure_is_forgotten_once_the_same_thing_goes_through() {
    // the live run this rule comes from: everything called done in one reply,
    // one edit failed, and two replies later the same edit went through.
    // the agent never sent its plan again.
    let all_done = plan(&[("Write stats.py", "done"), ("Edit the README", "done")]);
    let mut tracker = Tracker::new();
    tracker.take(
        &calls(
            Some(all_done.clone()),
            &[
                ("w1", "write_file", "stats.py"),
                ("e1", "edit_file", "README.md"),
            ],
        ),
        1_000,
    );
    tracker.take(&result("w1", true), 1_100);
    tracker.take(&result("e1", false), 1_200);
    assert!(step(tracker.status(), "Edit the README").unconfirmed);

    // reading the file again makes nothing good
    tracker.take(&calls(None, &[("r1", "read_file", "README.md")]), 2_000);
    tracker.take(&result("r1", true), 2_100);
    assert!(step(tracker.status(), "Edit the README").unconfirmed);
    // nor does a change to another file
    tracker.take(&calls(None, &[("w2", "write_file", "notes.md")]), 2_500);
    tracker.take(&result("w2", true), 2_600);
    assert!(step(tracker.status(), "Edit the README").unconfirmed);

    // the same file changed at last: by edit or by write, the step stands
    tracker.take(&calls(None, &[("w3", "write_file", "README.md")]), 3_000);
    assert!(tracker.take(&result("w3", true), 3_100));
    let status = tracker.status();
    assert!(!step(status, "Edit the README").unconfirmed);
    assert!(!step(status, "Write stats.py").unconfirmed);

    // and with no retry at all the mark stays to the end
    let mut tracker = Tracker::new();
    tracker.take(
        &calls(Some(all_done), &[("e1", "edit_file", "README.md")]),
        1_000,
    );
    tracker.take(&result("e1", false), 1_200);
    tracker.take(
        &Event::SessionEnd {
            reason: "done".into(),
        },
        2_000,
    );
    assert!(step(tracker.status(), "Edit the README").unconfirmed);
}

#[test]
fn a_terminal_gets_the_same_status_as_lines_of_text() {
    assert!(
        Tracker::new().status().lines().is_empty(),
        "no plan, nothing to show"
    );

    let mut tracker = Tracker::new();
    let sent = json!({
        "goal": "Add a stats module",
        "steps": [
            {"text": "Read the README", "state": "done"},
            {"text": "Write stats.py", "state": "done", "decided": "raise on empty input"},
            {"text": "Edit the README", "state": "doing"},
            {"text": "Run the tests", "state": "todo"}
        ]
    });
    tracker.take(
        &calls(Some(sent), &[("w1", "write_file", "stats.py")]),
        1_000,
    );
    tracker.take(&result("w1", false), 1_500);
    assert_eq!(
        tracker.status().lines(),
        [
            "Add a stats module",
            "[x] Read the README",
            "[!] Write stats.py  (a call sent with it failed)",
            "    chose: raise on empty input",
            "[>] Edit the README",
            "[ ] Run the tests",
        ]
    );

    // the write goes through, and the agent finishes without another word about its plan
    tracker.take(&calls(None, &[("w2", "write_file", "stats.py")]), 2_000);
    tracker.take(&result("w2", true), 2_500);
    tracker.take(
        &Event::SessionEnd {
            reason: "done".into(),
        },
        126_000,
    );
    assert_eq!(
        tracker.status().lines(),
        [
            "Add a stats module",
            "[x] Read the README",
            "[x] Write stats.py",
            "    chose: raise on empty input",
            "[x] Edit the README  2m 5s  (assumed)",
            "[?] Run the tests  (not reported)",
        ]
    );
}

#[test]
fn a_finished_plan_is_put_away_when_the_next_message_comes() {
    let next = Event::UserMessage {
        text: "now the docs".into(),
        pictures: 0,
    };
    let done = Event::SessionEnd {
        reason: "done".into(),
    };

    // everything done, the last step by the agent finishing: the next job starts clean
    let mut tracker = Tracker::new();
    tracker.take(
        &reply(
            plan(&[("Write stats.py", "done"), ("Edit the README", "doing")]),
            &[],
        ),
        1_000,
    );
    tracker.take(&done, 2_000);
    assert_eq!(
        tracker.status().steps.len(),
        2,
        "it stays up until the person writes again"
    );
    assert!(tracker.take(&next, 60_000));
    assert_eq!(tracker.status(), &Status::default());

    // a step was left: the plan stays, because the work is not over
    let mut tracker = Tracker::new();
    tracker.take(
        &reply(
            plan(&[("Write stats.py", "done"), ("Run the tests", "todo")]),
            &[],
        ),
        1_000,
    );
    tracker.take(&done, 2_000);
    tracker.take(&next, 60_000);
    assert_eq!(step(tracker.status(), "Run the tests").state, State::Todo);

    // a doubt goes with the plan it was about
    let mut tracker = Tracker::new();
    tracker.take(&reply(plan(&[("Edit the README", "done")]), &["e1"]), 1_000);
    tracker.take(&result("e1", false), 1_100);
    tracker.take(&done, 2_000);
    tracker.take(&next, 60_000);
    tracker.take(&reply(plan(&[("Edit the README", "done")]), &[]), 61_000);
    assert!(!step(tracker.status(), "Edit the README").unconfirmed);
}

// ---------------------------------------------------- whose work a failure was

#[test]
fn a_failure_while_starting_the_next_step_says_nothing_against_the_step_before() {
    // the agent as it is told to work: step one ticked after its results
    // were seen, in the reply that starts step two. a file not found there
    // is step two's trouble.
    let mut tracker = Tracker::new();
    tracker.take(
        &calls(
            Some(plan(&[("Read the code", "doing"), ("Patch it", "todo")])),
            &[("r1", "read_file", "src/a.py")],
        ),
        1_000,
    );
    tracker.take(&result("r1", true), 1_100);
    tracker.take(
        &calls(
            Some(plan(&[("Read the code", "done"), ("Patch it", "doing")])),
            &[("e1", "edit_file", "src/a.py")],
        ),
        2_000,
    );
    assert!(
        !tracker.take(&result("e1", false), 2_100),
        "nothing on the screen changes"
    );
    assert!(!step(tracker.status(), "Read the code").unconfirmed);
}

#[test]
fn a_step_ticked_without_ever_being_in_hand_is_doubted_when_a_call_beside_it_fails() {
    let mut tracker = Tracker::new();
    tracker.take(
        &calls(
            Some(plan(&[
                ("Read the code", "doing"),
                ("Patch it", "todo"),
                ("Note it", "todo"),
            ])),
            &[("r1", "read_file", "src/a.py")],
        ),
        1_000,
    );
    tracker.take(&result("r1", true), 1_100);
    // "Patch it" goes straight to done in the reply that carries the patch
    tracker.take(
        &calls(
            Some(plan(&[
                ("Read the code", "done"),
                ("Patch it", "done"),
                ("Note it", "doing"),
            ])),
            &[("e1", "edit_file", "src/a.py")],
        ),
        2_000,
    );
    tracker.take(&result("e1", false), 2_100);
    let status = tracker.status();
    assert!(step(status, "Patch it").unconfirmed);
    assert!(
        !step(status, "Read the code").unconfirmed,
        "it was in hand before, and its read went through"
    );
}

#[test]
fn a_tick_beside_a_failed_call_is_doubted_when_nothing_else_could_own_the_call() {
    // the last step, ticked in the reply that carries its last call
    let mut tracker = Tracker::new();
    tracker.take(
        &calls(
            Some(plan(&[("Patch it", "doing")])),
            &[("r1", "read_file", "src/a.py")],
        ),
        1_000,
    );
    tracker.take(&result("r1", true), 1_100);
    tracker.take(
        &calls(
            Some(plan(&[("Patch it", "done")])),
            &[("e1", "edit_file", "src/a.py")],
        ),
        2_000,
    );
    tracker.take(&result("e1", false), 2_100);
    assert!(step(tracker.status(), "Patch it").unconfirmed);
}

#[test]
fn the_file_a_failed_call_names_decides_which_tick_it_speaks_against() {
    // the live run this comes from: four steps ticked at once, one edit of
    // the README failed, and all four were marked
    let all = plan(&[
        ("Inspect the workspace", "done"),
        ("Create stats.py with mean and median", "done"),
        ("Create test_stats.py", "done"),
        ("Add a short section to README.md", "done"),
    ]);
    let mut tracker = Tracker::new();
    tracker.take(
        &calls(
            Some(all),
            &[
                ("w1", "write_file", "stats.py"),
                ("w2", "write_file", "test_stats.py"),
                ("e1", "edit_file", "./README.md"),
            ],
        ),
        1_000,
    );
    tracker.take(&result("w1", true), 1_100);
    tracker.take(&result("w2", true), 1_200);
    tracker.take(&result("e1", false), 1_300);
    let doubted: Vec<&str> = tracker
        .status()
        .steps
        .iter()
        .filter(|s| s.unconfirmed)
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(doubted, ["Add a short section to README.md"]);

    // the name also finds a step ticked beside its own last call while the
    // next one is already in hand, which the order of the steps would miss
    let mut tracker = Tracker::new();
    tracker.take(
        &calls(
            Some(plan(&[
                ("Edit README.md", "doing"),
                ("Write the tests", "todo"),
            ])),
            &[("r1", "read_file", "README.md")],
        ),
        1_000,
    );
    tracker.take(&result("r1", true), 1_100);
    tracker.take(
        &calls(
            Some(plan(&[
                ("Edit README.md", "done"),
                ("Write the tests", "doing"),
            ])),
            &[("e1", "edit_file", "README.md")],
        ),
        2_000,
    );
    tracker.take(&result("e1", false), 2_100);
    assert!(step(tracker.status(), "Edit README.md").unconfirmed);

    // and a named step that is only in hand takes the failure without any tick being doubted
    let mut tracker = Tracker::new();
    tracker.take(
        &calls(
            Some(plan(&[
                ("Read the code", "doing"),
                ("Edit README.md", "todo"),
            ])),
            &[("r1", "read_file", "a.py")],
        ),
        1_000,
    );
    tracker.take(&result("r1", true), 1_100);
    tracker.take(
        &calls(
            Some(plan(&[
                ("Read the code", "done"),
                ("Edit README.md", "doing"),
            ])),
            &[("e1", "edit_file", "README.md")],
        ),
        2_000,
    );
    tracker.take(&result("e1", false), 2_100);
    assert!(tracker.status().steps.iter().all(|s| !s.unconfirmed));
}

#[test]
fn the_status_counts_the_steps_taken_since_the_plan_was_last_sent() {
    let mut tracker = Tracker::new();
    // before there is a plan there is nothing to be behind
    tracker.take(&calls(None, &[("r0", "read_file", "a.py")]), 500);
    assert_eq!(tracker.status().calls_since, 0);

    tracker.take(
        &calls(
            Some(plan(&[("Attempt 1", "doing"), ("Attempt 2", "todo")])),
            &[("r1", "read_file", "a.py")],
        ),
        1_000,
    );
    assert_eq!(
        tracker.status().calls_since,
        0,
        "the calls sent with a plan are the ones it speaks of"
    );
    // the agent works on without a word about its plan
    assert!(
        tracker.take(
            &calls(
                None,
                &[("e1", "edit_file", "a.py"), ("s1", "shell", "a.py")]
            ),
            2_000
        ),
        "a screen is told"
    );
    tracker.take(&calls(None, &[("e2", "edit_file", "a.py")]), 3_000);
    assert_eq!(tracker.status().calls_since, 3);
    assert_eq!(
        step(tracker.status(), "Attempt 1").state,
        State::Doing,
        "the plan itself still says what it said"
    );

    tracker.take(
        &calls(
            Some(plan(&[("Attempt 1", "done"), ("Attempt 2", "doing")])),
            &[("e3", "edit_file", "a.py")],
        ),
        4_000,
    );
    assert_eq!(tracker.status().calls_since, 0);
}

#[test]
fn a_step_the_agent_never_spoke_of_again_is_not_reported_once_it_has_finished() {
    // the live run this comes from: one plan at the start, all the work done,
    // and the screen ended up saying most of it was still to do
    let mut tracker = Tracker::new();
    tracker.take(
        &calls(
            Some(plan(&[
                ("Attempt 1", "doing"),
                ("Attempts 2 to 8", "todo"),
                ("Report", "todo"),
            ])),
            &[("r1", "read_file", "train.py")],
        ),
        1_000,
    );
    assert!(!tracker.status().finished);
    assert_eq!(
        tracker.status().lines()[2],
        "[ ] Attempts 2 to 8",
        "while it works, an open step is open"
    );
    tracker.take(
        &Event::SessionEnd {
            reason: "done".into(),
        },
        9_000,
    );
    let status = tracker.status();
    assert!(status.finished);
    assert_eq!(
        step(status, "Attempts 2 to 8").state,
        State::Todo,
        "nobody said it was done"
    );
    assert_eq!(
        status.lines(),
        [
            "Add a stats module",
            "[x] Attempt 1  8s  (assumed)",
            "[?] Attempts 2 to 8  (not reported)",
            "[?] Report  (not reported)",
        ]
    );

    // stopped by the person, the same steps are simply still to do
    let mut tracker = Tracker::new();
    tracker.take(
        &calls(
            Some(plan(&[("Attempt 1", "doing"), ("Report", "todo")])),
            &[],
        ),
        1_000,
    );
    tracker.take(
        &Event::SessionEnd {
            reason: "stopped".into(),
        },
        9_000,
    );
    assert!(!tracker.status().finished);
    assert_eq!(tracker.status().lines()[2], "[ ] Report");

    // and when the work goes on, so does the plan
    tracker.take(
        &Event::UserMessage {
            text: "go on".into(),
            pictures: 0,
        },
        20_000,
    );
    assert!(!tracker.status().finished);
}

#[test]
fn a_plan_that_was_only_laid_out_is_not_shown_as_done_or_unreported() {
    use ibexx::eventlog::Event;
    use ibexx::status::{State, Tracker};
    let mut tracker = Tracker::new();
    let plan = serde_json::json!({"goal": "Rename the module", "steps": [
        {"text": "Read the module", "state": "doing"},
        {"text": "Rename three files", "state": "todo"}
    ]});
    tracker.take(
        &Event::ModelResponse {
            text: None,
            tool_calls: vec![ibexx::tools::ToolCall {
                id: "p1".into(),
                name: "set_plan".into(),
                args: plan,
            }],
            usage: Default::default(),
            model: None,
            writing_ms: None,
        },
        1000,
    );
    // the end of a planning turn: nothing of the plan was done
    tracker.take(
        &Event::SessionEnd {
            reason: "planned".into(),
        },
        2000,
    );
    let status = tracker.status();
    assert!(!status.finished);
    assert!(status.steps.iter().all(|step| !step.assumed));
    assert_eq!(status.steps[1].state, State::Todo);
}
