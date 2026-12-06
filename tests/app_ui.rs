//! The app's page, loaded in a headless browser with the engine stubbed out.
//!
//! What the page does with a key press, a note or a question from the engine
//! is logic like any other, and it decides things that matter: which key
//! allows a command to run. These tests drive the real `app/ui` files. They
//! need a Chromium browser, and say so when none is found.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn browser() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("IBEXX_BROWSER") {
        return Some(PathBuf::from(path));
    }
    [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|path| path.exists())
}

/// Stands in for the engine: keeps every call the page makes, answers the
/// few the page waits on, and lets a test send the page an event.
const STUB: &str = r#"
localStorage.clear();
localStorage.setItem("folder", "C:/work");
window.calls = [];
window.handlers = {};
window.replies = { has_key: true, opening: null, rules: ["rules.md", "AGENTS.md"] };
window.__TAURI__ = {
  core: {
    invoke: async (command, args) => {
      window.calls.push({ command, args: args || {} });
      const reply = window.replies[command];
      return typeof reply === "function" ? reply(args) : reply;
    },
  },
  event: {
    listen: async (name, handler) => {
      window.handlers[name] = handler;
      return () => {};
    },
  },
  dialog: { open: async () => "C:/work" },
};
// what a test uses
window.emit = (name, payload) => window.handlers[name]({ payload });
window.tick = () => new Promise((done) => setTimeout(done, 0));
window.press = (target, key, more) =>
  target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...(more || {}) }));
window.made = (command) => window.calls.filter((call) => call.command === command).map((call) => call.args);
// a turn under way: a message sent, and the engine has not finished it
window.begin = async (text) => {
  const box = document.getElementById("message");
  box.value = text;
  window.press(box, "Enter");
  for (let n = 0; n < 5; n++) await window.tick();
};
"#;

