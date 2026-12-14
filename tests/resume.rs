//! `climb --resume`: a climb that was killed carries on and ends where an
//! uninterrupted one ends. A shell one-liner stands in for the agent, so these
//! tests need no model.
#![cfg(unix)]

use ibexx::climb::{read_log, ClimbEvent, Verdict};
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread::sleep;
use std::time::Duration;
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

/// What attempt N writes: 3, 7, 6, 9, 8, 12. So attempts 1, 2, 4 and 6 are kept.
/// The sleep is the window in which the run gets killed. Each start of it
/// leaves a line beside the workspace, so a test can count the attempts run.
const AGENT: &str = r#"echo $IBEXX_ATTEMPT >> ../ran.txt; sleep 0.4; set -- 3 7 6 9 8 12; shift $((IBEXX_ATTEMPT - 1)); echo $1 > value.txt"#;

/// How many attempts were started in this project so far.
fn ran(ws: &Path) -> usize {
    fs::read_to_string(ws.parent().unwrap().join("ran.txt"))
        .map(|log| log.lines().count())
        .unwrap_or(0)
}
const ATTEMPTS: &str = "6";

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

fn project() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap().join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("value.txt"), "1\n").unwrap();
    fs::write(ws.join("grade.sh"), "cat value.txt\n").unwrap();
    (dir, ws)
}

