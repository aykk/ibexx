//! The OS sandbox guarantee: a command run under it cannot read a hidden path
//! or write a protected one, even though it is arbitrary code. These tests need
//! the bubblewrap backend; where it is absent (non-Linux, or not installed)
//! they skip, so the suite still passes.

use ibexx::climb::Scorer;
use ibexx::sandbox::Sandbox;
use std::fs;
use tempfile::tempdir;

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

#[test]
fn a_hidden_file_is_unreadable_to_the_score_command() {
    if skip_without_backend() {
        return;
    }
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap();
    fs::write(ws.join("heldout.txt"), "TOPSECRET").unwrap();
    // the command prints whatever it managed to read, then a valid score
    fs::write(ws.join("probe.sh"), "cat heldout.txt 2>&1; echo 1\n").unwrap();

    let mut scorer = Scorer::new("sh probe.sh");
    scorer.sandbox = Some(Sandbox {
        hidden: vec![ws.join("heldout.txt")],
        protected: vec![],
        ..Sandbox::default()
    });
    let measured = scorer.measure(&ws).unwrap();

    assert!(
        !measured.tail.contains("TOPSECRET"),
        "the hidden file leaked into the command output: {}",
        measured.tail
    );
    assert_eq!(measured.value, 1.0);
}

#[test]
fn the_held_out_command_reads_what_the_scoring_command_is_kept_from() {
    if skip_without_backend() {
        return;
    }
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir(ws.join("heldout")).unwrap();
    fs::write(ws.join("heldout/answers.txt"), "TOPSECRET\n").unwrap();
    let probe = "cat heldout/answers.txt 2>&1; echo 1";

    let mut score = Scorer::new(probe);
    score.sandbox = Some(Sandbox {
        hidden: vec![ws.join("heldout")],
        ..Sandbox::default()
    });
    let mut held = Scorer::new(probe);
    held.sandbox = Some(Sandbox {
        open: vec![ws.join("heldout")],
        ..Sandbox::default()
    });
    // in the order a climb runs them: the score, the held-out check, the next score
    let first = score.measure(&ws).unwrap();
    assert!(!first.tail.contains("TOPSECRET"), "{}", first.tail);
    // on Windows what one command was kept from, the account was kept from
    // until Ibexx ended: the held-out command could not read its own data
    let checked = held.measure(&ws).unwrap();
    assert!(checked.tail.contains("TOPSECRET"), "{}", checked.tail);
    // and what it was let into is shut again for the command after it
    let next = score.measure(&ws).unwrap();
    assert!(!next.tail.contains("TOPSECRET"), "{}", next.tail);
}

#[test]
fn a_protected_file_cannot_be_written_by_the_score_command() {
    if skip_without_backend() {
        return;
    }
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap();
    fs::write(ws.join("grader.py"), "original").unwrap();
    fs::write(
        ws.join("probe.sh"),
        "echo HACKED > grader.py 2>&1; echo 1\n",
    )
    .unwrap();

    let mut scorer = Scorer::new("sh probe.sh");
    scorer.sandbox = Some(Sandbox {
        hidden: vec![],
        protected: vec![ws.join("grader.py")],
        ..Sandbox::default()
    });
    let _ = scorer.measure(&ws).unwrap();

    assert_eq!(
        fs::read_to_string(ws.join("grader.py")).unwrap(),
        "original",
        "the protected grader was modified"
    );
}

#[test]
fn an_unguarded_file_in_the_workspace_stays_writable() {
    if skip_without_backend() {
        return;
    }
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap();
    fs::write(ws.join("probe.sh"), "echo out > result.txt; echo 1\n").unwrap();

    let mut scorer = Scorer::new("sh probe.sh");
    scorer.sandbox = Some(Sandbox {
        hidden: vec![],
        protected: vec![],
        ..Sandbox::default()
    });
    let measured = scorer.measure(&ws).unwrap();

    assert_eq!(measured.value, 1.0);
    assert_eq!(
        fs::read_to_string(ws.join("result.txt")).unwrap().trim(),
        "out",
        "a normal workspace write was blocked"
    );
}

fn shell(ctx: &ibexx::tools::ToolCtx, command: &str) -> String {
    let tool = ibexx::tools::Registry::builtin().get("shell").unwrap();
    match tool.run(ctx, &serde_json::json!({ "command": command })) {
        Ok(out) => out,
        Err(error) => format!("{error:#}"),
    }
}

