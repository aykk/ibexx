//! A climb with no scoring command: a judge says whether an attempt is
//! closer to the task than the best version so far.

use ibexx::agent::Stop;
use ibexx::budget::Budget;
use ibexx::climb::{
    closing_lines, describe, read_unfinished, AttemptRun, Climb, ClimbEvent, Ended, Goal, Scorer,
    Verdict,
};
use ibexx::judge::{answer_of, Answer, Asked, Closer, Judge, Reviewer, ANSWER_NOW, JUDGE_BRIEF};
use ibexx::model::{Completion, Message, Model, ScriptedModel, ToolSpec};
use ibexx::snapshot::Store;
use ibexx::tools::{PathRules, ToolCtx};
use serde_json::json;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap().join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("value.txt"), "start\n").unwrap();
    (dir, ws)
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap()
}

fn done() -> AttemptRun {
    AttemptRun {
        text: Some("made a change".to_string()),
        stop: Stop::Done,
        tokens: 10,
        tool_calls: 1,
        session: None,
        climb_allowance_used_up: false,
    }
}

/// A judge that gives the answers laid out for it, in order, and keeps
/// what it was shown each time: what the folder held and the diff.
struct Says {
    answers: Mutex<VecDeque<Result<(Closer, &'static str), &'static str>>>,
    shown: Mutex<Vec<(String, String)>>,
}

impl Says {
    fn these(answers: &[Result<(Closer, &'static str), &'static str>]) -> Self {
        Says {
            answers: Mutex::new(answers.iter().cloned().collect()),
            shown: Mutex::new(Vec::new()),
        }
    }

    fn shown(&self) -> Vec<(String, String)> {
        self.shown.lock().unwrap().clone()
    }
}

impl Judge for Says {
    fn compare(&self, asked: &Asked<'_>) -> Result<Answer, String> {
        self.shown.lock().unwrap().push((
            read(asked.folder, "value.txt").trim().to_string(),
            asked.change.to_string(),
        ));
        let next = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .expect("the judge was asked more often than the test laid out");
        match next {
            Ok((closer, why)) => Ok(Answer {
                closer,
                why: why.to_string(),
                tokens: 7,
            }),
            Err(why) => Err(why.to_string()),
        }
    }
}

fn judged<'a>(
    ws: &'a Path,
    store: &'a Store,
    rules: &'a PathRules,
    judge: &'a dyn Judge,
) -> Climb<'a> {
    Climb {
        workspace: ws,
        store,
        rules,
        task: "Make value.txt read better.".to_string(),
        // never run: the judge decides
        score: Scorer::new("exit 1"),
        holdout: None,
        goal: Goal::Max,
        attempts: 4,
        min_delta: 0.0,
        patience: None,
        target: None,
        deadline: None,
        log: None,
        resume: Vec::new(),
        holdout_gate: false,
        stop: None,
        attempts_dir: None,
        agent_reads_attempts: false,
        judge: Some(judge),
    }
}

/// each attempt writes its own word into value.txt
fn writes<'a>(
    ws: &'a Path,
    prompts: &'a Mutex<Vec<String>>,
) -> impl FnMut(usize, &str) -> anyhow::Result<AttemptRun> + 'a {
    move |n, prompt| {
        prompts.lock().unwrap().push(prompt.to_string());
        fs::write(ws.join("value.txt"), format!("try {n}\n")).unwrap();
        Ok(done())
    }
}

const SAME: Result<(Closer, &str), &str> = Ok((Closer::Same, "They are the same."));

