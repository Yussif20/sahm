//! Sahm updating itself from its GitHub releases.
//!
//! Each release carries a small `latest.json` naming the new version and its
//! installer, signed with the key in `%USERPROFILE%\.tauri\sahm.key`. The
//! updater refuses any installer whose signature does not match the public key
//! built into Sahm, so only releases made with that key are ever installed.

use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::UpdaterExt;

use crate::engine::Manager;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current: String,
    /// The release notes, as written on the GitHub release.
    pub notes: Option<String>,
}

/// Progress of the installer download, sent to the window as "update-progress".
#[derive(Clone, Serialize)]
struct Progress {
    done: u64,
    total: Option<u64>,
}

/// Is there a newer Sahm? `None` when this is already the latest.
pub async fn check(app: &AppHandle) -> Result<Option<UpdateInfo>, String> {
    let update = app
        .updater()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(explain)?;
    Ok(update.map(|u| UpdateInfo {
        version: u.version.clone(),
        current: u.current_version.clone(),
        notes: u.body.clone().filter(|b| !b.trim().is_empty()),
    }))
}

/// Downloads the new version and starts its installer. The installer closes
/// Sahm, installs, and opens it again; downloads that were running carry on
/// from where they stopped, as after any restart.
pub async fn install(app: AppHandle, manager: Arc<Manager>) -> Result<(), String> {
    let update = app
        .updater()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(explain)?
        .ok_or_else(|| tr!("انت على آخر نسخة خلاص", "You already have the latest version").to_string())?;

    let mut done = 0u64;
    let progress = app.clone();
    let bytes = update
        .download(
            move |chunk, total| {
                done += chunk as u64;
                let _ = progress.emit("update-progress", Progress { done, total });
            },
            || {},
        )
        .await
        .map_err(explain)?;

    // Write down every download's progress before the installer closes us.
    manager.save();
    update.install(bytes).map_err(explain)?;
    // Windows normally never gets here: the installer has already closed Sahm.
    app.restart();
}

/// The updater's errors, in words a person can act on.
fn explain(e: tauri_plugin_updater::Error) -> String {
    use tauri_plugin_updater::Error as E;
    match e {
        E::Reqwest(_) | E::Network(_) => tr!("مقدرتش أوصل لسيرفر التحديثات، اتأكد من النت", "Couldn't reach the update server, check your internet").into(),
        E::Minisign(_) | E::SignatureUtf8(_) | E::Base64(_) | E::SignedVersionMismatch { .. } | E::MissingSignedVersion => {
            tr!("التحديث ده مش متوقّع بمفتاح سهم، فمش هيتسطّب", "This update isn't signed with Sahm's key, so it won't be installed").into()
        }
        E::ReleaseNotFound => tr!("مفيش نسخة منشورة لسه", "No version is published yet").into(),
        other => tr!("التحديث فشل: {other}", "Update failed: {other}"),
    }
}
