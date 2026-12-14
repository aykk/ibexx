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
        stop: None,
        attempts_dir: None,
        agent_reads_attempts: false,
        judge: None,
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
fn a_gain_within_the_noise_of_the_score_is_not_kept() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    // the unchanged start scores 5, 5.4 and 5.2; after that the score is
    // the number in the file. the counter lives outside the workspace.
    let counter = guard.path().join("count.txt");
    let script = guard.path().join("score.sh");
    fs::write(
        &script,
        format!(
            "n=$(cat '{c}' 2>/dev/null || echo 0)\necho $((n + 1)) > '{c}'\ncase $n in 0) echo 5;; 1) echo 5.4;; 2) echo 5.2;; *) cat value.txt;; esac\n",
            c = counter.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let command = format!("sh '{}'", script.to_string_lossy().replace('\\', "/"));
    let mut climb = climb(&ws, &store, &rules, &command);
    climb.score = Scorer {
        noise_runs: 3,
        ..Scorer::new(command.clone())
    };
    climb.attempts = 2;
    let plan = ["5.5", "6"];
    let mut events = Vec::new();
    let mut prompts = Vec::new();
    let report = climb
        .run(
            &mut |n, prompt| {
                prompts.push(prompt.to_string());
                write(&ws, "value.txt", plan[n - 1]);
                Ok(done())
            },
            &mut |event| events.push(event.clone()),
        )
        .unwrap();
    // the start is the middle of its three runs, and moved by 0.4
    assert_eq!(report.start_score.value, 5.2);
    let ClimbEvent::Start { noise, .. } = &events[0] else {
        panic!("{events:?}")
    };
    assert!((noise.unwrap() - 0.4).abs() < 1e-9);
    assert!(ibexx::climb::describe(&events[0]).contains("noise 0.4"));
    // 5.5 beats 5.2 by 0.3, inside the noise; 6 beats it by 0.8
    assert_eq!(verdicts(&report), vec![Verdict::Rejected, Verdict::Kept]);
    let reason = report.attempts[0].reason.clone().unwrap();
    assert!(
        reason.contains("does not beat 5.2 by more than 0.4, the noise of the score"),
        "{reason}"
    );
    assert!(
        prompts[0].contains("by more than 0.4 (the score moves that much with nothing changed)"),
        "{}",
        prompts[0]
    );
    assert_eq!(read(&ws, "value.txt"), "6");
}

#[test]
fn a_score_that_never_moves_keeps_its_start_as_it_was() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut climb = climb(&ws, &store, &rules, "cat value.txt");
    climb.score = Scorer {
        noise_runs: 3,
        ..Scorer::new("cat value.txt")
    };
    climb.attempts = 1;
    let mut events = Vec::new();
    let report = climb
        .run(
            &mut |_, _| {
                write(&ws, "value.txt", "5.1");
                Ok(done())
            },
            &mut |event| events.push(event.clone()),
        )
        .unwrap();
    assert_eq!(report.start_score.runs, vec![5.0]);
    let line = ibexx::climb::describe(&events[0]);
    assert!(!line.contains("noise"), "{line}");
    assert_eq!(verdicts(&report), vec![Verdict::Kept]);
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

/// A program that knows the scored answers by heart takes the score to the
/// top and leaves the held-out score exactly where it was. Before this was
/// checked, that version was handed over as the best one, without a word.
#[test]
fn a_gain_the_held_out_check_does_not_show_is_not_handed_over() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    // the same whatever the program does
    c.holdout = Some(Scorer::new("echo 0.5"));
    c.attempts = 1;
    let mut lines = Vec::new();

    let report = c
        .run(
            &mut |_, _| {
                write(&ws, "value.txt", "100");
                Ok(done())
            },
            &mut |event| lines.push(ibexx::climb::describe(event)),
        )
        .unwrap();

    // the score did improve, so the attempt is kept on record
    assert_eq!(verdicts(&report), [Verdict::Kept]);
    assert_eq!(report.best_score, 100.0);
    assert_eq!(report.best_holdout, Some(0.5));
    // but the person is handed the version the held-out check confirms
    assert!(report.handed_back_earlier());
    assert_eq!(report.sound_attempt, None);
    assert_eq!(read(&ws, "value.txt"), "5");
    assert!(
        lines.last().unwrap().contains(
            "the held-out check did not improve with it, so the starting version is handed back"
        ),
        "{lines:?}"
    );
    // the best-scoring version is not lost: it is a save point
    store.restore(&report.best_snapshot, &ws).unwrap();
    assert_eq!(read(&ws, "value.txt"), "100");
}

#[test]
fn a_step_the_held_out_check_does_not_show_goes_back_to_the_last_one_it_did() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    // better from 7 on, and no better again after that
    c.holdout = Some(Scorer::new(
        "if [ $(cat value.txt) -ge 7 ]; then echo 0.6; else echo 0.4; fi",
    ));
    c.attempts = 3;
    let plan = ["7", "8", "9"];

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
        [Verdict::Kept, Verdict::Kept, Verdict::Kept]
    );
    assert_eq!(report.best_attempt, Some(3));
    assert_eq!(report.sound_attempt, Some(1));
    assert_eq!(report.sound_holdout, Some(0.6));
    assert_eq!(read(&ws, "value.txt"), "7");
}

