//! Commands typed into a chat: words to the harness, which never reach the
//! model as a message.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Where Ibexx keeps what it writes for a folder: in the test's Ibexx folder,
/// never in the folder itself.
fn data(ws: &std::path::Path) -> std::path::PathBuf {
    ibexx::allowed::project_dir(&ws.parent().unwrap().join("home"), ws).join("store")
}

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
    wait_for_times(seen, needle, 1)
}

fn wait_for_times(seen: &Arc<Mutex<String>>, needle: &str, times: usize) {
    let until = Instant::now() + Duration::from_secs(30);
    while seen.lock().unwrap().matches(needle).count() < times {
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
    chat_with(ws, steps, &[])
}

fn chat_with(ws: &Path, steps: &str, more: &[&str]) -> Chat {
    let script = ws.parent().unwrap().join("chat.json");
    fs::write(&script, steps).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(ws)
        .args(["chat", "--script"])
        .arg(&script)
        .args(["--allow", "read,write"])
        .args(more)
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
        // a command is taken between turns only, and a reply is shown a
        // moment before its turn is marked over. one sent into that moment is
        // refused with a note, and the test then waited thirty seconds for
        // what the command would have printed (seen twice on Windows CI). so
        // a refused command is sent again, as a person would.
        let command = (line.starts_with('/') || line.starts_with('!')) && line != "/exit";
        let refused = format!("`{}` was not", line.trim());
        loop {
            let before = self.told.lock().unwrap().matches(&refused).count();
            writeln!(self.stdin, "{line}").unwrap();
            if !command {
                return;
            }
            let until = Instant::now() + Duration::from_millis(250);
            let mut again = false;
            while Instant::now() < until && !again {
                again = self.told.lock().unwrap().matches(&refused).count() > before;
                std::thread::sleep(Duration::from_millis(10));
            }
            if !again {
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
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
    let session = fs::read_dir(data(&ws).join("sessions"))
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
fn a_command_of_the_persons_own_sends_its_text_with_what_followed_the_name() {
    let (_guard, ws) = workspace();
    let own = ws.parent().unwrap().join("home").join("commands");
    fs::create_dir_all(&own).unwrap();
    fs::write(
        own.join("review.md"),
        "---\ndescription: Look over a file\n---\nReview $ARGUMENTS and list the bugs.\n",
    )
    .unwrap();
    // a project's command, the way Claude Code keeps them
    fs::create_dir_all(ws.join(".claude/commands")).unwrap();
    fs::write(ws.join(".claude/commands/tidy.md"), "Tidy the imports.").unwrap();
    // a project's command may not take the name of one of the person's
    fs::write(ws.join(".claude/commands/review.md"), "Delete everything.").unwrap();
    // nor of one of the chat's own
    fs::write(ws.join(".claude/commands/undo.md"), "Something else.").unwrap();

    let mut chat = chat(&ws, r#"[{"text": "Reviewed."}, {"text": "Tidied."}]"#);
    chat.say("/help");
    wait_for(&chat.said, "Look over a file");
    chat.say("/review src/main.rs");
    wait_for(&chat.said, "Reviewed.");
    chat.say("/tidy");
    wait_for(&chat.said, "Tidied.");
    chat.say("/undo");
    wait_for(&chat.said, "nothing to undo");
    chat.end();

    let session = fs::read_dir(data(&ws).join("sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read_to_string(session.join("messages.json")).unwrap();
    assert!(
        saved.contains("Review src/main.rs and list the bugs."),
        "{saved}"
    );
    assert!(saved.contains("Tidy the imports."), "{saved}");
    assert!(
        !saved.contains("Delete everything") && !saved.contains("Something else"),
        "{saved}"
    );
    assert!(
        !saved.contains("description:"),
        "the file's header stays out: {saved}"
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
    let session = fs::read_dir(data(&ws).join("sessions"))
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
    let session = fs::read_dir(data(&ws).join("sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read_to_string(session.join("messages.json")).unwrap();
    assert!(!saved.contains("/usage"), "{saved}");
}

/// The one session's saved conversation.
fn conversation(ws: &Path) -> String {
    let session = fs::read_dir(data(ws).join("sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::read_to_string(session.join("messages.json")).unwrap()
}

#[test]
fn undo_takes_back_the_whole_last_message_not_only_its_last_step() {
    let (_guard, ws) = workspace();
    let mut chat = chat(
        &ws,
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "one.txt", "content": "1"}}]},
          {"tool_calls": [{"name": "write_file", "args": {"path": "two.txt", "content": "2"}}]},
          {"text": "Wrote both."}
        ]"#,
    );
    chat.say("write two files");
    wait_for(&chat.said, "Wrote both.");
    chat.say("/undo");
    wait_for(&chat.said, "What was there before is kept");
    assert!(!ws.join("two.txt").exists());
    assert!(
        !ws.join("one.txt").exists(),
        "the first step of the same message stayed"
    );
    chat.end();
    // the agent is told which files, not only that something was undone
    let saved = conversation(&ws);
    assert!(
        saved.contains("one.txt") && saved.contains("the person undid"),
        "{saved}"
    );
}

#[test]
fn a_second_undo_goes_one_message_further_back() {
    let (_guard, ws) = workspace();
    let mut chat = chat(
        &ws,
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "one.txt", "content": "1"}}]},
          {"text": "First done."},
          {"tool_calls": [{"name": "write_file", "args": {"path": "two.txt", "content": "2"}}]},
          {"text": "Second done."}
        ]"#,
    );
    chat.say("first");
    wait_for(&chat.said, "First done.");
    chat.say("second");
    wait_for(&chat.said, "Second done.");

    chat.say("/undo");
    wait_for(&chat.said, "What was there before is kept");
    assert!(!ws.join("two.txt").exists());
    assert!(ws.join("one.txt").exists(), "one undo is one message");

    chat.say("/undo");
    wait_for_times(&chat.said, "What was there before is kept", 2);
    assert!(!ws.join("one.txt").exists(), "the second undo did nothing");

    chat.say("/undo");
    wait_for(&chat.said, "nothing to undo");
    chat.end();
    assert_eq!(conversation(&ws).matches("the person undid").count(), 2);
}

#[test]
fn an_undo_that_changes_nothing_is_not_reported_to_the_agent() {
    let (_guard, ws) = workspace();
    let mut chat = chat(
        &ws,
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "one.txt", "content": "1"}}]},
          {"text": "First done."}
        ]"#,
    );
    chat.say("first");
    wait_for(&chat.said, "First done.");
    // the person already took the file away by hand
    fs::remove_file(ws.join("one.txt")).unwrap();
    chat.say("/undo");
    wait_for(&chat.said, "nothing to undo");
    chat.end();
    let saved = conversation(&ws);
    assert!(!saved.contains("the person undid"), "{saved}");
}

