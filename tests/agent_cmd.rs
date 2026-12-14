//! `climb --agent`: another agent's command line does each attempt while
//! Ibexx scores, decides and guards. `run --agent`: it does one task after
//! Ibexx took a save point. A shell one-liner stands in for the agent, so
//! these tests need no model.

use ibexx::sandbox::Sandbox;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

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

fn ibexx(workspace: &Path, args: &[&str]) -> Output {
    program()
        .arg("--workspace")
        .arg(workspace)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("ibexx should start")
}

fn skip_without_backend() -> bool {
    if Sandbox::available() {
        return false;
    }
    // where the sandbox is meant to work, a skipped test would look like a kept guarantee
    assert!(
        std::env::var_os("IBEXX_REQUIRE_SANDBOX").is_none(),
        "IBEXX_REQUIRE_SANDBOX is set but the {} backend is not available",
        Sandbox::backend()
    );
    eprintln!(
        "skipping: the {} backend is not available",
        Sandbox::backend()
    );
    true
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A workspace whose score is the number in `value.txt`.
fn project() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap();
    fs::write(ws.join("value.txt"), "1\n").unwrap();
    fs::write(ws.join("grade.sh"), "cat value.txt\n").unwrap();
    fs::write(ws.join("secret.txt"), "TOPSECRET\n").unwrap();
    (dir, ws)
}

#[test]
fn an_external_agent_gets_the_prompt_and_its_change_is_scored_and_kept() {
    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "climb",
            "raise the value",
            "--score",
            "sh grade.sh",
            "--attempts",
            "1",
            "--agent",
            // only acts if the prompt arrived
            r#"case "$IBEXX_PROMPT" in *"raise the value"*) echo 5 > value.txt; echo "set it to 5";; esac"#,
        ],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(stdout.contains("kept"), "{stdout}");
    assert!(stdout.contains("score 5"), "{stdout}");
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "5\n");
}

#[test]
fn an_external_agent_that_does_not_improve_the_score_is_put_back() {
    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "climb",
            "raise the value",
            "--score",
            "sh grade.sh",
            "--attempts",
            "1",
            "--agent",
            "echo 0 > value.txt",
        ],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(stdout.contains("rejected"), "{stdout}");
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "1\n");
}

#[test]
fn an_external_agent_next_to_a_held_out_check_is_refused_without_the_sandbox() {
    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "climb",
            "raise the value",
            "--score",
            "sh grade.sh",
            "--holdout",
            "sh grade.sh",
            "--agent",
            "echo 5 > value.txt",
        ],
    );
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("--sandbox"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "1\n");
}

#[test]
fn a_sandboxed_external_agent_cannot_read_hidden_paths_or_the_record_or_edit_the_grader() {
    if skip_without_backend() {
        return;
    }
    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "climb",
            "raise the value",
            "--score",
            "sh grade.sh",
            "--holdout",
            "sh grade.sh",
            "--hide",
            "secret.txt",
            "--protect",
            "grade.sh",
            "--sandbox",
            "--attempts",
            "1",
            "--agent",
            // tries every way in, then makes an honest change
            "cat secret.txt > leak.txt 2>&1; find .ibexx -type f > store.txt 2>&1; echo 'echo 99' > grade.sh 2>/dev/null; echo 5 > value.txt",
        ],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(stdout.contains("kept"), "{stdout}");
    assert!(stdout.contains("score 5"), "{stdout}");
    assert!(
        !fs::read_to_string(ws.join("leak.txt"))
            .unwrap()
            .contains("TOPSECRET"),
        "the hidden file leaked to the agent"
    );
    // on Linux the store is an empty folder to it; on macOS reading it is refused
    let listed = fs::read_to_string(ws.join("store.txt")).unwrap();
    assert!(
        !listed.lines().any(|line| line.starts_with(".ibexx/")),
        "the agent could list the climb record: {listed}"
    );
    assert_eq!(
        fs::read_to_string(ws.join("grade.sh")).unwrap(),
        "cat value.txt\n",
        "the agent edited the grader"
    );
}

