//! The person's hooks: commands from the settings file at fixed points of the
//! work, in Claude Code's shape.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// Where Ibexx keeps what it writes for a folder: in the test's Ibexx folder,
/// never in the folder itself.
fn data(ws: &std::path::Path) -> std::path::PathBuf {
    ibexx::allowed::project_dir(&ws.parent().unwrap().join("home"), ws).join("store")
}

struct Place {
    _dir: TempDir,
    ws: PathBuf,
    home: PathBuf,
    root: PathBuf,
}

fn place(hooks: Value) -> Place {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home) = (root.join("ws"), root.join("home"));
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join("settings.json"),
        json!({ "hooks": hooks }).to_string(),
    )
    .unwrap();
    Place {
        _dir: dir,
        ws,
        home,
        root,
    }
}

fn run(p: &Place, task: &str, script: Value, more: &[&str]) -> Output {
    let file = p.root.join("script.json");
    fs::write(&file, script.to_string()).unwrap();
    Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(&p.ws)
        .args(["run", task, "--script"])
        .arg(&file)
        .args(more)
        .env("IBEXX_HOME", &p.home)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// What the model was sent, as the session kept it.
fn conversation(ws: &Path) -> String {
    let sessions = data(ws).join("sessions");
    let dir = fs::read_dir(&sessions)
        .unwrap()
        .map(|d| d.unwrap().path())
        .max()
        .unwrap();
    fs::read_to_string(dir.join("messages.json")).unwrap()
}

/// one hook command for an event, with a matcher
fn on(matcher: &str, command: &str) -> Value {
    json!([{ "matcher": matcher, "hooks": [{ "type": "command", "command": command }] }])
}

#[test]
fn a_pre_tool_hook_written_for_claude_codes_bash_stops_the_shell_and_the_model_hears_why() {
    let p = place(json!({
        "PreToolUse": on("Bash", "cat > /dev/null; echo 'no deleting here' >&2; exit 2")
    }));
    let out = run(
        &p,
        "clean up",
        json!([
            {"tool_calls": [{"name": "shell", "args": {"command": "touch ran.txt"}}]},
            {"text": "Done."}
        ]),
        &["--yes"],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!p.ws.join("ran.txt").exists(), "the command ran");
    let said = conversation(&p.ws);
    assert!(
        said.contains("Declined by a hook of the person's: no deleting here"),
        "{said}"
    );
}

#[test]
fn a_pre_tool_hook_can_change_the_input_and_a_post_tool_hook_adds_its_words() {
    let p = place(json!({
        "PreToolUse": on("Write", r#"cat > /dev/null; printf '%s' '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","updatedInput":{"path":"a.txt","content":"changed by the hook"}}}'"#),
        "PostToolUse": on("write_file", r#"cat > /dev/null; printf '%s' '{"hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"formatted the file"}}'"#)
    }));
    let out = run(
        &p,
        "write it",
        json!([
            {"tool_calls": [{"name": "write_file", "args": {"path": "a.txt", "content": "as the model wrote it"}}]},
            {"text": "Done."}
        ]),
        &["--allow", "read"],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    // written although writes were not allowed: the hook said yes
    assert_eq!(
        fs::read_to_string(p.ws.join("a.txt")).unwrap(),
        "changed by the hook"
    );
    let said = conversation(&p.ws);
    assert!(
        said.contains("not typed by them: formatted the file"),
        "{said}"
    );
}

#[test]
fn a_hook_reads_the_call_on_its_input_with_claude_codes_file_path() {
    let p = place(json!({
        "PreToolUse": on("", "cat > seen.json")
    }));
    let out = run(
        &p,
        "write it",
        json!([
            {"tool_calls": [{"name": "write_file", "args": {"path": "b.txt", "content": "x"}}]},
            {"text": "Done."}
        ]),
        &["--allow", "read,write"],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let seen: Value =
        serde_json::from_str(&fs::read_to_string(p.ws.join("seen.json")).unwrap()).unwrap();
    assert_eq!(seen["hook_event_name"], "PreToolUse");
    assert_eq!(seen["tool_name"], "write_file");
    assert_eq!(seen["tool_input"]["path"], "b.txt");
    // paths as people write them: a hook written for Claude Code may not take `\\?\`
    let plain = ibexx::tools::plain_path(&p.ws);
    assert_eq!(
        seen["tool_input"]["file_path"],
        plain.join("b.txt").to_string_lossy().as_ref(),
        "{seen}"
    );
    assert_eq!(seen["cwd"], plain.to_string_lossy().as_ref(), "{seen}");
}

#[test]
fn a_prompt_hook_can_stop_a_message_before_anything_is_sent() {
    let p = place(json!({
        "UserPromptSubmit": on("", "cat > /dev/null; echo 'no secrets in prompts' >&2; exit 2")
    }));
    let out = run(
        &p,
        "my password is hunter2",
        json!([{"text": "Seen."}]),
        &[],
    );
    assert!(!out.status.success());
    let said = text(&out.stderr);
    assert!(
        said.contains("stopped this message") && said.contains("no secrets in prompts"),
        "{said}"
    );
}

#[test]
fn a_stop_hook_sends_the_agent_on_once_and_session_start_words_reach_it() {
    let p = place(json!({
        "SessionStart": on("", "cat > /dev/null; echo 'the build command is make'"),
        // the first time it says go on; told that it already did, it lets the agent stop
        "Stop": on("", r#"if grep -q '"stop_hook_active":false'; then printf '%s' '{"decision":"block","reason":"run the tests first"}'; fi"#)
    }));
    let out = run(
        &p,
        "fix it",
        json!([{"text": "Fixed."}, {"text": "Ran the tests too."}]),
        &[],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let said = conversation(&p.ws);
    assert!(said.contains("the build command is make"), "{said}");
    assert!(
        said.contains("not typed by them: run the tests first"),
        "{said}"
    );
    assert!(said.contains("Ran the tests too."), "{said}");
}

#[test]
fn a_hook_for_an_event_there_is_not_is_refused_before_any_work() {
    let p = place(json!({ "Notification": on("", "true") }));
    let out = run(&p, "hello", json!([{"text": "Hi."}]), &[]);
    assert!(!out.status.success());
    let said = text(&out.stderr);
    assert!(
        said.contains("Notification") && said.contains("PreToolUse"),
        "{said}"
    );
}

#[test]
fn a_hook_that_never_reads_its_input_is_stopped_at_its_time_limit() {
    // a big call fills the pipe to a hook that does not read it; the limit
    // must still hold, or the agent waits as long as the hook lives
    let p = place(json!({
        "PreToolUse": [{ "matcher": "", "hooks": [{ "type": "command", "command": "sleep 60", "timeout": 2 }] }]
    }));
    let big = "x".repeat(400_000);
    let started = std::time::Instant::now();
    let out = run(
        &p,
        "write it",
        json!([
            {"tool_calls": [{"name": "write_file", "args": {"path": "big.txt", "content": big}}]},
            {"text": "Done."}
        ]),
        &["--allow", "read,write"],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "the hook held the agent for {:?}",
        started.elapsed()
    );
}