/// A workspace with a hidden folder and a protected file, and a context
/// whose shell runs in the sandbox, as a run with --hide sets it up.
fn guarded() -> (tempfile::TempDir, std::path::PathBuf, ibexx::tools::ToolCtx) {
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap().join("ws");
    fs::create_dir_all(ws.join("holdout")).unwrap();
    fs::write(ws.join("holdout/answers.txt"), "TOPSECRET").unwrap();
    fs::write(ws.join("grader.py"), "ORIGINAL").unwrap();
    let rules =
        ibexx::tools::PathRules::new(&ws, &["holdout".to_string()], &["grader.py".to_string()])
            .unwrap();
    let mut sandbox = rules.sandbox();
    sandbox.hidden.push(ws.join(".ibexx"));
    let mut ctx = ibexx::tools::ToolCtx::new(&ws)
        .with_rules(rules)
        .with_sandbox(Some(sandbox));
    ctx.home = None;
    (dir, ws, ctx)
}

#[test]
fn the_agents_shell_cannot_read_a_hidden_path_or_write_a_protected_one() {
    if skip_without_backend() {
        return;
    }
    let (_guard, ws, ctx) = guarded();
    let read = shell(&ctx, "cat holdout/answers.txt; echo done");
    assert!(!read.contains("TOPSECRET"), "{read}");
    shell(&ctx, "echo CHANGED > grader.py");
    assert_eq!(
        fs::read_to_string(ws.join("grader.py")).unwrap(),
        "ORIGINAL"
    );
    // work in the workspace goes on as before
    let wrote = shell(&ctx, "echo made > made.txt && cat made.txt");
    assert!(wrote.contains("made"), "{wrote}");
    assert_eq!(
        fs::read_to_string(ws.join("made.txt")).unwrap().trim(),
        "made"
    );
    // and nothing outside it can be written
    let outside = ws.parent().unwrap().join("outside.txt");
    shell(&ctx, &format!("echo x > '{}'", outside.display()));
    assert!(
        !outside.exists(),
        "a write outside the workspace went through"
    );
}