/// Run `scenario`, the body of an async function, in the page and hand back
/// what it returned. `None` when there is no browser to run it in.
fn page(scenario: &str) -> Option<Value> {
    let Some(browser) = browser() else {
        // where the browser is meant to be there, a skipped test would look like a kept promise
        assert!(
            std::env::var_os("IBEXX_REQUIRE_BROWSER").is_none(),
            "IBEXX_REQUIRE_BROWSER is set but no Chromium browser was found"
        );
        eprintln!("skipping: no Chromium browser found (set IBEXX_BROWSER to one)");
        return None;
    };
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("app").join("ui");
    let address = |path: &Path| {
        let text = path.to_string_lossy().replace('\\', "/");
        format!("file:///{}", text.trim_start_matches('/'))
    };
    let html = fs::read_to_string(ui.join("index.html")).unwrap();
    let wrapped = format!(
        r#"<script>{STUB}</script><script src="app.js"></script><script>
(async () => {{
  let out;
  try {{ out = await (async () => {{ {scenario} }})(); }} catch (problem) {{ out = {{ failed: String(problem && problem.stack || problem) }}; }}
  const result = document.createElement("script");
  result.id = "result";
  result.type = "application/json";
  result.textContent = JSON.stringify(out === undefined ? null : out);
  document.body.append(result);
}})();
</script>"#
    );
    let marker = r#"<script src="app.js"></script>"#;
    assert!(html.contains(marker), "index.html loads app.js");
    // the page's own files come from where they are
    let html = html.replace(marker, &wrapped).replacen(
        "<head>",
        &format!("<head><base href=\"{}/\">", address(&ui)),
        1,
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("page.html");
    fs::write(&file, html).unwrap();

    let mut command = Command::new(browser);
    command
        .arg("--headless=new")
        .arg("--disable-gpu")
        .arg("--no-first-run")
        .arg("--allow-file-access-from-files")
        // a profile of its own, so the person's browser is left alone
        .arg(format!(
            "--user-data-dir={}",
            dir.path().join("profile").display()
        ))
        .arg("--virtual-time-budget=6000")
        .arg("--dump-dom");
    if cfg!(target_os = "linux") {
        // the browser's own sandbox is refused on some Linux hosts. only our own files are loaded.
        command.arg("--no-sandbox");
    }
    let out = command
        .arg(address(&file))
        .output()
        .expect("the browser starts");
    let dom = String::from_utf8_lossy(&out.stdout);
    let open = r#"<script id="result" type="application/json">"#;
    let from = dom.find(open).unwrap_or_else(|| {
        panic!(
            "the page gave no result. stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        )
    }) + open.len();
    let to = from + dom[from..].find("</script>").unwrap();
    let value: Value = serde_json::from_str(&dom[from..to]).unwrap();
    assert!(
        value.get("failed").is_none(),
        "the scenario failed: {value}"
    );
    Some(value)
}

#[test]
fn typing_in_the_message_box_never_answers_a_question_about_permission() {
    // the engine asks whether the network may be used. the person is in the
    // middle of a note and types words with digits in them.
    let Some(result) = page(
        r#"
        await begin("look it up");
        emit("ibexx-ask", { effect: "network", tool: "web_search", args: { query: "x" } });
        await tick();
        const box = document.getElementById("message");
        box.focus();
        for (const key of ["u", "s", "e", " ", "p", "o", "r", "t", " ", "2", "1", "3"]) press(box, key);
        await tick();
        return { answers: made("answer"), asking: document.querySelector(".ask") !== null };
        "#,
    ) else {
        return;
    };
    assert_eq!(
        result["answers"],
        serde_json::json!([]),
        "a typed digit allowed something"
    );
    assert_eq!(result["asking"], true, "the question is still open");
}

#[test]
fn the_number_keys_answer_a_question_when_nothing_is_being_typed() {
    let Some(result) = page(
        r#"
        await begin("look it up");
        emit("ibexx-ask", { effect: "network", tool: "web_search", args: { query: "x" } });
        await tick();
        // focus is on the question, where the page puts it when the message box is empty
        const on = document.activeElement;
        press(on, "2");
        await tick();
        return { answers: made("answer"), focused: on.tagName };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["focused"], "BUTTON");
    assert_eq!(
        result["answers"],
        serde_json::json!([{ "allow": true, "always": true, "effect": "network", "forever": false }])
    );
}

#[test]
fn a_question_does_not_take_the_keyboard_away_from_a_note_being_written() {
    // with focus moved to "Allow", the Enter that was meant to send the note
    // would allow the call instead
    let Some(result) = page(
        r#"
        await begin("look it up");
        const box = document.getElementById("message");
        box.focus();
        box.value = "use the staging serv";
        emit("ibexx-ask", { effect: "irreversible", tool: "shell", args: { command: "rm -rf build" } });
        await tick();
        return { focused: document.activeElement.id, asking: document.querySelector(".ask") !== null };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["asking"], true);
    assert_eq!(result["focused"], "message", "the note keeps the keyboard");
}

#[test]
fn a_second_enter_does_not_send_the_message_twice() {
    // the first Enter is still asking the engine whether a key is set when the second arrives
    let Some(result) = page(
        r#"
        const box = document.getElementById("message");
        box.value = "do it";
        press(box, "Enter");
        press(box, "Enter");
        for (let n = 0; n < 8; n++) await tick();
        return { sends: made("send").length, said: document.querySelectorAll(".said").length };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["sends"], 1, "one message, one turn");
    assert_eq!(result["said"], 1);
}

#[test]
fn closing_words_sent_with_the_final_plan_are_shown_as_the_reply() {
    // the agent is told to send its last plan together with its closing words.
    // those words are the answer, not a remark on the way.
    let Some(result) = page(
        r#"
        await begin("add them up");
        emit("ibexx-event", {
          type: "model_response",
          text: "All done. The sum is 4.",
          tool_calls: [{ id: "c9", name: "set_plan", args: { goal: "Add", steps: [{ text: "Add", state: "done" }] } }],
          usage: { input_tokens: 100, output_tokens: 10 },
        });
        await tick();
        emit("ibexx-finished", { text: "All done. The sum is 4.", stop: "done", error: null, next: null });
        await tick();
        const reply = document.querySelector(".reply");
        return {
          reply: reply ? reply.textContent : null,
          remarks: [...document.querySelectorAll("li.note")].map((note) => note.textContent),
        };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["reply"], "All done. The sum is 4.");
    assert_eq!(result["remarks"], serde_json::json!([]));
}

#[test]
fn a_helpers_many_small_requests_are_not_priced_as_one_long_one() {
    // a consult agent made ten requests of 20,000 tokens. each is far under the size at which
    // the price goes up five times, and their sum is over it.
    let Some(result) = page(
        r#"
        document.getElementById("model").value = "claude-haiku-5-5";
        await begin("ask a helper");
        emit("ibexx-event", {
          type: "tool_spent", call_id: "c1", tool: "consult", model: "claude-haiku-5-5",
          usage: { input_tokens: 200000, output_tokens: 0 }, searches: 0,
        });
        await tick();
        return { cost: document.getElementById("p-cost").textContent };
        "#,
    ) else {
        return;
    };
    // 200,000 tokens at 10 cents a million is 2 cents. five times that would read $0.10.
    assert_eq!(result["cost"], "$0.02");
}

#[test]
fn a_note_that_was_never_read_comes_back_into_the_message_box() {
    // the person wrote a note and then pressed Stop. the engine hands the note back unread.
    let Some(result) = page(
        r#"
        await begin("tidy the folder");
        const box = document.getElementById("message");
        box.value = "also delete the old files";
        press(box, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        const sent = made("note");
        emit("ibexx-finished", { text: null, stop: "stopped", error: null, next: null, unread: "also delete the old files" });
        await tick();
        const line = document.querySelector("li.noted");
        return { sent, box: box.value, line: line ? line.lastChild.textContent : null };
        "#,
    ) else {
        return;
    };
    assert_eq!(
        result["sent"],
        serde_json::json!([{ "text": "also delete the old files" }])
    );
    assert_eq!(
        result["box"], "also delete the old files",
        "the note is the person's to send again"
    );
    assert_eq!(result["line"], "Not read");
}

#[test]
fn the_side_panel_names_the_rules_files_before_and_during_a_session() {
    let Some(result) = page(
        r#"
        // asked of the engine for the folder that is open, before anything is sent
        for (let n = 0; n < 4; n++) await tick();
        const before = document.getElementById("p-rules").textContent;
        const asked = made("rules");
        await begin("do it");
        // the person edited the project's file and took their own away
        emit("ibexx-event", { type: "rules", from: ["IBEXX.md"], chars: 40, changed: true });
        await tick();
        return { before, asked, during: document.getElementById("p-rules").textContent };
        "#,
    ) else {
        return;
    };
    assert_eq!(
        result["asked"][0],
        serde_json::json!({ "workspace": "C:/work" })
    );
    assert_eq!(result["before"], "rules.md, AGENTS.md");
    assert_eq!(result["during"], "IBEXX.md");
}

#[test]
fn always_in_this_project_is_a_fourth_choice_and_deny_stays_the_third() {
    let Some(result) = page(
        r#"
        await begin("run the tests");
        const ask = { effect: "irreversible", tool: "shell", args: { command: "cargo test" },
                      forever: "commands that start with `cargo test`" };
        emit("ibexx-ask", ask);
        await tick();
        const labels = [...document.querySelectorAll(".ask button .label")].map((label) => label.textContent);
        press(document.activeElement, "4");
        await tick();
        const fourth = made("answer").slice();
        // asked again: the third key is still "Deny", as a hand has learned it
        emit("ibexx-ask", ask);
        await tick();
        press(document.activeElement, "3");
        await tick();
        return { labels, fourth, third: made("answer").slice(fourth.length) };
        "#,
    ) else {
        return;
    };
    assert_eq!(
        result["labels"],
        serde_json::json!([
            "Allow",
            "Allow commands for this session",
            "Deny",
            "Always allow commands that start with `cargo test` in this project"
        ])
    );
    assert_eq!(
        result["fourth"],
        serde_json::json!([{ "allow": true, "always": false, "effect": "irreversible", "forever": true }])
    );
    assert_eq!(
        result["third"],
        serde_json::json!([{ "allow": false, "always": false, "effect": "irreversible", "forever": false }])
    );
}

#[test]
fn with_nowhere_to_remember_it_the_lasting_choice_is_not_offered() {
    let Some(result) = page(
        r#"
        await begin("run the tests");
        emit("ibexx-ask", { effect: "irreversible", tool: "shell", args: { command: "cargo test" }, forever: null });
        await tick();
        const choices = document.querySelectorAll(".ask button").length;
        press(document.activeElement, "4");
        await tick();
        return { choices, answers: made("answer") };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["choices"], 3);
    assert_eq!(result["answers"], serde_json::json!([]));
}

#[test]
fn an_earlier_session_is_listed_and_a_click_shows_it_again_as_it_went() {
    let Some(result) = page(
        r##"
        replies.sessions = [
          { name: "s2", first: "write the docs", last: null, ago: "just now", current: true },
          { name: "s1", first: "fix the failing tests", last: "and add a test", ago: "3 h ago", current: false },
        ];
        // the log of the older one: a note read while it worked, then a second message
        replies.open_session = [
          { seq: 1, ts_ms: 1000, type: "session_start", task: "fix the failing tests", snapshot: null },
          { seq: 2, ts_ms: 2000, type: "model_response", text: null,
            tool_calls: [{ id: "c1", name: "read_file", args: { path: "a.txt" } }],
            usage: { input_tokens: 100, output_tokens: 10 } },
          { seq: 3, ts_ms: 2500, type: "user_message", text: "only the unit tests" },
          { seq: 4, ts_ms: 3000, type: "tool_result", call_id: "c1", tool: "read_file", ok: true, output: "x", ms: 3 },
          { seq: 5, ts_ms: 64000, type: "model_response", text: "Fixed two tests.", tool_calls: [],
            usage: { input_tokens: 200, output_tokens: 20 } },
          { seq: 6, ts_ms: 70000, type: "user_message", text: "and add a test" },
          { seq: 7, ts_ms: 75000, type: "model_response", text: "Added one.", tool_calls: [],
            usage: { input_tokens: 300, output_tokens: 30 } },
        ];
        await showSessions();
        const rows = [...document.querySelectorAll("#p-sessions li")];
        const listed = rows.map((row) => [
          row.querySelector(".what").textContent,
          row.querySelector(".when").textContent,
          row.classList.contains("chosen"),
        ]);
        rows[1].click();
        for (let n = 0; n < 8; n++) await tick();
        const all = (query) => [...document.querySelectorAll(query)].map((node) => node.textContent);
        return {
          listed,
          opened: made("open_session"),
          said: all(".said"),
          answers: all(".reply"),
          notes: all("li.noted"),
          button: document.getElementById("go-text").textContent,
          time: document.getElementById("p-time").textContent,
          tokens: document.getElementById("tokens-in").textContent,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["listed"],
        serde_json::json!([
            ["write the docs", "just now", true],
            ["fix the failing tests", "3 h ago", false]
        ])
    );
    assert_eq!(
        result["opened"],
        serde_json::json!([{ "workspace": "C:/work", "name": "s1" }])
    );
    // two messages from the person, each with its answer
    assert_eq!(
        result["said"],
        serde_json::json!(["fix the failing tests", "and add a test"])
    );
    assert_eq!(
        result["answers"],
        serde_json::json!(["Fixed two tests.", "Added one."])
    );
    // what was said while it worked is a note that was read, not a message of its own
    let notes = result["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].as_str().unwrap().contains("only the unit tests"));
    assert!(notes[0].as_str().unwrap().contains("Read"));
    // nothing is running, and the figures are the session's own: 63 s and 5 s of work
    assert_eq!(result["button"], "Send");
    assert_eq!(result["time"], "1m 8s");
    assert_eq!(result["tokens"], "600");
}
