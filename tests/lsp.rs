//! What an edit brought, as a language server reports it, in the edit's
//! answer. A stand-in server, in Python, reports every line with BAD in it,
//! and a broken import in each file that takes from a.py once a.py says
//! BREAKS. Files beside its script make it slow to start, fail once, or
//! spell file addresses its own way.

use ibexx::lsp::Lsp;
use ibexx::tools::{Registry, ToolCtx};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const SERVER: &str = r#"
import json, os, sys, time
here = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(here, "starts.log"), "a") as log:
    log.write("start\n")
once = os.path.join(here, "fail-once")
if os.path.exists(once):
    os.remove(once)
    sys.exit(1)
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
docs = {}
def spelled(uri):
    # as some servers hand a Windows path back: the drive small, its colon escaped
    if os.path.exists(os.path.join(here, "respell")) and len(uri) > 10 and uri[9] == ":":
        return uri[:8] + uri[8].lower() + "%3A" + uri[10:]
    return uri
def publish(uri):
    text = docs[uri]
    found = [{"range": {"start": {"line": n, "character": 0}, "end": {"line": n, "character": 1}},
              "severity": 1, "message": "bad line: " + line.strip()}
             for n, line in enumerate(text.split("\n")) if "BAD" in line]
    broken = any(other.endswith("/a.py") and "BREAKS" in docs[other] for other in docs)
    if "from a import" in text and broken:
        found.append({"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                      "severity": 1, "message": "a.py broke this import"})
    send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
          "params": {"uri": spelled(uri), "diagnostics": found}})
def told(uri, text):
    docs[uri] = text
    publish(uri)
    for other in docs:
        if other != uri:
            publish(other)
while True:
    message = read()
    method = message.get("method")
    if method == "initialize":
        slow = os.path.join(here, "slow")
        if os.path.exists(slow):
            time.sleep(float(open(slow).read()))
        # a request of the server's own first, which the client must answer
        send({"jsonrpc": "2.0", "id": "progress", "method": "window/workDoneProgress/create", "params": {"token": "t"}})
        send({"jsonrpc": "2.0", "id": message["id"], "result": {"capabilities": {"textDocumentSync": 1}}})
    elif method == "textDocument/didOpen":
        doc = message["params"]["textDocument"]
        told(doc["uri"], doc["text"])
    elif method == "textDocument/didChange":
        params = message["params"]
        told(params["textDocument"]["uri"], params["contentChanges"][0]["text"])
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": message["id"], "result": None})
    elif method == "exit":
        sys.exit(0)
"#;

/// A folder to work in, the folder of the stand-in server's script, and
/// the command that starts it.
fn places() -> Option<(TempDir, PathBuf, PathBuf, String)> {
    let python = ibexx::script::python()?;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ws = root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let server = root.join("server.py");
    fs::write(&server, SERVER).unwrap();
    let command = format!("{python} '{}'", server.to_string_lossy().replace('\\', "/"));
    Some((dir, ws, root, command))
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

fn starts(root: &Path) -> usize {
    fs::read_to_string(root.join("starts.log"))
        .map(|log| log.lines().count())
        .unwrap_or(0)
}

/// The server's part of an edit's answer.
fn found(said: &str) -> &str {
    said.split("The language server finds")
        .nth(1)
        .unwrap_or_default()
}

#[test]
fn an_edit_is_told_what_it_broke_and_not_what_was_broken_before() {
    let Some((_dir, ws, _root, command)) = places() else {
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
    assert!(
        !found(&said).contains("BAD old"),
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
    let Some((_dir, ws, _root, command)) = places() else {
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
        began.elapsed().as_secs() < 8,
        "a server that would not start held the edits up"
    );
    assert_eq!(fs::read_to_string(ws.join("c.py")).unwrap(), "BAD\n");
}

#[test]
fn two_kinds_of_file_for_one_server_share_it() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(ws.join("a.py"), "one\n").unwrap();
    fs::write(ws.join("b.pyi"), "two\n").unwrap();
    let ctx = ctx_with(&ws, Lsp::with(&[("py", &command), ("pyi", &command)]));
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "one", "new": "BAD one"}),
    );
    assert!(said.contains("bad line: BAD one"), "{said}");
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "b.pyi", "old": "two", "new": "BAD two"}),
    );
    assert!(said.contains("bad line: BAD two"), "{said}");
    assert_eq!(
        starts(&root),
        1,
        "a second server was started for the same command"
    );
}

