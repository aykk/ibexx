//! A tool server at an address: the older protocol's session over HTTP,
//! answers as JSON or as a stream of events, the session named on every
//! later request and ended when the client is done. And the person's own
//! headers: sent with every request, filled in from the environment, never
//! over plain http to another machine, and never along a redirect.

use ibexx::mcp::{fill, headers_for, Server};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

/// What the stand-in server was sent: each request's method, and the session
/// and protocol version it named.
#[derive(Default, Debug)]
struct Seen {
    requests: Vec<(String, Option<String>, Option<String>)>,
    deleted: Option<String>,
    /// the Authorization header of each request, the last one's included
    auth: Vec<Option<String>>,
    /// every request line, whatever it asked for
    lines: Vec<String>,
}

fn serve(streamed: bool) -> (String, Arc<Mutex<Seen>>) {
    serve_at(streamed, None)
}

/// As `serve`. With `elsewhere`, every POST is answered with a redirect there.
fn serve_at(streamed: bool, elsewhere: Option<String>) -> (String, Arc<Mutex<Seen>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Seen::default()));
    let log = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            if reader.read_line(&mut first).is_err() {
                continue;
            }
            let mut headers = std::collections::HashMap::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim_end();
                if line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    headers.insert(name.trim().to_lowercase(), value.trim().to_string());
                }
            }
            {
                let mut log = log.lock().unwrap();
                log.auth.push(headers.get("authorization").cloned());
                log.lines.push(first.trim().to_string());
            }
            if first.starts_with("DELETE") {
                log.lock().unwrap().deleted = headers.get("mcp-session-id").cloned();
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                );
                continue;
            }
            let length: usize = headers
                .get("content-length")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            if let Some(elsewhere) = &elsewhere {
                let _ = stream.write_all(
                    format!("HTTP/1.1 302 Found\r\nlocation: {elsewhere}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").as_bytes(),
                );
                continue;
            }
            let message: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let method = message["method"].as_str().unwrap_or("").to_string();
            let id = message["id"].clone();
            log.lock().unwrap().requests.push((
                method.clone(),
                headers.get("mcp-session-id").cloned(),
                headers.get("mcp-protocol-version").cloned(),
            ));
            // a notification or the client's answer to a request of ours
            if id.is_null() || message.get("method").is_none() {
                let _ = stream.write_all(
                    b"HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                );
                continue;
            }
            let result = match method.as_str() {
                // an older server: it does not know the newer greeting
                "server/discover" => {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "unknown method"}})
                }
                "initialize" => {
                    json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}, "serverInfo": {"name": "relay"}}})
                }
                "tools/list" => {
                    json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [{"name": "echo", "description": "Says it back.", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}})
                }
                "tools/call" => {
                    json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": format!("said: {}", message["params"]["arguments"]["text"].as_str().unwrap_or(""))}]}})
                }
                _ => {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "unknown method"}})
                }
            };
            let session = if method == "initialize" {
                "mcp-session-id: abc\r\n"
            } else {
                ""
            };
            let response = if streamed && method != "server/discover" {
                // a request of the server's own comes first in the stream
                let ping = json!({"jsonrpc": "2.0", "id": "p1", "method": "ping"});
                let events =
                    format!("event: message\ndata: {ping}\n\nevent: message\ndata: {result}\n\n");
                format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n{session}connection: close\r\n\r\n{events}")
            } else {
                let text = result.to_string();
                format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n{session}content-length: {}\r\nconnection: close\r\n\r\n{text}", text.len())
            };
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (url, seen)
}

fn check(streamed: bool) {
    let (url, seen) = serve(streamed);
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start("relay", &url, dir.path()).unwrap();
    assert!(
        !server.modern(),
        "an older server was taken for a newer one"
    );
    let tools = server.tools().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "echo");
    assert_eq!(
        server.call("echo", &json!({"text": "hi"})).unwrap(),
        "said: hi"
    );
    drop(server);
    let seen = seen.lock().unwrap();
    let after: Vec<&(String, Option<String>, Option<String>)> = seen
        .requests
        .iter()
        .skip_while(|(method, _, _)| method != "initialize")
        .skip(1)
        .collect();
    assert!(!after.is_empty());
    for (method, session, version) in after {
        assert_eq!(
            session.as_deref(),
            Some("abc"),
            "{method} did not name the session"
        );
        assert_eq!(
            version.as_deref(),
            Some("2025-11-25"),
            "{method} did not name the version"
        );
    }
    assert_eq!(
        seen.deleted.as_deref(),
        Some("abc"),
        "the session was not ended"
    );
    if streamed {
        assert!(
            seen.requests.iter().any(|(method, _, _)| method.is_empty()),
            "the server's ping went unanswered"
        );
    }
}

