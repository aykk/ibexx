//! The hill-climbing loop and the path rules it relies on.

use anyhow::anyhow;
use ibexx::agent::Stop;
use ibexx::climb::{
    fmt_num, parse_score, read_log, AttemptRun, Climb, ClimbEvent, Ended, Goal, Scorer, Verdict,
};
use ibexx::snapshot::Store;
use ibexx::tools::{PathRules, Registry, ToolCtx};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

/// A workspace `ws` inside a scratch directory, so tests can keep files
/// beside the workspace that no save point covers.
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

fn climb<'a>(ws: &'a Path, store: &'a Store, rules: &'a PathRules, score: &str) -> Climb<'a> {
    Climb {
        workspace: ws,
        store,
        rules,
        task: "Raise the number.".to_string(),
        score: Scorer::new(score),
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
    }
}

fn verdicts(report: &ibexx::climb::Report) -> Vec<Verdict> {
    report.attempts.iter().map(|a| a.verdict).collect()
}

#[test]
fn a_score_is_the_last_line_and_must_be_a_number() {
    assert_eq!(parse_score("building...\n0.5\n"), Ok(0.5));
    assert_eq!(parse_score("  12  \n\n"), Ok(12.0));
    assert_eq!(parse_score("-3e2"), Ok(-300.0));
    assert!(parse_score("3 passed").is_err());
    assert!(parse_score("").is_err());
    assert!(parse_score("nan").is_err());
    assert!(parse_score("inf").is_err());
}

#[test]
fn goal_decides_what_counts_as_better() {
    assert!(Goal::Max.improves(2.0, 1.0, 0.0));
    assert!(!Goal::Max.improves(1.0, 1.0, 0.0));
    assert!(!Goal::Max.improves(1.4, 1.0, 0.5));
    assert!(Goal::Min.improves(1.0, 2.0, 0.0));
    assert!(!Goal::Min.improves(2.0, 1.0, 0.0));
    assert!(Goal::Max.reached(5.0, 5.0));
    assert!(Goal::Min.reached(4.0, 5.0));
    assert_eq!("min".parse::<Goal>(), Ok(Goal::Min));
    assert!("sideways".parse::<Goal>().is_err());
}

#[test]
fn scores_are_shown_without_noise_digits() {
    assert_eq!(fmt_num(8.0), "8");
    assert_eq!(fmt_num(0.5), "0.5");
    assert_eq!(fmt_num(0.123456789), "0.123457");
    assert_eq!(fmt_num(0.0), "0");
    assert_eq!(fmt_num(0.00000012), "1.200e-7");
}

