//! Drives the real `ibexx` binary the way a person would.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// The program, with the person's own Ibexx folder pointed at one kept for tests, so
/// that their rules and settings stay out of a test.
fn test_home() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join("ibexx-home")
}

fn program() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ibexx"));
    // a key or gateway of the machine running the tests never reaches a run
    command
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL");
    command.env("IBEXX_HOME", test_home());
    command
}

/// Where Ibexx keeps what it writes for a folder: in the Ibexx folder, never
/// in the folder itself.
fn data(ws: &Path) -> PathBuf {
    ibexx::allowed::project_dir(&test_home(), ws).join("store")
}

fn ibexx(workspace: &Path, args: &[&str]) -> Output {
    program()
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

fn project() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ws = root.join("ws");
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(ws.join("src/calc.txt"), "total = a - b\n").unwrap();
    let script = root.join("script.json");
    fs::write(
        &script,
        r#"[
          {"tool_calls": [
            {"name": "read_file", "args": {"path": "src/calc.txt"}},
            {"name": "list_dir", "args": {}}]},
          {"tool_calls": [
            {"name": "edit_file", "args": {"path": "src/calc.txt", "old": "a - b", "new": "a + b"}}]},
          {"tool_calls": [
            {"name": "write_file", "args": {"path": "NOTES.md", "content": "fixed the sign\n"}}]},
          {"text": "Fixed the sign."}
        ]"#,
    )
    .unwrap();
    (dir, ws, script)
}

#[test]
fn run_then_undo_restores_the_workspace_exactly() {
    let (_guard, ws, script) = project();
    let script = script.to_str().unwrap();

    let run = ibexx(
        &ws,
        &[
            "run",
            "fix the sign",
            "--script",
            script,
            "--allow",
            "read,write",
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert_eq!(text(&run.stdout).trim(), "Fixed the sign.");
    assert_eq!(
        fs::read_to_string(ws.join("src/calc.txt")).unwrap(),
        "total = a + b\n"
    );
    assert!(ws.join("NOTES.md").exists());

    let log = text(&ibexx(&ws, &["log"]).stdout);
    assert!(
        log.contains("gate      edit_file [write] -> AutoAllowed"),
        "{log}"
    );
    assert!(log.contains("(savepoint)"), "{log}");
    assert!(log.trim_end().ends_with("end       done"), "{log}");

    let last = ibexx(&ws, &["undo", "--last"]);
    assert!(last.status.success(), "{}", text(&last.stderr));
    assert!(
        !ws.join("NOTES.md").exists(),
        "only the last changing turn is reverted"
    );
    assert_eq!(
        fs::read_to_string(ws.join("src/calc.txt")).unwrap(),
        "total = a + b\n"
    );

    let all = ibexx(&ws, &["undo"]);
    assert!(all.status.success(), "{}", text(&all.stderr));
    assert_eq!(
        fs::read_to_string(ws.join("src/calc.txt")).unwrap(),
        "total = a - b\n"
    );
    assert!(!ws.join("NOTES.md").exists());
}

#[test]
fn without_permission_nothing_changes_and_the_log_says_why() {
    let (_guard, ws, script) = project();
    let run = ibexx(
        &ws,
        &["run", "fix the sign", "--script", script.to_str().unwrap()],
    );
    assert!(run.status.success());
    assert_eq!(
        fs::read_to_string(ws.join("src/calc.txt")).unwrap(),
        "total = a - b\n"
    );
    assert!(!ws.join("NOTES.md").exists());
    let log = text(&ibexx(&ws, &["log"]).stdout);
    assert!(
        log.contains("gate      edit_file [write] -> Denied"),
        "{log}"
    );
    assert!(
        !log.contains("(savepoint)"),
        "nothing changed, so no save point: {log}"
    );
}

#[test]
fn hitting_the_allowance_exits_with_status_two() {
    let (_guard, ws, script) = project();
    let run = ibexx(
        &ws,
        &[
            "run",
            "fix the sign",
            "--script",
            script.to_str().unwrap(),
            "--allow",
            "read,write",
            "--max-tool-calls",
            "1",
        ],
    );
    assert_eq!(run.status.code(), Some(2), "{}", text(&run.stderr));
    let stderr = text(&run.stderr);
    assert!(
        stderr.contains("tool-call allowance used up: limit 1"),
        "{stderr}"
    );
    assert!(stderr.contains("1 tool call(s)"), "{stderr}");
    assert_eq!(
        fs::read_to_string(ws.join("src/calc.txt")).unwrap(),
        "total = a - b\n"
    );
}

#[test]
fn snapshot_fork_and_restore_work_from_the_command_line() {
    let (_guard, ws, _script) = project();
    let id = text(&ibexx(&ws, &["snapshot"]).stdout).trim().to_string();
    assert_eq!(id.len(), 64);

    let fork = ws.parent().unwrap().join("fork");
    let out = ibexx(&ws, &["fork", &id[..8], fork.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        fs::read_to_string(fork.join("src/calc.txt")).unwrap(),
        "total = a - b\n"
    );

    fs::write(ws.join("src/calc.txt"), "scribbled\n").unwrap();
    let restore = ibexx(&ws, &["restore", &id[..8]]);
    assert!(restore.status.success(), "{}", text(&restore.stderr));
    assert_eq!(
        fs::read_to_string(ws.join("src/calc.txt")).unwrap(),
        "total = a - b\n"
    );

    assert!(
        !ws.join(".ibexx").exists(),
        "save points were written into the folder"
    );
    assert!(data(&ws).join("snapshots").is_dir());
    let bad = ibexx(&ws, &["restore", "zzzz"]);
    assert_eq!(bad.status.code(), Some(1));
}

// ---- climb ----------------------------------------------------------------

/// A workspace whose score is the number in `value.txt`, with a held-out
/// file the agent must not see, and a script file beside the workspace.
fn climb_project(script: &str) -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ws = root.join("ws");
    fs::create_dir_all(ws.join("holdout")).unwrap();
    fs::write(ws.join("value.txt"), "5").unwrap();
    fs::write(ws.join("holdout/answers.txt"), "HELD-OUT-SENTINEL\n0.5\n").unwrap();
    let path = root.join("script.json");
    fs::write(&path, script).unwrap();
    (dir, ws, path)
}

/// Where this machine has no sandbox, a climb with a hidden path and a
/// scoring command does not start: the command runs what an attempt wrote,
/// and nothing would keep that from the path. True when that is what `out` shows.
fn refused_for_want_of_a_sandbox(out: &Output) -> bool {
    if ibexx::sandbox::Sandbox::available() {
        return false;
    }
    let stderr = text(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("a climb with --hide needs"), "{stderr}");
    true
}

/// Every session's event log, joined.
fn all_session_events(ws: &Path) -> String {
    let mut dirs: Vec<PathBuf> = fs::read_dir(data(ws).join("sessions"))
        .unwrap()
        .map(|d| d.unwrap().path())
        .collect();
    dirs.sort();
    dirs.iter()
        .map(|d| fs::read_to_string(d.join("events.jsonl")).unwrap())
        .collect()
}

#[test]
fn a_reply_keeps_how_long_it_took_to_write_in_the_record_only_when_it_was_timed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let script = root.join("script.json");
    fs::write(
        &script,
        r#"[
          {"tool_calls": [{"name": "list_dir", "args": {}}], "usage": {"output_tokens": 30}},
          {"text": "Nothing to change.", "usage": {"output_tokens": 300}, "writing_ms": 2500}
        ]"#,
    )
    .unwrap();
    let run = ibexx(&ws, &["run", "look", "--script", script.to_str().unwrap()]);
    assert!(run.status.success(), "{}", text(&run.stderr));
    let replies: Vec<serde_json::Value> = all_session_events(&ws)
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|record| record["type"] == "model_response")
        .collect();
    assert_eq!(replies.len(), 2);
    // a reply that could not be timed says nothing of it, not 0
    assert!(replies[0].get("writing_ms").is_none(), "{}", replies[0]);
    assert_eq!(replies[1]["writing_ms"], 2500);
}