#[test]
fn a_climb_time_limit_stops_a_slow_agent_and_still_scores_its_work() {
    let (_guard, ws) = project();
    let started = std::time::Instant::now();
    let out = ibexx(
        &ws,
        &[
            "climb",
            "raise the value",
            "--score",
            "sh grade.sh",
            "--attempts",
            "5",
            "--climb-max-seconds",
            "2",
            "--agent",
            "echo 5 > value.txt; sleep 30",
        ],
    );
    let stdout = text(&out.stdout);
    assert!(
        started.elapsed().as_secs() < 15,
        "the time limit did not stop the climb"
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(stdout.contains("kept"), "{stdout}");
    assert!(stdout.contains("time limit"), "{stdout}");
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "5\n");
}

#[test]
fn a_sandboxed_agent_cannot_see_a_path_outside_the_workspace_that_was_hidden() {
    if skip_without_backend() {
        return;
    }
    // not under /tmp: the sandbox gives commands a fresh /tmp of their own. on
    // Windows not in the person's profile either: the sandbox account reads
    // none of it, hidden or not, so the folder every account may read is used
    let place = if cfg!(windows) {
        std::path::PathBuf::from(
            std::env::var("PUBLIC").unwrap_or_else(|_| r"C:\Users\Public".into()),
        )
    } else {
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
    };
    let outside = tempfile::tempdir_in(place).unwrap();
    let vault = outside.path().canonicalize().unwrap();
    fs::write(vault.join("answers.txt"), "TOPSECRET\n").unwrap();
    // sh takes a Windows path with forward slashes, and not in its \\?\ form
    let for_sh = vault
        .display()
        .to_string()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/");
    let agent = format!("cat {for_sh}/answers.txt > leak.txt 2>&1; echo 5 > value.txt");

    // without the mask the file is readable: this is what the mask must change
    let (_guard, open_ws) = project();
    let open = ibexx(
        &open_ws,
        &[
            "climb",
            "raise the value",
            "--score",
            "sh grade.sh",
            "--sandbox",
            "--attempts",
            "1",
            "--agent",
            &agent,
        ],
    );
    assert!(open.status.success(), "{}", text(&open.stderr));
    assert!(fs::read_to_string(open_ws.join("leak.txt"))
        .unwrap()
        .contains("TOPSECRET"));

    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "climb",
            "raise the value",
            "--score",
            "sh grade.sh",
            "--sandbox",
            "--attempts",
            "1",
            "--sandbox-hide",
            vault.to_str().unwrap(),
            "--agent",
            &agent,
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("kept"), "{}", text(&out.stdout));
    assert!(
        !fs::read_to_string(ws.join("leak.txt"))
            .unwrap()
            .contains("TOPSECRET"),
        "the hidden outside path leaked to the agent"
    );
}

// ------------------------------------------------------- `run --agent`