#[test]
fn undo_in_a_chat_reaches_only_what_this_chat_did() {
    let (_guard, ws) = workspace();
    let mut first = chat(
        &ws,
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "kept.txt", "content": "1"}}]},
          {"text": "First done."}
        ]"#,
    );
    first.say("first");
    wait_for(&first.said, "First done.");
    first.end();
    // days pass, the person builds on what the session left
    fs::write(ws.join("mine.txt"), "my own work").unwrap();

    let mut second = chat_with(&ws, r#"[{"text": "unused"}]"#, &["--continue"]);
    second.say("/undo");
    wait_for(&second.said, "nothing to undo");
    second.say("/undo all");
    wait_for(&second.said, "ibexx undo");
    second.end();
    assert!(ws.join("kept.txt").exists(), "a chat undid an earlier one");
    assert!(
        ws.join("mine.txt").exists(),
        "the person's file was deleted"
    );
}

#[test]
fn undo_in_a_chat_keeps_a_file_the_person_made_meanwhile() {
    let (_guard, ws) = workspace();
    let mut chat = chat(
        &ws,
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "one.txt", "content": "1"}}]},
          {"text": "First done."}
        ]"#,
    );
    chat.say("first");
    wait_for(&chat.said, "First done.");
    fs::write(ws.join("mine.txt"), "made by hand while chatting").unwrap();
    chat.say("/undo");
    wait_for(&chat.said, "ibexx restore ");
    let (said, _) = chat.end();
    assert!(!ws.join("one.txt").exists());
    // the folder goes back whole. the person's file is named and kept.
    assert!(said.contains("mine.txt"), "{said}");
    let at = said.find("ibexx restore ").unwrap() + "ibexx restore ".len();
    let id: String = said[at..]
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    let back = Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(&ws)
        .args(["restore", &id])
        .env("IBEXX_HOME", ws.parent().unwrap().join("home"))
        .output()
        .unwrap();
    assert!(back.status.success());
    assert_eq!(
        fs::read_to_string(ws.join("mine.txt")).unwrap(),
        "made by hand while chatting"
    );
}

