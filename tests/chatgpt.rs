//! The adapter that runs requests on a signed-in ChatGPT plan: what it sends
//! to the Responses API, how it reads the streamed answer, and that a request
//! only ever adds to the end of the one before it.

use ibexx::auth::Endpoints;
use ibexx::model::{ChatGpt, Completion, Message, Model, ToolSpec};
use ibexx::tools::ToolCall;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use tempfile::TempDir;

struct Reply {
    status: u16,
    body: String,
}

/// A streamed answer: one server-sent event per value.
fn stream(events: &[Value]) -> Reply {
    let body: String = events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect();
    Reply { status: 200, body }
}

fn failure(status: u16, body: Value) -> Reply {
    Reply {
        status,
        body: body.to_string(),
    }
}

/// Answers one request per reply, in order, and hands back what it was sent:
/// the request line and headers in lower case, and the body.
fn stub(replies: Vec<Reply>) -> (String, mpsc::Receiver<(String, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                head.push_str(&lower);
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            tx.send((head, serde_json::from_slice(&body).unwrap()))
                .unwrap();
            let kind = if reply.status == 200 {
                "text/event-stream"
            } else {
                "application/json"
            };
            let response = format!(
                "HTTP/1.1 {} Stub\r\ncontent-type: {kind}\r\nretry-after: 0\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                reply.status,
                reply.body.len(),
                reply.body
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });
    (format!("http://{addr}"), rx)
}

/// A sign-in on disk whose token is good for a long while yet.
fn signed_in() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("auth.json");
    let account = json!({"chatgpt": {
        "host_id": "urn:uuid:00000000-0000-4000-8000-000000000000",
        "client_id": "oaiapp_issued",
        "access_token": "access-1",
        "refresh_token": "refresh-1",
        "scope": "openid chatgpt.tokens.use.direct",
        "expires_at": 4_000_000_000u64
    }});
    fs::write(&file, account.to_string()).unwrap();
    (dir, file)
}

fn model(base: &str, file: &Path) -> ChatGpt {
    let mut model = ChatGpt::new("test-model", file.to_path_buf());
    model.endpoints = Endpoints {
        authorize: "https://signin.invalid/authorize".into(),
        token: format!("{base}/token"),
        discovery: format!("{base}/discovery"),
        api: base.into(),
    };
    model
}

fn tools() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "read_file".into(),
        description: "Read a file.".into(),
        schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
    }]
}

/// Sealed reasoning, as it comes back when nothing is stored on OpenAI's side.
fn reasoning(n: u32) -> Value {
    json!({"type": "reasoning", "id": format!("rs_{n}"), "summary": [], "encrypted_content": format!("sealed-{n}")})
}

fn said(n: u32, text: &str) -> Value {
    json!({"type": "message", "id": format!("msg_{n}"), "role": "assistant", "status": "completed", "phase": "commentary",
           "content": [{"type": "output_text", "text": text, "annotations": []}]})
}

fn call(n: u32, path: &str) -> Value {
    json!({"type": "function_call", "id": format!("fc_{n}"), "call_id": format!("call_{n}"), "name": "read_file",
           "namespace": "ibexx", "arguments": json!({"path": path}).to_string(), "status": "completed"})
}

/// The events of an answer made of these items.
fn answer(items: &[Value]) -> Vec<Value> {
    let mut events = vec![json!({"type": "response.created", "response": {"id": "resp_1"}})];
    for item in items {
        // pieces arrive first and are of no use once the finished item is there
        events.push(json!({"type": "response.output_item.added", "item": {"type": item["type"]}}));
        events.push(json!({"type": "response.output_item.done", "item": item}));
    }
    events.push(
        json!({"type": "response.completed", "response": {"id": "resp_1", "usage": {
            "input_tokens": 1320,
            "input_tokens_details": {"cached_tokens": 1000},
            "output_tokens": 12,
            "output_tokens_details": {"reasoning_tokens": 4},
            "total_tokens": 1332
        }}}),
    );
    events
}

fn parsed(items: &[Value]) -> Completion {
    ChatGpt::parse_stream(stream(&answer(items)).body.as_bytes()).unwrap()
}

