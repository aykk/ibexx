//! What an edit brought, as a language server reports it, in the edit's
//! answer. A stand-in server, in Python, reports every line with BAD in it.

use ibexx::lsp::Lsp;
use ibexx::tools::{Registry, ToolCtx};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tempfile::TempDir;

const SERVER: &str = r#"
import json, sys
def read():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        line = line.decode().strip()
        if not line:
            break
        name, value = line.split(":", 1)
        if name.lower() == "content-length":
            length = int(value)
    return json.loads(sys.stdin.buffer.read(length))
def send(message):
    body = json.dumps(message).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()
def publish(uri, version, text):
    found = [{"range": {"start": {"line": n, "character": 0}, "end": {"line": n, "character": 1}},
              "severity": 1, "message": "bad line: " + line.strip()}
             for n, line in enumerate(text.split("\n")) if "BAD" in line]
    send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
          "params": {"uri": uri, "version": version, "diagnostics": found}})
while True:
    message = read()
    method = message.get("method")
    if method == "initialize":
        # a request of the server's own first, which the client must answer
        send({"jsonrpc": "2.0", "id": "progress", "method": "window/workDoneProgress/create", "params": {"token": "t"}})
        send({"jsonrpc": "2.0", "id": message["id"], "result": {"capabilities": {"textDocumentSync": 1}}})
    elif method == "textDocument/didOpen":
        doc = message["params"]["textDocument"]
        publish(doc["uri"], doc["version"], doc["text"])
    elif method == "textDocument/didChange":
        params = message["params"]
        publish(params["textDocument"]["uri"], params["textDocument"]["version"], params["contentChanges"][0]["text"])
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": message["id"], "result": None})
    elif method == "exit":
        sys.exit(0)
"#;

fn places() -> Option<(TempDir, PathBuf, String)> {
    let python = ibexx::script::python()?;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let server = root.join("server.py");
    fs::write(&server, SERVER).unwrap();
    let command = format!("{python} '{}'", server.to_string_lossy().replace('\\', "/"));
    Some((dir, ws, command))
}

fn run(ctx: &ToolCtx, tool: &str, args: Value) -> String {
    Registry::builtin()
        .get(tool)
        .unwrap()
        .run(ctx, &args)
        .map_err(|error| format!("{error:#}"))
        .unwrap()
}

fn ctx_with(ws: &Path, lsp: Lsp) -> ToolCtx {
    let mut ctx = ToolCtx::new(ws.to_path_buf()).with_diagnostics(Some(Arc::new(lsp)));
    ctx.home = None;
    ctx
}

#[test]
fn an_edit_is_told_what_it_broke_and_not_what_was_broken_before() {
    let Some((_dir, ws, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(ws.join("a.py"), "fine\nBAD old\n").unwrap();
    let ctx = ctx_with(&ws, Lsp::with(&[("py", &command)]));
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "fine", "new": "BAD new"}),
    );
    assert!(said.contains("line 1: error: bad line: BAD new"), "{said}");
    // the server's part of the answer names only what this edit brought
    let found = said
        .split("The language server finds")
        .nth(1)
        .unwrap_or_default();
    assert!(
        !found.contains("BAD old"),
        "a problem from before was laid on this edit: {said}"
    );
    // an edit that breaks nothing says nothing more
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "BAD new", "new": "fixed"}),
    );
    assert!(!said.contains("language server"), "{said}");
    // a new file: what it has is what the write brought
    let said = run(
        &ctx,
        "write_file",
        json!({"path": "b.py", "content": "x\nBAD here\n"}),
    );
    assert!(said.contains("line 2: error: bad line: BAD here"), "{said}");
}

#[test]
fn with_no_server_for_the_file_or_one_that_will_not_start_an_edit_is_answered_as_before() {
    let Some((_dir, ws, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(ws.join("notes.txt"), "BAD\n").unwrap();
    fs::write(ws.join("c.py"), "one\n").unwrap();
    let ctx = ctx_with(
        &ws,
        Lsp::with(&[("py", "no-such-language-server-anywhere"), ("rs", &command)]),
    );
    let began = Instant::now();
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "notes.txt", "old": "BAD", "new": "BAD BAD"}),
    );
    assert!(!said.contains("language server"), "{said}");
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "c.py", "old": "one", "new": "BAD"}),
    );
    assert!(!said.contains("language server"), "{said}");
    assert!(
        began.elapsed().as_secs() < 20,
        "a server that would not start held the edits up"
    );
    assert_eq!(fs::read_to_string(ws.join("c.py")).unwrap(), "BAD\n");
}