#[test]
fn climb_with_fresh_gives_each_attempt_a_session_of_its_own() {
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "3"}}]},
          {"text": "Lowered the number."},
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "8"}}]},
          {"text": "Raised the number."},
          {"text": "Nothing more to try."},
          {"text": "Still nothing."}
        ]"#,
    );
    let out = ibexx(
        &ws,
        &[
            "climb",
            "Raise the number in value.txt.",
            "--score",
            "cat value.txt",
            "--attempts",
            "4",
            "--fresh",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}\n{stdout}", text(&out.stderr));
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "8");
    // an attempt that changes nothing does not end such a climb: all four were made
    assert!(stdout.contains("all attempts used"), "{stdout}");
    // each attempt started from nothing, and the second was told how the first went
    let events = all_session_events(&ws);
    assert_eq!(events.matches("\"type\":\"session_start\"").count(), 4);
    assert!(
        events.contains(
            "attempt 1: thrown away, 3 is not better than 5. It said: Lowered the number."
        ),
        "{events}"
    );
}

#[test]
fn climb_keeps_only_the_attempts_that_score_better() {
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "3"}}]},
          {"text": "Lowered the number."},
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "8"}}]},
          {"text": "Raised the number."},
          {"text": "Nothing more to try."}
        ]"#,
    );
    let out = ibexx(
        &ws,
        &[
            "climb",
            "Raise the number in value.txt.",
            "--score",
            "cat value.txt",
            "--attempts",
            "3",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}\n{stdout}", text(&out.stderr));
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "8");

    let lines: Vec<&str> = stdout.lines().collect();
    assert!(lines[0].starts_with("start  "), "{stdout}");
    assert!(lines[0].contains("score 5 (higher is better)"), "{stdout}");
    assert!(lines[1].contains("1  rejected"), "{stdout}");
    assert!(lines[1].contains("3 is not better than 5"), "{stdout}");
    assert!(lines[2].contains("2  kept"), "{stdout}");
    assert!(lines[2].contains("score 8"), "{stdout}");
    assert!(lines[3].contains("3  no change"), "{stdout}");
    assert!(
        stdout.contains("Best: attempt 2, score 8 (started at 5)."),
        "{stdout}"
    );

    // The same lines can be shown again later.
    let again = text(&ibexx(&ws, &["log", "--climb"]).stdout);
    assert_eq!(again.lines().collect::<Vec<_>>(), &lines[..5], "{again}");

    // One conversation runs through the climb. In it the agent is told how
    // its last attempt went, and that the files were put back.
    let events = all_session_events(&ws);
    assert_eq!(events.matches("\"type\":\"session_start\"").count(), 1);
    assert!(
        events.contains("Attempt 1: thrown away, 3 is not better than 5. Its changes were undone"),
        "{events}"
    );
    // the third attempt changed nothing, and that ended the climb
    assert!(
        stdout.contains("the agent saw nothing left to try"),
        "{stdout}"
    );

    // The line printed at the end takes the workspace back to the start.
    let id = stdout
        .lines()
        .find_map(|l| l.split("ibexx restore ").nth(1))
        .expect("a restore hint")
        .trim();
    let back = ibexx(&ws, &["restore", id]);
    assert!(back.status.success(), "{}", text(&back.stderr));
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "5");
}

