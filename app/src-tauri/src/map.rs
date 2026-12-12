//! The picture of the code map: its best ranked files and the links among
//! them, and what the map says of one file of it.

use super::*;

/// The context the agent's tools get for a folder: the map kept for it is
/// the one they read, and the same files are left out.
fn ctx_of(workspace: &str) -> Result<ToolCtx> {
    let workspace = PathBuf::from(workspace)
        .canonicalize()
        .with_context(|| format!("the folder {workspace} was not found"))?;
    Ok(ToolCtx::new(&workspace).with_data(ibexx::home::project_data(&workspace)))
}

fn said<T>(made: Result<T>) -> Result<T, String> {
    made.map_err(|error| format!("{error:#}"))
}

/// The code map of a folder as points and lines, for the picture of it.
/// Made off the window's thread: the first map of a large folder takes
/// seconds. It is made whether or not the agent works with the map: the
/// picture is for the person.
#[tauri::command(async)]
pub(crate) fn code_map(workspace: String) -> Result<ibexx::topo::Graph, String> {
    said(ctx_of(&workspace).and_then(|ctx| graph_of(&ctx)))
}

/// What the map holds on one file, drawn in the picture or not: what it
/// defines, uses and is used by, and what changes with it.
#[tauri::command(async)]
pub(crate) fn code_map_file(
    workspace: String,
    path: String,
) -> Result<ibexx::topo::FileFacts, String> {
    said(ctx_of(&workspace).and_then(|ctx| facts_of(&ctx, &path)))
}

/// The chain of links from one file to another.
#[tauri::command(async)]
pub(crate) fn code_map_trace(
    workspace: String,
    from: String,
    to: String,
) -> Result<ibexx::topo::Trace, String> {
    said(ctx_of(&workspace).and_then(|ctx| trace_of(&ctx, &from, &to)))
}

/// The files a change to one file reaches, ring after ring.
#[tauri::command(async)]
pub(crate) fn code_map_impact(
    workspace: String,
    path: String,
) -> Result<ibexx::topo::Reached, String> {
    said(ctx_of(&workspace).and_then(|ctx| impact_of(&ctx, &path)))
}

pub(crate) fn graph_of(ctx: &ToolCtx) -> Result<ibexx::topo::Graph> {
    Ok(ibexx::topo::Map::build(ctx)?.graph(ibexx::topo::GRAPH_FILES))
}

pub(crate) fn facts_of(ctx: &ToolCtx, path: &str) -> Result<ibexx::topo::FileFacts> {
    ibexx::topo::file_facts(ctx, path)
}

pub(crate) fn trace_of(ctx: &ToolCtx, from: &str, to: &str) -> Result<ibexx::topo::Trace> {
    ibexx::topo::trace(ctx, from, to)
}

pub(crate) fn impact_of(ctx: &ToolCtx, path: &str) -> Result<ibexx::topo::Reached> {
    ibexx::topo::reached(ctx, path)
}
