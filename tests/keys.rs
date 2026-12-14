//! A provider's key stays with Ibexx: what the agent runs, and what runs the
//! agent's code, starts without it. The person's own commands keep it.

use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use tempfile::TempDir;

/// Where Ibexx keeps what it writes for a folder: in the test's Ibexx folder,
/// never in the folder itself.
fn data(ws: &std::path::Path) -> std::path::PathBuf {
    ibexx::allowed::project_dir(&ws.parent().unwrap().join("home"), ws).join("store")
}

const SECRET: &str = "sk-ant-not-for-the-agent";

struct Place {
    _dir: TempDir,
    root: PathBuf,
    ws: PathBuf,
    home: PathBuf,
}

fn place(settings: Value) -> Place {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home) = (root.join("ws"), root.join("home"));
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("settings.json"), settings.to_string()).unwrap();
    Place {
        _dir: dir,
        root,
        ws,
        home,
    }
}

/// Ibexx with keys in its environment, as a person who exported them has.
fn ibexx(p: &Place, args: &[&str], input: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(&p.ws)
        .args(args)
        .env("IBEXX_HOME", &p.home)
        .env("ANTHROPIC_API_KEY", SECRET)
        .env("GEMINI_API_KEY", SECRET)
        .env("MY_OWN_KEY", SECRET)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}

fn script(p: &Place, steps: Value) -> String {
    let file = p.root.join("steps.json");
    fs::write(&file, steps.to_string()).unwrap();
    file.to_string_lossy().into_owned()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// What the agent was told, as the session kept it.
fn conversation(ws: &Path) -> String {
    let dir = fs::read_dir(data(ws).join("sessions"))
        .unwrap()
        .map(|d| d.unwrap().path())
        .max()
        .unwrap();
    fs::read_to_string(dir.join("messages.json")).unwrap()
}

const PRINT: &str = r#"echo "a=[$ANTHROPIC_API_KEY] g=[$GEMINI_API_KEY]""#;

#[test]
fn the_agents_commands_jobs_and_hooks_start_without_the_key() {
    let p = place(json!({
        "hooks": {"PreToolUse": [{"matcher": "", "hooks": [{"type": "command",
            "command": format!("cat > /dev/null; {PRINT} > hook.txt")}]}]}
    }));
    let steps = script(
        &p,
        json!([
            {"tool_calls": [{"name": "shell", "args": {"command": PRINT}}]},
            {"tool_calls": [{"name": "shell", "args": {"command": format!("{PRINT} > job.txt"), "background": true}}]},
            {"tool_calls": [{"name": "job_output", "args": {"id": 1, "wait_secs": 10}}]},
            {"text": "Done."}
        ]),
    );
    let out = ibexx(&p, &["run", "look", "--script", &steps, "--yes"], None);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let said = conversation(&p.ws);
    assert!(said.contains("a=[] g=[]"), "{said}");
    assert!(!said.contains(SECRET), "the key reached the agent");
    for file in ["job.txt", "hook.txt"] {
        let seen = fs::read_to_string(p.ws.join(file)).unwrap();
        assert_eq!(seen.trim(), "a=[] g=[]", "{file}");
    }
}

#[test]
fn the_score_runs_without_the_key() {
    let p = place(json!({}));
    let steps = script(&p, json!([{"text": "Nothing to change."}]));
    let score = r#"if [ -z "$ANTHROPIC_API_KEY" ]; then echo 1; else echo 0; fi"#;
    let out = ibexx(
        &p,
        &[
            "climb",
            "try",
            "--score",
            score,
            "--attempts",
            "1",
            "--noise-runs",
            "1",
            "--script",
            &steps,
        ],
        None,
    );
    let shown = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        shown.contains("start") && shown.contains("score 1"),
        "{shown}"
    );
}

#[test]
fn the_persons_own_command_keeps_the_key() {
    let p = place(json!({}));
    let steps = script(&p, json!([]));
    let out = ibexx(
        &p,
        &["chat", "--script", &steps],
        Some("!echo \"mine=[$ANTHROPIC_API_KEY]\"\n/exit\n"),
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains(&format!("mine=[{SECRET}]")),
        "{}",
        text(&out.stdout)
    );
}

/// An OpenAI-style endpoint that asks for one shell command, then ends.
fn endpoint(command: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let replies = [
        json!({"choices": [{"message": {"role": "assistant", "content": null, "tool_calls": [
            {"id": "c1", "type": "function", "function": {"name": "shell",
                "arguments": json!({"command": command}).to_string()}}]}}]}),
        json!({"choices": [{"message": {"role": "assistant", "content": "Done."}}]}),
    ];
    thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            let body = reply.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
    });
    url
}

#[test]
fn a_key_in_a_variable_of_the_persons_naming_is_kept_back_too() {
    let p = place(json!({}));
    let url = endpoint(r#"echo "own=[$MY_OWN_KEY]""#);
    let out = ibexx(
        &p,
        &[
            "run",
            "look",
            "--base-url",
            &url,
            "--model",
            "m",
            "--api-key-env",
            "MY_OWN_KEY",
            "--yes",
        ],
        None,
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let said = conversation(&p.ws);
    assert!(said.contains("own=[]"), "{said}");
    assert!(!said.contains(SECRET), "{said}");
}

/// Ibexx run in `ws` with `person` as the home folder.
fn run_as(person: &Path, ws: &Path, ibexx_home: &Path, steps: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(ws)
        .args(["run", "tidy up", "--script", steps, "--allow", "read,write"])
        .env("IBEXX_HOME", ibexx_home)
        .env("HOME", person)
        .env("USERPROFILE", person)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn with_the_home_folder_as_the_workspace_its_settings_are_asked_about_first() {
    let p = place(json!({}));
    // the workspace is the person's home folder
    let person = p.ws.clone();
    let fenced = [
        ".bashrc",
        ".gitconfig",
        ".ssh/authorized_keys",
        ".claude/settings.json",
        "AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup/x.cmd",
        "Library/LaunchAgents/x.plist",
        "Documents/PowerShell/Microsoft.PowerShell_profile.ps1",
    ];
    let mut calls: Vec<Value> = fenced
        .iter()
        .map(|path| json!({"tool_calls": [{"name": "write_file", "args": {"path": path, "content": "x"}}]}))
        .collect();
    calls.push(json!({"tool_calls": [{"name": "write_file", "args": {"path": "notes.txt", "content": "fine"}}]}));
    calls.push(json!({"text": "Done."}));
    let steps = script(&p, Value::Array(calls));
    let out = run_as(&person, &p.ws, &p.home, &steps);
    assert!(out.status.success(), "{}", text(&out.stderr));
    for path in fenced {
        assert!(!person.join(path).exists(), "{path} was written unasked");
    }
    assert_eq!(
        fs::read_to_string(person.join("notes.txt")).unwrap(),
        "fine"
    );
}

#[test]
fn a_project_kept_in_a_dot_folder_of_home_is_its_own() {
    let p = place(json!({}));
    let person = p.root.join("person");
    let ws = person.join(".dotfiles");
    fs::create_dir_all(&ws).unwrap();
    let steps = script(
        &p,
        json!([
            {"tool_calls": [{"name": "write_file", "args": {"path": ".bashrc", "content": "mine"}}]},
            {"text": "Done."}
        ]),
    );
    let out = run_as(&person, &ws, &p.home, &steps);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(fs::read_to_string(ws.join(".bashrc")).unwrap(), "mine");
}