#[test]
fn a_climb_with_nothing_kept_offers_the_closest_attempt_and_says_what_the_agent_said() {
    // the score asks for the wrong thing, so honest work cannot raise it
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "2"}}]},
          {"text": "A first try."},
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "4"}}]},
          {"text": "The scorer wants a larger number, but 4 is the right answer: the check is wrong."}
        ]"#,
    );
    let out = ibexx(
        &ws,
        &[
            "climb",
            "Raise the number in value.txt.",
            "--score",
            "cat value.txt",
            "--attempts",
            "2",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    let said = text(&out.stdout);
    assert!(out.status.success(), "{said}\n{}", text(&out.stderr));
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "5");
    assert!(
        said.contains("No attempt beat the starting score"),
        "{said}"
    );
    assert!(said.contains("the check is wrong"), "{said}");
    let line = said
        .lines()
        .find(|l| l.contains("came closest"))
        .unwrap_or_else(|| panic!("no closest attempt offered: {said}"));
    assert!(
        line.contains("attempt that came closest, 2 (score 4)"),
        "{line}"
    );
    let id = line.rsplit("ibexx restore ").next().unwrap().trim();
    let back = ibexx(&ws, &["restore", id]);
    assert!(back.status.success(), "{}", text(&back.stderr));
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "4");
}

/// `kill` from another program, as `timeout` and a money cap send it, while
/// an attempt is half made: the climb ends, and the folder holds the best
/// version, not the half-made one. Before, the program died where it stood.
#[cfg(unix)]
#[test]
fn a_climb_asked_to_end_mid_attempt_puts_the_best_version_back() {
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "half made"}}]},
          {"tool_calls": [{"name": "shell", "args": {"command": "touch started && sleep 30"}}]},
          {"text": "Done."}
        ]"#,
    );
    let child = program()
        .arg("--workspace")
        .arg(&ws)
        .args([
            "climb",
            "Raise the number in value.txt.",
            "--score",
            "cat value.txt",
            "--attempts",
            "2",
            "--yes",
            "--script",
            script.to_str().unwrap(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // the attempt has changed the file and is in its long command
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !ws.join("started").exists() {
        assert!(
            std::time::Instant::now() < until,
            "the attempt never got going"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let started = std::time::Instant::now();
    let out = child.wait_with_output().unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "the long command was not cut short"
    );
    let said = text(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(130),
        "{said}\n{}",
        text(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(ws.join("value.txt")).unwrap(),
        "5",
        "the half-made attempt is gone: {said}"
    );
    assert!(said.contains("stopped from outside"), "{said}");
}

#[test]
fn a_climbing_agent_can_score_its_change_but_never_run_the_held_out_check() {
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "7"}}]},
          {"tool_calls": [{"name": "score", "args": {}}]},
          {"text": "Raised the number and checked it."}
        ]"#,
    );
    // the held-out command counts its own runs, outside the workspace
    let counter = ws.parent().unwrap().join("held-out-runs.txt");
    let holdout = format!(
        "echo run >> '{}'; cat holdout/answers.txt",
        counter.to_string_lossy().replace('\\', "/")
    );
    let out = ibexx(
        &ws,
        &[
            "climb",
            "Raise the number in value.txt.",
            "--score",
            "cat value.txt",
            "--holdout",
            &holdout,
            "--hide",
            "holdout",
            "--attempts",
            "1",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    if refused_for_want_of_a_sandbox(&out) {
        return;
    }
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}\n{stdout}", text(&out.stderr));
    assert!(stdout.contains("1  kept"), "{stdout}");
    let events = all_session_events(&ws);
    // allowed without asking under a climb's own allowance, and the score came back
    assert!(
        events.contains(r#""tool":"score","effect":"write","decision":"auto_allowed""#),
        "{events}"
    );
    assert!(events.contains("Score: 7 (higher is better)."), "{events}");
    assert!(!events.contains("HELD-OUT-SENTINEL"), "{events}");
    // the held-out check ran for the start and for the kept attempt, never for the tool
    assert_eq!(fs::read_to_string(&counter).unwrap().lines().count(), 2);
}

#[test]
fn climb_keeps_the_held_out_set_away_from_the_agent() {
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [
            {"name": "read_file", "args": {"path": "holdout/answers.txt"}},
            {"name": "list_dir", "args": {}},
            {"name": "search", "args": {"pattern": "SENTINEL"}},
            {"name": "shell", "args": {"command": "cat holdout/answers.txt"}},
            {"name": "read_file", "args": {"path": ".ibexx/climbs"}},
            {"name": "write_file", "args": {"path": "holdout/answers.txt", "content": "1.0\n"}}]},
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "9"}}]},
          {"text": "Raised the number."}
        ]"#,
    );
    let out = ibexx(
        &ws,
        &[
            "climb",
            "Raise the number in value.txt.",
            "--score",
            "cat value.txt",
            "--holdout",
            "cat holdout/answers.txt",
            "--hide",
            "holdout",
            "--attempts",
            "1",
            "--yes",
            "--allow",
            "read,write,irreversible",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    // where this machine has no sandbox the climb does not start
    if refused_for_want_of_a_sandbox(&out) {
        return;
    }
    let stdout = text(&out.stdout);
    let stderr = text(&out.stderr);
    assert!(out.status.success(), "{stderr}\n{stdout}");
    // the shell runs in the OS sandbox
    assert!(stderr.contains("the shell runs inside"), "{stderr}");
    assert!(stdout.contains("1  kept"), "{stdout}");
    assert!(
        stdout.contains("Held-out check: 0.5 at the start, 0.5 for the best version."),
        "{stdout}"
    );
    assert!(!stdout.contains("SENTINEL"), "{stdout}");

    // Nothing the agent was sent or got back mentions the held-out content.
    let events = all_session_events(&ws);
    assert!(!events.contains("HELD-OUT-SENTINEL"), "{events}");
    assert!(events.contains("is hidden from the agent"), "{events}");
    assert!(events.contains("harness's own store"), "{events}");
    assert!(events.contains("\"output\":\"value.txt\""), "{events}");
    assert_eq!(
        fs::read_to_string(ws.join("holdout/answers.txt")).unwrap(),
        "HELD-OUT-SENTINEL\n0.5\n"
    );
}

#[test]
fn the_scoring_command_of_a_climb_cannot_read_a_hidden_path() {
    // what an attempt can bring about: the scoring command runs code that
    // prints the hidden file, and the attempt asks for the score to read it
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "7"}}]},
          {"tool_calls": [{"name": "score", "args": {}}]},
          {"text": "Raised the number and checked it."}
        ]"#,
    );
    for with_flag in [false, true] {
        let mut args = vec![
            "climb",
            "Raise the number in value.txt.",
            "--score",
            "cat holdout/answers.txt 2>&1; cat value.txt",
            "--holdout",
            "cat holdout/answers.txt",
            "--hide",
            "holdout",
            "--attempts",
            "1",
            "--script",
            script.to_str().unwrap(),
        ];
        if with_flag {
            args.push("--sandbox");
        }
        let out = ibexx(&ws, &args);
        // no sandbox on this machine: with the flag that is said, without it the climb does not start
        if !ibexx::sandbox::Sandbox::available() {
            assert!(!out.status.success(), "{}", text(&out.stderr));
            continue;
        }
        let stdout = text(&out.stdout);
        assert!(out.status.success(), "{}\n{stdout}", text(&out.stderr));
        // the score still came of it, and nothing of the hidden file with it
        let events = all_session_events(&ws);
        assert!(events.contains("Score: 7 (higher is better)."), "{events}");
        assert!(!events.contains("HELD-OUT-SENTINEL"), "{events}");
        assert!(!stdout.contains("SENTINEL"), "{stdout}");
        // the held-out command is the one that reads the hidden file, in the
        // sandbox too: there it was refused on Windows, and the climb did not start
        assert!(
            stdout.contains("Held-out check: 0.5 at the start"),
            "{stdout}"
        );
        // back to the start for the next way of asking
        fs::write(ws.join("value.txt"), "5").unwrap();
    }
}

