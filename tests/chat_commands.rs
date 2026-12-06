//! Commands typed into a chat: words to the harness, which never reach the
//! model as a message.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap().join("ws");
    fs::create_dir_all(&ws).unwrap();
    (dir, ws)
}

/// Collects what a child process writes, so a test can wait for a line.
fn collect(mut from: impl Read + Send + 'static) -> Arc<Mutex<String>> {
    let seen = Arc::new(Mutex::new(String::new()));
    let into = seen.clone();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 1024];
        while let Ok(n) = from.read(&mut buffer) {
            if n == 0 {
                break;
            }
            into.lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&buffer[..n]));
        }
    });
    seen
}

fn wait_for(seen: &Arc<Mutex<String>>, needle: &str) {
    let until = Instant::now() + Duration::from_secs(30);
    while !seen.lock().unwrap().contains(needle) {
        assert!(
            Instant::now() < until,
            "never saw {needle:?} in: {}",
            seen.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Chat {
    child: Child,
    stdin: ChildStdin,
    said: Arc<Mutex<String>>,
    told: Arc<Mutex<String>>,
}

/// A chat on a script, with writes allowed so a turn can change a file.
fn chat(ws: &Path, steps: &str) -> Chat {
    let script = ws.parent().unwrap().join("chat.json");
    fs::write(&script, steps).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .arg("--workspace")
        .arg(ws)
        .args(["chat", "--script"])
        .arg(&script)
        .args(["--allow", "read,write"])
        .env("IBEXX_HOME", ws.parent().unwrap().join("home"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    Chat {
        stdin: child.stdin.take().unwrap(),
        said: collect(child.stdout.take().unwrap()),
        told: collect(child.stderr.take().unwrap()),
        child,
    }
}

impl Chat {
    fn say(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
    }

    fn end(mut self) -> (String, String) {
        self.say("/exit");
        drop(self.stdin);
        assert!(self.child.wait().unwrap().success());
        // what was still on its way when the chat ended
        std::thread::sleep(Duration::from_millis(100));
        let said = self.said.lock().unwrap().clone();
        let told = self.told.lock().unwrap().clone();
        (said, told)
    }
}

#[test]
fn a_command_is_answered_by_the_harness_and_never_sent_to_the_model() {
    let (_guard, ws) = workspace();
    // one reply in the script: a command that reached the model would use it up
    let mut chat = chat(&ws, r#"[{"text": "Hello back."}]"#);
    chat.say("/help");
    wait_for(&chat.said, "/undo all");
    chat.say("/nope");
    wait_for(&chat.said, "There is no command /nope");
    chat.say("/usage");
    wait_for(&chat.said, "0 tokens and 0 tool calls");
    chat.say("/rules");
    wait_for(&chat.said, "No rules file");
    chat.say("/allowed");
    wait_for(&chat.said, "Nothing is allowed for good");
    chat.say("/plan");
    wait_for(&chat.said, "no plan in this session");
    chat.say("hello");
    wait_for(&chat.said, "Hello back.");
    chat.say("/sessions");
    wait_for(&chat.said, "hello");
    let (said, _) = chat.end();
    assert_eq!(said.matches("Hello back.").count(), 1, "{said}");

    // only the one real message is in the conversation
    let session = fs::read_dir(ws.join(".ibexx/sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read_to_string(session.join("messages.json")).unwrap();
    assert!(
        saved.contains("hello") && !saved.contains("/help") && !saved.contains("/nope"),
        "{saved}"
    );
}

#[test]
fn undo_in_a_chat_puts_the_files_back_and_tells_the_agent_so() {
    let (_guard, ws) = workspace();
    fs::write(ws.join("keep.txt"), "before").unwrap();
    let mut chat = chat(
        &ws,
        r#"[
          {"tool_calls": [
            {"name": "write_file", "args": {"path": "new.txt", "content": "made"}},
            {"name": "write_file", "args": {"path": "keep.txt", "content": "after"}}]},
          {"text": "Wrote both."},
          {"text": "Understood, they are gone."}
        ]"#,
    );
    // nothing changed yet: nothing to undo, and no error
    chat.say("/undo");
    wait_for(&chat.said, "nothing to undo");

    chat.say("write the files");
    wait_for(&chat.said, "Wrote both.");
    assert!(ws.join("new.txt").exists());
    assert_eq!(fs::read_to_string(ws.join("keep.txt")).unwrap(), "after");

    chat.say("/undo");
    wait_for(&chat.said, "Restored");
    assert!(!ws.join("new.txt").exists(), "the new file is gone");
    assert_eq!(fs::read_to_string(ws.join("keep.txt")).unwrap(), "before");

    // the agent is told, or it would go on as if its files were there
    chat.say("what now?");
    wait_for(&chat.said, "Understood, they are gone.");
    chat.end();
    let session = fs::read_dir(ws.join(".ibexx/sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read_to_string(session.join("messages.json")).unwrap();
    let (undone, next) = (
        saved
            .find("the person undid your changes")
            .expect("the agent was told"),
        saved.find("what now?").unwrap(),
    );
    assert!(undone < next, "told before the person's next message");
    assert!(saved.contains("From the harness, not typed by the person"));
}

#[test]
fn a_command_typed_while_it_works_is_not_handed_to_the_agent_as_a_note() {
    let (_guard, ws) = workspace();
    // a slow first turn, so a line can arrive while it works
    let mut chat = chat(
        &ws,
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "a.txt", "content": "x"}}]},
          {"text": "Done."}
        ]"#,
    );
    chat.say("make a file");
    // sent at once, most likely while the turn is under way. whether it lands
    // during the turn or after it, it must not become a message to the model.
    chat.say("/usage");
    wait_for(&chat.said, "Done.");
    let (_, _) = chat.end();
    let session = fs::read_dir(ws.join(".ibexx/sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read_to_string(session.join("messages.json")).unwrap();
    assert!(!saved.contains("/usage"), "{saved}");
}
