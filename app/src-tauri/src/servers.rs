//! The browser helper and the tool servers of the settings file, kept running from one message to the next.

use super::*;

/// The browser helper for this folder, started if the switch is on and it is
/// not running yet. Starting it can take a while the first time, when the
/// helper is downloaded.
pub(crate) fn browser_for(
    app: &AppHandle,
    shared: &Arc<Tab>,
    workspace: &Path,
) -> Result<Option<Arc<mcp::Server>>> {
    if !shared.common.browser.lock().expect("browser lock").on {
        return Ok(None);
    }
    helper_in(&shared.browser, workspace, || {
        let _ = app.emit("ibexx-browser", "starting");
        let started = mcp::Server::start("browser", BROWSER_HELPER, &helper_dir());
        let _ = app.emit("ibexx-browser", "ready");
        started.context(
            "the browser could not be started. It needs Node.js on this computer (nodejs.org)",
        )
    })
    .map(Some)
}

/// A tab's helper for this folder: the one it has, or one made with `start`.
pub(crate) fn helper_in(
    slot: &Mutex<Helper>,
    workspace: &Path,
    start: impl FnOnce() -> Result<Arc<mcp::Server>>,
) -> Result<Arc<mcp::Server>> {
    let mut running = slot.lock().expect("tab browser lock");
    if let Some((helper, folder)) = &*running
        && folder == workspace
    {
        return Ok(helper.clone());
    }
    // another folder: the old helper goes, and its browser with it
    *running = None;
    let helper = start()?;
    *running = Some((helper.clone(), workspace.to_path_buf()));
    Ok(helper)
}

/// The tool servers of the settings file for this folder, started if they are
/// not running yet. One that cannot start is said in the window and left
/// out: the conversation goes on without it rather than not at all.
/// The settings file's headers for tool servers at an address, by server.
pub(crate) type HeadersKept =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;

pub(crate) fn servers_for(
    app: &AppHandle,
    shared: &Arc<Tab>,
    workspace: &Path,
    specs: &[String],
    headers: &HeadersKept,
) -> Vec<Arc<mcp::Server>> {
    // the folders some tab has open: their servers are kept, the rest go
    let open: Vec<PathBuf> = app
        .try_state::<Arc<Shared>>()
        .map(|all| {
            all.all()
                .iter()
                .filter_map(|tab| {
                    let conversation = tab.conversation.lock().expect("conversation lock");
                    conversation.workspace.clone()
                })
                .collect()
        })
        .unwrap_or_default();
    servers_in(
        &shared.common.servers,
        &open,
        workspace,
        specs,
        headers,
        &|said| {
            let _ = app.emit("ibexx-servers", said);
        },
        Some(&shared.stop),
    )
}

/// A line of the settings' `mcp` list as it was read: the server's name, its
/// command and its headers, or what is wrong with it.
pub(crate) type Read<'a> = Result<(&'a str, &'a str, mcp::Headers), String>;