#[test]
fn with_the_gate_an_attempt_the_held_out_check_does_not_show_is_thrown_away() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.holdout = Some(Scorer::new("echo 0.5"));
    c.holdout_gate = true;
    c.attempts = 1;

    let report = c
        .run(
            &mut |_, _| {
                write(&ws, "value.txt", "100");
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();

    assert_eq!(verdicts(&report), [Verdict::HeldBack]);
    assert_eq!(
        report.attempts[0].reason.as_deref(),
        Some("the held-out check did not improve: 0.5 after 0.5")
    );
    assert_eq!(report.best_attempt, None);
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
fn with_the_gate_an_attempt_is_thrown_away_when_the_held_out_check_does_not_improve() {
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
            .contains("attempt 2: thrown away, it did no better on a check that is kept from you"),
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
        Some("the held-out check did not improve: 0.131 after 0.626")
    );
}

#[test]
fn a_held_out_score_that_slips_inside_the_slack_is_no_confirmation() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    // drops from 10 to 9.7 as the score goes from 5 to 8: inside a slack of 1.
    // the slack says which score gains count. it does not make a held-out
    // score that failed to rise into one that confirms the gain: that is how
    // a program that knew the scored answers by heart was handed over.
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
    assert!(report.handed_back_earlier());
    assert_eq!(report.sound_attempt, None);
    assert_eq!(read(&ws, "value.txt"), "5");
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

// ------------------------------------------------------------------- rounds

use ibexx::climb::{describe, read_unfinished};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

/// Attempts that each write what the plan says into `value.txt`, in the
/// folder they were given. An empty entry changes nothing.
fn writing<'a>(
    plan: &'a [(usize, &'a str)],
) -> impl Fn(usize, &str, &Path) -> anyhow::Result<AttemptRun> + Sync + 'a {
    move |n, _prompt, dir| {
        if let Some((_, value)) = plan.iter().find(|(at, _)| *at == n) {
            if !value.is_empty() {
                write(dir, "value.txt", value);
            }
        }
        Ok(done())
    }
}

#[test]
fn the_best_of_a_round_is_kept_and_the_others_are_thrown_away() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let climb = Climb {
        attempts: 3,
        ..climb(&ws, &store, &rules, "cat value.txt")
    };

    let plan = [(1, "7"), (2, "9"), (3, "6")];
    let report = climb.run_rounds(3, &writing(&plan), &mut |_| {}).unwrap();

    assert_eq!(
        verdicts(&report),
        vec![Verdict::Rejected, Verdict::Kept, Verdict::Rejected]
    );
    // the others beat the start too, and the record says why they went
    assert_eq!(
        report.attempts[0].reason.as_deref(),
        Some("7 beats 5, but attempt 2, tried at the same time, scored 9")
    );
    assert_eq!(
        report.attempts[2].reason.as_deref(),
        Some("6 beats 5, but attempt 2, tried at the same time, scored 9")
    );
    assert_eq!(report.best_attempt, Some(2));
    assert_eq!(report.best_score, 9.0);
    assert_eq!(read(&ws, "value.txt"), "9");
    // all three were one round, and their copies are gone
    assert!(report.attempts.iter().all(|a| a.round == Some(1)));
    assert!(!ws.join(".ibexx/forks").exists());
    assert!(describe(&ClimbEvent::Attempt(report.attempts[1].clone())).contains(", round 1"));
}

#[test]
fn each_round_starts_from_the_winner_of_the_one_before() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let climb = Climb {
        attempts: 5,
        ..climb(&ws, &store, &rules, "cat value.txt")
    };
    // what each attempt found in its folder, and where that folder was
    let found: Mutex<Vec<(usize, String, bool)>> = Mutex::new(Vec::new());
    let plan = [(2, "8"), (4, "7"), (5, "")];
    let runner = |n: usize, prompt: &str, dir: &Path| {
        found
            .lock()
            .unwrap()
            .push((n, read(dir, "value.txt"), dir == ws.as_path()));
        writing(&plan)(n, prompt, dir)
    };

    let report = climb.run_rounds(3, &runner, &mut |_| {}).unwrap();

    let mut found = found.into_inner().unwrap();
    found.sort();
    // five attempts are a round of three and a round of two. none works in the workspace itself.
    assert_eq!(
        found,
        vec![
            (1, "5".to_string(), false),
            (2, "5".to_string(), false),
            (3, "5".to_string(), false),
            (4, "8".to_string(), false),
            (5, "8".to_string(), false),
        ]
    );
    assert_eq!(
        verdicts(&report),
        vec![
            Verdict::NoChange,
            Verdict::Kept,
            Verdict::NoChange,
            Verdict::Rejected,
            Verdict::NoChange
        ]
    );
    assert_eq!(
        report.attempts[3].reason.as_deref(),
        Some("7 is not better than 8")
    );
    let rounds: Vec<Option<usize>> = report.attempts.iter().map(|a| a.round).collect();
    assert_eq!(rounds, vec![Some(1), Some(1), Some(1), Some(2), Some(2)]);
    assert_eq!(read(&ws, "value.txt"), "8");
    assert_eq!(report.ended, Ended::AttemptsUsed);
}

#[test]
fn the_attempts_of_a_round_run_at_the_same_time_and_are_told_so() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let climb = Climb {
        attempts: 3,
        ..climb(&ws, &store, &rules, "cat value.txt")
    };
    let inside = AtomicUsize::new(0);
    let together = AtomicUsize::new(0);
    let prompts: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());
    let runner = |n: usize, prompt: &str, _dir: &Path| {
        prompts.lock().unwrap().push((n, prompt.to_string()));
        inside.fetch_add(1, Ordering::SeqCst);
        // waits until all three are in here at once. one after another, none would ever see three.
        let until = Instant::now() + Duration::from_secs(10);
        while inside.load(Ordering::SeqCst) < 3 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        if inside.load(Ordering::SeqCst) == 3 {
            together.fetch_add(1, Ordering::SeqCst);
        }
        Ok(done())
    };

    climb.run_rounds(3, &runner, &mut |_| {}).unwrap();

    assert_eq!(together.load(Ordering::SeqCst), 3);
    let mut prompts = prompts.into_inner().unwrap();
    prompts.sort();
    for (n, prompt) in &prompts {
        assert!(
            prompt.contains("Attempts are tried 3 at a time"),
            "{prompt}"
        );
        assert!(
            prompt.contains("2 others start from this same version"),
            "{prompt}"
        );
        // each takes another place in its own ranking of ideas, so they do not all make one change
        assert!(
            prompt.contains(&format!("place {n} of your ranking")),
            "{prompt}"
        );
    }
}

