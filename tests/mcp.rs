//! Outside tool servers (MCP). Small shell scripts stand in for the servers:
//! one speaks the older protocol with a session, one the newer one without.
#![cfg(unix)]

use ibexx::mcp::{tools_of, Server};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// Where Ibexx keeps what it writes for a folder: in the test's Ibexx folder,
/// never in the folder itself.
fn data(ws: &std::path::Path) -> std::path::PathBuf {
    ibexx::allowed::project_dir(
        &std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ibexx-home"),
        ws,
    )
    .join("store")
}

/// An older server: it knows `initialize`, not `server/discover`.
const OLDER: &str = r#"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$LOG"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}}\n' "$id" ;;
    *'"method":"notifications/initialized"'*) ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"shout","description":"Upper-case a word.","inputSchema":{"type":"object","properties":{"word":{"type":"string"}},"required":["word"]}},{"name":"slow","description":"Pings first.","inputSchema":{"type":"object"}},{"name":"fail","description":"Always fails.","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"slow"'*)
      printf '{"jsonrpc":"2.0","id":"p1","method":"ping"}\n'
      IFS= read -r pong; printf '%s\n' "$pong" >> "$LOG"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"after the ping"}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"snap"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"The page as it looks now."},{"type":"image","data":"iVBORw0KGgo=","mimeType":"image/png"},{"type":"image","data":"R0lGODlh","mimeType":"image/gif"},{"type":"image","data":"AAAA","mimeType":"image/tiff"}]}}
' "$id" ;;
    *'"method":"tools/call"'*'"name":"fail"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"the disk is full"}],"isError":true}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"HELLO"}],"isError":false}}\n' "$id" ;;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"Method not found"}}\n' "$id" ;;
  esac
done
"#;

/// A newer server: no session, every request must name its protocol version.
/// It lists its tools over two pages, and the cursor to the second is "".
const NEWER: &str = r#"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$LOG"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"io.modelcontextprotocol/protocolVersion":"2026-07-28"'*) ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"Invalid params"}}\n' "$id"; continue ;;
  esac
  case "$line" in
    *'"method":"server/discover"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}},"ttlMs":1000,"cacheScope":"private"}}\n' "$id" ;;
    *'"method":"tools/list"'*'"cursor":""'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","tools":[{"name":"second","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","tools":[{"name":"first","description":"The first one.","inputSchema":{"type":"object"}}],"nextCursor":""}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"second"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"input_required","inputRequests":{}}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","content":[{"type":"text","text":"from the newer server"}],"isError":false}}\n' "$id" ;;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"Method not found"}}\n' "$id" ;;
  esac
done
"#;

/// An older server that says nothing at all to a request it does not know.
const SILENT: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"quiet","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"only","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
  esac
done
"#;

struct Fake {
    _guard: TempDir,
    ws: PathBuf,
    command: String,
    log: PathBuf,
}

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

fn fake(script: &str) -> Fake {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let log = root.join("requests.log");
    let path = root.join("server.sh");
    fs::write(&path, script).unwrap();
    Fake {
        command: format!("LOG='{}' sh '{}'", log.display(), path.display()),
        _guard: dir,
        ws,
        log,
    }
}

