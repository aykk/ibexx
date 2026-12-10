//! What an edit brought, as a language server reports it, in the edit's
//! answer. A stand-in server, in Python, reports every line with BAD in it,
//! and a broken import in each file that takes from a.py once a.py says
//! BREAKS. Files beside its script make it slow to start, fail once, or
//! spell file addresses its own way.

use ibexx::agent::{permit_of, Agent};
use ibexx::allowed::{Allowed, Rule};
use ibexx::effects::{Decision, Effect, Policy};
use ibexx::eventlog::{Event, EventLog};
use ibexx::lsp::{gate_args, gate_name, Lsp, Permit};
use ibexx::model::ScriptedModel;
use ibexx::tools::{Registry, ToolCtx};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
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
        late = os.path.join(here, "late-open")
        if os.path.exists(late):
            time.sleep(float(open(late).read()))
        if os.path.exists(os.path.join(here, "huge")):
            sys.stdout.buffer.write(b"Content-Length: 99999999999\r\n\r\n")
            sys.stdout.buffer.flush()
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
    let mut ctx =
        ctx_with(&ws, Lsp::with(&[("py", &command)])).with_data(ws.parent().unwrap().join("data"));
    // an agent that works with the map
    ctx.code_map = true;
    // without a map made in this program nothing says who uses a.py
    assert!(ibexx::topo::last_users(&ws, &ws.join("a.py"), 6).is_empty());
    let map = ibexx::topo::prompt_map(&ctx);
    assert!(map.contains("a.py"), "{map}");
    assert_eq!(
        ibexx::topo::last_users(&ws, &ws.join("a.py"), 6),
        vec![ws.join("b.py")]
    );
    // an agent that works without the map is not served by one another
    // agent of this program made: what its edits answer does not hang on
    // whether a consult helper was sent before them
    let without = ibexx::tools::ToolCtx {
        code_map: false,
        ..ctx.clone()
    };
    let said = run(
        &without,
        "write_file",
        json!({"path": "a.py", "content": "BREAKS = 1\n"}),
    );
    assert!(!said.contains("b.py"), "{said}");
    fs::write(ws.join("a.py"), "def helper():\n    pass\n").unwrap();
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

/// A gate that says `free` when nobody may be asked and `yes` when the
/// person is asked, and counts how often it was each.
struct Gate {
    free: AtomicBool,
    yes: AtomicBool,
    looked: AtomicUsize,
    asked: AtomicUsize,
}

fn gate(free: bool, yes: bool) -> (Arc<Gate>, Permit) {
    let gate = Arc::new(Gate {
        free: AtomicBool::new(free),
        yes: AtomicBool::new(yes),
        looked: AtomicUsize::new(0),
        asked: AtomicUsize::new(0),
    });
    let theirs = gate.clone();
    let permit = Permit(Arc::new(move |program: &str, ask: bool| {
        assert_eq!(program, "stand-in");
        if ask {
            theirs.asked.fetch_add(1, Ordering::SeqCst);
            theirs.yes.load(Ordering::SeqCst)
        } else {
            theirs.looked.fetch_add(1, Ordering::SeqCst);
            theirs.free.load(Ordering::SeqCst)
        }
    }));
    (gate, permit)
}

fn bad_edit(ctx: &ToolCtx, n: usize) -> String {
    run(
        ctx,
        "write_file",
        json!({"path": "a.py", "content": format!("BAD {n}\n")}),
    )
}

#[test]
fn a_server_that_runs_the_projects_code_is_not_started_with_nobody_to_say_yes() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    let ctx = ctx_with(
        &ws,
        Lsp::with(&[("py", &command)]).asked_about(&command, "stand-in"),
    );
    assert!(ctx.permit.is_none());
    for n in 0..2 {
        assert!(!bad_edit(&ctx, n).contains("language server"));
    }
    assert_eq!(starts(&root), 0, "it was started without a yes");
}

#[test]
fn the_person_is_asked_once_and_a_yes_starts_it() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    let (gate, permit) = gate(false, true);
    let mut ctx = ctx_with(
        &ws,
        Lsp::with(&[("py", &command)]).asked_about(&command, "stand-in"),
    );
    ctx.permit = Some(permit);
    assert!(bad_edit(&ctx, 0).contains("bad line: BAD 0"));
    assert!(bad_edit(&ctx, 1).contains("language server") || starts(&root) == 1);
    assert_eq!(gate.asked.load(Ordering::SeqCst), 1, "asked more than once");
    assert_eq!(starts(&root), 1);
}