#[test]
fn a_slow_start_does_not_hold_an_edit_up_and_later_edits_are_told() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(root.join("slow"), "6").unwrap();
    fs::write(ws.join("a.py"), "n0\n").unwrap();
    let ctx = ctx_with(&ws, Lsp::with(&[("py", &command)]));
    let began = Instant::now();
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "n0", "new": "BAD 1"}),
    );
    let took = began.elapsed();
    assert!(!said.contains("language server"), "{said}");
    assert!(
        took < Duration::from_millis(5500),
        "the edit waited {took:?} for a server that was still starting"
    );
    // the same start went on behind the work: a later edit is told
    let mut told = String::new();
    for n in 2..40 {
        std::thread::sleep(Duration::from_millis(500));
        told = run(
            &ctx,
            "edit_file",
            json!({"path": "a.py", "old": format!("BAD {}", n - 1), "new": format!("BAD {n}")}),
        );
        if told.contains("language server") {
            break;
        }
    }
    assert!(
        told.contains("language server"),
        "no later edit was told: {told}"
    );
    assert_eq!(starts(&root), 1);
}

#[test]
fn a_server_that_would_not_start_is_tried_again_later() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(root.join("fail-once"), "").unwrap();
    fs::write(ws.join("a.py"), "one\n").unwrap();
    let ctx = ctx_with(
        &ws,
        Lsp::with(&[("py", &command)]).retry_after(Duration::ZERO),
    );
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "one", "new": "BAD one"}),
    );
    assert!(!said.contains("language server"), "{said}");
    // its failure is known by now or soon: the next edits try it again
    let mut told = String::new();
    for n in 0..20 {
        std::thread::sleep(Duration::from_millis(250));
        told = run(
            &ctx,
            "write_file",
            json!({"path": "a.py", "content": format!("BAD again {n}\n")}),
        );
        if told.contains("language server") {
            break;
        }
    }
    assert!(
        told.contains("language server"),
        "it was never tried again: {told}"
    );
    assert_eq!(starts(&root), 2);
}

#[test]
fn a_server_started_ahead_is_up_for_the_first_edit() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(root.join("slow"), "1").unwrap();
    fs::write(ws.join("a.py"), "one\n").unwrap();
    let lsp = Lsp::with(&[("py", &command)]);
    let asked = Instant::now();
    lsp.start_for(&ws, "py");
    assert!(
        asked.elapsed() < Duration::from_millis(500),
        "starting ahead held the caller up"
    );
    let ctx = ctx_with(&ws, lsp);
    std::thread::sleep(Duration::from_millis(2500));
    let began = Instant::now();
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "one", "new": "BAD one"}),
    );
    assert!(said.contains("bad line: BAD one"), "{said}");
    assert!(
        began.elapsed() < Duration::from_secs(3),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(starts(&root), 1);
}

