//! The picture of the code map: its best ranked files and the links among them.

use super::*;

/// The code map of a folder as points and lines, for the picture of it.
/// Made off the window's thread: the first map of a large folder takes
/// seconds. It is made whether or not the agent works with the map: the
/// picture is for the person.
#[tauri::command(async)]
pub(crate) fn code_map(workspace: String) -> Result<ibexx::topo::Graph, String> {
    let made = || -> Result<ibexx::topo::Graph> {
        let workspace = PathBuf::from(&workspace)
            .canonicalize()
            .with_context(|| format!("the folder {workspace} was not found"))?;
        // the context the agent's tools get for this folder: the map kept
        // for it is the one they read, and the same files are left out
        graph_of(&ToolCtx::new(&workspace).with_data(ibexx::home::project_data(&workspace)))
    };
    made().map_err(|error| format!("{error:#}"))
}

pub(crate) fn graph_of(ctx: &ToolCtx) -> Result<ibexx::topo::Graph> {
    Ok(ibexx::topo::Map::build(ctx)?.graph(ibexx::topo::GRAPH_FILES))
}