#[test]
fn an_attempt_is_kept_only_when_the_judge_names_it_with_the_two_versions_either_way_round() {
    let (guard, ws) = workspace();
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let judge = Says::these(&[
        // the starting version against itself
        SAME,
        // attempt 1: named as A, and again as B
        Ok((Closer::A, "It says more.")),
        Ok((Closer::B, "The other says more.")),
        // attempt 2: a judge that likes whatever is in front of it
        Ok((Closer::A, "The folder's is tidier.")),
        Ok((Closer::A, "The folder's is tidier still.")),
        // attempt 3: the best so far is named, and there is no need to ask again
        Ok((Closer::B, "It lost a line.")),
        // attempt 4: neither
        Ok((Closer::Same, "No difference that the task asks for.")),
    ]);
    let record = guard.path().join("climb.jsonl");
    let climb = Climb {
        log: Some(record.clone()),
        ..judged(&ws, &store, &rules, &judge)
    };
    let prompts = Mutex::new(Vec::new());
    let mut lines = Vec::new();
    let report = climb
        .run(&mut writes(&ws, &prompts), &mut |event| {
            lines.push(describe(event))
        })
        .unwrap();

    let verdicts: Vec<Verdict> = report.attempts.iter().map(|a| a.verdict).collect();
    assert_eq!(
        verdicts,
        vec![
            Verdict::Kept,
            Verdict::Rejected,
            Verdict::Rejected,
            Verdict::Rejected
        ]
    );
    // the folder ends at the one change that was kept
    assert_eq!(read(&ws, "value.txt"), "try 1\n");
    assert_eq!(report.best_attempt, Some(1));
    assert_eq!(report.ended, Ended::AttemptsUsed);
    assert!(report.judged);

    // what the judge was shown: the folder is version A, and the diff turns B into it
    let shown = judge.shown();
    assert_eq!(shown.len(), 7, "{shown:?}");
    assert_eq!(shown[0].0, "start");
    assert_eq!(shown[0].1, "Nothing changed.");
    // attempt 1, first with the attempt in the folder
    assert_eq!(shown[1].0, "try 1");
    assert!(
        shown[1].1.contains("-start") && shown[1].1.contains("+try 1"),
        "{}",
        shown[1].1
    );
    // then with the best so far in the folder, and the diff the other way
    assert_eq!(shown[2].0, "start");
    assert!(
        shown[2].1.contains("-try 1") && shown[2].1.contains("+start"),
        "{}",
        shown[2].1
    );
    // attempt 2 is set against attempt 1, the best by then
    assert_eq!(shown[3].0, "try 2");
    assert!(shown[3].1.contains("-try 1"), "{}", shown[3].1);
    assert_eq!(shown[4].0, "try 1");
    // attempt 3 was asked about once
    assert_eq!(shown[5].0, "try 3");
    assert_eq!(shown[6].0, "try 4");

    // a judged attempt has no score, and says in the judge's words what became of it
    assert!(report.attempts.iter().all(|a| a.score.is_none()));
    let reasons: Vec<&str> = report
        .attempts
        .iter()
        .map(|a| a.reason.as_deref().unwrap())
        .collect();
    assert_eq!(
        reasons[0],
        "a reviewer found it closer to the goal: It says more."
    );
    assert!(
        reasons[1].starts_with("a reviewer did not find it closer to the goal: it named this attempt with the two versions one way round and not the other."),
        "{}",
        reasons[1]
    );
    assert!(
        reasons[2].contains("it found the version before it closer. It lost a line."),
        "{}",
        reasons[2]
    );
    assert!(
        reasons[3].contains("it found neither version closer."),
        "{}",
        reasons[3]
    );
    // what the judge used is the attempt's: two askings, or one
    let tokens: Vec<u64> = report.attempts.iter().map(|a| a.tokens).collect();
    assert_eq!(tokens, vec![24, 24, 17, 17]);

    // the lines a person reads show no score that is not one
    assert!(
        lines[0].contains("no score: a reviewer decides what is kept"),
        "{}",
        lines[0]
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("score 0") || line.contains("score 1")),
        "{lines:?}"
    );
    assert!(
        lines[1].contains("kept") && lines[1].contains("It says more."),
        "{}",
        lines[1]
    );
    assert!(lines[5].ends_with("best is attempt 1"), "{}", lines[5]);
    let closing = closing_lines(&report, Goal::Max, &record);
    assert_eq!(
        closing[0],
        "Best: attempt 1, the last of 1 change a reviewer found closer to the goal."
    );

    // the record says a judge decided, at its start and at its end
    let events = read_unfinished(&record).unwrap();
    assert!(matches!(events[0], ClimbEvent::Start { judged: true, .. }));
    assert!(matches!(
        events.last().unwrap(),
        ClimbEvent::End { judged: true, .. }
    ));
    let written = fs::read_to_string(&record).unwrap();
    assert!(written.lines().next().unwrap().contains("\"judged\":true"));

    // what an attempt is told: no scoring command, and what the judge said of the version it starts from
    let prompts = prompts.into_inner().unwrap();
    assert!(
        prompts[0].contains("with no scoring command"),
        "{}",
        prompts[0]
    );
    assert!(
        !prompts[0].contains("Changes kept so far"),
        "{}",
        prompts[0]
    );
    assert!(
        !prompts[1].contains("scoring command printed"),
        "{}",
        prompts[1]
    );
    assert!(
        prompts[1].contains("Changes kept so far: 1."),
        "{}",
        prompts[1]
    );
    assert!(
        prompts[1]
            .contains("What the reviewer said of the version in front of you:\nIt says more."),
        "{}",
        prompts[1]
    );
    assert!(
        prompts[1]
            .contains("- attempt 1: kept, a reviewer found it closer to the goal: It says more."),
        "{}",
        prompts[1]
    );
    assert!(
        prompts[3].contains("- attempt 3: thrown away, a reviewer did not find it closer to the goal: it found the version before it closer."),
        "{}",
        prompts[3]
    );
}