fn requests(fake: &Fake) -> Vec<String> {
    fs::read_to_string(&fake.log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn an_older_server_is_greeted_with_a_session_and_its_tool_runs() {
    let fake = fake(OLDER);
    let server = Server::start("fake", &fake.command, &fake.ws).unwrap();
    assert!(!server.modern());

    let tools = server.tools().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["shout", "slow", "fail"]);
    assert_eq!(tools[0].description, "Upper-case a word.");
    assert_eq!(tools[0].schema["required"], json!(["word"]));

    assert_eq!(
        server.call("shout", &json!({"word": "hello"})).unwrap(),
        "HELLO"
    );
    let sent = requests(&fake);
    let methods: Vec<&str> = sent
        .iter()
        .map(|line| {
            [
                "server/discover",
                "initialize",
                "notifications/initialized",
                "tools/list",
                "tools/call",
            ]
            .into_iter()
            .find(|m| line.contains(&format!("\"method\":\"{m}\"")))
            .unwrap_or("other")
        })
        .collect();
    assert_eq!(
        methods,
        vec![
            "server/discover",
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call"
        ]
    );
    assert!(
        sent[4].contains(r#""arguments":{"word":"hello"}"#),
        "{}",
        sent[4]
    );
    assert!(
        !sent[4].contains("io.modelcontextprotocol"),
        "an older server is not sent the newer protocol's fields"
    );
}

#[test]
fn a_newer_server_gets_no_session_and_every_request_names_the_version() {
    let fake = fake(NEWER);
    let server = Server::start("fake", &fake.command, &fake.ws).unwrap();
    assert!(server.modern());

    let names: Vec<String> = server
        .tools()
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(
        names,
        vec!["first", "second"],
        "an empty cursor is followed"
    );
    assert_eq!(
        server.call("first", &json!({})).unwrap(),
        "from the newer server"
    );

    let sent = requests(&fake);
    assert!(sent
        .iter()
        .all(|l| !l.contains("\"method\":\"initialize\"")));
    assert!(sent
        .iter()
        .all(|l| l.contains(r#""io.modelcontextprotocol/protocolVersion":"2026-07-28""#)));
    assert!(sent
        .iter()
        .all(|l| l.contains(r#""io.modelcontextprotocol/clientCapabilities":{}"#)));
}

#[test]
fn a_server_that_ignores_the_newer_greeting_is_still_reached_the_older_way() {
    let fake = fake(SILENT);
    let server = Server::start("quiet", &fake.command, &fake.ws).unwrap();
    assert!(!server.modern());
    assert_eq!(server.tools().unwrap()[0].name, "only");
}

#[test]
fn a_tool_that_reports_failure_comes_back_as_an_error_with_its_words() {
    let fake = fake(OLDER);
    let server = Server::start("fake", &fake.command, &fake.ws).unwrap();
    let error = server.call("fail", &json!({})).unwrap_err();
    assert_eq!(error.to_string(), "the disk is full");
}

#[test]
fn a_ping_from_the_server_in_the_middle_of_a_call_is_answered() {
    let fake = fake(OLDER);
    let server = Server::start("fake", &fake.command, &fake.ws).unwrap();
    assert_eq!(server.call("slow", &json!({})).unwrap(), "after the ping");
    let sent = requests(&fake);
    let pong = sent.last().unwrap();
    assert!(
        pong.contains(r#""id":"p1""#) && pong.contains(r#""result":{}"#),
        "{pong}"
    );
}

#[test]
fn a_tool_that_asks_the_person_for_input_is_reported_not_hung_on() {
    let fake = fake(NEWER);
    let server = Server::start("fake", &fake.command, &fake.ws).unwrap();
    let error = server.call("second", &json!({})).unwrap_err();
    assert!(
        error.to_string().contains("asked the person for input"),
        "{error}"
    );
}

#[test]
fn a_command_that_is_not_a_server_is_an_error_that_names_it() {
    let (_guard, ws) = {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().canonicalize().unwrap();
        (dir, ws)
    };
    let error = Server::start("broken", "exit 0", &ws).err().unwrap();
    assert!(format!("{error:#}").contains("`broken`"), "{error:#}");
}

#[test]
fn tools_are_named_after_their_server_and_take_the_effect_they_are_given() {
    use ibexx::effects::Effect;
    let fake = fake(OLDER);
    let server = Server::start("my files", &fake.command, &fake.ws).unwrap();
    let tools = tools_of(&server, Effect::Irreversible).unwrap();
    assert_eq!(tools[0].name(), "my_files__shout");
    assert!(tools[0]
        .description()
        .starts_with("From the outside tool server `my files`."));
    assert_eq!(tools[0].effect(&json!({})), Effect::Irreversible);
    // the app's own browser helper is registered as what it is for
    let browser = tools_of(&server, Effect::Network).unwrap();
    assert_eq!(browser[0].effect(&json!({})), Effect::Network);
}

// ------------------------------------------------------------ the binary

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run(fake: &Fake, extra: &[&str]) -> Output {
    let script = fake.ws.parent().unwrap().join("script.json");
    fs::write(
        &script,
        json!([
            {"tool_calls": [{"name": "fake__shout", "args": {"word": "hello"}}]},
            {"text": "done"}
        ])
        .to_string(),
    )
    .unwrap();
    program()
        .arg("--workspace")
        .arg(&fake.ws)
        .args(["run", "shout hello", "--script", script.to_str().unwrap()])
        .args(["--mcp", &format!("fake={}", fake.command)])
        .args(extra)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn events(ws: &Path) -> String {
    let sessions = data(ws).join("sessions");
    let dir = fs::read_dir(sessions)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::read_to_string(dir.join("events.jsonl")).unwrap()
}

#[test]
fn a_server_tool_call_is_declined_unless_its_effect_is_allowed() {
    let fake = fake(OLDER);
    let out = run(&fake, &[]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let log = events(&fake.ws);
    assert!(log.contains("which was not approved"), "{log}");
    assert!(!log.contains("HELLO"), "{log}");
    assert!(
        requests(&fake).iter().all(|l| !l.contains("tools/call")),
        "a declined call never reaches the server"
    );
}

#[test]
fn allowing_the_network_does_not_let_an_outside_tool_run() {
    // a server can do anything its command can: write files, run programs.
    // allowing the network covered all of that without a question.
    let fake = fake(OLDER);
    let out = run(&fake, &["--allow", "read,network"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let log = events(&fake.ws);
    assert!(log.contains("which was not approved"), "{log}");
    assert!(
        requests(&fake).iter().all(|l| !l.contains("tools/call")),
        "the server was called"
    );
}

#[test]
fn a_server_tool_call_runs_when_it_is_allowed_the_way_a_command_is() {
    let fake = fake(OLDER);
    let out = run(&fake, &["--allow", "read,irreversible"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let log = events(&fake.ws);
    assert!(log.contains(r#""effect":"irreversible""#), "{log}");
    assert!(log.contains("HELLO"), "{log}");
}

#[test]
fn a_server_is_refused_when_paths_are_hidden() {
    let fake = fake(OLDER);
    fs::write(fake.ws.join("secret.txt"), "s").unwrap();
    let out = run(&fake, &["--hide", "secret.txt"]);
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("--mcp cannot be used with --hide"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_picture_a_tool_hands_back_reaches_the_model_as_a_picture() {
    let fake = fake(OLDER);
    let server = Server::start("fake", &fake.command, &fake.ws).unwrap();

    let (text, image) = server.call_full("snap", &json!({})).unwrap();

    // the first picture goes along as a picture, in the form a model takes
    let image = image.expect("the picture");
    assert_eq!(image.media_type, "image/png");
    assert_eq!(image.data, "iVBORw0KGgo=");
    // the words say so, and say what was left out: a second picture, and a kind no model takes
    assert_eq!(
        text,
        "The page as it looks now.\n[A picture came with this. It is shown to you beside this line, if you can see pictures.]\n[image content left out]\n[image content left out]"
    );
    // asked for words only, the same call gives the words
    assert_eq!(server.call("snap", &json!({})).unwrap(), text);
}

#[test]
fn a_server_that_will_not_start_a_session_is_stopped_not_left_running() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (script, pid_file) = (root.join("server.sh"), root.join("pid"));
    // refuses every request, and once its input is closed it runs on anyway
    fs::write(
        &script,
        r#"
echo $$ > "$PIDFILE"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"no"}}\n' "$id"
done
while true; do sleep 1; done
"#,
    )
    .unwrap();
    let command = format!("PIDFILE='{}' sh '{}'", pid_file.display(), script.display());
    let error = Server::start("stubborn", &command, &root).err().unwrap();
    assert!(format!("{error:#}").contains("refused"), "{error:#}");
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let alive = Command::new("kill")
        .args(["-0", &pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(!alive, "the server that did not start is still running");
}

#[test]
fn servers_are_started_side_by_side_and_answered_in_order() {
    // each takes two seconds to come up; one after another that was four
    let one = fake(&format!("sleep 2\n{NEWER}"));
    let two = fake(&format!("sleep 2\n{NEWER}"));
    let began = std::time::Instant::now();
    let started = ibexx::mcp::start_all(
        &[
            ("one", one.command.as_str()),
            ("broken", "exit 0"),
            ("two", two.command.as_str()),
        ],
        &one.ws,
    );
    assert!(
        began.elapsed() < std::time::Duration::from_millis(3500),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(started.len(), 3);
    assert_eq!(started[0].as_ref().unwrap().name(), "one");
    assert!(format!("{:#}", started[1].as_ref().err().unwrap()).contains("`broken`"));
    assert_eq!(started[2].as_ref().unwrap().name(), "two");
}