#[test]
fn an_edit_that_breaks_a_file_that_uses_it_says_so() {
    let Some((_dir, ws, _root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(ws.join("a.py"), "def helper():\n    pass\n").unwrap();
    fs::write(ws.join("b.py"), "from a import helper\nhelper()\n").unwrap();
    // one that uses it and had a problem of its own all along
    fs::write(ws.join("c.py"), "from a import helper\nBAD already\n").unwrap();
    let lsp = Lsp::with(&[("py", &command)]);
    let users = [ws.join("b.py"), ws.join("c.py")];
    let said = lsp
        .problems_after_with(
            &ws,
            &ws.join("a.py"),
            Some("def helper():\n    pass\n"),
            "BREAKS\n",
            &users,
        )
        .expect("the change broke two files");
    assert!(said.contains("edit broke other files:"), "{said}");
    assert!(
        said.contains("b.py:1: error: a.py broke this import"),
        "{said}"
    );
    assert!(
        said.contains("c.py:1: error: a.py broke this import"),
        "{said}"
    );
    assert!(
        !said.contains("BAD already"),
        "what c.py had before was laid on the edit: {said}"
    );
    // mended: nothing is brought, here or there
    let said = lsp.problems_after_with(&ws, &ws.join("a.py"), Some("BREAKS\n"), "fine\n", &users);
    assert_eq!(said, None);
}

#[test]
fn the_edit_tools_take_the_files_that_use_a_file_from_the_code_map() {
    let Some((_dir, ws, _root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(ws.join("a.py"), "def helper():\n    pass\n").unwrap();
    fs::write(ws.join("b.py"), "from a import helper\nhelper()\n").unwrap();
    let ctx =
        ctx_with(&ws, Lsp::with(&[("py", &command)])).with_data(ws.parent().unwrap().join("data"));
    // without a map made in this program nothing says who uses a.py
    assert!(ibexx::topo::last_users(&ws, &ws.join("a.py"), 6).is_empty());
    let map = ibexx::topo::prompt_map(&ctx);
    assert!(map.contains("a.py"), "{map}");
    assert_eq!(
        ibexx::topo::last_users(&ws, &ws.join("a.py"), 6),
        vec![ws.join("b.py")]
    );
    let said = run(
        &ctx,
        "write_file",
        json!({"path": "a.py", "content": "BREAKS = 1\n"}),
    );
    assert!(
        said.contains("b.py:1: error: a.py broke this import"),
        "{said}"
    );
}

#[test]
fn a_file_a_command_changed_is_brought_up_to_date_before_an_edit_is_judged() {
    let Some((_dir, ws, _root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(ws.join("a.py"), "one\ntwo\n").unwrap();
    let ctx = ctx_with(&ws, Lsp::with(&[("py", &command)]));
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "one", "new": "uno"}),
    );
    assert!(!said.contains("language server"), "{said}");
    // changed behind the server's back, as a shell command would
    fs::write(ws.join("a.py"), "uno\nBAD by a command\n").unwrap();
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "uno", "new": "BAD by the edit"}),
    );
    assert!(said.contains("bad line: BAD by the edit"), "{said}");
    assert!(
        !found(&said).contains("BAD by a command"),
        "what a command had done was laid on the edit: {said}"
    );
}

#[cfg(windows)]
#[test]
fn a_report_under_another_spelling_of_the_files_address_is_still_found() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(root.join("respell"), "").unwrap();
    fs::write(ws.join("a.py"), "one\n").unwrap();
    let ctx = ctx_with(&ws, Lsp::with(&[("py", &command)]));
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "one", "new": "BAD one"}),
    );
    assert!(said.contains("bad line: BAD one"), "{said}");
}

#[test]
fn the_first_server_of_a_kind_that_is_there_is_the_one_taken() {
    let dir = tempfile::tempdir().unwrap();
    let put = |folder: &str, program: &str| {
        let folder = dir.path().join(folder);
        fs::create_dir_all(&folder).unwrap();
        let name = if cfg!(windows) {
            format!("{program}.cmd")
        } else {
            program.to_string()
        };
        fs::write(folder.join(name), "").unwrap();
        folder
    };
    let both = [
        put("one", "pyright-langserver"),
        put("two", "basedpyright-langserver"),
        put("two", "ruff"),
    ];
    let lsp = Lsp::found_in(&both);
    assert_eq!(
        lsp.command_for("py"),
        Some("basedpyright-langserver --stdio")
    );
    assert_eq!(
        lsp.command_for("pyi"),
        Some("basedpyright-langserver --stdio")
    );
    assert_eq!(lsp.command_for("rs"), None);
    let lesser = [put("three", "ruff"), put("three", "vtsls")];
    let lsp = Lsp::found_in(&lesser);
    assert_eq!(lsp.command_for("py"), Some("ruff server"));
    assert_eq!(lsp.command_for("tsx"), Some("vtsls --stdio"));
    assert_eq!(Lsp::found_in(&[]).command_for("py"), None);
}

/// With ruff on this machine: a real server, not the stand-in.
#[test]
fn ruffs_own_server_says_what_will_not_parse() {
    let has_ruff = std::process::Command::new("ruff")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    if !has_ruff {
        eprintln!("skipping: no ruff here");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap();
    fs::write(ws.join("a.py"), "x = 1\n").unwrap();
    let ctx = ctx_with(&ws, Lsp::with(&[("py", "ruff server")]));
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "x = 1", "new": "x = (1"}),
    );
    assert!(found(&said).contains("error"), "{said}");
}