#[test]
fn a_judge_that_calls_the_starting_version_better_than_itself_starts_no_climb() {
    let (_guard, ws) = workspace();
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let judge = Says::these(&[Ok((Closer::A, "The folder's is better."))]);
    let climb = judged(&ws, &store, &rules, &judge);
    let mut ran = 0;
    let error = climb
        .run(
            &mut |_, _| {
                ran += 1;
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap_err();
    let said = format!("{error:#}");
    assert!(
        said.contains("shown the starting version against itself")
            && said.contains("The folder's is better."),
        "{said}"
    );
    assert_eq!(
        ran, 0,
        "an attempt ran on the word of a judge that cannot judge"
    );
    assert_eq!(read(&ws, "value.txt"), "start\n");
}

#[test]
fn a_judged_climb_that_has_kept_nothing_is_not_ended_by_misses_in_a_row() {
    let (_guard, ws) = workspace();
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    // the start against itself; attempts 1 and 2 not found closer; attempt 3
    // found closer, asked both ways round; attempts 4 and 5 not found closer
    let judge = Says::these(&[
        SAME,
        SAME,
        SAME,
        Ok((Closer::A, "It reads better.")),
        Ok((Closer::B, "It reads better.")),
        SAME,
        SAME,
    ]);
    let climb = Climb {
        attempts: 6,
        patience: Some(2),
        ..judged(&ws, &store, &rules, &judge)
    };
    let prompts = Mutex::new(Vec::new());
    let report = climb.run(&mut writes(&ws, &prompts), &mut |_| {}).unwrap();
    let verdicts: Vec<Verdict> = report.attempts.iter().map(|a| a.verdict).collect();
    // two misses in a row with nothing kept did not end it: a third attempt
    // was made, and that one was kept. before, the climb stopped after the
    // second and handed back the folder as it began.
    assert_eq!(
        verdicts,
        vec![
            Verdict::Rejected,
            Verdict::Rejected,
            Verdict::Kept,
            Verdict::Rejected,
            Verdict::Rejected
        ]
    );
    assert_eq!(report.best_attempt, Some(3));
    assert_eq!(read(&ws, "value.txt"), "try 3\n");
    // with a version to fall back on, two misses in a row do end it
    assert_eq!(report.ended, Ended::OutOfPatience);
}

#[test]
fn a_judge_with_no_answer_keeps_nothing() {
    let (_guard, ws) = workspace();
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let judge = Says::these(&[
        SAME,
        // no answer the first time
        Err("it ran out of turns"),
        // an answer the first time, and none the second
        Ok((Closer::A, "It says more.")),
        Err("the model is down"),
    ]);
    let climb = Climb {
        attempts: 2,
        ..judged(&ws, &store, &rules, &judge)
    };
    let prompts = Mutex::new(Vec::new());
    let report = climb.run(&mut writes(&ws, &prompts), &mut |_| {}).unwrap();
    let verdicts: Vec<Verdict> = report.attempts.iter().map(|a| a.verdict).collect();
    assert_eq!(verdicts, vec![Verdict::NoScore, Verdict::NoScore]);
    assert_eq!(
        report.attempts[0].reason.as_deref(),
        Some("the reviewer gave no answer: it ran out of turns")
    );
    assert_eq!(
        report.attempts[1].reason.as_deref(),
        Some("the reviewer gave no answer the second time: the model is down")
    );
    // nothing was kept on half an answer, and the folder is as it began
    assert_eq!(report.best_attempt, None);
    assert_eq!(read(&ws, "value.txt"), "start\n");
    let closing = closing_lines(&report, Goal::Max, Path::new("record.jsonl"));
    assert_eq!(
        closing[0],
        "A reviewer found no attempt closer to the goal than the starting version. The workspace is as it was."
    );
    assert!(
        closing[1].starts_with("The last attempt, 2, is kept as a save point: ibexx restore "),
        "{}",
        closing[1]
    );
}

#[test]
fn an_attempt_that_changes_a_read_only_file_is_thrown_away_before_the_judge_is_asked() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("brief.md"), "the brief\n").unwrap();
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::new(&ws, &[], &["brief.md".to_string()]).unwrap();
    let judge = Says::these(&[SAME]);
    let climb = Climb {
        attempts: 2,
        ..judged(&ws, &store, &rules, &judge)
    };
    let report = climb
        .run(
            &mut |n, _| {
                if n == 1 {
                    // as a command would: the file tools refuse this path
                    fs::write(ws.join("brief.md"), "a brief that suits the attempt\n").unwrap();
                }
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    let verdicts: Vec<Verdict> = report.attempts.iter().map(|a| a.verdict).collect();
    assert_eq!(verdicts, vec![Verdict::Tampered, Verdict::NoChange]);
    assert_eq!(read(&ws, "brief.md"), "the brief\n");
    // only the starting version was put to the judge
    assert_eq!(judge.shown().len(), 1);
}

#[test]
fn a_judged_climb_that_was_cut_off_carries_on_from_the_changes_it_kept() {
    let (guard, ws) = workspace();
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let record = guard.path().join("climb.jsonl");
    let judge = Says::these(&[
        SAME,
        Ok((Closer::A, "It says more.")),
        Ok((Closer::B, "The other says more.")),
    ]);
    let first = Climb {
        log: Some(record.clone()),
        ..judged(&ws, &store, &rules, &judge)
    };
    first
        .run(
            &mut |n, _| {
                if n == 2 {
                    anyhow::bail!("cut off");
                }
                fs::write(ws.join("value.txt"), format!("try {n}\n")).unwrap();
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap_err();

    // carried on: the starting version is not put to the judge again
    let judge = Says::these(&[
        Ok((Closer::A, "It is clearer.")),
        Ok((Closer::B, "The other is clearer.")),
    ]);
    let again = Climb {
        attempts: 2,
        log: Some(record.clone()),
        resume: read_unfinished(&record).unwrap(),
        ..judged(&ws, &store, &rules, &judge)
    };
    let prompts = Mutex::new(Vec::new());
    let report = again.run(&mut writes(&ws, &prompts), &mut |_| {}).unwrap();
    assert_eq!(report.best_attempt, Some(2));
    assert_eq!(read(&ws, "value.txt"), "try 2\n");
    let prompts = prompts.into_inner().unwrap();
    assert_eq!(prompts.len(), 1);
    // attempt 2 began from attempt 1, with what the judge said of it
    assert!(
        prompts[0].contains("Changes kept so far: 1."),
        "{}",
        prompts[0]
    );
    assert!(
        prompts[0]
            .contains("What the reviewer said of the version in front of you:\nIt says more."),
        "{}",
        prompts[0]
    );
    assert!(judge.shown()[0].1.contains("-try 1"), "{:?}", judge.shown());
    let closing = closing_lines(&report, Goal::Max, &record);
    assert_eq!(
        closing[0],
        "Best: attempt 2, the last of 2 changes a reviewer found closer to the goal."
    );

    // a record of a judged climb is not carried on by a scoring command, nor the other way
    let scored = Climb {
        judge: None,
        score: Scorer::new("echo 1"),
        resume: read_unfinished(&record).unwrap()[..2].to_vec(),
        ..judged(&ws, &store, &rules, &judge)
    };
    let error = scored.run(&mut |_, _| Ok(done()), &mut |_| {}).unwrap_err();
    assert!(
        format!("{error:#}").contains("--judge is not what the cut-off climb was started with"),
        "{error:#}"
    );
}

#[test]
fn what_works_on_a_number_is_refused_in_a_judged_climb() {
    let (_guard, ws) = workspace();
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let judge = Says::these(&[]);
    let refused = |climb: Climb<'_>| {
        format!(
            "{:#}",
            climb.run(&mut |_, _| Ok(done()), &mut |_| {}).unwrap_err()
        )
    };
    let said = refused(Climb {
        holdout: Some(Scorer::new("echo 1")),
        ..judged(&ws, &store, &rules, &judge)
    });
    assert!(
        said.contains("has no score, so a held-out command cannot be used with it"),
        "{said}"
    );
    let said = refused(Climb {
        target: Some(3.0),
        ..judged(&ws, &store, &rules, &judge)
    });
    assert!(said.contains("a target score"), "{said}");
    let said = refused(Climb {
        min_delta: 0.5,
        ..judged(&ws, &store, &rules, &judge)
    });
    assert!(said.contains("a smallest gain"), "{said}");
    let said = refused(Climb {
        goal: Goal::Min,
        ..judged(&ws, &store, &rules, &judge)
    });
    assert!(said.contains("a score to lower"), "{said}");
    // attempts side by side would have to be judged against each other
    let climb = judged(&ws, &store, &rules, &judge);
    let error = climb
        .run_rounds(2, &|_, _, _| Ok(done()), &mut |_| {})
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("tries one attempt at a time"),
        "{error:#}"
    );
    // none of it reached the judge
    assert!(judge.shown().is_empty());
}

#[test]
fn an_answer_is_a_b_or_same_on_the_first_line_and_anything_else_is_none() {
    assert_eq!(
        answer_of("A\nIt handles the empty list."),
        Ok((Closer::A, "It handles the empty list.".to_string()))
    );
    assert_eq!(
        answer_of("\n  b.\n\nB keeps the old\nbehaviour too."),
        Ok((Closer::B, "B keeps the old behaviour too.".to_string()))
    );
    assert_eq!(
        answer_of("SAME: neither touches what the task asks for"),
        Ok((
            Closer::Same,
            "neither touches what the task asks for".to_string()
        ))
    );
    assert_eq!(
        answer_of("Version A\nclearer"),
        Ok((Closer::A, "clearer".to_string()))
    );
    assert_eq!(
        answer_of("**Answer: B**"),
        Ok((Closer::B, "It gave no reason.".to_string()))
    );
    // a judge that did not say which has not said "neither"
    assert!(answer_of("I think the first one is nicer.").is_err());
    assert!(answer_of("Both have merits.").is_err());
    assert!(answer_of("").is_err());
    // a word that only begins with the letter is not the letter
    assert!(answer_of("Better is A").is_err());
    assert!(answer_of("Although B is longer").is_err());
}

/// A model that answers from a script and keeps what it was sent.
struct Heard {
    script: ScriptedModel,
    sent: Mutex<Vec<(Vec<Message>, Vec<String>)>>,
}

impl Model for Heard {
    fn complete(&self, messages: &[Message], tools: &[ToolSpec]) -> anyhow::Result<Completion> {
        self.sent.lock().unwrap().push((
            messages.to_vec(),
            tools.iter().map(|tool| tool.name.clone()).collect(),
        ));
        self.script.complete(messages, tools)
    }
}

#[test]
fn the_reviewer_is_a_fresh_agent_that_reads_and_changes_nothing() {
    let (guard, ws) = workspace();
    fs::create_dir_all(ws.join("heldout")).unwrap();
    fs::write(ws.join("heldout/answers.txt"), "the answers\n").unwrap();
    let data = guard.path().canonicalize().unwrap().join("data");
    let model = Arc::new(Heard {
        script: ScriptedModel::from_json(
            &json!([
                // it tries to change the folder, to read what is hidden, and then reads
                {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "mine\n"}}]},
                {"tool_calls": [{"name": "read_file", "args": {"path": "heldout/answers.txt"}}]},
                {"tool_calls": [{"name": "read_file", "args": {"path": "value.txt"}}], "usage": {"input_tokens": 40, "output_tokens": 2}},
                {"text": "B\nIt keeps the heading the task asks for.", "usage": {"input_tokens": 50, "output_tokens": 9}},
                // a second asking, by a reviewer that knows nothing of the first
                {"text": "SAME"}
            ])
            .to_string(),
        )
        .unwrap(),
        sent: Mutex::new(Vec::new()),
    });
    let mut ctx = ToolCtx::new(&ws)
        .with_data(data.clone())
        .with_rules(PathRules::new(&ws, &["heldout".to_string()], &[]).unwrap());
    ctx.home = None;
    let budget = Budget::new(None, None);
    let reviewer = Reviewer {
        model: model.clone(),
        ctx,
        with_map: false,
        budget: budget.clone(),
        deadline: None,
        stop: None,
    };
    let asked = Asked {
        task: "Give value.txt a heading.",
        folder: &ws,
        change: "--- value.txt\n-# Value\n start\n",
    };
    let answer = reviewer.compare(&asked).unwrap();
    assert_eq!(answer.closer, Closer::B);
    assert_eq!(answer.why, "It keeps the heading the task asks for.");
    // what it used is counted, for the attempt and against the climb's allowance
    assert_eq!(answer.tokens, 101);
    assert_eq!(budget.tokens_used(), 101);
    // it changed nothing, and what is hidden from the agent stayed hidden from it
    assert_eq!(read(&ws, "value.txt"), "start\n");
    let sent = model.sent.lock().unwrap().clone();
    let (first, tools) = &sent[0];
    assert_eq!(first[0].content, JUDGE_BRIEF);
    assert!(
        first[1].content.contains("Give value.txt a heading.")
            && first[1].content.contains("-# Value"),
        "{}",
        first[1].content
    );
    assert!(tools.contains(&"read_file".to_string()), "{tools:?}");
    assert!(
        !tools
            .iter()
            .any(|tool| ["write_file", "edit_file", "shell"].contains(&tool.as_str())),
        "{tools:?}"
    );
    let all: String = sent[3].0.iter().map(|m| m.content.clone()).collect();
    assert!(!all.contains("the answers"), "{all}");
    assert!(all.contains("hidden from the agent"), "{all}");

    // asked again, it starts from nothing: the brief and the question only
    let again = reviewer.compare(&asked).unwrap();
    assert_eq!(again.closer, Closer::Same);
    assert_eq!(again.why, "It gave no reason.");
    assert_eq!(sent.len(), 4);
    let sent = model.sent.lock().unwrap().clone();
    assert_eq!(sent[4].0.len(), 2, "{:?}", sent[4].0);
    // each asking has a record of its own
    assert_eq!(fs::read_dir(data.join("judgings")).unwrap().count(), 2);

    // with the script used up the model fails, and that is no answer
    assert!(reviewer.compare(&asked).is_err());
}