#[test]
fn a_tool_server_at_an_address_answering_in_json_lists_and_runs_its_tools() {
    check(false);
}

#[test]
fn a_tool_server_at_an_address_answering_in_a_stream_lists_and_runs_its_tools() {
    check(true);
}

#[test]
fn a_tool_server_at_an_address_that_is_not_there_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    drop(listener);
    let error = match Server::start("gone", &url, dir.path()) {
        Ok(_) => panic!("a server that is not there was reached"),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.contains("gone"), "{error}");
}

fn bearer(token: &str) -> Vec<(String, String)> {
    vec![("Authorization".to_string(), format!("Bearer {token}"))]
}

#[test]
fn the_persons_headers_go_with_every_request_and_with_the_end_of_the_session() {
    let (url, seen) = serve(false);
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start_with("relay", &url, dir.path(), &bearer("t0k")).unwrap();
    server.tools().unwrap();
    assert_eq!(
        server.call("echo", &json!({"text": "hi"})).unwrap(),
        "said: hi"
    );
    drop(server);
    let seen = seen.lock().unwrap();
    assert!(seen.auth.len() >= 5, "{seen:?}");
    for (line, auth) in seen.lines.iter().zip(&seen.auth) {
        assert_eq!(auth.as_deref(), Some("Bearer t0k"), "{line}");
    }
    assert!(seen.lines.last().unwrap().starts_with("DELETE"), "{seen:?}");
}

#[test]
fn a_header_is_filled_in_from_the_environment_and_its_variable_is_kept_from_commands() {
    let look = |name: &str| (name == "IBEXX_TEST_RELAY_TOKEN").then(|| "s3cret".to_string());
    let mut kept = BTreeMap::new();
    kept.insert(
        "relay".to_string(),
        BTreeMap::from([
            (
                "Authorization".to_string(),
                "Bearer ${IBEXX_TEST_RELAY_TOKEN}".to_string(),
            ),
            ("X-Team".to_string(), "blue".to_string()),
        ]),
    );
    let headers = headers_for("relay", &kept, &[], &look).unwrap();
    assert_eq!(
        headers,
        vec![
            ("Authorization".to_string(), "Bearer s3cret".to_string()),
            ("X-Team".to_string(), "blue".to_string())
        ]
    );
    // another server's headers are not this one's
    assert!(headers_for("files", &kept, &[], &look).unwrap().is_empty());
    // given this time: it replaces the kept one of the same name, whatever its case
    let given = [
        "relay=authorization: Bearer other".to_string(),
        "files=X-A: b".to_string(),
    ];
    let headers = headers_for("relay", &kept, &given, &look).unwrap();
    assert_eq!(
        headers,
        vec![
            ("X-Team".to_string(), "blue".to_string()),
            ("authorization".to_string(), "Bearer other".to_string())
        ]
    );
    // the variable that held the token is not handed to the agent's commands
    let mut command = Command::new("anything");
    command.env("IBEXX_TEST_RELAY_TOKEN", "s3cret");
    ibexx::tools::without_keys(&mut command);
    let handed: Vec<_> = command
        .get_envs()
        .filter(|(name, _)| *name == "IBEXX_TEST_RELAY_TOKEN")
        .collect();
    assert_eq!(handed.len(), 1);
    assert!(handed[0].1.is_none(), "the token's variable was handed on");
}