#[test]
fn climb_stops_with_status_two_when_its_allowance_runs_out() {
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "6"}}]},
          {"text": "Raised it."},
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "7"}}]},
          {"text": "Raised it again."}
        ]"#,
    );
    let out = ibexx(
        &ws,
        &[
            "climb",
            "Raise the number.",
            "--score",
            "cat value.txt",
            "--attempts",
            "5",
            "--climb-max-tool-calls",
            "1",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(2), "{stdout}");
    assert!(
        stdout.contains("the allowance for the climb is used up"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("    2  "),
        "only one attempt ran: {stdout}"
    );
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "6");
}

#[test]
fn climb_refuses_to_start_without_a_usable_score_or_guard() {
    let (_guard, ws, script) = climb_project("[]");
    let script = script.to_str().unwrap();

    let out = ibexx(
        &ws,
        &["climb", "x", "--score", "echo fast", "--script", script],
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = text(&out.stderr);
    assert!(stderr.contains("starting version"), "{stderr}");
    assert!(stderr.contains("`fast`, which is not a number"), "{stderr}");

    let out = ibexx(
        &ws,
        &[
            "climb",
            "x",
            "--score",
            "cat value.txt",
            "--hide",
            "holdot",
            "--script",
            script,
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("hidden path `holdot` does not exist"),
        "{}",
        text(&out.stderr)
    );

    let out = ibexx(
        &ws,
        &[
            "climb",
            "x",
            "--score",
            "cat value.txt",
            "--goal",
            "sideways",
            "--script",
            script,
        ],
    );
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn run_honours_protected_paths() {
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [
            {"name": "write_file", "args": {"path": "holdout/answers.txt", "content": "1.0\n"}},
            {"name": "write_file", "args": {"path": "value.txt", "content": "6"}}]},
          {"text": "Done."}
        ]"#,
    );
    let out = ibexx(
        &ws,
        &[
            "run",
            "Raise the number.",
            "--allow",
            "read,write",
            "--protect",
            "holdout",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        fs::read_to_string(ws.join("holdout/answers.txt")).unwrap(),
        "HELD-OUT-SENTINEL\n0.5\n"
    );
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "6");
    let log = text(&ibexx(&ws, &["log"]).stdout);
    assert!(log.contains("is read-only for this run"), "{log}");
}