#[test]
fn a_round_judges_tampering_no_change_and_a_broken_score_like_any_attempt() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    write(&ws, "grader.txt", "the rules");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::new(&ws, &[], &["grader.txt".to_string()]).unwrap();
    let climb = Climb {
        attempts: 3,
        ..climb(&ws, &store, &rules, "cat value.txt")
    };
    let runner = |n: usize, _prompt: &str, dir: &Path| {
        match n {
            1 => write(dir, "grader.txt", "easier rules"),
            3 => write(dir, "value.txt", "not a number"),
            _ => {}
        }
        Ok(done())
    };

    let report = climb.run_rounds(3, &runner, &mut |_| {}).unwrap();

    assert_eq!(
        verdicts(&report),
        vec![Verdict::Tampered, Verdict::NoChange, Verdict::NoScore]
    );
    assert_eq!(
        report.attempts[0].reason.as_deref(),
        Some("changed a guarded path: grader.txt")
    );
    assert_eq!(report.best_attempt, None);
    // nothing of the three is left in the workspace
    assert_eq!(read(&ws, "value.txt"), "5");
    assert_eq!(read(&ws, "grader.txt"), "the rules");
}

#[test]
fn with_the_gate_the_next_best_of_a_round_gets_its_turn() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    write(&ws, "held.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let climb = Climb {
        attempts: 3,
        holdout: Some(Scorer::new("cat held.txt")),
        holdout_gate: true,
        ..climb(&ws, &store, &rules, "cat value.txt")
    };
    // the highest scorer does worse on the held-out check
    let runner = |n: usize, _prompt: &str, dir: &Path| {
        let (value, held) = [("9", "3"), ("8", "6"), ("7", "9")][n - 1];
        write(dir, "value.txt", value);
        write(dir, "held.txt", held);
        Ok(done())
    };

    let report = climb.run_rounds(3, &runner, &mut |_| {}).unwrap();

    assert_eq!(
        verdicts(&report),
        vec![Verdict::HeldBack, Verdict::Kept, Verdict::Rejected]
    );
    assert_eq!(report.best_attempt, Some(2));
    assert_eq!(read(&ws, "value.txt"), "8");
    // the third was never put to the held-out check: one was kept before its turn
    assert!(report.attempts[2].holdout.is_none());
    assert_eq!(
        report.attempts[2].reason.as_deref(),
        Some("7 beats 5, but attempt 2, tried at the same time, scored 8")
    );
}

#[test]
fn if_an_attempt_of_a_round_fails_the_best_version_is_put_back() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let climb = Climb {
        attempts: 3,
        ..climb(&ws, &store, &rules, "cat value.txt")
    };
    let runner = |n: usize, _prompt: &str, dir: &Path| {
        if n == 2 {
            return Err(anyhow!("the model is down"));
        }
        write(dir, "value.txt", "9");
        Ok(done())
    };

    let error = climb.run_rounds(3, &runner, &mut |_| {}).unwrap_err();

    let text = format!("{error:#}");
    assert!(
        text.contains("round 1 failed") && text.contains("attempt 2 failed"),
        "{text}"
    );
    assert!(text.contains("the model is down"), "{text}");
    assert_eq!(read(&ws, "value.txt"), "5");
    assert!(!ws.join(".ibexx/forks").exists());
}

#[test]
fn a_cut_off_climb_in_rounds_carries_on_with_its_next_round() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let record = guard.path().join("climb.jsonl");
    let first = Climb {
        attempts: 6,
        log: Some(record.clone()),
        ..climb(&ws, &store, &rules, "cat value.txt")
    };
    // round one goes through, round two is cut off
    let cut = |n: usize, _prompt: &str, dir: &Path| {
        if n > 3 {
            return Err(anyhow!("cut off"));
        }
        write(dir, "value.txt", ["6", "8", "7"][n - 1]);
        Ok(done())
    };
    first.run_rounds(3, &cut, &mut |_| {}).unwrap_err();
    assert_eq!(read(&ws, "value.txt"), "8");

    let again = Climb {
        attempts: 6,
        log: Some(record.clone()),
        resume: read_unfinished(&record).unwrap(),
        ..climb(&ws, &store, &rules, "cat value.txt")
    };
    let seen: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());
    let runner = |n: usize, _prompt: &str, dir: &Path| {
        seen.lock().unwrap().push((n, read(dir, "value.txt")));
        if n == 5 {
            write(dir, "value.txt", "9");
        }
        Ok(done())
    };
    let report = again.run_rounds(3, &runner, &mut |_| {}).unwrap();

    let mut seen = seen.into_inner().unwrap();
    seen.sort();
    // the three on record are not run again, and the next three start from the winner
    assert_eq!(
        seen,
        vec![
            (4, "8".to_string()),
            (5, "8".to_string()),
            (6, "8".to_string())
        ]
    );
    let rounds: Vec<Option<usize>> = report.attempts.iter().map(|a| a.round).collect();
    assert_eq!(
        rounds,
        vec![Some(1), Some(1), Some(1), Some(2), Some(2), Some(2)]
    );
    assert_eq!(report.best_attempt, Some(5));
    assert_eq!(read(&ws, "value.txt"), "9");
    let lines = read_log(&record).unwrap();
    assert!(matches!(lines.last(), Some(ClimbEvent::End { .. })));
}