#[test]
fn a_header_that_cannot_be_made_is_said_without_its_value() {
    let none = |_: &str| None;
    let kept = |header: &str, value: &str| {
        BTreeMap::from([(
            "relay".to_string(),
            BTreeMap::from([(header.to_string(), value.to_string())]),
        )])
    };
    let error = |header: &str, value: &str| {
        format!(
            "{:#}",
            headers_for("relay", &kept(header, value), &[], &none).unwrap_err()
        )
    };
    let unset = error("Authorization", "Bearer ${NOT_SET_ANYWHERE}");
    assert!(
        unset.contains("the environment variable NOT_SET_ANYWHERE is not set"),
        "{unset}"
    );
    assert!(unset.contains("relay"), "{unset}");
    assert!(error("Authorization", "Bearer ${OPEN").contains("not closed"));
    assert!(error("Authorization", "Bearer ${a b}").contains("does not name"));
    assert!(error("Mcp-Session-Id", "mine").contains("set by Ibexx itself"));
    assert!(error("Bad Name", "x").contains("not a header's name"));
    // a value with a line break would start a header of its own
    let split = error("X-A", "one\r\nX-B: two");
    assert!(split.contains("line break"), "{split}");
    assert!(!split.contains("two"), "{split}");
    assert_eq!(
        fill("a ${ONE} b ${TWO}", &|name: &str| Some(name.to_lowercase())).unwrap(),
        (
            "a one b two".to_string(),
            vec!["ONE".to_string(), "TWO".to_string()]
        )
    );
}

#[test]
fn headers_are_not_sent_over_plain_http_to_another_machine_or_to_a_command() {
    let dir = tempfile::tempdir().unwrap();
    let start =
        |command: &str| match Server::start_with("relay", command, dir.path(), &bearer("t0k")) {
            Ok(_) => panic!("{command} was started with headers"),
            Err(error) => format!("{error:#}"),
        };
    // refused before anything is sent: the name does not even resolve
    let far = start("http://tools.example.invalid/mcp");
    assert!(far.contains("give an https:// address"), "{far}");
    let command = start("echo hello");
    assert!(command.contains("is a command"), "{command}");
}

#[test]
fn a_redirect_is_refused_and_the_headers_go_nowhere_else() {
    let (other, other_seen) = serve(false);
    let (url, seen) = serve_at(false, Some(other.clone()));
    let dir = tempfile::tempdir().unwrap();
    let headers = vec![("X-Api-Key".to_string(), "t0k".to_string())];
    let error = match Server::start_with("relay", &url, dir.path(), &headers) {
        Ok(_) => panic!("a server that only redirects was started"),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.contains("302"), "{error}");
    assert!(error.contains(&other), "{error}");
    assert!(!seen.lock().unwrap().lines.is_empty());
    assert!(
        other_seen.lock().unwrap().lines.is_empty(),
        "the redirect was followed: {:?}",
        other_seen.lock().unwrap()
    );
}

#[test]
fn the_command_line_sends_a_header_named_with_a_variable() {
    let (url, seen) = serve(false);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let script = root.join("script.json");
    std::fs::write(&script, r#"[{"text": "done"}]"#).unwrap();
    let run = |token: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ibexx"));
        // a key or gateway of the machine running the tests never reaches a run
        command
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_BASE_URL");
        command
            .env("IBEXX_HOME", root.join("home"))
            .env_remove("IBEXX_TEST_CLI_TOKEN")
            .stdin(Stdio::null())
            .arg("--workspace")
            .arg(&ws)
            .args(["run", "look", "--no-topo", "--script"])
            .arg(&script)
            .arg("--mcp")
            .arg(format!("relay={url}"))
            .args([
                "--mcp-header",
                "relay=Authorization: Bearer ${IBEXX_TEST_CLI_TOKEN}",
            ]);
        if let Some(token) = token {
            command.env("IBEXX_TEST_CLI_TOKEN", token);
        }
        command.output().unwrap()
    };
    let without = run(None);
    assert!(!without.status.success());
    let said = String::from_utf8_lossy(&without.stderr);
    assert!(
        said.contains("the environment variable IBEXX_TEST_CLI_TOKEN is not set"),
        "{said}"
    );
    assert!(
        seen.lock().unwrap().lines.is_empty(),
        "a request went out without its token"
    );
    let with = run(Some("s3cret"));
    assert!(
        with.status.success(),
        "{}",
        String::from_utf8_lossy(&with.stderr)
    );
    let seen = seen.lock().unwrap();
    assert!(!seen.auth.is_empty());
    assert!(
        seen.auth
            .iter()
            .all(|auth| auth.as_deref() == Some("Bearer s3cret")),
        "{seen:?}"
    );
}