/// As [`servers_for`], with the folders that are open and the way to tell
/// the window handed in.
pub(crate) fn servers_in(
    servers: &Mutex<Servers>,
    open: &[PathBuf],
    workspace: &Path,
    specs: &[String],
    headers: &HeadersKept,
    say: &dyn Fn(String),
    stop: Option<&AtomicBool>,
) -> Vec<Arc<mcp::Server>> {
    // the lock on all folders is held only to find this folder's own. a
    // start can take minutes, and another tab's message is not held up by it
    let kept = {
        let mut servers = servers.lock().expect("servers lock");
        // a folder no tab has open any more: its servers go
        servers
            .by_folder
            .retain(|folder, _| folder == workspace || open.contains(folder));
        servers
            .by_folder
            .entry(workspace.to_path_buf())
            .or_default()
            .clone()
    };
    let mut kept = kept.lock().expect("kept servers lock");
    let wanted = (specs.to_vec(), headers.clone());
    if kept.wanted.as_ref() != Some(&wanted) {
        // another list, or other headers: the old ones go
        kept.running.clear();
        kept.wanted = Some(wanted);
    }
    // one whose line is no longer there cannot be left, the list being the same
    let missing: Vec<&String> = specs
        .iter()
        .filter(|spec| !kept.running.iter().any(|(of, _)| of == *spec))
        .collect();
    if missing.is_empty() {
        return in_order(&kept, specs);
    }
    // a header that cannot be made, such as one whose variable is not set,
    // is that server's problem: the others still start
    let look = |name: &str| std::env::var(name).ok();
    let read: Vec<(&String, Read<'_>)> = missing
        .into_iter()
        .map(|spec| {
            let read = server_spec(spec).and_then(|(name, command)| {
                let headers = mcp::headers_for(name, headers, &[], &look)
                    .map_err(|error| format!("The tool server {name} did not start: {error:#}"))?;
                Ok((name, command, headers))
            });
            (spec, read)
        })
        .collect();
    let wanted_now: Vec<(&str, &str, mcp::Headers)> = read
        .iter()
        .filter_map(|(_, spec)| spec.clone().ok())
        .collect();
    for (name, _, _) in &wanted_now {
        say(format!("Starting the tool server {name}"));
    }
    // started side by side, in the project folder, like ones typed there, and
    // said in the order the settings list them
    let started = match stop {
        Some(stop) => mcp::start_all_until(&wanted_now, workspace, stop),
        None => Some(mcp::start_all_with(&wanted_now, workspace)),
    };
    // the person pressed Stop while they were starting: the turn goes on to
    // its end without them, and the next message starts them again
    let Some(started) = started else {
        say("Stopped before the tool servers had started.".to_string());
        return in_order(&kept, specs);
    };
    let mut started = started.into_iter();
    let mut problems = Vec::new();
    for (spec, read) in read {
        match read {
            Err(problem) => problems.push(problem),
            Ok((name, _, _)) => match started.next().expect("one start for each server") {
                Ok(server) => kept.running.push((spec.clone(), server)),
                // not kept: the next message tries it again. kept as a
                // failure, a server that was only not up yet stayed away
                // until the app was started again
                Err(error) => {
                    problems.push(format!("The tool server {name} did not start: {error:#}"))
                }
            },
        }
    }
    say(problems.join("\n"));
    in_order(&kept, specs)
}

/// A folder's running servers, in the order the settings list them.
pub(crate) fn in_order(kept: &Kept, specs: &[String]) -> Vec<Arc<mcp::Server>> {
    specs
        .iter()
        .filter_map(|spec| {
            kept.running
                .iter()
                .find(|(of, _)| of == spec)
                .map(|(_, server)| server.clone())
        })
        .collect()
}

/// A server that no longer answers is let go, so that the next message
/// starts it again: one whose program ended, or whose session at an address
/// ran out, stayed in the list and gave no tools for as long as the app ran.
pub(crate) fn forget_server(servers: &Mutex<Servers>, workspace: &Path, gone: &Arc<mcp::Server>) {
    let kept = servers
        .lock()
        .expect("servers lock")
        .by_folder
        .get(workspace)
        .cloned();
    if let Some(kept) = kept {
        kept.lock()
            .expect("kept servers lock")
            .running
            .retain(|(_, server)| !Arc::ptr_eq(server, gone));
    }
}

/// One `name=command` of the settings file's `mcp` list.
pub(crate) fn server_spec(spec: &str) -> Result<(&str, &str), String> {
    let (name, command) = spec
        .split_once('=')
        .map(|(name, command)| (name.trim(), command.trim()))
        .filter(|(name, command)| !name.is_empty() && !command.is_empty())
        .ok_or_else(|| format!("A tool server in your settings is not name=command: {spec}"))?;
    // the app's own browser helper has this name, and its tools are let
    // through by the network switch
    if name == "browser" {
        return Err("A tool server in your settings is called browser, which is the app's own browser. Give it another name.".to_string());
    }
    Ok((name, command))
}