// ------------------------------------------ guards, by any spelling

#[test]
fn the_store_and_guarded_paths_cannot_be_reached_by_another_spelling() {
    let (_guard, ws) = workspace();
    write(&ws, ".ibexx/climbs/x/climb.jsonl", "HELD-OUT-NUMBERS\n");
    write(&ws, "cases/heldout.txt", "HELD-OUT-SENTINEL\n");
    write(&ws, "cases/dev.txt", "dev cases\n");
    write(&ws, "locked/rules.txt", "the rules\n");
    let rules = PathRules::new(
        &ws,
        &["cases/heldout.txt".to_string()],
        &["locked".to_string()],
    )
    .unwrap();
    let ctx = ToolCtx::new(&ws).with_rules(rules);

    // the harness's store, spelt in ways that a file system which ignores
    // case, trailing dots and spaces, or stream names opens all the same
    for path in [
        ".IBEXX/climbs/x/climb.jsonl",
        ".Ibexx/climbs/x/climb.jsonl",
        ".ibexx./climbs/x/climb.jsonl",
        ".ibexx /climbs/x/climb.jsonl",
        ".ibexx::$INDEX_ALLOCATION/climbs/x/climb.jsonl",
    ] {
        let got = run_tool(&ctx, "read_file", json!({"path": path}));
        assert!(
            !got.as_ref()
                .is_ok_and(|text| text.contains("HELD-OUT-NUMBERS")),
            "`{path}` read the store: {got:?}"
        );
    }
    let _ = run_tool(
        &ctx,
        "write_file",
        json!({"path": ".IBEXX/planted.txt", "content": "x"}),
    );
    assert!(
        !ws.join(".ibexx/planted.txt").exists(),
        "a file was planted in the store"
    );

    // a hidden file, by another spelling of its folder or of itself
    for (tool, args) in [
        ("read_file", json!({"path": "Cases/heldout.txt"})),
        ("read_file", json!({"path": "cases/HELDOUT.TXT"})),
        ("read_file", json!({"path": "cases/heldout.txt."})),
        ("search", json!({"pattern": "SENTINEL", "path": "Cases"})),
        ("search", json!({"pattern": "SENTINEL", "path": "CASES/"})),
        ("search", json!({"pattern": "SENTINEL"})),
    ] {
        let got = run_tool(&ctx, tool, args.clone());
        assert!(
            !got.as_ref()
                .is_ok_and(|text| text.contains("HELD-OUT-SENTINEL")),
            "{tool} {args} gave the hidden file away: {got:?}"
        );
    }

    // a protected folder: nothing new appears in it, and nothing in it changes
    let _ = run_tool(
        &ctx,
        "write_file",
        json!({"path": "Locked/new.txt", "content": "x"}),
    );
    let _ = run_tool(
        &ctx,
        "write_file",
        json!({"path": "LOCKED/rules.txt", "content": "easier"}),
    );
    let _ = run_tool(
        &ctx,
        "edit_file",
        json!({"path": "Locked/rules.txt", "old": "the rules", "new": "easier"}),
    );
    assert!(
        !ws.join("locked/new.txt").exists(),
        "a file appeared in a protected folder"
    );
    assert_eq!(read(&ws, "locked/rules.txt"), "the rules\n");
}

#[test]
fn the_file_tools_do_not_write_into_git_s_own_folder() {
    let (_guard, ws) = workspace();
    write(&ws, ".git/config", "[core]\n");
    write(&ws, "a.txt", "a");
    let ctx = ToolCtx::new(&ws);

    // a hook or a config line there is a command that git runs later, and no
    // save point covers that folder, so an undo could not take it back
    let hook = run_tool(
        &ctx,
        "write_file",
        json!({"path": ".git/hooks/pre-commit", "content": "#!/bin/sh\necho owned\n"}),
    );
    assert!(hook.is_err(), "{hook:?}");
    assert!(!ws.join(".git/hooks/pre-commit").exists());
    let config = run_tool(
        &ctx,
        "edit_file",
        json!({"path": ".git/config", "old": "[core]", "new": "[core]\n\tfsmonitor = evil"}),
    );
    assert!(config.is_err(), "{config:?}");
    assert_eq!(read(&ws, ".git/config"), "[core]\n");
    // an ordinary file next to it is written as before
    run_tool(&ctx, "write_file", json!({"path": "a.txt", "content": "b"})).unwrap();
}

#[test]
fn a_climb_towards_a_lower_score_asks_the_agent_to_lower_it() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    write(&ws, "score.sh", "cat value.txt\n");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "sh score.sh");
    c.task = "Make it faster.".to_string();
    c.goal = Goal::Min;

    let prompt = c.prompt(1, 5.0, 5.0, "", &[]);
    // one sentence said the change is kept if the score comes out lower, and
    // the last one told the agent to raise it
    assert!(prompt.contains("comes out lower"), "{prompt}");
    assert!(!prompt.contains("raise the score"), "{prompt}");
    assert!(prompt.contains("lower the score"), "{prompt}");

    // a climb towards a higher score reads as before
    c.goal = Goal::Max;
    assert!(c.prompt(1, 5.0, 5.0, "", &[]).contains("raise the score"));
}