#[test]
fn better_attempts_are_kept_and_worse_ones_are_put_back() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let plan = ["3", "7", "6", "9"];
    let mut seen = Vec::new();

    let report = climb(&ws, &store, &rules, "cat value.txt")
        .run(
            &mut |n, _prompt| {
                seen.push(read(&ws, "value.txt"));
                write(&ws, "value.txt", plan[n - 1]);
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(
        verdicts(&report),
        [
            Verdict::Rejected,
            Verdict::Kept,
            Verdict::Rejected,
            Verdict::Kept
        ]
    );
    // Each attempt started from the best version so far, not from the last attempt.
    assert_eq!(seen, ["5", "5", "7", "7"]);
    assert_eq!(read(&ws, "value.txt"), "9");
    assert_eq!(report.start_score.value, 5.0);
    assert_eq!(report.best_score, 9.0);
    assert_eq!(report.best_attempt, Some(4));
    assert_eq!(report.ended, Ended::AttemptsUsed);
    // The workspace is exactly the best save point.
    assert_eq!(store.snapshot(&ws).unwrap(), report.best_snapshot);
}

#[test]
fn a_climb_can_minimise() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "50");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let plan = ["60", "40", "45", "10"];
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.goal = Goal::Min;

    let report = c
        .run(
            &mut |n, _| {
                write(&ws, "value.txt", plan[n - 1]);
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(
        verdicts(&report),
        [
            Verdict::Rejected,
            Verdict::Kept,
            Verdict::Rejected,
            Verdict::Kept
        ]
    );
    assert_eq!(read(&ws, "value.txt"), "10");
}

#[test]
fn an_equal_score_or_one_inside_min_delta_is_not_kept() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    write(&ws, "note.txt", "a");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 3;
    c.min_delta = 1.0;

    let report = c
        .run(
            &mut |n, _| {
                match n {
                    // Same score, different file.
                    1 => write(&ws, "note.txt", "b"),
                    // Better, but not by more than min_delta.
                    2 => write(&ws, "value.txt", "6"),
                    _ => write(&ws, "value.txt", "6.5"),
                }
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(
        verdicts(&report),
        [Verdict::Rejected, Verdict::Rejected, Verdict::Kept]
    );
    assert_eq!(read(&ws, "note.txt"), "a");
    assert!(report.attempts[1]
        .reason
        .as_deref()
        .unwrap()
        .contains("by more than 1"));
}

#[test]
fn an_attempt_that_changes_nothing_is_not_scored() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    // The counter lives beside the workspace, so no save point covers it.
    let mut c = climb(&ws, &store, &rules, "echo x >> ../runs; cat value.txt");
    c.attempts = 3;

    let report = c.run(&mut |_, _| Ok(done()), &mut |_| {}).unwrap();

    assert_eq!(verdicts(&report), [Verdict::NoChange; 3]);
    let runs = fs::read_to_string(guard.path().join("runs")).unwrap();
    assert_eq!(
        runs.lines().count(),
        1,
        "only the starting version is scored"
    );
    assert_eq!(report.best_attempt, None);
}

#[test]
fn an_attempt_that_breaks_scoring_is_put_back() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 2;

    let report = c
        .run(
            &mut |n, _| {
                if n == 1 {
                    fs::remove_file(ws.join("value.txt")).unwrap();
                } else {
                    write(&ws, "value.txt", "not a number");
                }
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(verdicts(&report), [Verdict::NoScore, Verdict::NoScore]);
    assert_eq!(read(&ws, "value.txt"), "5");
    let why = report.attempts[0].reason.as_deref().unwrap();
    assert!(why.contains("printed nothing"), "{why}");
    assert!(why.contains("value.txt"), "the error line is quoted: {why}");
    let why = report.attempts[1].reason.as_deref().unwrap();
    assert!(why.contains("not a number"), "{why}");
}

#[test]
fn a_slow_scoring_command_is_killed_and_counts_as_no_score() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    write(&ws, "delay.txt", "0");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "sleep $(cat delay.txt); cat value.txt");
    c.attempts = 1;
    c.score.timeout = Duration::from_secs(1);

    let report = c
        .run(
            &mut |_, _| {
                write(&ws, "delay.txt", "30");
                write(&ws, "value.txt", "9");
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(verdicts(&report), [Verdict::NoScore]);
    assert!(report.attempts[0]
        .reason
        .as_deref()
        .unwrap()
        .contains("longer than 1 seconds"));
    assert_eq!(read(&ws, "value.txt"), "5");
}

#[test]
fn the_starting_version_must_have_a_score() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "five");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let error = climb(&ws, &store, &rules, "cat value.txt")
        .run(&mut |_, _| panic!("no attempt should run"), &mut |_| {})
        .unwrap_err();
    assert!(format!("{error:#}").contains("starting version"));
}

