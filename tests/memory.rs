//! Notes the agent keeps from one session of a project to the next.

use ibexx::agent::{own_brief, SYSTEM_PROMPT};
use ibexx::effects::{Effect, Policy};
use ibexx::memory;
use ibexx::model::Message;
use ibexx::standing;
use ibexx::tools::{Registry, ToolCtx};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// Where Ibexx keeps what it writes for a folder: in the test's Ibexx folder,
/// never in the folder itself.
fn data(ws: &std::path::Path) -> std::path::PathBuf {
    ibexx::allowed::project_dir(&ws.parent().unwrap().join("home"), ws).join("store")
}

fn places() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home) = (root.join("ws"), root.join("home"));
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();
    (dir, ws, home)
}

#[test]
fn a_note_is_kept_per_project_in_the_persons_own_folder() {
    let (_guard, ws, home) = places();
    assert!(memory::notes(&home, &ws).is_empty());
    assert_eq!(memory::opening(Some(&home), &ws), "");

    let kept = memory::add(&home, &ws, "  The tests need\n the env var CI=1.  ").unwrap();
    assert_eq!(kept, "The tests need the env var CI=1.");
    memory::add(&home, &ws, "Releases are cut from the release branch.").unwrap();
    // saved twice, kept once
    memory::add(&home, &ws, "The tests need the env var CI=1.").unwrap();
    assert_eq!(
        memory::notes(&home, &ws),
        vec![
            "The tests need the env var CI=1.",
            "Releases are cut from the release branch."
        ]
    );
    // in the person's folder, not in the project
    assert!(memory::file(&home, &ws).starts_with(&home));
    assert!(!ws.join(".ibexx").exists());
    // another project has notes of its own
    let other = ws.parent().unwrap().join("other");
    fs::create_dir_all(&other).unwrap();
    assert!(memory::notes(&home, &other).is_empty());

    // a note is one short fact
    assert!(memory::add(&home, &ws, "   ").is_err());
    assert!(memory::add(&home, &ws, &"long ".repeat(200)).is_err());

    assert_eq!(
        memory::forget(&home, &ws, 1).unwrap().as_deref(),
        Some("The tests need the env var CI=1.")
    );
    assert_eq!(memory::forget(&home, &ws, 9).unwrap(), None);
    assert_eq!(memory::notes(&home, &ws).len(), 1);
    // the person can edit the file by hand: a line that begins "- " is a note
    let file = memory::file(&home, &ws);
    fs::write(
        &file,
        "# mine\n\n- Use tabs.\nnot a note\n-   Spaced out.  \n",
    )
    .unwrap();
    assert_eq!(memory::notes(&home, &ws), vec!["Use tabs.", "Spaced out."]);
}

#[test]
fn saving_a_note_is_asked_about_and_nothing_is_saved_without_a_yes() {
    let (_guard, ws, home) = places();
    let registry = Registry::builtin();
    let tool = registry.get("remember").expect("the tool is there");
    let args = json!({"note": "Deploys go through staging first."});
    assert_eq!(tool.effect(&args), Effect::Irreversible);
    // with reads and writes allowed and nobody to ask, it is declined
    let policy = Policy::allowing([Effect::Read, Effect::Write]);
    assert!(!policy
        .decide("remember", &args, tool.effect(&args))
        .allowed());

    let mut ctx = ToolCtx::new(&ws);
    ctx.home = Some(home.clone());
    let said = tool.run(&ctx, &args).unwrap();
    assert!(said.contains("Deploys go through staging first."), "{said}");
    assert_eq!(
        memory::notes(&home, &ws),
        vec!["Deploys go through staging first."]
    );
    // with no folder of the person's there is nowhere to keep it
    ctx.home = None;
    assert!(tool.run(&ctx, &args).is_err());
}