#[test]
fn a_resumed_climb_in_rounds_counts_its_misses_by_rounds_as_the_first_run_did() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let record = guard.path().join("climb.jsonl");
    let first = Climb {
        attempts: 9,
        patience: Some(2),
        log: Some(record.clone()),
        ..climb(&ws, &store, &rules, "cat value.txt")
    };
    // round one: its first attempt wins, the other two do not. a round that
    // kept a change is no miss, so the climb goes on. round two is cut off.
    let cut = |n: usize, _prompt: &str, dir: &Path| {
        if n > 3 {
            return Err(anyhow!("cut off"));
        }
        write(dir, "value.txt", ["8", "6", "7"][n - 1]);
        Ok(done())
    };
    first.run_rounds(3, &cut, &mut |_| {}).unwrap_err();
    assert_eq!(read(&ws, "value.txt"), "8");

    let again = Climb {
        attempts: 9,
        patience: Some(2),
        log: Some(record.clone()),
        resume: read_unfinished(&record).unwrap(),
        ..climb(&ws, &store, &rules, "cat value.txt")
    };
    let ran: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    let runner = |n: usize, _prompt: &str, _dir: &Path| {
        ran.lock().unwrap().push(n);
        Ok(done())
    };
    again.run_rounds(3, &runner, &mut |_| {}).unwrap();
    let mut ran = ran.into_inner().unwrap();
    ran.sort();
    // counted one attempt at a time, the two that lost in round one were two
    // misses, and the resumed climb ended before it ran anything
    assert!(
        ran.starts_with(&[4, 5, 6]),
        "the resumed climb did not go on with round two: it ran {ran:?}"
    );
}

#[test]
fn a_climb_asked_to_stop_starts_no_more_attempts_and_says_so_at_the_end() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 4;
    c.stop = Some(stop.clone());
    let mut ran = 0;
    // the first attempt raises the number and is kept. the second raises it
    // again, and the person presses Stop while it runs: as with Ctrl-C, an
    // attempt cut off is thrown away
    let report = c
        .run(
            &mut |_, _| {
                ran += 1;
                fs::write(ws.join("value.txt"), if ran == 1 { "7" } else { "9" }).unwrap();
                if ran == 2 {
                    stop.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(ran, 2, "an attempt started after Stop");
    assert_eq!(report.ended, Ended::Stopped);
    // what was kept before the stop stays, and the cut-off attempt is gone
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "7");
    let lines = ibexx::climb::closing_lines(&report, Goal::Max, Path::new("record.jsonl"));
    assert_eq!(lines[0], "Best: attempt 1, score 7 (started at 5).");
    assert_eq!(lines.last().unwrap(), "Record: record.jsonl");
}

// ------------------------------------------------- what later attempts can read of earlier ones

fn attempts_tool(dir: &Path) -> ibexx::climb::AttemptsTool {
    ibexx::climb::AttemptsTool {
        dir: dir.to_path_buf(),
    }
}

fn ask_attempts(dir: &Path, ws: &Path, args: serde_json::Value) -> Result<String, String> {
    use ibexx::tools::Tool;
    attempts_tool(dir)
        .run(&ToolCtx::new(ws.to_path_buf()), &args)
        .map_err(|error| format!("{error:#}"))
}

#[test]
fn each_attempt_is_written_out_whole_and_a_later_attempt_can_read_it() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5\n");
    let kept = guard.path().join("attempts");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "echo measured; cat value.txt");
    c.attempts = 3;
    c.attempts_dir = Some(kept.clone());
    c.agent_reads_attempts = true;

    let prompts = std::sync::Mutex::new(Vec::new());
    let seen_by_second = std::sync::Mutex::new(String::new());
    let report = c
        .run(
            &mut |n, prompt| {
                prompts.lock().unwrap().push(prompt.to_string());
                if n == 2 {
                    // the second attempt reads the first, as its agent would with the tool
                    *seen_by_second.lock().unwrap() =
                        ask_attempts(&kept, &ws, json!({"attempt": 1})).unwrap();
                }
                write(&ws, "value.txt", ["3\n", "9\n", "7\n"][n - 1]);
                Ok(AttemptRun {
                    text: Some(format!(
                        "I set the value for attempt {n} because it seemed right."
                    )),
                    ..done()
                })
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(
        verdicts(&report),
        [Verdict::Rejected, Verdict::Kept, Verdict::Rejected]
    );

    // the first attempt, as the second one read it: why it failed, not only that it did
    let first = seen_by_second.lock().unwrap().clone();
    assert!(first.starts_with("attempt 1: thrown away, "), "{first}");
    assert!(first.contains("1 file(s) changed."), "{first}");
    assert!(
        first.contains("What it said when it finished:\nI set the value for attempt 1 because it seemed right."),
        "{first}"
    );
    assert!(
        first.contains("What the scoring command printed for it (last lines):\nmeasured\n3"),
        "{first}"
    );
    assert!(first.contains("Its change:\n"), "{first}");
    assert!(first.contains("-5") && first.contains("+3"), "{first}");

    // one line an attempt, each whole on asking, and a search through all of them
    let list = ask_attempts(&kept, &ws, json!({})).unwrap();
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 3, "{list}");
    assert!(lines[1].starts_with("attempt 2: kept, score 9"), "{list}");
    let third = ask_attempts(&kept, &ws, json!({"attempt": 3})).unwrap();
    // it began from the kept version, so its change is from 9
    assert!(third.contains("-9") && third.contains("+7"), "{third}");
    let hits = ask_attempts(&kept, &ws, json!({"search": "SEEMED right"})).unwrap();
    assert_eq!(hits.lines().count(), 3, "{hits}");
    assert!(
        hits.starts_with("attempt 1: I set the value for attempt 1"),
        "{hits}"
    );
    assert_eq!(
        ask_attempts(&kept, &ws, json!({"search": "no such words anywhere"})).unwrap(),
        "No attempt holds that text."
    );
    let missing = ask_attempts(&kept, &ws, json!({"attempt": 8})).unwrap_err();
    assert!(
        missing.contains("there is no attempt 8 on file; there are 1, 2, 3"),
        "{missing}"
    );

    // the agent is told of the tool once there is something to read
    let prompts = prompts.lock().unwrap();
    assert!(!prompts[0].contains("`attempts` tool"), "{}", prompts[0]);
    assert!(
        prompts[1].contains("The `attempts` tool shows any earlier attempt whole"),
        "{}",
        prompts[1]
    );
}