#[test]
fn a_reviewer_out_of_reading_turns_is_asked_once_for_its_answer() {
    let (guard, ws) = workspace();
    let data = guard.path().canonicalize().unwrap().join("data");
    let reads = || json!({"tool_calls": [{"name": "read_file", "args": {"path": "value.txt"}}], "usage": {"input_tokens": 3, "output_tokens": 1}});
    // every turn it has goes on reading. told to answer, it does
    let mut steps: Vec<serde_json::Value> = (0..24).map(|_| reads()).collect();
    steps.push(
        json!({"text": "A\nIt has the heading.", "usage": {"input_tokens": 3, "output_tokens": 1}}),
    );
    // a second asking, of a reviewer that reads on even when told to answer
    steps.extend((0..25).map(|_| reads()));
    let model = Arc::new(Heard {
        script: ScriptedModel::from_json(&json!(steps).to_string()).unwrap(),
        sent: Mutex::new(Vec::new()),
    });
    let mut ctx = ToolCtx::new(&ws).with_data(data.clone());
    ctx.home = None;
    let budget = Budget::new(None, None);
    let reviewer = Reviewer {
        model: model.clone(),
        ctx,
        with_map: false,
        budget: budget.clone(),
        deadline: None,
        stop: None,
    };
    let asked = Asked {
        task: "Give value.txt a heading.",
        folder: &ws,
        change: "--- value.txt\n+# Value\n start\n",
    };
    let answer = reviewer.compare(&asked).unwrap();
    assert_eq!(answer.closer, Closer::A);
    assert_eq!(answer.why, "It has the heading.");
    let sent = model.sent.lock().unwrap().clone();
    // one request more than its turns, and that one carries the call for an answer
    assert_eq!(sent.len(), 25);
    assert!(!sent[23].0.iter().any(|m| m.content == ANSWER_NOW));
    assert!(sent[24].0.iter().any(|m| m.content == ANSWER_NOW));
    // it answers from what it read: the reading is still in front of it
    assert!(sent[24].0.len() > sent[23].0.len());
    // the extra turn is counted with the rest, and the asking has one record
    assert_eq!(answer.tokens, 100);
    assert_eq!(budget.tokens_used(), 100);
    assert_eq!(fs::read_dir(data.join("judgings")).unwrap().count(), 1);

    // told to answer and still reading: no answer, and it is not asked a third time
    let why = reviewer.compare(&asked).unwrap_err();
    assert!(why.contains("before it answered"), "{why}");
    assert_eq!(model.sent.lock().unwrap().len(), 50);
}

