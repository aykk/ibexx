//! Keeping the app current: a newer release is looked for at start and now
//! and then, and put in when the person says so. The release's files are
//! signed with the key whose public half is in tauri.conf.json, and one that
//! does not match is not installed. Windows runs the new installer, which
//! closes the app and opens the new one; elsewhere the app restarts itself.

use crate::Shared;
use serde::Serialize;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_updater::{Update, UpdaterExt};

/// The release found by the last look, kept for the press that installs it.
#[derive(Default)]
pub(crate) struct Found(Mutex<Option<Update>>);

/// What the window is told of a newer release.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub(crate) struct Offer {
    pub(crate) version: String,
    pub(crate) current: String,
}

/// How far a download has come, for the button.
#[derive(Serialize, Clone)]
struct Progress {
    done: u64,
    total: Option<u64>,
}

/// Look for a newer release: None when this is the latest, and when
/// `"update_check": false` is in the settings, as for the command line. A
/// look that fails, as offline, is an error the window keeps to itself.
#[tauri::command]
pub(crate) async fn update_check(
    app: AppHandle,
    found: State<'_, Found>,
) -> Result<Option<Offer>, String> {
    let set = ibexx::settings::load(ibexx::home::dir().as_deref()).unwrap_or_default();
    if set.update_check == Some(false) {
        return Ok(None);
    }
    let updater = app
        .updater_builder()
        .on_before_exit(before_exit)
        .build()
        .map_err(|error| error.to_string())?;
    let update = updater.check().await.map_err(|error| error.to_string())?;
    let offer = update.as_ref().map(|update| Offer {
        version: update.version.clone(),
        current: update.current_version.clone(),
    });
    *found.0.lock().expect("found lock") = update;
    Ok(offer)
}

/// Download the release found, check its signature, install it and start
/// the new app. Refused while work is under way in any tab: the window waits
/// for it to end and asks again.
#[tauri::command]
pub(crate) async fn update_install(
    app: AppHandle,
    found: State<'_, Found>,
    shared: State<'_, Arc<Shared>>,
) -> Result<(), String> {
    if shared.any_busy() {
        return Err("busy".into());
    }
    let update = found
        .0
        .lock()
        .expect("found lock")
        .clone()
        .ok_or("No newer version was found to install.")?;
    let told = app.clone();
    let mut done = 0u64;
    update
        .download_and_install(
            |chunk, total| {
                done += chunk as u64;
                let _ = told.emit("ibexx-update-progress", Progress { done, total });
            },
            || {},
        )
        .await
        .map_err(|error| error.to_string())?;
    // on Windows the installer has closed the app by now. elsewhere the new
    // files are in place, and the app starts again on them
    app.restart();
}

/// What ends with the app before Windows' installer replaces it: the jobs
/// and language servers the agent started, as when the window is closed.
pub(crate) fn before_exit() {
    ibexx::jobs::end_all();
    ibexx::lsp::end_all();
}