#[test]
fn the_plan_adapter_sends_and_parses_the_expected_shapes() {
    let (_guard, file) = signed_in();
    let (base, received) = stub(vec![stream(&answer(&[
        reasoning(1),
        said(1, "Looking."),
        call(1, "src/lib.rs"),
    ]))]);
    let earlier = ToolCall {
        id: "call_0".into(),
        name: "read_file".into(),
        args: json!({"path": "a.txt"}),
    };
    let messages = vec![
        Message::system("be brief"),
        Message::user("look around"),
        Message::assistant(Some("On it.".into()), vec![earlier]),
        Message::tool("call_0", "first"),
        Message::user("Only touch the docs folder."),
    ];

    let completion = model(&base, &file).complete(&messages, &tools()).unwrap();
    assert_eq!(completion.text.as_deref(), Some("Looking."));
    assert_eq!(completion.tool_calls.len(), 1);
    assert_eq!(completion.tool_calls[0].id, "call_1");
    assert_eq!(completion.tool_calls[0].name, "read_file");
    assert_eq!(completion.tool_calls[0].args, json!({"path": "src/lib.rs"}));
    assert_eq!(completion.usage.input_tokens, 1320);
    assert_eq!(completion.usage.cache_read_tokens, 1000);
    assert_eq!(completion.usage.output_tokens, 12);

    let (head, sent) = received.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(head.starts_with("post /responses "), "{head}");
    assert!(head.contains("authorization: bearer access-1"), "{head}");
    assert_eq!(sent["model"], "test-model");
    // both are required on the plan route
    assert_eq!(sent["store"], false);
    assert_eq!(sent["stream"], true);
    assert_eq!(sent["instructions"], "be brief");
    // nothing this route refuses
    for refused in [
        "max_output_tokens",
        "temperature",
        "previous_response_id",
        "metadata",
    ] {
        assert!(sent.get(refused).is_none(), "{refused}");
    }
    // function tools travel inside one group
    assert_eq!(sent["tools"].as_array().unwrap().len(), 1);
    assert_eq!(sent["tools"][0]["type"], "namespace");
    assert_eq!(sent["tools"][0]["name"], "ibexx");
    assert_eq!(
        sent["tools"][0]["tools"],
        json!([{
            "type": "function",
            "name": "read_file",
            "description": "Read a file.",
            "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
        }])
    );
    assert_eq!(
        sent["input"],
        json!([
            {"role": "user", "content": "look around"},
            {"role": "assistant", "content": "On it."},
            {"type": "function_call", "call_id": "call_0", "name": "read_file", "namespace": "ibexx", "arguments": "{\"path\":\"a.txt\"}"},
            {"type": "function_call_output", "call_id": "call_0", "output": "first"},
            {"role": "user", "content": "Only touch the docs folder."}
        ])
    );
}

#[test]
fn sealed_reasoning_and_every_other_item_go_back_exactly_as_they_came() {
    let items = [reasoning(1), said(1, "Looking."), call(1, "a.txt")];
    let messages = vec![
        Message::user("look"),
        Message::reply(&parsed(&items)),
        Message::tool("call_1", "contents"),
    ];
    let (_guard, file) = signed_in();
    let body = model("http://unused", &file).request_body(&messages, &tools());
    let input = body["input"].as_array().unwrap();
    assert_eq!(input[1..4], items);
    assert_eq!(
        input[4],
        json!({"type": "function_call_output", "call_id": "call_1", "output": "contents"})
    );
}