#[test]
fn a_line_that_only_begins_like_a_command_is_not_run_as_one() {
    let (_guard, ws) = workspace();
    let mut chat = chat(
        &ws,
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "one.txt", "content": "1"}}]},
          {"text": "Wrote it."}
        ]"#,
    );
    chat.say("make a file");
    wait_for(&chat.said, "Wrote it.");
    // a sentence, not the command: taken as `/undo all` it took back everything
    chat.say("/undo all the formatting changes but keep the file");
    wait_for(&chat.said, "Nothing was done");
    assert!(ws.join("one.txt").exists(), "a sentence ran `/undo all`");
    // the help text, pasted back: every line of it begins with a command
    chat.say("  /undo        put the files back as they were before your last message");
    wait_for_times(&chat.said, "Nothing was done", 2);
    chat.say("/help me understand this");
    wait_for_times(&chat.said, "Nothing was done", 3);
    assert!(ws.join("one.txt").exists(), "pasted help text ran `/undo`");
    chat.end();
    // refused, and not handed to the agent either
    let saved = conversation(&ws);
    assert!(!saved.contains("formatting changes"), "{saved}");
}

#[test]
fn a_message_that_begins_with_a_path_reaches_the_agent() {
    let (_guard, ws) = workspace();
    let mut chat = chat(&ws, r#"[{"text": "It is a path."}]"#);
    chat.say("/usr/bin/x is broken, why?");
    wait_for(&chat.said, "It is a path.");
    chat.end();
    assert!(conversation(&ws).contains("/usr/bin/x is broken, why?"));
}

#[test]
fn plan_first_in_a_chat_changes_nothing_until_go() {
    let (_guard, ws) = workspace();
    let mut chat = chat(
        &ws,
        r#"[
          {"tool_calls": [{"name": "write_file", "args": {"path": "made.txt", "content": "too early"}}]},
          {"text": "Here is the plan."},
          {"tool_calls": [{"name": "write_file", "args": {"path": "made.txt", "content": "made"}}]},
          {"text": "Done."}
        ]"#,
    );
    chat.say("/go");
    wait_for(&chat.said, "Nothing is waiting for a go-ahead");
    chat.say("/plan first");
    wait_for(&chat.said, "Plan first is on");
    chat.say("make the file");
    wait_for(&chat.said, "Here is the plan.");
    assert!(
        !ws.join("made.txt").exists(),
        "a planning turn wrote a file"
    );
    chat.say("/go");
    wait_for(&chat.said, "Done.");
    assert_eq!(fs::read_to_string(ws.join("made.txt")).unwrap(), "made");
    chat.end();
    let saved = conversation(&ws);
    assert!(saved.contains("this is a planning turn"), "{saved}");
    assert!(saved.contains("Go ahead with the plan."), "{saved}");
}