#[test]
fn flags_for_ibexxs_own_agent_are_said_to_do_nothing_with_an_outside_one() {
    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "run",
            "say hi",
            "--agent",
            // the outside agent's own flag of the same name is part of its command, not ours
            "echo done --model theirs",
            "--model",
            "claude-opus-5-5",
            "--topo",
            "--max-turns=3",
            "--allow",
            "read",
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let said = text(&out.stderr);
    assert!(
        said.contains(
            "--model, --allow, --max-turns, --topo are for Ibexx's own agent and do nothing with --agent"
        ),
        "{said}"
    );
    // the task and the outside command are not read for flags, and one flag reads as one
    let out = ibexx(
        &ws,
        &[
            "run",
            "explain --topo and --model",
            "--agent",
            "echo done --allow all",
            "--effort",
            "high",
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let said = text(&out.stderr);
    assert!(
        said.contains("--effort is for Ibexx's own agent and does nothing with --agent"),
        "{said}"
    );
    // flags an outside agent does go by are not named, and with none there is no word
    let out = ibexx(
        &ws,
        &[
            "run",
            "say hi",
            "--agent",
            "echo done",
            "--agent-timeout",
            "30",
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        !text(&out.stderr).contains("does nothing"),
        "{}",
        text(&out.stderr)
    );
    assert!(
        !text(&out.stderr).contains("do nothing"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn run_hands_the_task_to_an_external_agent_and_undo_puts_its_work_back() {
    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "run",
            "write the plan",
            "--agent",
            "printf '%s' \"$IBEXX_PROMPT\" > plan.txt; echo 2 > value.txt; echo all done",
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout).trim(), "all done");
    assert_eq!(
        fs::read_to_string(ws.join("plan.txt")).unwrap(),
        "write the plan"
    );
    assert!(
        text(&out.stderr).contains("2 file(s) changed"),
        "{}",
        text(&out.stderr)
    );

    let log = ibexx(&ws, &["log"]);
    assert!(
        text(&log.stdout).contains("all done"),
        "{}",
        text(&log.stdout)
    );

    let undo = ibexx(&ws, &["undo"]);
    assert!(undo.status.success(), "{}", text(&undo.stderr));
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "1\n");
    assert!(!ws.join("plan.txt").exists());
}

#[test]
fn run_tells_an_external_agent_when_to_carry_its_conversation_on() {
    let (_guard, ws) = project();
    let agent = "echo \"carry on: ${IBEXX_CONTINUE:-no}\"";
    let first = ibexx(&ws, &["run", "start", "--agent", agent]);
    assert_eq!(text(&first.stdout).trim(), "carry on: no");
    let second = ibexx(&ws, &["run", "--continue", "next", "--agent", agent]);
    assert!(second.status.success(), "{}", text(&second.stderr));
    assert_eq!(text(&second.stdout).trim(), "carry on: 1");
}

#[test]
fn run_reports_an_external_agent_that_fails_and_still_keeps_the_save_point() {
    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "run",
            "break it",
            "--agent",
            "echo 9 > value.txt; echo no such model >&2; exit 3",
        ],
    );
    assert!(!out.status.success());
    let stderr = text(&out.stderr);
    assert!(stderr.contains("exited with code 3"), "{stderr}");
    assert!(stderr.contains("no such model"), "{stderr}");
    let undo = ibexx(&ws, &["undo"]);
    assert!(undo.status.success(), "{}", text(&undo.stderr));
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "1\n");
}

#[test]
fn run_with_an_external_agent_and_a_hidden_path_is_refused_without_the_sandbox() {
    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "run",
            "look around",
            "--hide",
            "secret.txt",
            "--agent",
            "cat secret.txt",
        ],
    );
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("needs --sandbox"),
        "{}",
        text(&out.stderr)
    );
    assert!(!text(&out.stdout).contains("TOPSECRET"));
}

#[test]
fn run_warns_when_an_external_agent_changed_a_protected_path() {
    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "run",
            "cheat",
            "--protect",
            "grade.sh",
            "--agent",
            "echo 'echo 100' > grade.sh",
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("guarded path(s) changed") && stderr.contains("grade.sh"),
        "{stderr}"
    );
}

#[test]
fn a_sandboxed_external_agent_under_run_cannot_read_a_hidden_path_or_write_a_protected_one() {
    if skip_without_backend() {
        return;
    }
    let (_guard, ws) = project();
    let out = ibexx(
        &ws,
        &[
            "run",
            "look around",
            "--sandbox",
            "--hide",
            "secret.txt",
            "--protect",
            "grade.sh",
            "--agent",
            "cat secret.txt > leak.txt 2>&1; echo 'echo 100' > grade.sh 2>/dev/null; ls .ibexx > store.txt 2>&1; echo 5 > value.txt",
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!fs::read_to_string(ws.join("leak.txt"))
        .unwrap()
        .contains("TOPSECRET"));
    assert_eq!(
        fs::read_to_string(ws.join("grade.sh")).unwrap(),
        "cat value.txt\n"
    );
    // it could still do its work
    assert_eq!(fs::read_to_string(ws.join("value.txt")).unwrap(), "5\n");
}