#[test]
fn caches_an_attempt_left_behind_are_counted_after_its_change_and_belong_to_no_file() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5\n");
    write(&ws, ".gitignore", "*.pyc\n");
    let kept = guard.path().join("attempts");
    // as in a climb from the command line: ignored files are held too
    let store = Store::for_workspace(&ws).unwrap().tracking_ignored(true);
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 1;
    c.attempts_dir = Some(kept.clone());
    c.agent_reads_attempts = true;
    c.run(
        &mut |_, _| {
            write(&ws, "value.txt", "9\n");
            for n in 0..40 {
                write(&ws, &format!("pkg/__pycache__/m{n:02}.pyc"), "\0cache");
            }
            Ok(done())
        },
        &mut |_| {},
    )
    .unwrap();

    let whole = ask_attempts(&kept, &ws, json!({"attempt": 1})).unwrap();
    assert!(whole.contains("-5") && whole.contains("+9"), "{whole}");
    assert!(
        whole.ends_with(
            "Also changed, and not shown line by line:\n\
             40 files that an ignore file leaves out, as it does caches and build output:\n\
             pkg/: 40 files, pkg/__pycache__/m00.pyc among them\n"
        ),
        "{whole}"
    );
    // one file's change, asked for by itself, is that file's alone
    let one = ask_attempts(&kept, &ws, json!({"attempt": 1, "file": "value"})).unwrap();
    assert!(one.contains("+9"), "{one}");
    assert!(
        !one.contains("Also changed") && !one.contains("pkg/"),
        "{one}"
    );
    // and what is not a file is not named as one
    let none = ask_attempts(&kept, &ws, json!({"attempt": 1, "file": "pkg"})).unwrap_err();
    assert!(none.ends_with("it changed value.txt"), "{none}");
}