#[test]
fn a_no_is_kept_until_the_gate_itself_lets_it_through() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    let (gate, permit) = gate(false, false);
    let mut ctx = ctx_with(
        &ws,
        Lsp::with(&[("py", &command)]).asked_about(&command, "stand-in"),
    );
    ctx.permit = Some(permit);
    for n in 0..3 {
        assert!(!bad_edit(&ctx, n).contains("language server"));
    }
    assert_eq!(
        gate.asked.load(Ordering::SeqCst),
        1,
        "a no was asked about again"
    );
    assert_eq!(starts(&root), 0);
    // commands now run without asking, or it was allowed for good: it starts, unasked
    gate.free.store(true, Ordering::SeqCst);
    assert!(bad_edit(&ctx, 9).contains("bad line: BAD 9"));
    assert_eq!(gate.asked.load(Ordering::SeqCst), 1);
    assert_eq!(starts(&root), 1);
}

#[test]
fn starting_ahead_asks_nobody() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(ws.join("pyproject.toml"), "").unwrap();
    let lsp = || {
        Lsp::with(&[("py", &command)])
            .asked_about(&command, "stand-in")
            .marked_by(&command, &["pyproject.toml"])
    };
    // the gate would say yes if asked: it is not asked, and nothing starts
    let (gate, permit) = gate(false, true);
    lsp().warm(&ws, Some(&permit));
    lsp().warm(&ws, None);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(gate.asked.load(Ordering::SeqCst), 0);
    assert!(gate.looked.load(Ordering::SeqCst) >= 1);
    assert_eq!(starts(&root), 0);
    // where it may start without asking, it does
    let (gate, permit) = self::gate(true, false);
    let ahead = lsp();
    ahead.warm(&ws, Some(&permit));
    let waited = Instant::now();
    while starts(&root) == 0 && waited.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(starts(&root), 1);
    assert_eq!(gate.asked.load(Ordering::SeqCst), 0);
    // a folder without the file that marks its kind of project starts nothing
    let other = ws.parent().unwrap().join("other");
    fs::create_dir_all(&other).unwrap();
    ahead.warm(&other, Some(&permit));
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(starts(&root), 1);
}

#[test]
fn the_agents_own_gate_is_the_one_a_server_passes() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    let script = || {
        Arc::new(
            ScriptedModel::from_json(
                &json!([
                    {"tool_calls": [{"name": "write_file", "args": {"path": "a.py", "content": "BAD\n"}}]},
                    {"text": "done"}
                ])
                .to_string(),
            )
            .unwrap(),
        )
    };
    let go = |policy: Policy, log: &Path| {
        let ctx = ctx_with(
            &ws,
            Lsp::with(&[("py", &command)]).asked_about(&command, "stand-in"),
        );
        let agent = Agent::new(
            script(),
            Registry::builtin(),
            policy,
            Arc::new(EventLog::open(log).unwrap()),
            ctx,
        );
        agent.start(&mut Vec::new(), "write it").unwrap();
        EventLog::read(log)
            .unwrap()
            .into_iter()
            .map(|record| record.event)
            .collect::<Vec<_>>()
    };
    let decided = |events: &[Event]| {
        events.iter().find_map(|event| match event {
            Event::GateDecision {
                tool,
                effect,
                decision,
                ..
            } if tool == "language server stand-in" => Some((*effect, *decision)),
            _ => None,
        })
    };
    let told = |events: &[Event]| {
        events.iter().any(|event| {
            matches!(event, Event::ToolResult { tool, output, .. } if tool == "write_file" && output.contains("bad line: BAD"))
        })
    };
    // writes run without asking, commands do not, and nobody is there to ask
    let events = go(
        Policy::allowing([Effect::Read, Effect::Write]),
        &root.join("one.jsonl"),
    );
    assert_eq!(
        decided(&events),
        Some((Effect::Irreversible, Decision::Denied))
    );
    assert!(!told(&events));
    assert_eq!(starts(&root), 0);
    // the person is asked, as for a command, and says yes. the file is new
    // again, so that what the write brings is its bad line
    fs::remove_file(ws.join("a.py")).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let asked = seen.clone();
    let events = go(
        Policy::allowing([Effect::Read, Effect::Write]).with_approver(Arc::new(
            move |tool: &str, args: &Value, effect: Effect| {
                asked
                    .lock()
                    .unwrap()
                    .push((tool.to_string(), args.clone(), effect));
                true
            },
        )),
        &root.join("two.jsonl"),
    );
    assert_eq!(
        seen.lock().unwrap().clone(),
        vec![(
            "language server stand-in".to_string(),
            gate_args("stand-in"),
            Effect::Irreversible
        )]
    );
    assert_eq!(
        decided(&events),
        Some((Effect::Irreversible, Decision::Approved))
    );
    assert!(told(&events), "{events:?}");
    assert_eq!(starts(&root), 1);
}