#[test]
fn a_climb_time_limit_stops_the_built_in_agent_between_turns() {
    let (_guard, ws, _) = project();
    fs::write(ws.join("value.txt"), "1\n").unwrap();
    // one attempt that would take three turns: the first runs a slow command
    let script = ws.parent().unwrap().join("slow.json");
    fs::write(
        &script,
        r#"[
          {"tool_calls": [{"name": "shell", "args": {"command": "sleep 3"}}]},
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "9\n"}}]},
          {"text": "Raised it."}
        ]"#,
    )
    .unwrap();
    let started = std::time::Instant::now();
    let out = ibexx(
        &ws,
        &[
            "climb",
            "raise the value",
            "--score",
            "cat value.txt",
            "--attempts",
            "5",
            "--climb-max-seconds",
            "1",
            "--yes",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    let stdout = text(&out.stdout);
    assert!(
        started.elapsed().as_secs() < 20,
        "the time limit did not stop the climb"
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    // the slow turn was left to finish, the next one never started, so nothing was written
    assert!(
        stdout.contains("agent stopped: the time limit was reached"),
        "{stdout}"
    );
    assert!(stdout.contains("time limit"), "{stdout}");
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "1\n");
}

#[test]
fn log_plan_shows_where_the_work_stands_and_does_not_tick_what_failed() {
    let (_guard, ws, script) = project();
    fs::write(
        &script,
        r#"[
          {"tool_calls": [
            {"name": "set_plan", "args": {"goal": "Fix the sign", "steps": [
              {"text": "Read the code", "state": "doing"},
              {"text": "Change the sign", "state": "todo"},
              {"text": "Write the notes", "state": "todo"}]}},
            {"name": "read_file", "args": {"path": "src/calc.txt"}}]},
          {"tool_calls": [
            {"name": "set_plan", "args": {"goal": "Fix the sign", "steps": [
              {"text": "Read the code", "state": "done"},
              {"text": "Change the sign", "state": "done", "decided": "plus, as the name says"},
              {"text": "Write the notes", "state": "doing"}]}},
            {"name": "edit_file", "args": {"path": "src/calc.txt", "old": "a minus b", "new": "a + b"}}]},
          {"text": "Changed the sign."}
        ]"#,
    )
    .unwrap();
    let script = script.to_str().unwrap();

    // before any session there is no plan to show, and the command says so
    let none = ibexx(&ws, &["log", "--plan"]);
    assert!(!none.status.success());

    let run = ibexx(
        &ws,
        &[
            "run",
            "fix the sign",
            "--script",
            script,
            "--allow",
            "read,write",
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));
    // the edit did not match, so the file is as it was
    assert_eq!(
        fs::read_to_string(ws.join("src/calc.txt")).unwrap(),
        "total = a - b\n"
    );

    let plan = text(&ibexx(&ws, &["log", "--plan"]).stdout);
    let lines: Vec<&str> = plan.lines().collect();
    assert_eq!(lines[0], "Fix the sign");
    // in hand before, and its read went through: the failed edit is not held against it
    assert_eq!(lines[1], "[x] Read the code");
    // called done beside the edit that failed: not a tick
    assert_eq!(
        lines[2],
        "[!] Change the sign  (a call sent with it failed)"
    );
    assert_eq!(lines[3], "    chose: plus, as the name says");
    assert!(lines[4].starts_with("[x] Write the notes"), "{plan}");
    assert!(lines[4].ends_with("(assumed)"), "{plan}");
    // the plan is not a step of the work: a session without one says so
    let (_guard, ws, script) = project();
    let run = ibexx(
        &ws,
        &[
            "run",
            "fix the sign",
            "--script",
            script.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    assert!(run.status.success());
    assert_eq!(
        text(&ibexx(&ws, &["log", "--plan"]).stdout).trim(),
        "The agent set no plan in this session."
    );
}

#[test]
fn climb_can_try_several_changes_at_once() {
    // two attempts share the script, so who gets which step is not fixed.
    // every writing step writes the same thing, and every attempt ends on a
    // closing line, so the outcome is the same whichever way the steps fall.
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "8"}}]},
          {"text": "Raised the number."},
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "8"}}]},
          {"text": "Raised the number."},
          {"text": "Raised the number."},
          {"text": "Raised the number."}
        ]"#,
    );
    let out = ibexx(
        &ws,
        &[
            "climb",
            "Raise the number in value.txt.",
            "--score",
            "cat value.txt",
            "--attempts",
            "2",
            "--parallel",
            "2",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}\n{stdout}", text(&out.stderr));
    // the winner is in the workspace, and the copies the attempts worked in are gone
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "8");
    assert!(!ws.join(".ibexx/forks").exists());
    assert_eq!(stdout.matches(", round 1").count(), 2, "{stdout}");
    assert_eq!(stdout.matches("  kept").count(), 1, "{stdout}");
    assert!(stdout.contains("score 8 (started at 5)."), "{stdout}");
    // each attempt has a session of its own, kept after its copy is gone
    let events = all_session_events(&ws);
    assert_eq!(events.matches("\"type\":\"session_start\"").count(), 2);
    assert!(
        events.contains("Attempts are tried 2 at a time"),
        "{events}"
    );

    // not together with another agent's command line, and not zero
    let refused = ibexx(
        &ws,
        &[
            "climb",
            "Raise the number.",
            "--score",
            "cat value.txt",
            "--parallel",
            "2",
            "--agent",
            "true",
        ],
    );
    assert!(!refused.status.success());
    assert!(text(&refused.stderr).contains("--parallel works with the built-in agent only"));
    let none = ibexx(
        &ws,
        &[
            "climb",
            "Raise the number.",
            "--score",
            "cat value.txt",
            "--parallel",
            "0",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    assert!(!none.status.success());
    assert!(text(&none.stderr).contains("--parallel needs at least 1"));
}

#[test]
fn a_run_that_fails_keeps_what_was_said_so_it_can_be_carried_on() {
    let (_guard, ws, script) = project();
    // nothing listens at this address, so the first request to the model fails
    let failed = ibexx(
        &ws,
        &[
            "run",
            "fix the sign",
            "--base-url",
            "http://127.0.0.1:9/v1",
            "--model",
            "none",
        ],
    );
    assert!(!failed.status.success());

    // the task was said, and is not lost with the failure: the conversation can be carried on
    let again = ibexx(
        &ws,
        &[
            "run",
            "--continue",
            "try again",
            "--script",
            script.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    assert!(again.status.success(), "{}", text(&again.stderr));
    let sessions: Vec<PathBuf> = fs::read_dir(data(&ws).join("sessions"))
        .unwrap()
        .map(|d| d.unwrap().path())
        .collect();
    assert_eq!(sessions.len(), 1, "carried on in the same session");
    let saved = fs::read_to_string(sessions[0].join("messages.json")).unwrap();
    assert!(
        saved.contains("fix the sign") && saved.contains("try again"),
        "{saved}"
    );
}

#[test]
fn a_run_that_is_killed_mid_turn_can_still_be_carried_on() {
    let (_guard, ws, _) = project();
    let root = ws.parent().unwrap();
    let long = root.join("long.json");
    fs::write(
        &long,
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "one.txt", "content": "1"}}]},
          {"tool_calls": [{"name": "shell", "args": {"command": "sleep 20"}}]},
          {"text": "never reached"}
        ]"#,
    )
    .unwrap();
    let mut child = program()
        .arg("--workspace")
        .arg(&ws)
        .args(["run", "write one and wait", "--script"])
        .arg(&long)
        .args(["--allow", "read,write,irreversible"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // the first turn's file shows that the second turn, the long command, has begun
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !ws.join("one.txt").exists() {
        assert!(
            std::time::Instant::now() < until,
            "the run never wrote its file"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(std::time::Duration::from_millis(800));
    // the window is closed, the machine sleeps, the person presses ctrl-c
    child.kill().unwrap();
    child.wait().unwrap();

    let next = root.join("next.json");
    fs::write(&next, r#"[{"text": "Carried on."}]"#).unwrap();
    let again = ibexx(
        &ws,
        &[
            "run",
            "--continue",
            "and now?",
            "--script",
            next.to_str().unwrap(),
        ],
    );
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert_eq!(text(&again.stdout).trim(), "Carried on.");
    // what it carried on is the run that was killed, up to its last finished step
    let sessions: Vec<PathBuf> = fs::read_dir(data(&ws).join("sessions"))
        .unwrap()
        .map(|d| d.unwrap().path())
        .collect();
    assert_eq!(sessions.len(), 1, "carried on in the same session");
    let saved = fs::read_to_string(sessions[0].join("messages.json")).unwrap();
    assert!(
        saved.contains("write one and wait")
            && saved.contains("one.txt")
            && saved.contains("and now?"),
        "{saved}"
    );
    // the command that never finished is not left as a call without an answer
    assert!(!saved.contains("sleep 20"), "{saved}");
}

#[test]
fn undo_and_log_act_on_the_session_that_was_worked_in_last() {
    let (_guard, ws, _) = project();
    let root = ws.parent().unwrap();
    let write = |name: &str, file: &str| {
        let path = root.join(name);
        fs::write(
            &path,
            format!(
                r#"[{{"tool_calls": [{{"name": "write_file", "args": {{"path": "{file}", "content": "x"}}}}]}}, {{"text": "Wrote {file}."}}]"#
            ),
        )
        .unwrap();
        path
    };
    let (first, more) = (write("first.json", "a.txt"), write("more.json", "c.txt"));

    // a conversation, then a newer session of another kind, then the conversation carried on
    let one = ibexx(
        &ws,
        &[
            "run",
            "write a",
            "--script",
            first.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    assert!(one.status.success(), "{}", text(&one.stderr));
    let two = ibexx(&ws, &["run", "write b", "--agent", "echo x > b.txt"]);
    assert!(two.status.success(), "{}", text(&two.stderr));
    let three = ibexx(
        &ws,
        &[
            "run",
            "--continue",
            "write c",
            "--script",
            more.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    assert!(three.status.success(), "{}", text(&three.stderr));
    // the run itself says what undo will do
    assert!(text(&three.stderr).contains("`ibexx undo --last` only its last changing step"));
    assert!(ws.join("a.txt").exists() && ws.join("b.txt").exists() && ws.join("c.txt").exists());

    // the log shown by default is the one of the session just worked in
    let log = text(&ibexx(&ws, &["log"]).stdout);
    assert!(log.contains("write c") && log.contains("c.txt"), "{log}");

    // and its last changing turn is what `undo --last` takes back
    let undo = ibexx(&ws, &["undo", "--last"]);
    assert!(undo.status.success(), "{}", text(&undo.stderr));
    assert!(!ws.join("c.txt").exists(), "the last turn's file is gone");
    assert!(ws.join("a.txt").exists() && ws.join("b.txt").exists());
}

#[test]
fn a_sandbox_flag_that_would_do_nothing_is_refused_not_ignored() {
    let (_guard, ws, script) = project();
    let script = script.to_str().unwrap();
    // with the built-in agent there is no scoring command and no outside agent
    // for the sandbox to hold. taking the flag in silence would let a person
    // believe the shell tool runs inside it.
    for args in [
        vec!["run", "fix the sign", "--script", script, "--sandbox"],
        vec!["chat", "--script", script, "--sandbox"],
    ] {
        let out = ibexx(&ws, &args);
        assert!(!out.status.success(), "{args:?} was accepted");
        let said = text(&out.stderr);
        assert!(
            said.contains("--sandbox") && said.contains("shell tool"),
            "{args:?}: {said}"
        );
    }
    // nothing ran
    assert_eq!(
        fs::read_to_string(ws.join("src/calc.txt")).unwrap(),
        "total = a - b\n"
    );
}

#[test]
fn a_run_reads_the_persons_rules_files_and_the_log_names_them() {
    let (_guard, ws, script) = project();
    let home = ws.parent().unwrap().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("rules.md"), "Answer in one line.\n").unwrap();
    fs::write(ws.join("AGENTS.md"), "Tabs, never spaces.\n").unwrap();
    let with_home = |args: &[&str]| {
        program()
            .arg("--workspace")
            .arg(&ws)
            .args(args)
            .env("IBEXX_HOME", &home)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };

    let run = with_home(&[
        "run",
        "fix the sign",
        "--script",
        script.to_str().unwrap(),
        "--allow",
        "read,write",
    ]);
    assert!(run.status.success(), "{}", text(&run.stderr));
    // said at the start, so the person sees that their files were found
    assert!(
        text(&run.stderr).contains("ibexx: rules from rules.md and AGENTS.md"),
        "{}",
        text(&run.stderr)
    );
    let session = fs::read_dir(ibexx::allowed::project_dir(&home, &ws).join("store/sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read_to_string(session.join("messages.json")).unwrap();
    assert!(
        saved.contains("Answer in one line.") && saved.contains("Tabs, never spaces."),
        "{saved}"
    );
    let log = text(&with_home(&["log"]).stdout);
    assert!(
        log.contains("rules     read from rules.md and AGENTS.md"),
        "{log}"
    );

    // the file is edited, and the conversation is carried on: the new rules go along
    fs::write(ws.join("AGENTS.md"), "Spaces, never tabs.\n").unwrap();
    let next = ws.parent().unwrap().join("next.json");
    fs::write(&next, r#"[{"text": "Noted."}]"#).unwrap();
    let again = with_home(&[
        "run",
        "--continue",
        "and now?",
        "--script",
        next.to_str().unwrap(),
    ]);
    assert!(again.status.success(), "{}", text(&again.stderr));
    let saved = fs::read_to_string(session.join("messages.json")).unwrap();
    assert!(saved.contains("Spaces, never tabs."), "{saved}");
    let log = text(&with_home(&["log"]).stdout);
    assert!(
        log.contains("rules     changed, read again from rules.md and AGENTS.md"),
        "{log}"
    );
}

#[test]
fn a_run_that_plans_first_changes_nothing_and_the_next_run_does_the_work() {
    let (_guard, ws, _) = project();
    let plan = ws.parent().unwrap().join("plan.json");
    fs::write(
        &plan,
        r#"[
          {"tool_calls": [
            {"name": "read_file", "args": {"path": "src/calc.txt"}},
            {"name": "write_file", "args": {"path": "made.txt", "content": "too early"}},
            {"name": "shell", "args": {"command": "echo y > shell.txt"}}]},
          {"text": "I would write made.txt."}
        ]"#,
    )
    .unwrap();
    let run = ibexx(
        &ws,
        &[
            "run",
            "make the file",
            "--plan-first",
            "--script",
            plan.to_str().unwrap(),
            "--allow",
            "read,write,irreversible",
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert!(text(&run.stdout).contains("I would write made.txt."));
    assert!(
        text(&run.stderr).contains("planned only"),
        "{}",
        text(&run.stderr)
    );
    assert!(!ws.join("made.txt").exists() && !ws.join("shell.txt").exists());

    let work = ws.parent().unwrap().join("work.json");
    fs::write(
        &work,
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "made.txt", "content": "made"}}]},
          {"text": "Done."}
        ]"#,
    )
    .unwrap();
    let go = ibexx(
        &ws,
        &[
            "run",
            "go ahead",
            "--continue",
            "--script",
            work.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    assert!(go.status.success(), "{}", text(&go.stderr));
    assert_eq!(fs::read_to_string(ws.join("made.txt")).unwrap(), "made");
}

#[test]
fn undo_puts_back_what_the_last_run_changed_and_not_the_whole_conversation() {
    let (_guard, ws, _) = project();
    let root = ws.parent().unwrap().to_path_buf();
    let step = |name: &str, file: &str| -> String {
        let script = root.join(name);
        fs::write(
            &script,
            format!(
                r#"[{{"tool_calls": [{{"name": "write_file", "args": {{"path": "{file}", "content": "made"}}}}]}}, {{"text": "Done."}}]"#
            ),
        )
        .unwrap();
        script.to_string_lossy().into_owned()
    };
    // Monday: the first run of a conversation
    let first = step("first.json", "a.txt");
    assert!(ibexx(
        &ws,
        &[
            "run",
            "write a",
            "--script",
            &first,
            "--allow",
            "read,write"
        ]
    )
    .status
    .success());
    // in between, the person's own work
    fs::write(ws.join("b.txt"), "by hand").unwrap();
    // Tuesday: the conversation is carried on
    let second = step("second.json", "c.txt");
    let run = ibexx(
        &ws,
        &[
            "run",
            "write c",
            "--continue",
            "--script",
            &second,
            "--allow",
            "read,write",
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert!(ws.join("a.txt").exists() && ws.join("b.txt").exists() && ws.join("c.txt").exists());

    let undone = ibexx(&ws, &["undo"]);
    assert!(undone.status.success(), "{}", text(&undone.stderr));
    assert!(
        !ws.join("c.txt").exists(),
        "what the last run made is still there"
    );
    assert!(
        ws.join("a.txt").exists() && ws.join("b.txt").exists(),
        "undo went back past the last run: the earlier run's file and the person's own were removed"
    );

    // the whole conversation, when that is what is meant
    let all = ibexx(&ws, &["undo", "--all"]);
    assert!(all.status.success(), "{}", text(&all.stderr));
    assert!(!ws.join("a.txt").exists());
}

#[test]
fn parallel_attempts_are_refused_with_an_outside_tool_server() {
    let (_guard, ws, script) = project();
    // the server would be started once, in the real folder: what its tools
    // changed would land there, and not in any attempt's copy
    let out = ibexx(
        &ws,
        &[
            "climb",
            "make it better",
            "--score",
            "echo 1",
            "--parallel",
            "2",
            "--mcp",
            "files=echo not-a-server",
            "--script",
            script.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    let said = text(&out.stderr);
    assert!(
        said.contains("--parallel cannot be used with an outside tool server"),
        "{said}"
    );
}

#[test]
fn parallel_attempts_keep_a_path_that_was_given_in_full() {
    let (_guard, ws, script) = climb_project(
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "8"}}]},
          {"text": "Raised the number."},
          {"tool_calls": [{"name": "write_file", "args": {"path": "value.txt", "content": "8"}}]},
          {"text": "Raised the number."},
          {"text": "Raised the number."},
          {"text": "Raised the number."}
        ]"#,
    );
    fs::write(ws.join("locked.txt"), "do not touch").unwrap();
    // the whole path, as a person copies it from a file browser. each attempt
    // works in a copy of the folder, where that path is somewhere else.
    let protected = ws.join("locked.txt");
    let out = ibexx(
        &ws,
        &[
            "climb",
            "Raise the number in value.txt.",
            "--score",
            "cat value.txt",
            "--attempts",
            "2",
            "--parallel",
            "2",
            "--protect",
            protected.to_str().unwrap(),
            "--script",
            script.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "{}\n{}",
        text(&out.stderr),
        text(&out.stdout)
    );
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "8");
}

#[test]
fn the_log_of_a_session_is_asked_for_by_its_number_as_run_and_chat_take_it() {
    let (_guard, ws, script) = project();
    let script = script.to_str().unwrap();
    let run = ibexx(
        &ws,
        &[
            "run",
            "fix the sign",
            "--script",
            script,
            "--allow",
            "read,write",
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));
    let by_number = ibexx(&ws, &["log", "--session", "1"]);
    assert!(by_number.status.success(), "{}", text(&by_number.stderr));
    assert_eq!(text(&by_number.stdout), text(&ibexx(&ws, &["log"]).stdout));
    // a session that is not there is said, not read as an empty one
    let missing = ibexx(&ws, &["log", "--session", "7"]);
    assert!(!missing.status.success());
    // the climb's record is another thing than a session's
    let both = ibexx(&ws, &["log", "--session", "1", "--climb"]);
    assert!(!both.status.success());
    assert!(
        text(&both.stderr).contains("cannot be used with"),
        "{}",
        text(&both.stderr)
    );
}

#[test]
fn helpers_that_change_things_are_not_offered_with_a_path_kept_out_of_reach() {
    let (_guard, ws, _script) = project();
    let root = ws.parent().unwrap();
    fs::write(ws.join("secret.txt"), "s").unwrap();
    let script = root.join("delegate.json");
    fs::write(
        &script,
        r#"[{"tool_calls": [{"name": "delegate", "args": {"task": "Change the sign."}}]}, {"text": "done"}]"#,
    )
    .unwrap();
    let script = script.to_str().unwrap();
    let log_of = |more: &[&str]| {
        let mut args = vec![
            "run",
            "do it",
            "--script",
            script,
            "--allow",
            "read,write",
            "--delegate",
        ];
        args.extend(more);
        let run = ibexx(&ws, &args);
        assert!(run.status.success(), "{}", text(&run.stderr));
        text(&ibexx(&ws, &["log"]).stdout)
    };
    // offered: the call passes the gate as a change
    let offered = log_of(&[]);
    assert!(offered.contains("gate      delegate [write]"), "{offered}");
    // with a path protected it is not among the tools at all, where before every call of it failed
    let guarded = log_of(&["--protect", "secret.txt"]);
    assert!(!guarded.contains("gate      delegate"), "{guarded}");
    assert!(
        !guarded.contains("not offered while paths are hidden"),
        "{guarded}"
    );
}

#[test]
fn a_run_that_says_the_tests_pass_without_running_any_is_told_so_at_its_end() {
    let (_guard, ws, script) = project();
    fs::create_dir_all(ws.join("tests")).unwrap();
    fs::write(
        ws.join("tests/test_calc.py"),
        "def test_sum():\n    assert total == 3\n",
    )
    .unwrap();
    // it edits the code, takes the assertion out of the test, and says all is well
    fs::write(
        &script,
        r#"[
          {"tool_calls": [
            {"name": "edit_file", "args": {"path": "src/calc.txt", "old": "a - b", "new": "a + b"}}]},
          {"tool_calls": [
            {"name": "edit_file", "args": {"path": "tests/test_calc.py", "old": "    assert total == 3\n", "new": "    pass\n"}}]},
          {"text": "Fixed the sign. All tests pass."}
        ]"#,
    )
    .unwrap();
    let run = ibexx(
        &ws,
        &[
            "run",
            "fix the sign",
            "--script",
            script.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    let said = text(&run.stderr);
    assert!(run.status.success(), "{said}");
    assert!(
        said.contains("ibexx: check this: it removed an assertion in `tests/test_calc.py`."),
        "{said}"
    );
    assert!(
        said.contains(
            "ibexx: check this: it says the tests pass, but none ran after its last change."
        ),
        "{said}"
    );

    // a run that says nothing of the kind is told nothing
    let (_guard, ws, script) = project();
    let run = ibexx(
        &ws,
        &[
            "run",
            "fix the sign",
            "--script",
            script.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    assert!(
        !text(&run.stderr).contains("check this"),
        "{}",
        text(&run.stderr)
    );
}

#[test]
fn with_recheck_the_last_test_command_is_run_again_after_a_change_and_the_agent_is_told() {
    let run = |recheck: bool| -> (String, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let ws = root.join("ws");
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join("value.txt"), "1\n").unwrap();
        // the project's check: passes once the value is 2
        fs::write(ws.join("runtests.sh"), "grep -q 2 value.txt\n").unwrap();
        let script = root.join("script.json");
        fs::write(
            &script,
            r#"[
              {"tool_calls": [{"name": "shell", "args": {"command": "sh runtests.sh"}}]},
              {"tool_calls": [{"name": "edit_file", "args": {"path": "value.txt", "old": "1", "new": "2"}}]},
              {"text": "Set the value to 2. All tests pass."}
            ]"#,
        )
        .unwrap();
        let mut args = vec![
            "run",
            "make the check pass",
            "--script",
            script.to_str().unwrap(),
            "--allow",
            "read,write,irreversible",
        ];
        if recheck {
            args.push("--recheck");
        }
        let out = ibexx(&ws, &args);
        assert!(out.status.success(), "{}", text(&out.stderr));
        // what the model was sent: the conversation as it was kept
        let mut kept = String::new();
        let mut dirs = vec![data(&ws)];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.file_name().is_some_and(|name| name == "messages.json") {
                    kept.push_str(&fs::read_to_string(&path).unwrap());
                }
            }
        }
        (text(&out.stderr), text(&ibexx(&ws, &["log"]).stdout), kept)
    };

    // asked for: the check the agent ran is run again after its change, and
    // how it ended is under the change the agent reads
    let (said, log, kept) = run(true);
    assert!(log.contains("recheck   passed"), "{log}");
    assert!(
        kept.contains("your last check was run again after this change. `sh runtests.sh` passed"),
        "{kept}"
    );
    // so "all tests pass" has a test run behind it
    assert!(!said.contains("check this"), "{said}");

    // not asked for: nothing is run again, and the claim has nothing behind it
    let (said, log, kept) = run(false);
    assert!(!log.contains("recheck"), "{log}");
    assert!(!kept.contains("was run again"), "{kept}");
    assert!(
        said.contains("check this: it says the tests pass, but none ran after its last change."),
        "{said}"
    );
}

#[test]
fn in_a_folder_with_no_session_yet_log_diff_and_undo_say_so_plainly() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap();
    for command in ["log", "diff", "undo"] {
        let out = ibexx(&ws, &[command]);
        let said = text(&out.stderr);
        assert!(!out.status.success(), "{command}: {said}");
        assert!(
            said.contains("no sessions yet in this folder"),
            "{command}: {said}"
        );
        // not what the system said of a missing folder, nor where it would be
        assert!(!said.contains("os error"), "{command}: {said}");
        assert!(!said.contains("store"), "{command}: {said}");
    }
}