#[test]
fn every_request_repeats_the_one_before_it_and_only_adds_to_its_end() {
    let (_guard, file) = signed_in();
    let model = model("http://unused", &file);
    let tools = tools();
    let mut messages = vec![Message::system("be brief"), Message::user("fix the bug")];
    let mut bodies = vec![model.request_body(&messages, &tools)];

    messages.push(Message::reply(&parsed(&[
        reasoning(1),
        said(1, "Reading."),
        call(1, "a.txt"),
        call(2, "b.txt"),
    ])));
    messages.push(Message::tool("call_1", "a"));
    messages.push(Message::tool("call_2", "b"));
    messages.push(Message::user("Leave b.txt alone."));
    bodies.push(model.request_body(&messages, &tools));

    messages.push(Message::reply(&parsed(&[reasoning(2), call(3, "c.txt")])));
    messages.push(Message::tool("call_3", "c"));
    bodies.push(model.request_body(&messages, &tools));

    messages.push(Message::reply(&parsed(&[said(2, "Fixed.")])));
    // the conversation is saved and carried on by a new process
    let saved = serde_json::to_vec(&messages).unwrap();
    let mut messages: Vec<Message> = serde_json::from_slice(&saved).unwrap();
    messages.push(Message::user("now the tests"));
    bodies.push(model.request_body(&messages, &tools));

    for pair in bodies.windows(2) {
        let (before, after) = (&pair[0], &pair[1]);
        assert_eq!(before["instructions"], after["instructions"]);
        assert_eq!(before["tools"], after["tools"]);
        let (before, after) = (
            before["input"].as_array().unwrap(),
            after["input"].as_array().unwrap(),
        );
        assert!(after.len() > before.len());
        assert_eq!(before[..], after[..before.len()], "an earlier item changed");
    }
    let last = bodies.last().unwrap().to_string();
    for sealed in ["sealed-1", "sealed-2"] {
        assert!(last.contains(sealed), "{sealed} was dropped");
    }
}

#[test]
fn a_turn_kept_by_another_provider_is_rebuilt_not_replayed() {
    // what the Anthropic adapter keeps: blocks the Responses API would not know
    let mut theirs = Message::assistant(Some("Looked.".into()), Vec::new());
    theirs.raw = Some(
        json!([{"type": "thinking", "thinking": "", "signature": "sig-1"}, {"type": "text", "text": "Looked."}]),
    );
    let (_guard, file) = signed_in();
    let body = model("http://unused", &file).request_body(
        &[Message::user("look"), theirs, Message::user("and now?")],
        &tools(),
    );
    assert_eq!(
        body["input"],
        json!([
            {"role": "user", "content": "look"},
            {"role": "assistant", "content": "Looked."},
            {"role": "user", "content": "and now?"}
        ])
    );
}