#[test]
fn a_yes_for_good_and_commands_that_run_freely_need_no_asking() {
    let dir = tempfile::tempdir().unwrap();
    let (home, ws) = (dir.path().join("home"), dir.path().join("ws"));
    fs::create_dir_all(&ws).unwrap();
    let may = |policy: &Policy| (permit_of(policy, None).0)("rust-analyzer", false);
    assert!(!may(&Policy::allowing([Effect::Read, Effect::Write])));
    assert!(may(&Policy::allowing([Effect::Irreversible])));
    // "always", as the gate would remember it for a command
    let allowed = Arc::new(Allowed::for_workspace(Some(&home), &ws).unwrap());
    let policy = Policy::allowing([Effect::Read, Effect::Write]).with_allowed(allowed.clone());
    assert!(!may(&policy));
    let rule = Rule::for_call(&gate_name("rust-analyzer"), &gate_args("rust-analyzer")).unwrap();
    assert_eq!(rule.label(), "the language server `rust-analyzer`");
    allowed.add(rule).unwrap();
    assert!(may(&policy));
    // one server's yes is not another's
    assert!(!(permit_of(&policy, None).0)("gopls", false));
}

#[test]
fn which_servers_are_asked_about_and_when_edits_are_checked_at_all() {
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
    let lsp = Lsp::found_in(&[
        put("a", "rust-analyzer"),
        put("a", "ruff"),
        put("a", "clangd"),
        put("a", "gopls"),
        put("a", "vtsls"),
    ]);
    assert!(lsp.is_asked_about("rs"));
    assert!(lsp.is_asked_about("go"));
    assert!(lsp.is_asked_about("ts"));
    assert!(
        !lsp.is_asked_about("py"),
        "ruff runs nothing of the project's"
    );
    assert!(!lsp.is_asked_about("c"));
    let lsp = Lsp::found_in(&[put("b", "ruff"), put("b", "pyright-langserver")]);
    assert!(lsp.is_asked_about("py"));

    use ibexx::settings::diagnostics_on;
    // on unless turned off
    assert!(diagnostics_on(None, None, false));
    assert!(!diagnostics_on(None, Some(false), false));
    assert!(!diagnostics_on(Some(false), Some(true), false));
    assert!(diagnostics_on(Some(true), Some(false), false));
    // a climb or a scripted run: only when asked for
    assert!(!diagnostics_on(None, None, true));
    assert!(diagnostics_on(None, Some(true), true));
    assert!(diagnostics_on(Some(true), None, true));
}

#[test]
fn the_command_line_puts_a_server_that_runs_code_through_its_gate() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    // a stand-in for gopls, first on the PATH of the runs below
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("gopls"), format!("#!/bin/sh\nexec {command}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(bin.join("gopls"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    // how a program is found on Windows; the shell runs the one above
    fs::write(bin.join("gopls.cmd"), "").unwrap();
    let mut path = vec![bin.clone()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(path).unwrap();
    let script = root.join("script.json");
    fs::write(
        &script,
        r#"[{"tool_calls": [{"name": "write_file", "args": {"path": "main.go", "content": "BAD\n"}}]}, {"text": "done"}]"#,
    )
    .unwrap();
    let ibexx = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_ibexx"))
            .env("IBEXX_HOME", root.join("home"))
            .env("PATH", &path)
            .stdin(std::process::Stdio::null())
            .arg("--workspace")
            .arg(&ws)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let run = |more: &[&str]| {
        let _ = fs::remove_file(ws.join("main.go"));
        let mut args = vec![
            "run",
            "write it",
            "--no-topo",
            "--script",
            script.to_str().unwrap(),
        ];
        args.extend(more);
        ibexx(&args);
        ibexx(&["log"])
    };
    // a scripted run is not checked unless asked
    let log = run(&["--allow", "read,write"]);
    assert!(!log.contains("language server"), "{log}");
    // asked for, with writes allowed and nobody to ask about a command: not started
    let log = run(&["--allow", "read,write", "--diagnostics"]);
    assert!(
        log.contains("gate      language server gopls [irreversible] -> Denied"),
        "{log}"
    );
    assert!(!log.contains("bad line"), "{log}");
    assert_eq!(starts(&root), 0);
    // a yes to everything is a yes to this
    let log = run(&["--yes", "--diagnostics"]);
    assert!(
        log.contains("gate      language server gopls [irreversible] -> Approved"),
        "{log}"
    );
    assert_eq!(starts(&root), 1);
    // turned off, nothing is asked or started
    let log = run(&["--yes", "--no-diagnostics"]);
    assert!(!log.contains("language server"), "{log}");
    assert_eq!(starts(&root), 1);
}

#[test]
fn what_a_file_had_all_along_is_not_laid_on_an_edit_when_the_first_look_comes_late() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    // the server is still reading the project: its first word on a file takes longer than an edit waits
    fs::write(root.join("late-open"), "5").unwrap();
    fs::write(ws.join("a.py"), "fine\nBAD from before\n").unwrap();
    let ctx = ctx_with(&ws, Lsp::with(&[("py", &command)]));
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "fine", "new": "still fine"}),
    );
    assert!(
        !found(&said).contains("BAD from before"),
        "an old problem was laid on the edit: {said}"
    );
    assert!(!said.contains("language server"), "{said}");
}

