//! A tool server at an address: the older protocol's session over HTTP,
//! answers as JSON or as a stream of events, the session named on every
//! later request and ended when the client is done.

use ibexx::mcp::Server;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

/// What the stand-in server was sent: each request's method, and the session
/// and protocol version it named.
#[derive(Default, Debug)]
struct Seen {
    requests: Vec<(String, Option<String>, Option<String>)>,
    deleted: Option<String>,
}

fn serve(streamed: bool) -> (String, Arc<Mutex<Seen>>) {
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