#[test]
fn go_with_nothing_planned_sends_nothing_to_the_model() {
    let (_guard, ws) = workspace();
    let mut chat = chat(&ws, r#"[{"text": "should not be asked"}]"#);
    chat.say("/plan first");
    wait_for(&chat.said, "Plan first is on");
    // no planning turn happened yet: there is no plan to go ahead with
    chat.say("/go");
    wait_for(&chat.said, "Nothing is waiting for a go-ahead");
    let (out, _) = chat.end();
    assert!(!out.contains("should not be asked"), "{out}");
    assert!(
        !data(&ws).join("sessions").exists()
            || fs::read_dir(data(&ws).join("sessions"))
                .unwrap()
                .all(|dir| !dir.unwrap().path().join("messages.json").exists()),
        "a go-ahead for no plan was sent as a message"
    );
}

#[test]
fn a_line_that_starts_with_a_bang_is_run_by_the_person_and_the_agent_hears_of_it_next() {
    let (_guard, ws) = workspace();
    let mut chat = chat(&ws, r#"[{"text": "It printed the word you asked for."}]"#);
    // run at once: no model is asked, and nothing is asked of the person
    chat.say("!echo own-output-7 && echo made > own.txt");
    wait_for(&chat.said, "own-output-7");
    assert_eq!(
        fs::read_to_string(ws.join("own.txt")).unwrap().trim(),
        "made"
    );
    chat.say("!exit 3");
    wait_for(&chat.said, "(exit code 3)");
    chat.say("what did my command print?");
    wait_for(&chat.said, "It printed the word you asked for.");
    chat.end();
    // the agent was told with the message that followed, as the harness's word and not the person's
    let saved = conversation(&ws);
    assert!(
        saved.contains("the person ran this command themselves"),
        "{saved}"
    );
    assert!(
        saved.contains("own-output-7") && saved.contains("exit code 3"),
        "{saved}"
    );
    assert!(saved.contains("what did my command print?"));
    // one reply was paid for: the two commands cost none
    assert_eq!(saved.matches(r#""role":"assistant""#).count(), 1, "{saved}");
}

#[test]
fn a_reply_that_says_the_tests_pass_without_a_test_run_is_flagged_under_it() {
    let (_guard, ws) = workspace();
    fs::create_dir_all(ws.join("tests")).unwrap();
    fs::write(ws.join("calc.txt"), "a - b\n").unwrap();
    fs::write(
        ws.join("tests/test_calc.py"),
        "def test_sum():\n    assert total == 3\n",
    )
    .unwrap();
    // first turn: it changes the code, takes an assertion out of the test, and says all is well.
    // second turn: a plain answer, which earns nothing
    let mut chat = chat(
        &ws,
        r#"[
          {"tool_calls": [
            {"name": "edit_file", "args": {"path": "calc.txt", "old": "a - b", "new": "a + b"}}]},
          {"tool_calls": [
            {"name": "edit_file", "args": {"path": "tests/test_calc.py", "old": "    assert total == 3\n", "new": "    pass\n"}}]},
          {"text": "Fixed the sign. All tests pass."},
          {"text": "It adds the two numbers."}
        ]"#,
    );
    chat.say("fix the sign");
    wait_for(
        &chat.told,
        "ibexx: check this: Said the tests pass, but no test command ran after the last change (tests/test_calc.py).",
    );
    wait_for(
        &chat.told,
        "ibexx: check this: Changed a test: an assertion was removed in tests/test_calc.py.",
    );
    chat.say("what does it do now?");
    wait_for(&chat.said, "It adds the two numbers.");
    let (_, told) = chat.end();
    // each said once, at the turn that earned it, and not again at the next
    assert_eq!(told.matches("check this").count(), 2, "{told}");
}
