mod engine;
mod video;
mod server;
mod update;
mod clipboard;
mod hash;

use std::sync::Arc;

use engine::{AddRequest, AfterDone, Manager, PlaylistRequest, Settings, VideoRequest, View};
use tauri::{AppHandle, Emitter, Manager as _, RunEvent, State};

type Mgr<'a> = State<'a, Arc<Manager>>;

#[tauri::command]
fn list_downloads(m: Mgr) -> Vec<View> {
    m.list()
}

#[tauri::command]
fn add_download(
    m: Mgr,
    url: String,
    dir: Option<String>,
    connections: Option<usize>,
) -> Result<View, String> {
    m.inner().add(AddRequest { url, dir, connections, ..Default::default() })
}

#[tauri::command]
async fn video_info(m: Mgr<'_>, url: String) -> Result<video::VideoInfo, String> {
    m.video_info(&url).await
}

#[tauri::command]
fn add_video(m: Mgr, video: VideoRequest) -> Result<View, String> {
    m.inner().add_video(video)
}

#[tauri::command]
fn add_playlist(m: Mgr, playlist: PlaylistRequest) -> Result<Vec<View>, String> {
    m.inner().add_playlist(playlist)
}

#[tauri::command]
async fn video_tools(m: Mgr<'_>) -> Result<video::ToolsStatus, String> {
    Ok(m.video_tools().await)
}

#[tauri::command]
async fn install_video_tools(m: Mgr<'_>) -> Result<video::ToolsStatus, String> {
    m.install_video_tools().await
}

#[tauri::command]
fn pause_download(m: Mgr, id: String) -> Result<(), String> {
    m.pause(&id)
}

#[tauri::command]
fn resume_download(m: Mgr, id: String) -> Result<(), String> {
    m.inner().resume(&id)
}

#[tauri::command]
fn remove_download(m: Mgr, id: String, delete_file: bool) -> Result<(), String> {
    m.remove(&id, delete_file)
}

#[tauri::command]
fn set_speed_limit(m: Mgr, id: String, limit: u64) -> Result<(), String> {
    m.set_limit(&id, limit)
}

#[tauri::command]
fn set_after_done(m: Mgr, action: AfterDone) {
    m.set_after_done(action)
}

#[tauri::command]
fn get_after_done(m: Mgr) -> AfterDone {
    m.after_done()
}

#[tauri::command]
fn get_settings(m: Mgr) -> Settings {
    m.settings()
}

#[tauri::command]
fn save_settings(app: AppHandle, m: Mgr, settings: Settings) -> Result<Settings, String> {
    let s = m.inner().save_settings(settings)?;
    apply_autostart(&app, s.launch_at_startup);
    Ok(s)
}

/// Starting with Windows: the entry points at whichever copy ran last, so the
/// installed copy takes it over. Test copies (SAHM_DATA_DIR) leave it alone.
fn apply_autostart(app: &AppHandle, on: bool) {
    if std::env::var_os("SAHM_DATA_DIR").is_some() {
        return;
    }
    use tauri_plugin_autostart::ManagerExt;
    let launcher = app.autolaunch();
    let _ = if on { launcher.enable() } else { launcher.disable() };
}

/// The icon next to the clock: click to open, right-click for the menu.
fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let open = MenuItem::with_id(app, "open", "افتح سهم", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "اقفل سهم خالص", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("سهم")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id.as_ref() {
            "open" => server::show_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                server::show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

#[tauri::command]
fn app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

#[tauri::command]
async fn check_update(app: AppHandle) -> Result<Option<update::UpdateInfo>, String> {
    update::check(&app).await
}

#[tauri::command]
async fn install_update(app: AppHandle, m: Mgr<'_>) -> Result<(), String> {
    update::install(app, m.inner().clone()).await
}

/// The clipboard card asks for its link once it has loaded.
#[tauri::command]
fn take_clip(pending: State<clipboard::Pending>) -> Option<clipboard::ClipLink> {
    pending.0.lock().unwrap().take()
}

/// "Download" on the clipboard card: a file starts at once, a video page
/// opens the quality dialog in the main window.
#[tauri::command]
fn clip_accept(app: AppHandle, m: Mgr, url: String, kind: String) -> Result<(), String> {
    clipboard::close(&app);
    if kind == "video" {
        server::show_window(&app);
        let _ = app.emit("video-request", serde_json::json!({ "url": url }));
        Ok(())
    } else {
        m.inner().add(AddRequest { url, ..Default::default() }).map(|_| ())
    }
}

#[tauri::command]
fn clip_dismiss(app: AppHandle) {
    clipboard::close(&app);
}

/// "Stop watching" on the card: turns the setting off.
#[tauri::command]
fn clip_stop(app: AppHandle, m: Mgr) -> Result<(), String> {
    clipboard::close(&app);
    let mut s = m.settings();
    s.watch_clipboard = false;
    m.inner().save_settings(s)?;
    let _ = app.emit("settings-changed", m.settings());
    Ok(())
}

/// Hashes a finished file and compares it with the hash the user pasted.
#[tauri::command]
async fn verify_file(app: AppHandle, m: Mgr<'_>, id: String, expected: Option<String>) -> Result<hash::HashResult, String> {
    let path = m.finished_path(&id)?;
    tauri::async_runtime::spawn_blocking(move || {
        hash::hash_file(&path, expected.as_deref(), |done, total| {
            let _ = app.emit("hash-progress", serde_json::json!({ "id": id, "done": done, "total": total }));
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A hash the user just copied from the download page, to fill in for them.
#[tauri::command]
fn clipboard_hash() -> Option<String> {
    clipboard::current_text().and_then(|t| hash::find_hash(&t))
}

#[tauri::command]
fn open_download(m: Mgr, id: String) -> Result<(), String> {
    m.open(&id, false)
}

#[tauri::command]
fn reveal_download(m: Mgr, id: String) -> Result<(), String> {
    m.open(&id, true)
}

#[tauri::command]
async fn pick_folder(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
        .await
        .ok()
        .flatten()
        .map(|p| p.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut builder = tauri::Builder::default();
    // Must come first: a second launch just brings the running one forward.
    // A test copy (SAHM_DATA_DIR) is allowed to run next to the real one.
    if std::env::var_os("SAHM_DATA_DIR").is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| server::show_window(app)));
    }
    builder
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let manager = Manager::new(app.handle().clone())?;
            server::start(app.handle().clone(), manager.clone());
            apply_autostart(app.handle(), manager.settings().launch_at_startup);
            manager.resume_interrupted();
            app.manage(clipboard::Pending::default());
            clipboard::start(app.handle().clone(), manager.clone());
            app.manage(manager);
            create_tray(app.handle())?;
            // Started with Windows: stay in the tray until needed.
            if !std::env::args().any(|a| a == "--minimized") {
                server::show_window(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps Sahm (and its downloads) running in the tray.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            list_downloads,
            add_download,
            video_info,
            add_video,
            video_tools,
            install_video_tools,
            pause_download,
            resume_download,
            remove_download,
            set_speed_limit,
            get_settings,
            save_settings,
            add_playlist,
            set_after_done,
            get_after_done,
            open_download,
            reveal_download,
            pick_folder,
            app_version,
            check_update,
            install_update,
            take_clip,
            clip_accept,
            clip_dismiss,
            clip_stop,
            verify_file,
            clipboard_hash,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Sahm")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                if let Some(m) = app.try_state::<Arc<Manager>>() {
                    m.save();
                }
            }
        });
}