// ---- the command line -------------------------------------------------------

#[test]
fn the_judge_is_shown_the_work_and_not_the_caches_a_test_run_left_behind() {
    let (_guard, ws) = workspace();
    // the project's own ignore file speaks of one kind of cache
    fs::write(ws.join(".gitignore"), "__pycache__/\n").unwrap();
    // a climb's store holds ignored files too: an attempt cannot hide state in one
    let store = Store::for_workspace(&ws).unwrap().tracking_ignored(true);
    let rules = PathRules::default();
    let judge = Says::these(&[
        SAME,
        Ok((Closer::A, "It says more.")),
        Ok((Closer::B, "The other says more.")),
    ]);
    let climb = Climb {
        attempts: 1,
        ..judged(&ws, &store, &rules, &judge)
    };
    let report = climb
        .run(
            &mut |n, _| {
                fs::write(ws.join("value.txt"), format!("try {n}\n")).unwrap();
                // what running a Python project's tests leaves in the folder
                for module in 0..300 {
                    let dir = ws
                        .join("pkg")
                        .join(format!("part{}", module % 7))
                        .join("__pycache__");
                    fs::create_dir_all(&dir).unwrap();
                    fs::write(
                        dir.join(format!("m{module}.cpython-39.pyc")),
                        [0u8, 159, 146, 150],
                    )
                    .unwrap();
                }
                // pytest's cache brings its own ignore file, and names every
                // test: more than the whole of what the judge is handed
                let cache = ws.join(".pytest_cache");
                fs::create_dir_all(cache.join("v").join("cache")).unwrap();
                fs::write(cache.join(".gitignore"), "# Created by pytest.\n*\n").unwrap();
                let ids: String = (0..4000)
                    .map(|i| format!("tests/test_all.py::test_case_number_{i}\n"))
                    .collect();
                fs::write(cache.join("v").join("cache").join("nodeids"), ids).unwrap();
                // and a file that is not text, which no ignore file speaks of
                fs::write(ws.join("logo.bin"), [0u8, 1, 2, 3]).unwrap();
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(report.attempts[0].verdict, Verdict::Kept);

    let shown = judge.shown();
    assert_eq!(shown.len(), 3, "{shown:?}");
    // with the attempt in the folder, and then with the version before it
    // there: by then pytest's cache is gone, its ignore file with it, and
    // only the attempt's save point still says that it was one
    for ((_, change), (lines, logo)) in shown[1..].iter().zip([
        (
            ["-start", "+try 1"],
            "logo.bin: added, not text or too long to show",
        ),
        (
            ["-try 1", "+start"],
            "logo.bin: removed, not text or too long to show",
        ),
    ]) {
        assert!(lines.iter().all(|line| change.contains(line)), "{change}");
        assert!(!change.contains("cut short"), "{change}");
        assert!(!change.contains("test_case_number_"), "{change}");
        assert!(!change.contains(".pyc:"), "{change}");
        assert!(change.contains(logo), "{change}");
        let also = change
            .split_once("Also changed, and not shown line by line:\n")
            .unwrap_or_else(|| panic!("{change}"))
            .1;
        assert_eq!(
            also,
            "302 files that an ignore file leaves out, as it does caches and build output:\n\
             .pytest_cache/: 2 files, .pytest_cache/.gitignore among them\n\
             pkg/: 300 files, pkg/part0/__pycache__/m0.cpython-39.pyc among them\n",
            "{change}"
        );
    }
}

fn test_home() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join("ibexx-home")
}

fn ibexx(workspace: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .env("IBEXX_HOME", test_home())
        .arg("--workspace")
        .arg(workspace)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("ibexx should start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn project(script: &str) -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("notes.md"), "todo\n").unwrap();
    let path = root.join("script.json");
    fs::write(&path, script).unwrap();
    (dir, ws, path)
}

#[test]
fn climb_with_judge_keeps_what_the_reviewer_names_both_ways_round() {
    let (_guard, ws, script) = project(
        r##"[
          {"text": "SAME\nThe two are one version."},
          {"tool_calls": [{"name": "write_file", "args": {"path": "notes.md", "content": "# Notes\n\ntodo\n"}}]},
          {"text": "Gave the notes a heading."},
          {"tool_calls": [{"name": "read_file", "args": {"path": "notes.md"}}]},
          {"text": "A\nIt has the heading the task asks for."},
          {"text": "B\nThe other has the heading."},
          {"tool_calls": [{"name": "write_file", "args": {"path": "notes.md", "content": "# Notes\n\ntodo\n\nlots of filler\n"}}]},
          {"text": "Made it longer."},
          {"text": "B\nThe filler is not asked for."}
        ]"##,
    );
    let out = ibexx(
        &ws,
        &[
            "climb",
            "Make notes.md a tidy document.",
            "--judge",
            "--attempts",
            "2",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}\n{stdout}", text(&out.stderr));
    assert_eq!(
        fs::read_to_string(ws.join("notes.md")).unwrap(),
        "# Notes\n\ntodo\n"
    );
    let lines: Vec<&str> = stdout.lines().collect();
    assert!(
        lines[0].contains("no score: a reviewer decides what is kept"),
        "{stdout}"
    );
    assert!(lines[1].contains("1  kept"), "{stdout}");
    assert!(
        lines[1].contains(
            "[a reviewer found it closer to the goal: It has the heading the task asks for.]"
        ),
        "{stdout}"
    );
    assert!(lines[2].contains("2  rejected"), "{stdout}");
    assert!(
        lines[2].contains("it found the version before it closer. The filler is not asked for."),
        "{stdout}"
    );
    assert!(
        stdout
            .contains("Best: attempt 1, the last of 1 change a reviewer found closer to the goal."),
        "{stdout}"
    );
    assert!(
        !stdout.contains("score 0") && !stdout.contains("score 1"),
        "{stdout}"
    );
    // the same lines can be shown again later
    let again = text(&ibexx(&ws, &["log", "--climb"]).stdout);
    assert_eq!(again.lines().collect::<Vec<_>>(), &lines[..4], "{again}");
}

#[test]
fn judge_takes_the_place_of_a_score_and_of_what_works_on_one() {
    let (_guard, ws, script) = project("[]");
    let script = script.to_str().unwrap();
    // one or the other
    let out = ibexx(&ws, &["climb", "x", "--script", script]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("--score"),
        "{}",
        text(&out.stderr)
    );
    for with in [
        &["--score", "echo 1"][..],
        &["--holdout", "echo 1"],
        &["--target", "3"],
        &["--goal", "min"],
        &["--parallel", "2"],
    ] {
        let mut args = vec!["climb", "x", "--judge", "--script", script];
        args.extend_from_slice(with);
        let out = ibexx(&ws, &args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{with:?}: {}",
            text(&out.stderr)
        );
        assert!(
            text(&out.stderr).contains("cannot be used with"),
            "{with:?}: {}",
            text(&out.stderr)
        );
    }
    // the reviewer needs a model, and another agent's command brings none
    let out = ibexx(&ws, &["climb", "x", "--judge", "--agent", "true"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("--judge works with Ibexx's own agent"),
        "{}",
        text(&out.stderr)
    );
    // a reviewer that cannot tell a version from itself starts nothing
    let (_guard, ws, script) = project(r#"[{"text": "A\nThe folder's reads better."}]"#);
    let out = ibexx(
        &ws,
        &[
            "climb",
            "x",
            "--judge",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("shown the starting version against itself"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(fs::read_to_string(ws.join("notes.md")).unwrap(), "todo\n");
}
