//! What an edit is told of the code map this program made last of a folder.
//!
//! In a file of their own: the program keeps the maps of the last eight
//! folders, and every test of `topo.rs` makes maps of its own in the same
//! run. With enough of them at work at once, the map one of these tests
//! had just made was pushed out before its edit asked for it, and the test
//! failed one run in four.

use ibexx::effects::Effect;
use ibexx::tools::{Registry, Tool, ToolCtx};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn places() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().canonicalize().unwrap().join("ws");
    fs::create_dir_all(&ws).unwrap();
    (dir, ws)
}

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// A context with no Ibexx folder of the person's own.
fn ctx(ws: &Path) -> ToolCtx {
    let mut ctx = ToolCtx::new(ws);
    ctx.home = None;
    ctx
}

fn run(tool: &dyn Tool, ctx: &ToolCtx, args: Value) -> Result<String, String> {
    tool.run(ctx, &args).map_err(|error| format!("{error:#}"))
}

#[test]
fn an_agent_that_works_without_the_map_gets_no_line_of_a_map_another_agent_made() {
    use ibexx::agent::Agent;
    use ibexx::effects::Policy;
    use ibexx::eventlog::EventLog;
    use ibexx::model::{Role, ScriptedModel};
    let (guard, ws) = places();
    write(
        &ws,
        "src/core.rs",
        "pub fn shared(x: u32) -> u32 {\n    x + 1\n}\n",
    );
    write(&ws, "src/a.rs", "pub fn a() { shared(1); }\n");
    write(&ws, "src/b.rs", "pub fn b() { shared(2); }\n");
    // another agent of this program made a map of the folder, as a consult
    // helper does where nothing is said
    assert!(ibexx::topo::prompt_map(&ctx(&ws)).contains("src/core.rs"));
    let answered = |code_map: bool, old: &str, new: &str| -> String {
        let log = guard
            .path()
            .join(format!("log-{code_map}"))
            .join("events.jsonl");
        let steps = json!([
            {"tool_calls": [{"name": "edit_file", "args": {"path": "src/core.rs", "old": old, "new": new}}]},
            {"text": "Done."}
        ]);
        let agent = Agent {
            code_map,
            ..Agent::new(
                std::sync::Arc::new(ScriptedModel::from_json(&steps.to_string()).unwrap()),
                Registry::builtin(),
                Policy::allowing([Effect::Read, Effect::Write]),
                std::sync::Arc::new(EventLog::open(log).unwrap()),
                ctx(&ws),
            )
        };
        let mut messages = Vec::new();
        agent.start(&mut messages, "Change it.").unwrap();
        let said = messages.iter().find(|m| m.role == Role::Tool).unwrap();
        said.content.clone()
    };
    let said = answered(
        false,
        "pub fn shared(x: u32) -> u32 {",
        "pub fn shared(x: u64) -> u64 {",
    );
    assert!(!said.contains("Code map"), "{said}");
    // and the agent that has the map is told
    let said = answered(
        true,
        "pub fn shared(x: u64) -> u64 {",
        "pub fn shared(x: u64, y: u64) -> u64 {",
    );
    assert!(
        said.contains("Code map: this changed the line a definition stands on. `shared` is used in 2 other files: src/a.rs, src/b.rs."),
        "{said}"
    );
}

#[test]
fn an_edit_of_a_definitions_own_line_says_which_other_files_use_it() {
    let (_guard, ws) = places();
    write(
        &ws,
        "src/core.rs",
        "pub fn shared(x: u32) -> u32 {\n    x + 1\n}\n\nfn kept_here() {}\n\npub fn caller() { kept_here(); }\n",
    );
    write(&ws, "src/a.rs", "pub fn a() { shared(1); }\n");
    write(&ws, "src/b.rs", "pub fn b() { shared(2); }\n");
    // an agent that works with the map, and one that does not
    let mut ctx = ctx(&ws);
    ctx.code_map = true;
    let without = ToolCtx {
        code_map: false,
        ..ctx.clone()
    };
    let edit = Registry::builtin().get("edit_file").unwrap();
    let change_as = |ctx: &ToolCtx, old: &str, new: &str| {
        run(
            edit.as_ref(),
            ctx,
            json!({"path": "src/core.rs", "old": old, "new": new}),
        )
        .unwrap()
    };
    let change = |old: &str, new: &str| change_as(&ctx, old, new);
    // no map was made in this session: an edit says nothing of it
    let said = change(
        "pub fn shared(x: u32) -> u32 {",
        "pub fn shared(x: u64) -> u64 {",
    );
    assert!(!said.contains("Code map"), "{said}");

    // the session has the map
    assert!(ibexx::topo::prompt_map(&ctx).contains("src/core.rs"));
    // the map is kept for the whole program. an agent that works without it
    // is told nothing of it all the same: a consult helper's map, made in a
    // session with the map off, changed what that session's edits answered
    let said = change_as(
        &without,
        "pub fn shared(x: u64) -> u64 {",
        "pub fn shared(x: u32) -> u32 {",
    );
    assert!(!said.contains("Code map"), "{said}");
    let said = change_as(
        &without,
        "pub fn shared(x: u32) -> u32 {",
        "pub fn shared(x: u64) -> u64 {",
    );
    assert!(!said.contains("Code map"), "{said}");
    // a change inside a body reaches nobody
    let said = change("x + 1", "x + 2");
    assert!(!said.contains("Code map"), "{said}");
    // the line the definition stands on: the files that call it are named
    let said = change(
        "pub fn shared(x: u64) -> u64 {",
        "pub fn shared(x: u64, y: u64) -> u64 {",
    );
    assert!(
        said.contains("Code map: this changed the line a definition stands on. `shared` is used in 2 other files: src/a.rs, src/b.rs."),
        "{said}"
    );
    // one that no other file uses: nothing to say
    let said = change("fn kept_here() {}", "fn kept_here(_n: u8) {}");
    assert!(!said.contains("Code map"), "{said}");
}