#[test]
fn a_message_of_a_length_nobody_means_ends_the_server_and_not_the_program() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    fs::write(root.join("huge"), "").unwrap();
    fs::write(ws.join("a.py"), "one\n").unwrap();
    let ctx = ctx_with(&ws, Lsp::with(&[("py", &command)]));
    let began = Instant::now();
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "a.py", "old": "one", "new": "BAD one"}),
    );
    // the edit is done and answered, without a report and without the full wait twice over
    assert!(!said.contains("language server"), "{said}");
    assert_eq!(fs::read_to_string(ws.join("a.py")).unwrap(), "BAD one\n");
    assert!(
        began.elapsed() < Duration::from_secs(8),
        "{:?}",
        began.elapsed()
    );
}

#[test]
fn a_file_too_large_to_send_whole_is_edited_without_a_server() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    let long = format!("start\n{}", "x = 1\n".repeat(120_000));
    fs::write(ws.join("big.py"), &long).unwrap();
    let ctx = ctx_with(&ws, Lsp::with(&[("py", &command)]));
    let said = run(
        &ctx,
        "edit_file",
        json!({"path": "big.py", "old": "start", "new": "BAD start"}),
    );
    assert!(!said.contains("language server"), "{said}");
    assert_eq!(
        starts(&root),
        0,
        "a server was started for a file it is not sent"
    );
}

#[test]
fn a_yes_is_kept_when_the_start_fails_and_a_question_stop_took_away_is_asked_again() {
    let Some((_dir, ws, root, command)) = places() else {
        eprintln!("skipping: no Python 3 here");
        return;
    };
    // said yes to, and the first start fails: tried again later without a second question
    fs::write(root.join("fail-once"), "").unwrap();
    let (gate, permit) = gate(false, true);
    let mut ctx = ctx_with(
        &ws,
        Lsp::with(&[("py", &command)])
            .asked_about(&command, "stand-in")
            .retry_after(Duration::ZERO),
    );
    ctx.permit = Some(permit);
    assert!(!bad_edit(&ctx, 0).contains("language server"));
    let mut told = String::new();
    for n in 1..20 {
        std::thread::sleep(Duration::from_millis(250));
        told = bad_edit(&ctx, n);
        if told.contains("language server") {
            break;
        }
    }
    assert!(
        told.contains("language server"),
        "it was never started again: {told}"
    );
    assert_eq!(
        gate.asked.load(Ordering::SeqCst),
        1,
        "asked again after a yes"
    );
    assert_eq!(starts(&root), 2);

    // a question open when the person presses Stop comes back as a no. it was not answered
    let Some((_dir, ws, root, command)) = places() else {
        return;
    };
    let (gate, permit) = self::gate(false, false);
    let stop = Arc::new(AtomicBool::new(true));
    let mut ctx = ctx_with(
        &ws,
        Lsp::with(&[("py", &command)]).asked_about(&command, "stand-in"),
    )
    .with_stop(stop.clone());
    ctx.permit = Some(permit);
    assert!(!bad_edit(&ctx, 0).contains("language server"));
    assert_eq!(gate.asked.load(Ordering::SeqCst), 1);
    // the next time the work goes on, the person is asked again, and says yes
    stop.store(false, Ordering::SeqCst);
    gate.yes.store(true, Ordering::SeqCst);
    assert!(bad_edit(&ctx, 1).contains("bad line: BAD 1"));
    assert_eq!(gate.asked.load(Ordering::SeqCst), 2);
    assert_eq!(starts(&root), 1);
}