#[test]
fn rewriting_the_scorer_is_thrown_away_unscored() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    write(&ws, "score.sh", "echo x >> ../runs\ncat value.txt\n");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::new(&ws, &[], &["score.sh".to_string()]).unwrap();
    let mut c = climb(&ws, &store, &rules, "sh score.sh");
    c.attempts = 2;

    let report = c
        .run(
            &mut |n, _| {
                if n == 1 {
                    // What an agent with a shell could do: make the scorer lie.
                    write(&ws, "score.sh", "echo 999\n");
                } else {
                    write(&ws, "value.txt", "6");
                }
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(verdicts(&report), [Verdict::Tampered, Verdict::Kept]);
    let prompt = c.prompt(1, 5.0, 5.0, "", &[]);
    assert!(
        prompt.contains("These paths are read-only in this run: score.sh."),
        "{prompt}"
    );
    assert!(report.attempts[0]
        .reason
        .as_deref()
        .unwrap()
        .contains("score.sh"));
    assert!(report.attempts[0].score.is_none());
    assert!(read(&ws, "score.sh").contains("cat value.txt"));
    assert_eq!(report.best_score, 6.0);
    let runs = fs::read_to_string(guard.path().join("runs")).unwrap();
    assert_eq!(runs.lines().count(), 2, "start and attempt 2 only");
}

#[test]
fn the_held_out_check_never_reaches_the_agent() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    write(&ws, "holdout/answers.txt", "HELD-OUT-SENTINEL\n0.4242\n");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::new(&ws, &["holdout".to_string()], &[]).unwrap();
    let mut c = climb(&ws, &store, &rules, "echo VISIBLE-HINT; cat value.txt");
    c.holdout = Some(Scorer::new("cat holdout/answers.txt"));
    c.attempts = 3;
    let plan = ["7", "6", "8"];
    let mut prompts = Vec::new();
    let log = ws.join(".ibexx/climbs/test/climb.jsonl");
    c.log = Some(log.clone());

    let report = c
        .run(
            &mut |n, prompt| {
                prompts.push(prompt.to_string());
                write(&ws, "value.txt", plan[n - 1]);
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(
        verdicts(&report),
        [Verdict::Kept, Verdict::Rejected, Verdict::Kept]
    );
    assert_eq!(report.start_holdout.as_ref().unwrap().value, 0.4242);
    assert_eq!(report.best_holdout, Some(0.4242));
    assert!(report.attempts[0].holdout.is_some());
    assert!(
        report.attempts[1].holdout.is_none(),
        "only kept attempts are measured"
    );
    assert!(!report.holdout_got_worse(Goal::Max));

    for prompt in &prompts {
        assert!(!prompt.contains("HELD-OUT-SENTINEL"), "{prompt}");
        assert!(!prompt.contains("0.4242"), "{prompt}");
        assert!(!prompt.contains("answers.txt"), "{prompt}");
        assert!(prompt.contains("VISIBLE-HINT"), "{prompt}");
    }
    // The agent is told the score and what happened before.
    assert!(prompts[0].contains("attempt 1 of 3"));
    assert!(prompts[1].contains("Score of the version in front of you: 7."));
    assert!(prompts[2].contains("attempt 2: thrown away, 6 is not better than 7"));
    assert!(prompts[2].contains("attempt 1: kept, score 7"));

    // The record keeps the held-out numbers but not the command's output.
    let record = fs::read_to_string(&log).unwrap();
    assert!(record.contains("0.4242"));
    assert!(!record.contains("HELD-OUT-SENTINEL"));
}

#[test]
fn a_gain_that_hurts_the_held_out_check_is_flagged() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    // Falls as the visible score rises.
    c.holdout = Some(Scorer::new("expr 10 - $(cat value.txt)"));
    c.attempts = 1;

    let report = c
        .run(
            &mut |_, _| {
                write(&ws, "value.txt", "8");
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(report.best_score, 8.0);
    assert_eq!(report.start_holdout.as_ref().unwrap().value, 5.0);
    assert_eq!(report.best_holdout, Some(2.0));
    assert!(report.holdout_got_worse(Goal::Max));
    // the held-out check does not decide what is kept during the climb
    assert_eq!(verdicts(&report), [Verdict::Kept]);
    // but it decides what is handed back: not the version it speaks against
    assert!(report.handed_back_earlier());
    assert_eq!(report.sound_attempt, None);
    assert_eq!(read(&ws, "value.txt"), "5");
}

/// held-out score by value: 7 does better than the start, 8 and 9 do worse.
const HELD_OUT_BY_VALUE: &str =
    "case $(cat value.txt) in 5) echo 0.515;; 7) echo 0.626;; *) echo 0.131;; esac";

#[test]
fn the_version_handed_back_is_the_last_one_the_held_out_check_did_not_speak_against() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.holdout = Some(Scorer::new(HELD_OUT_BY_VALUE));
    c.attempts = 3;
    let plan = ["7", "8", "9"];
    let mut prompts = Vec::new();
    let mut lines = Vec::new();

    let report = c
        .run(
            &mut |n, prompt| {
                prompts.push(prompt.to_string());
                write(&ws, "value.txt", plan[n - 1]);
                Ok(done())
            },
            &mut |event| lines.push(ibexx::climb::describe(event)),
        )
        .unwrap();

    // the climb itself goes on as if nothing happened: the agent cannot tell
    assert_eq!(
        verdicts(&report),
        [Verdict::Kept, Verdict::Kept, Verdict::Kept]
    );
    assert_eq!(report.best_score, 9.0);
    assert!(
        prompts[2].contains("attempt 2: kept, score 8"),
        "{}",
        prompts[2]
    );
    for prompt in &prompts {
        for hint in ["0.515", "0.626", "0.131", "held", "kept from you"] {
            assert!(!prompt.contains(hint), "`{hint}` in: {prompt}");
        }
    }
    // the person gets attempt 1, and the best-scoring version stays reachable
    assert!(report.handed_back_earlier());
    assert_eq!(report.sound_attempt, Some(1));
    assert_eq!(report.sound_score, 7.0);
    assert_eq!(report.sound_holdout, Some(0.626));
    assert_eq!(read(&ws, "value.txt"), "7");
    store.restore(&report.best_snapshot, &ws).unwrap();
    assert_eq!(read(&ws, "value.txt"), "9");
    assert!(
        lines
            .last()
            .unwrap()
            .contains("so attempt 1 is handed back"),
        "{lines:?}"
    );
}

#[test]
fn with_the_gate_an_attempt_is_thrown_away_when_the_held_out_check_gets_worse() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.holdout = Some(Scorer::new(HELD_OUT_BY_VALUE));
    c.holdout_gate = true;
    c.attempts = 3;
    let plan = ["7", "8", "9"];
    let mut prompts = Vec::new();
    let mut seen = Vec::new();

    let report = c
        .run(
            &mut |n, prompt| {
                prompts.push(prompt.to_string());
                seen.push(read(&ws, "value.txt"));
                write(&ws, "value.txt", plan[n - 1]);
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(
        verdicts(&report),
        [Verdict::Kept, Verdict::HeldBack, Verdict::HeldBack]
    );
    // each attempt after the first starts again from the version that held up
    assert_eq!(seen, ["5", "7", "7"]);
    assert_eq!(report.best_score, 7.0);
    assert_eq!(report.best_attempt, Some(1));
    assert!(!report.handed_back_earlier());
    assert_eq!(read(&ws, "value.txt"), "7");
    // the agent is told that it happened, and nothing else
    assert!(
        prompts[2]
            .contains("attempt 2: thrown away, it did worse on a check that is kept from you"),
        "{}",
        prompts[2]
    );
    for prompt in &prompts {
        for number in ["0.515", "0.626", "0.131"] {
            assert!(!prompt.contains(number), "`{number}` in: {prompt}");
        }
    }
    // the record, which the agent cannot read, keeps the numbers
    assert_eq!(
        report.attempts[1].reason.as_deref(),
        Some("the held-out check got worse: 0.131 after 0.626")
    );
}

#[test]
fn a_held_out_score_within_the_allowed_slack_still_holds_up() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    // drops from 10 to 9.7 as the score goes from 5 to 8: inside a slack of 1
    c.holdout = Some(Scorer::new(
        "case $(cat value.txt) in 5) echo 10;; *) echo 9.7;; esac",
    ));
    c.min_delta = 1.0;
    c.attempts = 1;

    let report = c
        .run(
            &mut |_, _| {
                write(&ws, "value.txt", "8");
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(verdicts(&report), [Verdict::Kept]);
    assert!(!report.handed_back_earlier());
    assert_eq!(read(&ws, "value.txt"), "8");
}

#[test]
fn files_a_scoring_command_writes_do_not_become_part_of_a_version() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(
        &ws,
        &store,
        &rules,
        "date +%s%N > scratch.out; cat value.txt",
    );
    c.attempts = 2;

    let report = c
        .run(
            &mut |n, _| {
                if n == 2 {
                    write(&ws, "value.txt", "6");
                }
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    // Attempt 1 changed nothing, even though scoring the start wrote a file.
    assert_eq!(verdicts(&report), [Verdict::NoChange, Verdict::Kept]);
    assert_eq!(report.attempts[1].files_changed, 1);
    assert!(!ws.join("scratch.out").exists());
    assert_eq!(store.snapshot(&ws).unwrap(), report.best_snapshot);
}

#[test]
fn patience_and_a_target_end_a_climb_early() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();

    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 10;
    c.patience = Some(2);
    let report = c
        .run(
            &mut |n, _| {
                write(&ws, "value.txt", &format!("{}", 4 - n as i64));
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.ended, Ended::OutOfPatience);

    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 10;
    c.target = Some(8.0);
    let report = c
        .run(
            &mut |n, _| {
                write(&ws, "value.txt", &format!("{}", 6 + n));
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.ended, Ended::TargetReached);
    assert_eq!(report.best_score, 8.0);

    // Already there: no attempt is made.
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.target = Some(8.0);
    let report = c
        .run(&mut |_, _| panic!("no attempt should run"), &mut |_| {})
        .unwrap();
    assert!(report.attempts.is_empty());
    assert_eq!(report.ended, Ended::TargetReached);
}

#[test]
fn the_climb_stops_when_its_allowance_is_gone() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 10;

    let report = c
        .run(
            &mut |n, _| {
                write(&ws, "value.txt", &format!("{}", 5 + n));
                Ok(AttemptRun {
                    climb_allowance_used_up: n == 2,
                    ..done()
                })
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.ended, Ended::AllowanceUsedUp);
    // The attempt that used up the allowance was still scored and kept.
    assert_eq!(read(&ws, "value.txt"), "7");
}

#[test]
fn if_the_agent_fails_the_best_version_is_put_back() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();

    let error = climb(&ws, &store, &rules, "cat value.txt")
        .run(
            &mut |n, _| {
                if n == 1 {
                    write(&ws, "value.txt", "7");
                    Ok(done())
                } else {
                    write(&ws, "value.txt", "half-finished");
                    Err(anyhow!("the model endpoint went away"))
                }
            },
            &mut |_| {},
        )
        .unwrap_err();

    let message = format!("{error:#}");
    assert!(message.contains("attempt 2 failed"), "{message}");
    assert!(
        message.contains("the model endpoint went away"),
        "{message}"
    );
    assert_eq!(read(&ws, "value.txt"), "7");
}

#[test]
fn repeated_scoring_uses_the_median() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    // Prints 1, then 100, then 5: a counter beside the workspace picks which.
    let noisy = "n=$(cat ../n 2>/dev/null || echo 0); n=$((n+1)); echo $n > ../n; \
                 case $n in 1) echo 1;; 2) echo 100;; *) echo 5;; esac";
    let mut scorer = Scorer::new(noisy);
    scorer.repeat = 3;
    let measured = scorer.measure(&ws).unwrap();
    assert_eq!(measured.runs, [1.0, 100.0, 5.0]);
    assert_eq!(measured.value, 5.0);

    let mut even = Scorer::new("cat value.txt");
    even.repeat = 2;
    assert_eq!(even.measure(&ws).unwrap().value, 5.0);
}

#[test]
fn the_record_can_be_read_back() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let log = ws.join(".ibexx/climbs/test/climb.jsonl");
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 2;
    c.log = Some(log.clone());
    let mut live = Vec::new();

    c.run(
        &mut |n, _| {
            write(&ws, "value.txt", if n == 1 { "4" } else { "6" });
            Ok(done())
        },
        &mut |event| live.push(event.clone()),
    )
    .unwrap();

    let events = read_log(&log).unwrap();
    assert_eq!(events, live);
    assert_eq!(events.len(), 4);
    assert!(matches!(events[0], ClimbEvent::Start { .. }));
    assert!(matches!(events[3], ClimbEvent::End { .. }));
    let lines: Vec<String> = events.iter().map(ibexx::climb::describe).collect();
    assert!(
        lines[0].contains("score 5 (higher is better)"),
        "{}",
        lines[0]
    );
    assert!(lines[1].contains("rejected"), "{}", lines[1]);
    assert!(lines[1].contains("4 is not better than 5"), "{}", lines[1]);
    assert!(lines[2].contains("kept"), "{}", lines[2]);
    assert!(
        lines[3].contains("best is attempt 2 with score 6"),
        "{}",
        lines[3]
    );
}

// ---- path rules -----------------------------------------------------------

fn run_tool(ctx: &ToolCtx, name: &str, args: serde_json::Value) -> Result<String, String> {
    Registry::builtin()
        .get(name)
        .unwrap()
        .run(ctx, &args)
        .map_err(|e| format!("{e:#}"))
}

#[test]
fn a_hidden_path_cannot_be_read_listed_searched_or_written() {
    let (_guard, ws) = workspace();
    write(&ws, "src/main.txt", "needle in the open\n");
    write(&ws, "holdout/answers.txt", "needle in hiding\n");
    write(&ws, "holdout/deep/more.txt", "needle deeper\n");
    let rules = PathRules::new(&ws, &["holdout".to_string()], &[]).unwrap();
    let ctx = ToolCtx::new(&ws).with_rules(rules);

    for path in [
        "holdout/answers.txt",
        "holdout/deep/more.txt",
        "./src/../holdout/answers.txt",
    ] {
        let error = run_tool(&ctx, "read_file", json!({"path": path})).unwrap_err();
        assert!(error.contains("hidden"), "{path}: {error}");
    }
    assert!(run_tool(&ctx, "list_dir", json!({"path": "holdout"})).is_err());
    assert!(run_tool(&ctx, "search", json!({"pattern": "x", "path": "holdout"})).is_err());

    let listing = run_tool(&ctx, "list_dir", json!({})).unwrap();
    assert_eq!(listing, "src/");
    let found = run_tool(&ctx, "search", json!({"pattern": "needle"})).unwrap();
    assert_eq!(found, "src/main.txt:1: needle in the open");

    let error = run_tool(
        &ctx,
        "write_file",
        json!({"path": "holdout/answers.txt", "content": "1.0"}),
    )
    .unwrap_err();
    assert!(error.contains("hidden"), "{error}");
    assert!(run_tool(
        &ctx,
        "write_file",
        json!({"path": "holdout/new.txt", "content": "x"})
    )
    .is_err());
    assert!(run_tool(
        &ctx,
        "edit_file",
        json!({"path": "holdout/answers.txt", "old": "needle", "new": "x"})
    )
    .is_err());
    assert_eq!(read(&ws, "holdout/answers.txt"), "needle in hiding\n");
    assert!(!ws.join("holdout/new.txt").exists());
}

#[cfg(unix)]
#[test]
fn a_symlink_does_not_lead_into_a_hidden_path() {
    let (_guard, ws) = workspace();
    write(&ws, "holdout/answers.txt", "secret\n");
    std::os::unix::fs::symlink(ws.join("holdout/answers.txt"), ws.join("shortcut.txt")).unwrap();
    std::os::unix::fs::symlink(ws.join("holdout"), ws.join("side-door")).unwrap();
    let rules = PathRules::new(&ws, &["holdout".to_string()], &[]).unwrap();
    let ctx = ToolCtx::new(&ws).with_rules(rules);

    for path in ["shortcut.txt", "side-door/answers.txt"] {
        let error = run_tool(&ctx, "read_file", json!({"path": path})).unwrap_err();
        assert!(error.contains("hidden"), "{path}: {error}");
    }
    let found = run_tool(&ctx, "search", json!({"pattern": "secret"})).unwrap();
    assert_eq!(found, "No matches.");
}

#[test]
fn a_protected_path_can_be_read_but_not_changed() {
    let (_guard, ws) = workspace();
    write(&ws, "tests/check.txt", "expect 4\n");
    write(&ws, "src/main.txt", "returns 5\n");
    let rules = PathRules::new(&ws, &[], &["tests".to_string()]).unwrap();
    let ctx = ToolCtx::new(&ws).with_rules(rules);

    assert_eq!(
        run_tool(&ctx, "read_file", json!({"path": "tests/check.txt"})).unwrap(),
        "expect 4\n"
    );
    let found = run_tool(&ctx, "search", json!({"pattern": "expect"})).unwrap();
    assert!(found.contains("tests/check.txt"));

    for (tool, args) in [
        (
            "write_file",
            json!({"path": "tests/check.txt", "content": "expect 5\n"}),
        ),
        (
            "write_file",
            json!({"path": "tests/extra.txt", "content": "x"}),
        ),
        (
            "edit_file",
            json!({"path": "tests/check.txt", "old": "4", "new": "5"}),
        ),
    ] {
        let error = run_tool(&ctx, tool, args).unwrap_err();
        assert!(error.contains("read-only"), "{tool}: {error}");
    }
    assert_eq!(read(&ws, "tests/check.txt"), "expect 4\n");

    // Everything else is still writable.
    run_tool(
        &ctx,
        "edit_file",
        json!({"path": "src/main.txt", "old": "5", "new": "4"}),
    )
    .unwrap();
    assert_eq!(read(&ws, "src/main.txt"), "returns 4\n");
}

#[test]
fn a_guarded_path_must_exist_and_cannot_be_everything() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "a");
    let error = PathRules::new(&ws, &["holdot".to_string()], &[]).unwrap_err();
    assert!(format!("{error:#}").contains("does not exist"));
    assert!(PathRules::new(&ws, &[".".to_string()], &[]).is_err());
    assert!(PathRules::new(&ws, &[], &["../elsewhere".to_string()]).is_err());
}

#[test]
fn tools_cannot_reach_the_harness_store() {
    let (_guard, ws) = workspace();
    write(&ws, "a.txt", "a");
    write(&ws, ".ibexx/climbs/x/climb.jsonl", "{\"holdout\": 0.9}\n");
    let ctx = ToolCtx::new(&ws);

    let error = run_tool(
        &ctx,
        "read_file",
        json!({"path": ".ibexx/climbs/x/climb.jsonl"}),
    )
    .unwrap_err();
    assert!(error.contains("store"), "{error}");
    assert!(run_tool(&ctx, "list_dir", json!({"path": ".ibexx"})).is_err());
    assert!(run_tool(
        &ctx,
        "write_file",
        json!({"path": ".ibexx/climbs/x/climb.jsonl", "content": ""})
    )
    .is_err());
    assert_eq!(
        run_tool(&ctx, "search", json!({"pattern": "holdout"})).unwrap(),
        "No matches."
    );
}