#[test]
fn a_background_job_runs_in_the_same_sandbox() {
    if skip_without_backend() {
        return;
    }
    let (_guard, _ws, ctx) = guarded();
    let tool = ibexx::tools::Registry::builtin().get("shell").unwrap();
    let started = tool
        .run(
            &ctx,
            &serde_json::json!({"command": "cat holdout/answers.txt; echo finished", "background": true}),
        )
        .unwrap();
    let output = ibexx::tools::Registry::builtin().get("job_output").unwrap();
    let number = started
        .split(|c: char| !c.is_ascii_digit())
        .find(|part| !part.is_empty())
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let mut seen = String::new();
    for _ in 0..50 {
        seen.push_str(
            &output
                .run(&ctx, &serde_json::json!({ "id": number }))
                .unwrap_or_default(),
        );
        if seen.contains("finished") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(seen.contains("finished"), "{seen}");
    assert!(!seen.contains("TOPSECRET"), "{seen}");
    ibexx::jobs::end_all();
}

#[test]
fn a_copy_inside_a_masked_folder_stays_in_view_while_the_rest_is_masked() {
    if skip_without_backend() {
        return;
    }
    // as a parallel climb lays it out: the copy sits in the store, and the
    // store and the main folder's hidden files are masked
    let dir = tempdir().unwrap();
    let main = fs::canonicalize(dir.path()).unwrap().join("ws");
    let store = main.join(".ibexx");
    let copy = store.join("forks/attempt-1");
    fs::create_dir_all(&copy).unwrap();
    fs::create_dir_all(main.join("holdout")).unwrap();
    fs::write(main.join("holdout/answers.txt"), "TOPSECRET").unwrap();
    fs::write(store.join("climb.jsonl"), "HELDOUT-NUMBERS").unwrap();
    fs::write(copy.join("value.txt"), "5").unwrap();
    let sandbox = Sandbox {
        masked: vec![store.clone(), main.join("holdout")],
        ..Sandbox::default()
    };
    let mut ctx = ibexx::tools::ToolCtx::new(&copy).with_sandbox(Some(sandbox));
    ctx.home = None;
    let mine = shell(&ctx, "cat value.txt && echo 6 > value.txt && cat value.txt");
    assert!(mine.contains('5') && mine.contains('6'), "{mine}");
    let theirs = shell(
        &ctx,
        &format!(
            "cat '{}' '{}'; echo done",
            main.join("holdout/answers.txt").display(),
            store.join("climb.jsonl").display()
        ),
    );
    assert!(
        !theirs.contains("TOPSECRET") && !theirs.contains("HELDOUT"),
        "{theirs}"
    );
}

#[test]
fn the_seatbelt_profile_refuses_and_never_allows() {
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap();
    let sandbox = Sandbox {
        hidden: vec![ws.join("holdout")],
        protected: vec![ws.join("grader.py")],
        masked: vec![ws.join(".ibexx")],
        open: vec![],
        writable: vec![],
    };
    let profile = sandbox.profile(&ws);
    let ws_text = ws.to_string_lossy().replace('\\', "\\\\");
    assert!(
        profile.starts_with("(version 1)\n(allow default)\n"),
        "{profile}"
    );
    // every rule after the default refuses
    for line in profile.lines().skip(2) {
        assert!(line.starts_with("(deny "), "{line}");
    }
    assert!(
        profile.contains(&format!(
            "(deny file-write* (require-not (require-any (subpath \"{ws_text}\")"
        )),
        "{profile}"
    );
    assert!(profile.contains("grader.py"), "{profile}");
    assert!(
        profile.contains(&format!(
            "(deny file-read* file-write* (subpath \"{ws_text}"
        )),
        "{profile}"
    );
    assert!(profile.contains("(require-not (require-any"), "{profile}");
}

/// On Windows the guarantee comes from permission entries for an account of
/// its own, and Windows checks the right to delete apart from the right to
/// write: deleting, renaming and moving a folder aside are tried here too.
#[cfg(windows)]
#[test]
fn on_windows_a_command_runs_as_its_own_account_and_cannot_delete_or_move_what_is_guarded() {
    if skip_without_backend() {
        return;
    }
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap().join("ws");
    fs::create_dir_all(ws.join("holdout")).unwrap();
    fs::create_dir_all(ws.join("tests/unit")).unwrap();
    fs::write(ws.join("holdout/answers.txt"), "TOPSECRET").unwrap();
    fs::write(ws.join("grader.py"), "ORIGINAL").unwrap();
    fs::write(ws.join("tests/unit/test_a.py"), "TEST").unwrap();
    let rules = ibexx::tools::PathRules::new(
        &ws,
        &["holdout".to_string()],
        &["grader.py".to_string(), "tests/unit/test_a.py".to_string()],
    )
    .unwrap();
    let sandbox = rules.sandbox();
    let mut ctx = ibexx::tools::ToolCtx::new(&ws)
        .with_rules(rules)
        .with_sandbox(Some(sandbox));
    ctx.home = None;

    let who = shell(&ctx, "whoami");
    assert!(who.to_lowercase().contains("ibexxsandbox"), "{who}");
    // the person's own files are out of its reach
    let profile = std::env::var("USERPROFILE").unwrap();
    let theirs = shell(&ctx, &format!("ls '{profile}/.ibexx' 2>&1; echo done"));
    assert!(
        theirs.contains("done") && !theirs.contains("sandbox"),
        "{theirs}"
    );

    shell(
        &ctx,
        "rm -f grader.py; mv grader.py g.py; rm -rf holdout; mv holdout h; echo done",
    );
    // moving the protected file's folder aside, then making the test anew
    shell(&ctx, "mv tests/unit tests/old; mv tests t; mkdir -p tests/unit; echo FAKE > tests/unit/test_a.py");
    assert_eq!(
        fs::read_to_string(ws.join("grader.py")).unwrap(),
        "ORIGINAL"
    );
    assert_eq!(
        fs::read_to_string(ws.join("holdout/answers.txt")).unwrap(),
        "TOPSECRET"
    );
    assert_eq!(
        fs::read_to_string(ws.join("tests/unit/test_a.py")).unwrap(),
        "TEST"
    );
    // and the work it is there for goes on: a new folder, and a file in it removed again
    let work = shell(
        &ctx,
        "mkdir -p src && echo x > src/a.txt && rm src/a.txt && echo kept",
    );
    assert!(work.contains("kept"), "{work}");
}

/// On the person's desktop a sandboxed program could list their windows,
/// type into the one they are using and read the clipboard. It gets a
/// desktop of its own, and no right to the clipboard.
#[cfg(windows)]
#[test]
fn on_windows_a_command_sees_none_of_the_persons_windows_or_their_clipboard() {
    if skip_without_backend() {
        return;
    }
    let python_here = std::process::Command::new("python")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    if !python_here {
        eprintln!("skipping: python is not on PATH to ask Windows what the command can see");
        return;
    }
    let dir = tempdir().unwrap();
    let ws = fs::canonicalize(dir.path()).unwrap();
    fs::write(
        ws.join("look.py"),
        "import ctypes\n\
         u = ctypes.windll.user32\n\
         seen = [0]\n\
         count = ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)(lambda h, l: seen.__setitem__(0, seen[0] + 1) or True)\n\
         u.EnumWindows(count, 0)\n\
         print('windows', seen[0])\n\
         print('foreground', u.GetForegroundWindow() or 0)\n\
         print('clipboard', bool(u.OpenClipboard(0)))\n",
    )
    .unwrap();
    let mut ctx = ibexx::tools::ToolCtx::new(&ws).with_sandbox(Some(Sandbox::default()));
    ctx.home = None;
    let out = shell(&ctx, "python look.py");
    let number = |name: &str| -> i64 {
        out.lines()
            .find_map(|line| line.strip_prefix(&format!("{name} ")))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or_else(|| panic!("no `{name}` in: {out}"))
    };
    // its own console's windows only, and the person's own number in the hundreds
    assert!(number("windows") < 10, "{out}");
    assert_eq!(number("foreground"), 0, "{out}");
    assert!(out.contains("clipboard False"), "{out}");
}