#[test]
fn only_a_completed_answer_counts() {
    let read = |events: &[Value]| ChatGpt::parse_stream(stream(events).body.as_bytes());

    // the stream ends without saying it completed
    let mut cut = answer(&[said(1, "Half an ans")]);
    cut.pop();
    assert!(read(&cut)
        .unwrap_err()
        .to_string()
        .contains("stopped before"));

    // the plan is at its limit, said after the stream opened
    let failed = [
        json!({"type": "response.created", "response": {"id": "resp_1"}}),
        json!({"type": "response.failed", "response": {"error": {"code": "subscription_sharing_usage_limit_exceeded", "message": "limit"}}}),
    ];
    let error = read(&failed).unwrap_err().to_string();
    assert!(
        error.contains("usage limit") && error.contains("chatgpt.com/settings/usage"),
        "{error}"
    );

    // cut off in the middle of a tool call: never run it
    let mut incomplete = answer(&[call(1, "a.txt")]);
    incomplete.pop();
    incomplete.push(json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": "max_output_tokens"}}}));
    assert!(read(&incomplete)
        .unwrap_err()
        .to_string()
        .contains("cut off"));

    // cut off text is still worth showing
    let mut partial = answer(&[said(1, "The first half")]);
    partial.pop();
    partial.push(json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": "max_output_tokens"}}}));
    assert_eq!(
        read(&partial).unwrap().text.as_deref(),
        Some("The first half")
    );

    let error = read(&[json!({"type": "error", "code": "server_error", "message": "boom"})])
        .unwrap_err()
        .to_string();
    assert!(error.contains("boom"), "{error}");
}

#[test]
fn a_busy_service_is_asked_again_and_a_plan_at_its_limit_is_not() {
    let (_guard, file) = signed_in();
    let done = || stream(&answer(&[said(1, "Done.")]));
    let messages = vec![Message::user("hello")];

    let (base, received) = stub(vec![
        failure(503, json!({"detail": "Direct routing is unavailable"})),
        done(),
    ]);
    let completion = model(&base, &file).complete(&messages, &tools()).unwrap();
    assert_eq!(completion.text.as_deref(), Some("Done."));
    assert_eq!(received.try_iter().count(), 2);

    // a stream that broke off is tried once more
    let mut cut = answer(&[said(1, "Half")]);
    cut.pop();
    let (base, _received) = stub(vec![stream(&cut), done()]);
    let completion = model(&base, &file).complete(&messages, &tools()).unwrap();
    assert_eq!(completion.text.as_deref(), Some("Done."));

    let limit =
        json!({"error": {"code": "subscription_sharing_usage_limit_exceeded", "message": "limit"}});
    let (base, _received) = stub(vec![failure(429, limit), done()]);
    let error = model(&base, &file)
        .complete(&messages, &tools())
        .unwrap_err()
        .to_string();
    assert!(error.contains("usage limit"), "{error}");

    let (base, _received) = stub(vec![
        failure(401, json!({"detail": "identity not accepted"})),
        done(),
    ]);
    let error = model(&base, &file)
        .complete(&messages, &tools())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("ibexx login chatgpt") && error.contains("identity not accepted"),
        "{error}"
    );
    assert!(!error.contains("access-1"), "{error}");
}

#[test]
fn a_run_on_the_plan_needs_a_sign_in_first() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ibexx"))
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_BASE_URL")
        .arg("--workspace")
        .arg(dir.path())
        .args([
            "run",
            "hi",
            "--provider",
            "chatgpt",
            "--model",
            "test-model",
        ])
        .env("IBEXX_AUTH_FILE", dir.path().join("auth.json"))
        .stdin(Stdio::null())
        .output()
        .expect("ibexx should start");
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("ibexx login chatgpt"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("missing.json");
    let error = ChatGpt::new("test-model", file)
        .complete(&[Message::user("hi")], &tools())
        .unwrap_err()
        .to_string();
    assert!(error.contains("ibexx login chatgpt"), "{error}");
}

#[test]
fn effort_is_sent_as_the_reasoning_effort_and_left_out_when_not_given() {
    let (_guard, file) = signed_in();
    let mut plain = model("http://unused.invalid", &file);
    assert!(plain
        .request_body(&[Message::user("hi")], &[])
        .get("reasoning")
        .is_none());
    plain.effort = Some("high".into());
    assert_eq!(
        plain.request_body(&[Message::user("hi")], &[])["reasoning"],
        json!({"effort": "high"})
    );
}

#[test]
fn stop_ends_a_reply_that_is_still_being_written() {
    let (_dir, file) = signed_in();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    // a reply that sends a piece a second and would take a minute to end
    thread::spawn(move || {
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
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
        );
        for _ in 0..60 {
            let piece = json!({"type": "response.output_text.delta", "delta": "word "});
            if stream
                .write_all(
                    format!("event: response.output_text.delta\ndata: {piece}\n\n").as_bytes(),
                )
                .is_err()
            {
                return;
            }
            thread::sleep(Duration::from_secs(1));
        }
    });
    let model = model(&base, &file);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    model.watch(stop.clone());
    {
        let stop = stop.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(1500));
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        });
    }
    let began = std::time::Instant::now();
    let error = model
        .complete(&[Message::user("write a lot")], &tools())
        .unwrap_err();
    assert!(error.is::<ibexx::model::Halted>(), "{error:#}");
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "{:?}",
        began.elapsed()
    );
}

#[test]
fn a_long_conversation_on_the_plan_can_be_put_into_a_summary() {
    let (_guard, file) = signed_in();
    let (base, received) = stub(vec![stream(&answer(&[said(
        1,
        "  The person wants X. Done so far: Y.  ",
    )]))]);
    let older = vec![
        Message::system("be brief"),
        Message::user("do X"),
        Message::assistant(Some("Did Y.".into()), Vec::new()),
    ];
    let done = model(&base, &file)
        .compact(&older, &tools(), "Summarise what matters.")
        .unwrap()
        .expect("the plan's model can write a summary");
    let summary = done.message.expect("a summary came");
    assert!(
        summary
            .content
            .starts_with("[The conversation up to here grew long and was put into this summary.]"),
        "{}",
        summary.content
    );
    assert!(
        summary
            .content
            .ends_with("The person wants X. Done so far: Y."),
        "{}",
        summary.content
    );
    // what writing it used is handed back, to be counted like any request
    assert_eq!(done.usage.output_tokens, 12);
    // asked as a message at the end of the older turns, with no tools offered
    let (_, body) = received.recv().unwrap();
    assert!(
        body.to_string().contains("Summarise what matters."),
        "{body}"
    );
    assert!(
        body.get("tools")
            .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)),
        "{body}"
    );
}