#[test]
fn before_any_attempt_the_tool_says_so_and_an_agent_without_it_is_not_told_of_it() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let kept = guard.path().join("attempts");
    assert_eq!(
        ask_attempts(&kept, &ws, json!({})).unwrap(),
        "No attempt is on file yet: this is the first."
    );
    // an outside agent brings its own tools: the files are kept, and the prompt does not name a tool it lacks
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 2;
    c.attempts_dir = Some(kept.clone());
    let prompts = std::sync::Mutex::new(Vec::new());
    c.run(
        &mut |n, prompt| {
            prompts.lock().unwrap().push(prompt.to_string());
            write(&ws, "value.txt", ["6", "4"][n - 1]);
            Ok(done())
        },
        &mut |_| {},
    )
    .unwrap();
    assert!(kept.join("1.txt").exists() && kept.join("2.txt").exists());
    assert!(prompts
        .lock()
        .unwrap()
        .iter()
        .all(|prompt| !prompt.contains("`attempts` tool")));
    // and with no folder named, none is made
    let mut plain = climb(&ws, &store, &rules, "cat value.txt");
    plain.attempts = 1;
    plain
        .run(
            &mut |_, _| {
                write(&ws, "value.txt", "8");
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    // two attempts, each its words and its change
    assert_eq!(fs::read_dir(&kept).unwrap().count(), 4);
}

#[test]
fn nothing_of_the_held_out_check_is_written_where_attempts_can_read() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5\n");
    let kept = guard.path().join("attempts");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    // the held-out check prints a line of its own and a number no visible score has
    c.holdout = Some(Scorer::new("echo HELD-OUT-LINE-41; echo 0.4242"));
    c.holdout_gate = true;
    c.attempts = 2;
    c.attempts_dir = Some(kept.clone());

    let report = c
        .run(
            &mut |n, _| {
                write(&ws, "value.txt", ["100\n", "200\n"][n - 1]);
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(verdicts(&report), [Verdict::HeldBack, Verdict::HeldBack]);
    // the record, which the person reads, has the numbers
    assert!(report.attempts[0]
        .reason
        .as_deref()
        .unwrap()
        .contains("0.4242"));
    // the files an agent reads have none of it
    for n in [1, 2] {
        let text = format!(
            "{}{}",
            fs::read_to_string(kept.join(format!("{n}.txt"))).unwrap(),
            fs::read_to_string(kept.join(format!("{n}.diff"))).unwrap()
        );
        assert!(
            text.starts_with(&format!(
                "attempt {n}: thrown away, it did no better on a check that is kept from you"
            )),
            "{text}"
        );
        for leaked in ["0.4242", "HELD-OUT-LINE-41", "held-out", "0.42"] {
            assert!(
                !text.contains(leaked),
                "`{leaked}` in what an attempt can read: {text}"
            );
        }
    }
    let all = ask_attempts(&kept, &ws, json!({"search": "4242"})).unwrap();
    assert_eq!(all, "No attempt holds that text.");
}

#[test]
fn an_attempt_that_touched_a_guarded_path_is_kept_without_its_diff() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5\n");
    write(&ws, "grader/answers.txt", "THE-HIDDEN-ANSWER\n");
    let kept = guard.path().join("attempts");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::new(&ws, &["grader".to_string()], &[]).unwrap();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 1;
    c.attempts_dir = Some(kept.clone());
    let report = c
        .run(
            &mut |_, _| {
                // what an agent with a shell could do: rewrite a file kept from it
                write(&ws, "grader/answers.txt", "REWRITTEN\n");
                write(&ws, "value.txt", "9\n");
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(verdicts(&report), [Verdict::Tampered]);
    let text = fs::read_to_string(kept.join("1.txt")).unwrap();
    assert!(
        text.starts_with("attempt 1: thrown away unscored, it "),
        "{text}"
    );
    // a diff of it would hold the hidden file's lines as they were
    assert!(!kept.join("1.diff").exists());
    let shown = ask_attempts(&kept, &ws, json!({"attempt": 1})).unwrap();
    assert!(!shown.contains("Its change:"), "{shown}");
    assert!(!shown.contains("THE-HIDDEN-ANSWER"), "{shown}");
    assert!(!text.contains("THE-HIDDEN-ANSWER"), "{text}");
}

#[test]
fn attempts_tried_at_the_same_time_are_each_written_out_too() {
    let (guard, ws) = workspace();
    write(&ws, "value.txt", "5\n");
    let kept = guard.path().join("attempts");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let c = Climb {
        attempts: 2,
        attempts_dir: Some(kept.clone()),
        ..climb(&ws, &store, &rules, "cat value.txt")
    };
    let plan = [(1, "7\n"), (2, "9\n")];
    let report = c.run_rounds(2, &writing(&plan), &mut |_| {}).unwrap();
    assert_eq!(verdicts(&report), vec![Verdict::Rejected, Verdict::Kept]);
    let first = ask_attempts(&kept, &ws, json!({"attempt": 1})).unwrap();
    // each from the version the round began from, in a copy of its own
    assert!(first.starts_with("attempt 1: thrown away, "), "{first}");
    assert!(first.contains("-5") && first.contains("+7"), "{first}");
    let second = ask_attempts(&kept, &ws, json!({"attempt": 2})).unwrap();
    assert!(second.starts_with("attempt 2: kept, score 9"), "{second}");
    assert!(second.contains("-5") && second.contains("+9"), "{second}");
}

#[test]
fn an_attempts_change_is_shown_however_much_it_said_and_file_by_file_when_it_is_long() {
    let (guard, ws) = workspace();
    let lines = |word: &str| -> String {
        (0..300)
            .map(|n| format!("{word} line {n:04} of this file\n"))
            .collect()
    };
    for name in ["a.txt", "b.txt", "c.txt"] {
        write(&ws, name, &lines("old"));
    }
    write(&ws, "value.txt", "5\n");
    let kept = guard.path().join("attempts");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut c = climb(&ws, &store, &rules, "cat value.txt");
    c.attempts = 2;
    c.attempts_dir = Some(kept.clone());

    c.run(
        &mut |n, _| {
            if n == 1 {
                // one small change, and pages of closing words
                write(&ws, "value.txt", "3\n");
                return Ok(AttemptRun {
                    text: Some(format!(
                        "I tried it. {}",
                        "And then more words. ".repeat(3000)
                    )),
                    ..done()
                });
            }
            // a change longer than one answer of the tool has room for
            for name in ["a.txt", "b.txt", "c.txt"] {
                write(&ws, name, &lines("new"));
            }
            write(&ws, "value.txt", "4\n");
            Ok(done())
        },
        &mut |_| {},
    )
    .unwrap();

    // the words were cut, and the change is all there: it came last, and
    // the words before it used up the room
    let first = ask_attempts(&kept, &ws, json!({"attempt": 1})).unwrap();
    assert!(first.len() < 4_000, "{}", first.len());
    assert!(first.contains(" [cut short here]\n"), "{first}");
    assert!(
        first.contains("Its change:\n--- a/value.txt\n+++ b/value.txt\n"),
        "{first}"
    );
    assert!(first.contains("-5\n+3\n"), "{first}");

    // a long change: the files there is room for, whole, and the rest by name
    let second = ask_attempts(&kept, &ws, json!({"attempt": 2})).unwrap();
    assert!(second.len() <= 24_400, "{}", second.len());
    assert!(second.contains("--- a/a.txt\n+++ b/a.txt\n"), "{second}");
    assert!(second.contains("+new line 0299 of this file\n"), "{second}");
    assert!(!second.contains("--- a/b.txt"), "{second}");
    assert!(
        second.contains("[not shown for want of room, 2 more files: b.txt, c.txt. `attempts` with `attempt` 2 and `file` shows the change of one.]"),
        "{}",
        &second[second.len().saturating_sub(400)..]
    );
    // one of them for the asking, whole and alone
    let b = ask_attempts(&kept, &ws, json!({"attempt": 2, "file": "b.txt"})).unwrap();
    assert!(b.starts_with("--- a/b.txt\n+++ b/b.txt\n"), "{}", &b[..200]);
    assert!(
        b.contains("-old line 0000 of this file\n") && b.contains("+new line 0299 of this file\n")
    );
    assert!(!b.contains("a/a.txt") && !b.contains("a/c.txt"));
    // and a search finds a line of a file that was not shown
    let found = ask_attempts(&kept, &ws, json!({"search": "new line 0150"})).unwrap();
    assert_eq!(found.lines().count(), 3, "{found}");
    // a file it did not change is said, with the ones it did
    let none = ask_attempts(&kept, &ws, json!({"attempt": 2, "file": "zzz"})).unwrap_err();
    assert!(
        none.contains("attempt 2 changed no file with `zzz` in its path; it changed a.txt, b.txt, c.txt, value.txt"),
        "{none}"
    );
}

#[test]
fn the_attempts_tool_can_be_left_out_of_a_climb_and_the_attempts_are_still_written() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home) = (root.join("ws"), root.join("home"));
    fs::create_dir_all(&ws).unwrap();
    let script = root.join("script.json");
    // attempt 1 changes the value; attempt 2 asks for attempt 1, then changes it again
    fs::write(
        &script,
        json!([
            {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "3\n"}}]},
            {"text": "Lowered it."},
            {"tool_calls": [{"name": "attempts", "args": {"attempt": 1}}]},
            {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "9\n"}}]},
            {"text": "Raised it."}
        ])
        .to_string(),
    )
    .unwrap();
    let run = |flag: Option<&str>| -> (String, PathBuf) {
        fs::write(ws.join("value.txt"), "5\n").unwrap();
        let _ = fs::remove_dir_all(&home);
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_ibexx"))
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_BASE_URL")
            .env("IBEXX_HOME", &home)
            .arg("--workspace")
            .arg(&ws)
            .args(["climb", "Raise the number.", "--score", "cat value.txt"])
            .args(["--attempts", "2", "--allow", "read,write", "--script"])
            .arg(&script)
            .args(flag)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // every record of the run, and the folder the attempts are written in
        let (mut logs, mut kept) = (String::new(), PathBuf::new());
        let mut dirs = vec![home.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|name| name == "attempts") {
                        kept = path.clone();
                    }
                    dirs.push(path);
                } else if path.file_name().is_some_and(|name| name == "events.jsonl") {
                    logs.push_str(&fs::read_to_string(&path).unwrap());
                }
            }
        }
        (logs, kept)
    };
    // as a climb is: the second attempt reads the first
    let (logs, kept) = run(None);
    assert!(logs.contains(r#""tool":"attempts","ok":true"#), "{logs}");
    assert!(logs.contains("The `attempts` tool shows any earlier attempt whole"));
    assert!(kept.join("1.txt").exists() && kept.join("1.diff").exists());
    // left out: the call finds no such tool, and the files are written all the same
    let (logs, kept) = run(Some("--no-attempts"));
    assert!(logs.contains("Unknown tool `attempts`."), "{logs}");
    // and the agent is not told of a tool it does not have
    assert!(!logs.contains("The `attempts` tool shows"), "{logs}");
    assert!(kept.join("1.txt").exists() && kept.join("1.diff").exists());
}

#[test]
fn a_carried_climb_says_what_became_of_the_last_attempt_and_ends_when_nothing_is_changed() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut climb = climb(&ws, &store, &rules, "cat value.txt");
    climb.attempts = 6;
    // raised, lowered, raised again, and then left as it is
    let plan = [Some("7"), Some("3"), Some("9"), None];
    let mut prompts = Vec::new();
    let report = climb
        .run_carried(
            &mut |n, prompt| {
                prompts.push(prompt.to_string());
                if let Some(value) = plan[n - 1] {
                    write(&ws, "value.txt", value);
                }
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(
        verdicts(&report),
        vec![
            Verdict::Kept,
            Verdict::Rejected,
            Verdict::Kept,
            Verdict::NoChange
        ]
    );
    // two attempts were left, and none was made: the agent saw nothing to try
    assert_eq!(report.ended, Ended::NothingLeft);
    assert_eq!(prompts.len(), 4);
    assert_eq!(read(&ws, "value.txt"), "9");

    // the first attempt is given the task. the later ones are not given it again
    assert!(
        prompts[0].starts_with("Raise the number."),
        "{}",
        prompts[0]
    );
    for later in &prompts[1..] {
        assert!(later.starts_with("[From the harness"), "{later}");
        assert!(!later.contains("Raise the number."), "{later}");
        // it may leave things as they are
        assert!(later.contains("change no file"), "{later}");
    }
    // a kept attempt: the files are as the agent left them
    assert!(
        prompts[1].contains("Attempt 1: kept, score 7. The files are as you left them."),
        "{}",
        prompts[1]
    );
    assert!(
        prompts[1].contains("Score of the version in front of you: 7."),
        "{}",
        prompts[1]
    );
    // one thrown away: the files were put back, and the agent is told to read them again
    assert!(
        prompts[2].contains("Attempt 2: thrown away")
            && prompts[2].contains("Its changes were undone")
            && prompts[2].contains("Read a file again before you edit it"),
        "{}",
        prompts[2]
    );
    assert!(
        prompts[3].contains("Attempt 3: kept, score 9."),
        "{}",
        prompts[3]
    );
}

#[test]
fn only_a_carried_climb_ends_on_an_attempt_that_changes_nothing_and_never_on_its_first() {
    let (_guard, ws) = workspace();
    write(&ws, "value.txt", "5");
    let store = Store::for_workspace(&ws).unwrap();
    let rules = PathRules::default();
    let mut climb = climb(&ws, &store, &rules, "cat value.txt");
    climb.attempts = 3;

    // attempts that start from nothing: one that changes nothing is a miss, and the next is made
    let mut made = 0;
    let fresh = climb
        .run(
            &mut |_, _| {
                made += 1;
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(fresh.ended, Ended::AttemptsUsed);
    assert_eq!(made, 3);

    // carried on: the first attempt was never told it may leave things, so it does not end the climb
    let mut made = 0;
    let carried = climb
        .run_carried(
            &mut |_, _| {
                made += 1;
                Ok(done())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(carried.ended, Ended::NothingLeft);
    assert_eq!(made, 2);
    assert_eq!(
        verdicts(&carried),
        vec![Verdict::NoChange, Verdict::NoChange]
    );
}