#[test]
fn a_header_with_a_character_a_request_cannot_carry_is_refused_by_its_name_alone() {
    let kept = |value: &str| {
        BTreeMap::from([(
            "relay".to_string(),
            BTreeMap::from([("Authorization".to_string(), value.to_string())]),
        )])
    };
    // a no-break space behind the token, a zero-width space, a typographic quote: pasted, not seen
    for value in [
        "Bearer s3cret-t0ken\u{a0}",
        "Bearer s3cret\u{200b}-t0ken",
        "Bearer \u{2019}s3cret-t0ken",
    ] {
        let error = format!(
            "{:#}",
            headers_for("relay", &kept(value), &[], &|_| None).unwrap_err()
        );
        assert!(error.contains("Authorization"), "{error}");
        assert!(error.contains("cannot carry"), "{error}");
        assert!(
            !error.contains("s3cret"),
            "the token is in the error: {error}"
        );
    }
    // a tab and plain signs are fine
    assert!(headers_for("relay", &kept("Bearer a.b-c_d~e\tf"), &[], &|_| None).is_ok());
}

#[test]
fn a_login_in_the_address_is_a_secret_as_a_header_is_and_is_not_shown() {
    let dir = tempfile::tempdir().unwrap();
    let start = |address: &str| match Server::start("relay", address, dir.path()) {
        Ok(_) => panic!("{address} was started"),
        Err(error) => format!("{error:#}"),
    };
    // over plain http to another machine: refused before anything is sent
    let far = start("http://ada:hunter2@tools.example.invalid/mcp");
    assert!(far.contains("give an https:// address"), "{far}");
    assert!(!far.contains("hunter2"), "{far}");
    // to this machine it may go, and when nothing answers, neither the login
    // nor a token after the `?` is in what is said
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let gone = start(&format!(
        "http://ada:hunter2@127.0.0.1:{port}/mcp?token=t0p-s3cret"
    ));
    assert!(gone.contains(&format!("127.0.0.1:{port}/mcp")), "{gone}");
    assert!(
        !gone.contains("hunter2") && !gone.contains("t0p-s3cret") && !gone.contains("ada"),
        "{gone}"
    );
}

#[test]
fn an_address_is_an_address_whatever_the_case_of_its_letters() {
    let (url, seen) = serve(false);
    let dir = tempfile::tempdir().unwrap();
    let shouted = url.replacen("http://", "HTTP://", 1);
    let server = Server::start("relay", &shouted, dir.path()).unwrap();
    assert_eq!(server.tools().unwrap()[0].name, "echo");
    assert!(!seen.lock().unwrap().lines.is_empty());
}

#[test]
fn headers_kept_in_the_settings_go_to_the_address_kept_with_them_and_to_no_other() {
    let (kept_url, kept_seen) = serve(false);
    let (other_url, other_seen) = serve(false);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (ws, home) = (root.join("ws"), root.join("home"));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("settings.json"),
        json!({"mcp": [format!("relay={kept_url}")], "mcp_headers": {"relay": {"Authorization": "Bearer kept-t0ken"}}}).to_string(),
    )
    .unwrap();
    let script = root.join("script.json");
    std::fs::write(&script, r#"[{"text": "done"}]"#).unwrap();
    let run = |more: &[String]| {
        Command::new(env!("CARGO_BIN_EXE_ibexx"))
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_BASE_URL")
            .env("IBEXX_HOME", &home)
            .stdin(Stdio::null())
            .arg("--workspace")
            .arg(&ws)
            .args(["run", "look", "--no-topo", "--script"])
            .arg(&script)
            .args(more)
            .output()
            .unwrap()
    };
    // the server of the settings, at its own address: the token goes with every request
    let out = run(&["--mcp".to_string(), format!("relay={kept_url}")]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    {
        let seen = kept_seen.lock().unwrap();
        assert!(!seen.auth.is_empty());
        assert!(
            seen.auth
                .iter()
                .all(|auth| auth.as_deref() == Some("Bearer kept-t0ken")),
            "{seen:?}"
        );
    }
    // the same name at another address, given for this run: the kept token stays home
    let out = run(&["--mcp".to_string(), format!("relay={other_url}")]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let seen = other_seen.lock().unwrap();
    assert!(!seen.auth.is_empty(), "the other server was not reached");
    assert!(
        seen.auth.iter().all(Option::is_none),
        "the kept token went to another address: {seen:?}"
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("are not sent to this one"), "{said}");
}