fn climb(ws: &Path, extra: &[&str]) -> Command {
    let mut cmd = program();
    cmd.arg("--workspace")
        .arg(ws)
        .args(["climb", "raise the value", "--score", "sh grade.sh"])
        .args(["--attempts", ATTEMPTS, "--agent", AGENT])
        .args(extra)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The climb record as it stands. A kill can land before anything is written
/// or in the middle of a line, so lines that do not parse are left out.
fn record(ws: &Path) -> Vec<ClimbEvent> {
    let climbs = data(ws).join("climbs");
    let Ok(listing) = fs::read_dir(climbs) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = listing.map(|d| d.unwrap().path()).collect();
    dirs.sort();
    assert!(dirs.len() <= 1, "a resumed climb keeps to one record");
    let Some(dir) = dirs.first() else {
        return Vec::new();
    };
    fs::read_to_string(dir.join("climb.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// The finished record, read strictly: every line must be whole.
fn finished(ws: &Path) -> Vec<ClimbEvent> {
    let climbs = data(ws).join("climbs");
    let dir = fs::read_dir(climbs)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    read_log(&dir.join("climb.jsonl")).unwrap()
}

/// Attempt number, verdict and score of one attempt.
type Tried = (usize, Verdict, Option<f64>);

/// Every attempt on record, and the end of the record if it has one.
fn outcome(events: &[ClimbEvent]) -> (Vec<Tried>, Option<ClimbEvent>) {
    let attempts = events
        .iter()
        .filter_map(|e| match e {
            ClimbEvent::Attempt(a) => {
                Some((a.attempt, a.verdict, a.score.as_ref().map(|m| m.value)))
            }
            _ => None,
        })
        .collect();
    let end = events
        .iter()
        .find(|e| matches!(e, ClimbEvent::End { .. }))
        .cloned();
    (attempts, end)
}

/// Start a climb in its own process group and kill the whole group after
/// `after`, the way a closed terminal or a reboot would.
fn run_and_kill(ws: &Path, after: Duration) {
    let mut child = climb(ws, &[]).process_group(0).spawn().unwrap();
    sleep(after);
    let group = format!("-{}", child.id());
    let _ = Command::new("kill").args(["-9", "--", &group]).status();
    let _ = child.wait();
}

fn resume(ws: &Path) -> Output {
    climb(ws, &["--resume"]).output().unwrap()
}

#[test]
fn a_killed_climb_resumes_to_the_same_end_as_one_left_alone() {
    let (_guard, reference) = project();
    let out = climb(&reference, &[]).output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let want = outcome(&finished(&reference));
    assert_eq!(want.0.len(), 6);
    assert!(want.1.is_some());

    // Kill at many moments: during an agent run, during scoring, between attempts.
    // The whole climb takes about 2.5 s, so these land all over it.
    for ms in [150, 450, 700, 950, 1200, 1450, 1700, 1950, 2200] {
        let (_guard, ws) = project();
        run_and_kill(&ws, Duration::from_millis(ms));
        let before = outcome(&record(&ws));
        assert!(
            before.1.is_none(),
            "killed after {ms} ms, the climb should be unfinished"
        );

        let out = resume(&ws);
        assert!(
            out.status.success(),
            "killed after {ms} ms: {}",
            text(&out.stderr)
        );
        assert_eq!(outcome(&finished(&ws)), want, "killed after {ms} ms");
        assert_eq!(
            fs::read_to_string(ws.join("value.txt")).unwrap(),
            "12\n",
            "killed after {ms} ms, the workspace should hold the best version"
        );
    }
}

#[test]
fn a_climb_killed_twice_still_resumes_to_the_same_end() {
    let (_guard, reference) = project();
    climb(&reference, &[]).output().unwrap();
    let want = outcome(&finished(&reference));

    let (_guard, ws) = project();
    run_and_kill(&ws, Duration::from_millis(700));
    let mut second = climb(&ws, &["--resume"]).process_group(0).spawn().unwrap();
    sleep(Duration::from_millis(900));
    let group = format!("-{}", second.id());
    let _ = Command::new("kill").args(["-9", "--", &group]).status();
    let _ = second.wait();

    let out = resume(&ws);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(outcome(&finished(&ws)), want);
}

#[test]
fn resuming_does_not_redo_attempts_that_are_on_record() {
    let (_guard, ws) = project();
    run_and_kill(&ws, Duration::from_millis(1450));
    let done = outcome(&record(&ws)).0.len();
    assert!(done >= 1, "at least one attempt should be on record");

    let before = ran(&ws);
    let out = resume(&ws);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains(&format!("{done} attempt(s) on record")),
        "{stdout}"
    );
    // counted, not timed: by the clock this failed on a slow machine with
    // nothing redone. the attempts left are run, each once, and no other
    assert_eq!(ran(&ws) - before, 6 - done, "{stdout}");
}

#[test]
fn a_torn_last_line_in_the_record_is_dropped_and_that_attempt_runs_again() {
    let (_guard, reference) = project();
    climb(&reference, &[]).output().unwrap();
    let want = outcome(&finished(&reference));

    let (_guard, ws) = project();
    run_and_kill(&ws, Duration::from_millis(1200));
    let climbs = data(&ws).join("climbs");
    let dir = fs::read_dir(&climbs)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let path = dir.join("climb.jsonl");
    let mut text_now = fs::read_to_string(&path).unwrap();
    text_now.push_str(r#"{"type":"attempt","attempt":9,"verd"#);
    fs::write(&path, text_now).unwrap();

    let out = resume(&ws);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(outcome(&finished(&ws)), want);
}

#[test]
fn a_finished_climb_is_not_resumed() {
    let (_guard, ws) = project();
    let out = climb(&ws, &[]).output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = resume(&ws);
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("already finished"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "12\n");
}

#[test]
fn resuming_with_a_different_score_command_is_refused() {
    let (_guard, ws) = project();
    run_and_kill(&ws, Duration::from_millis(700));
    let out = program()
        .arg("--workspace")
        .arg(&ws)
        .args(["climb", "raise the value", "--score", "echo 99"])
        .args(["--attempts", ATTEMPTS, "--agent", AGENT, "--resume"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("--score is not what the cut-off climb was started with"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn changes_made_after_the_kill_are_saved_before_the_best_version_is_put_back() {
    let (_guard, ws) = project();
    run_and_kill(&ws, Duration::from_millis(1200));
    fs::write(ws.join("notes.txt"), "written by hand after the crash\n").unwrap();

    let out = resume(&ws);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    let id = stdout
        .split("is saved as ")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .expect("the resume line names a save point")
        .trim()
        .to_string();
    assert!(
        !ws.join("notes.txt").exists(),
        "the workspace holds the best version only"
    );
    let dest = ws.parent().unwrap().join("found-copy");
    let fork = program()
        .arg("--workspace")
        .arg(&ws)
        .args(["fork", &id])
        .arg(&dest)
        .output()
        .unwrap();
    assert!(fork.status.success(), "{}", text(&fork.stderr));
    assert_eq!(
        fs::read_to_string(dest.join("notes.txt")).unwrap(),
        "written by hand after the crash\n"
    );
}