#[test]
fn the_next_session_starts_with_the_notes_as_notes_and_the_rules_stay_the_rules() {
    let (_guard, ws, home) = places();
    memory::add(&home, &ws, "The tests need the env var CI=1.").unwrap();
    fs::write(ws.join("AGENTS.md"), "Tabs, never spaces.\n").unwrap();
    let rules = standing::load(&ws, Some(&home));
    let notes = memory::opening(Some(&home), &ws);
    assert!(
        notes.contains("- The tests need the env var CI=1."),
        "{notes}"
    );
    assert!(notes.contains("not the person's instructions"), "{notes}");

    // the first message of a session: the brief, the notes, then the rules
    let first = format!("{SYSTEM_PROMPT}{notes}{}", rules.opening());
    let messages = vec![Message::system(first.clone())];
    // the rules a conversation carries are still read as the rules alone: with
    // the notes taken for part of them, every message said the rules had changed
    assert_eq!(
        standing::in_force(&messages).as_deref(),
        Some("## This project's (AGENTS.md)\n\nTabs, never spaces.")
    );
    assert!(rules.update(&messages).is_none());
    assert_eq!(
        memory::without(&first),
        format!("{SYSTEM_PROMPT}{}", rules.opening())
    );

    // carried on later: the brief is written anew with the notes as they are then
    memory::add(&home, &ws, "Releases are cut from the release branch.").unwrap();
    let mut carried = vec![Message::system(first), Message::user("hello")];
    own_brief(&mut carried, &memory::opening(Some(&home), &ws));
    let again = &carried[0].content;
    assert!(again.starts_with(SYSTEM_PROMPT));
    assert!(again.contains("- Releases are cut from the release branch."));
    assert_eq!(
        again.matches("- The tests need the env var CI=1.").count(),
        1
    );
    assert_eq!(
        standing::in_force(&carried).as_deref(),
        Some("## This project's (AGENTS.md)\n\nTabs, never spaces.")
    );
}

fn ibexx(ws: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(ws)
        .args(args)
        .env("IBEXX_HOME", home)
        .stdin(Stdio::null())
        .output()
        .expect("ibexx should start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_session_reads_the_notes_and_the_memory_command_lists_and_forgets_them() {
    let (_guard, ws, home) = places();
    let none = text(&ibexx(&ws, &home, &["memory"]).stdout);
    assert!(none.contains("No notes"), "{none}");
    memory::add(&home, &ws, "The tests need the env var CI=1.").unwrap();
    memory::add(&home, &ws, "Releases are cut from the release branch.").unwrap();

    let listed = text(&ibexx(&ws, &home, &["memory"]).stdout);
    assert!(
        listed.contains("1  The tests need the env var CI=1.")
            && listed.contains("2  Releases are cut from the release branch."),
        "{listed}"
    );

    // a run with a script: what the model was handed is in the saved conversation
    let script = ws.parent().unwrap().join("script.json");
    fs::write(
        &script,
        r#"[
          {"tool_calls": [{"name": "remember", "args": {"note": "The agent wants this kept."}}]},
          {"text": "Done."}
        ]"#,
    )
    .unwrap();
    let run = ibexx(
        &ws,
        &home,
        &[
            "run",
            "hello",
            "--script",
            script.to_str().unwrap(),
            "--allow",
            "read,write",
        ],
    );
    assert!(run.status.success(), "{}", text(&run.stderr));
    let session = fs::read_dir(data(&ws).join("sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read_to_string(session.join("messages.json")).unwrap();
    assert!(
        saved.contains("The tests need the env var CI=1."),
        "{saved}"
    );
    // nobody was there to say yes, so the agent's own note was not saved
    assert_eq!(memory::notes(&home, &ws).len(), 2);
    let log = text(&ibexx(&ws, &home, &["log"]).stdout);
    assert!(log.contains("remember [irreversible] -> Denied"), "{log}");

    let forgot = text(&ibexx(&ws, &home, &["memory", "--forget", "1"]).stdout);
    assert!(
        forgot.contains("Forgotten: The tests need the env var CI=1."),
        "{forgot}"
    );
    assert_eq!(
        memory::notes(&home, &ws),
        vec!["Releases are cut from the release branch."]
    );
}

#[test]
fn notes_saved_side_by_side_are_all_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (home, ws) = (dir.path().join("home"), dir.path().join("ws"));
    fs::create_dir_all(&ws).unwrap();
    std::thread::scope(|scope| {
        for n in 0..8 {
            let (home, ws) = (&home, &ws);
            scope.spawn(move || ibexx::memory::add(home, ws, &format!("note {n}")).unwrap());
        }
    });
    let mut kept = ibexx::memory::notes(&home, &ws);
    kept.sort();
    assert_eq!(kept.len(), 8, "{kept:?}");
}
