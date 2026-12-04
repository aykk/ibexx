//! `climb --agent`: another agent's command line does each attempt while
//! Ibexx scores, decides and guards. A shell one-liner stands in for the
//! agent, so these tests need no model.

use ibexx::sandbox::Sandbox;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

fn ibexx(workspace: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ibexx"))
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
    assert_eq!(
        fs::read_to_string(ws.join("store.txt")).unwrap().trim(),
        "",
        "the agent could list the climb record"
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
    // not under /tmp: the sandbox gives commands a fresh /tmp of their own
    let outside = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let vault = outside.path().canonicalize().unwrap();
    fs::write(vault.join("answers.txt"), "TOPSECRET\n").unwrap();
    let agent = format!(
        "cat {}/answers.txt > leak.txt 2>&1; echo 5 > value.txt",
        vault.display()
    );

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
