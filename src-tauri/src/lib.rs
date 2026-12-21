#[macro_use]
mod i18n;
mod engine;
mod video;
mod server;
mod update;
mod clipboard;
mod hash;
mod torrent;
mod stats;
mod grab;

use std::sync::Arc;

use engine::{AddRequest, AfterDone, Manager, PlaylistRequest, Settings, VideoRequest, View};
use tauri::{AppHandle, Emitter, Manager as _, RunEvent, State};

type Mgr<'a> = State<'a, Arc<Manager>>;
type Tor<'a> = State<'a, TorrentSlot>;

/// The torrent session, once it has started (it starts in the background).
#[derive(Default)]
pub struct TorrentSlot(std::sync::OnceLock<Arc<torrent::Torrents>>);

impl TorrentSlot {
    fn get(&self) -> Option<&Arc<torrent::Torrents>> {
        self.0.get()
    }
    fn need(&self) -> Result<&Arc<torrent::Torrents>, String> {
        self.get().ok_or_else(|| tr!("التورنت لسه بيشتغل، جرّب كمان ثانية", "Torrents are still starting, try again in a second").to_string())
    }
}

fn is_torrent(id: &str) -> bool {
    id.starts_with(torrent::PREFIX)
}

#[tauri::command]
fn list_downloads(m: Mgr, t: Tor) -> Vec<serde_json::Value> {
    let mut all: Vec<serde_json::Value> =
        m.list().iter().filter_map(|v| serde_json::to_value(v).ok()).collect();
    if let Some(t) = t.get() {
        all.extend(t.list().iter().filter_map(|v| serde_json::to_value(v).ok()));
    }
    all
}

#[tauri::command]
fn add_download(
    m: Mgr,
    url: String,
    dir: Option<String>,
    connections: Option<usize>,
    headers: Option<Vec<(String, String)>>,
) -> Result<View, String> {
    m.inner().add(AddRequest { url, dir, connections, headers: headers.unwrap_or_default(), ..Default::default() })
}

#[tauri::command]
async fn video_info(m: Mgr<'_>, url: String, headers: Option<Vec<(String, String)>>) -> Result<video::VideoInfo, String> {
    m.video_info(&url, headers.unwrap_or_default()).await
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
async fn pause_download(m: Mgr<'_>, t: Tor<'_>, id: String) -> Result<(), String> {
    if is_torrent(&id) {
        return t.need()?.pause(&id).await.map(|_| ());
    }
    m.pause(&id)
}

#[tauri::command]
async fn resume_download(m: Mgr<'_>, t: Tor<'_>, id: String) -> Result<(), String> {
    if is_torrent(&id) {
        return t.need()?.resume(&id).await.map(|_| ());
    }
    m.inner().resume(&id)
}

#[tauri::command]
async fn remove_download(m: Mgr<'_>, t: Tor<'_>, id: String, delete_file: bool) -> Result<(), String> {
    if is_torrent(&id) {
        return t.need()?.remove(&id, delete_file).await;
    }
    m.remove(&id, delete_file)
}

/// Reads a magnet link, .torrent link or .torrent file and lists its files.
#[tauri::command]
async fn torrent_info(t: Tor<'_>, source: String) -> Result<torrent::TorrentInfo, String> {
    t.need()?.inspect(&source).await
}

#[tauri::command]
async fn add_torrent(m: Mgr<'_>, t: Tor<'_>, torrent: torrent::TorrentRequest) -> Result<torrent::TorrentView, String> {
    let dir = m.settings().download_dir;
    t.need()?.add(torrent, &dir).await
}

#[tauri::command]
async fn pick_torrent_file(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog().file().add_filter("Torrent", &["torrent"]).blocking_pick_file()
    })
    .await
    .ok()
    .flatten()
    .map(|p| p.to_string())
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
fn torrent_details(t: Tor, id: String) -> Result<torrent::TorrentDetails, String> {
    t.need()?.details(&id)
}

#[tauri::command]
async fn torrent_set_files(t: Tor<'_>, id: String, files: Vec<usize>) -> Result<torrent::TorrentDetails, String> {
    t.need()?.set_files(&id, files).await
}

/// Gives a download a new link (the old one expired).
#[tauri::command]
async fn refresh_url(m: Mgr<'_>, id: String, url: String) -> Result<View, String> {
    m.inner().refresh_url(&id, &url, Vec::new()).await
}

/// The "new link" window opened (`id`) or closed (None): while open, the
/// next download from the browser is that download's new link.
#[tauri::command]
fn set_capture(c: State<server::Capture>, id: Option<String>) {
    *c.0.lock().unwrap() = id;
}

// ---------- the Chrome extension, shipped inside Sahm ----------

/// Where the installer put the extension (Chrome's "Load unpacked" takes it).
fn extension_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let bundled = app.path().resource_dir().map_err(|e| e.to_string())?.join("extension");
    if bundled.join("manifest.json").exists() {
        return Ok(bundled);
    }
    // A debug build runs from the source tree.
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../extension");
    if cfg!(debug_assertions) && source.join("manifest.json").exists() {
        return std::fs::canonicalize(&source).map_err(|e| e.to_string());
    }
    Err(tr!("فولدر الإضافة مش موجود، سطّب سهم تاني", "The extension folder is missing, reinstall Sahm").into())
}

#[derive(serde::Serialize)]
struct ExtensionStatus {
    /// Sahm's extension has talked to this copy of Sahm at least once.
    seen: bool,
    folder: Option<String>,
}

#[tauri::command]
fn extension_status(app: AppHandle, m: Mgr) -> ExtensionStatus {
    let folder = extension_dir(&app).ok().map(|p| {
        // canonicalize() gives \\?\C:\..., which Chrome's folder picker won't take.
        let s = p.to_string_lossy().into_owned();
        s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
    });
    ExtensionStatus { seen: server::extension_seen(m.data_dir()), folder }
}

#[tauri::command]
fn open_extension_folder(app: AppHandle, m: Mgr) -> Result<(), String> {
    m.open_path(&extension_dir(&app)?, false)
}

/// Opens chrome://extensions (a page no link or shell command may open,
/// except Chrome itself started with it).
#[tauri::command]
fn open_chrome_extensions() -> Result<(), String> {
    let mut places = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(var) {
            places.push(std::path::Path::new(&base).join(r"Google\Chrome\Application\chrome.exe"));
        }
    }
    let chrome = places.into_iter().find(|p| p.exists()).ok_or_else(|| tr!("مش لاقي Google Chrome على الجهاز ده", "Google Chrome isn't on this PC"))?;
    std::process::Command::new(chrome)
        .arg("chrome://extensions/")
        .spawn()
        .map(|_| ())
        .map_err(|e| tr!("مش قادر أفتح كروم: {e}", "Can't open Chrome: {e}"))
}

/// Lists the files a web page links to.
#[tauri::command]
async fn grab_page(m: Mgr<'_>, url: String) -> Result<grab::Page, String> {
    grab::grab(m.client(), &url).await
}

#[tauri::command]
fn get_stats(s: State<Arc<stats::Stats>>) -> stats::Totals {
    s.totals(&stats::last_days())
}

/// Adds up what every download and torrent fetched, once a second, for
/// the daily numbers.
fn count_bytes(app: AppHandle, m: Arc<Manager>, counter: Arc<stats::Stats>) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let mut all: Vec<(String, u64)> = m.list().into_iter().map(|v| (v.rec.id, v.downloaded)).collect();
            if let Some(t) = app.state::<TorrentSlot>().get() {
                all.extend(t.list().into_iter().map(|v| (v.id, v.downloaded)));
            }
            let today = stats::last_days().pop().unwrap_or_default();
            if counter.sample(&today, all) > 0 {
                let _ = app.emit("stats", counter.totals(&stats::last_days()));
            }
        }
    });
}

#[tauri::command]
fn get_settings(m: Mgr) -> Settings {
    m.settings()
}

#[tauri::command]
fn save_settings(app: AppHandle, m: Mgr, settings: Settings) -> Result<Settings, String> {
    let s = m.inner().save_settings(settings)?;
    apply_autostart(&app, s.launch_at_startup);
    let _ = set_tray_menu(&app);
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

fn tray_menu(app: &AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem};
    let open = MenuItem::with_id(app, "open", tr!("افتح سهم", "Open Sahm"), true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", tr!("اقفل سهم خالص", "Quit Sahm"), true, None::<&str>)?;
    Menu::with_items(app, &[&open, &quit])
}

/// The tray menu again, in the language just chosen.
fn set_tray_menu(app: &AppHandle) -> tauri::Result<()> {
    if let Some(tray) = app.tray_by_id("main") {
        tray.set_menu(Some(tray_menu(app)?))?;
        tray.set_tooltip(Some(tr!("سهم", "Sahm")))?;
    }
    Ok(())
}

/// The icon next to the clock: click to open, right-click for the menu.
fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let menu = tray_menu(app)?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip(tr!("سهم", "Sahm"))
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
    } else if kind == "torrent" {
        // Choosing which files comes first.
        server::show_window(&app);
        let _ = app.emit("torrent-request", serde_json::json!({ "source": url }));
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
async fn verify_file(app: AppHandle, m: Mgr<'_>, t: Tor<'_>, id: String, expected: Option<String>) -> Result<hash::HashResult, String> {
    let path = if is_torrent(&id) {
        let p = t.need()?.path(&id)?;
        if p.is_dir() {
            return Err(tr!("التورنت ده فيه كذا ملف، والتورنت أصلاً بيتأكد من كل حتة وهو بينزّلها", "This torrent has several files, and torrents already check every piece as they download"));
        }
        p
    } else {
        m.finished_path(&id)?
    };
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

/// A link on the clipboard, for prefilling "new link" and "from a page".
#[tauri::command]
fn clipboard_link() -> Option<String> {
    let t = clipboard::current_text()?;
    let t = t.trim();
    let ok = (t.starts_with("http://") || t.starts_with("https://")) && !t.contains(char::is_whitespace) && t.len() < 4096;
    ok.then(|| t.to_string())
}

#[tauri::command]
fn open_download(m: Mgr, t: Tor, id: String) -> Result<(), String> {
    if is_torrent(&id) {
        return m.open_path(&t.need()?.path(&id)?, false);
    }
    m.open(&id, false)
}

#[tauri::command]
fn reveal_download(m: Mgr, t: Tor, id: String) -> Result<(), String> {
    if is_torrent(&id) {
        return m.open_path(&t.need()?.path(&id)?, true);
    }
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

/// Torrents share the queue, the schedule, the speed cap and the
/// after-done action with every other download.
struct TorrentHost(Arc<Manager>);

impl torrent::Host for TorrentHost {
    fn queue_open(&self) -> bool {
        self.0.queue_open()
    }
    fn schedule_ends(&self) -> bool {
        let s = self.0.settings();
        s.schedule_on && !s.schedule_end.trim().is_empty()
    }
    fn max_active(&self) -> usize {
        self.0.settings().max_active
    }
    fn others(&self) -> (usize, u64) {
        (self.0.running(), self.0.speed())
    }
    fn global_limit(&self) -> u64 {
        self.0.settings().global_limit
    }
    fn seed(&self) -> (bool, u64) {
        let s = self.0.settings();
        (s.torrent_seed, s.torrent_upload_limit)
    }
    fn report(&self, active: usize, busy: bool, finished: Option<&torrent::TorrentView>) {
        if let Some(v) = finished {
            self.0.notify_text(&tr!("خلص التورنت", "Torrent finished"), &v.file_name);
        }
        self.0.torrents_report(active, busy, finished.is_some());
    }
}

/// Starts the torrent session in the background, so a slow start (e.g.
/// resuming big torrents) never holds up the window.
fn start_torrents(app: AppHandle, manager: Arc<Manager>) {
    tauri::async_runtime::spawn(async move {
        let dir = std::path::PathBuf::from(manager.settings().download_dir);
        let host = Arc::new(TorrentHost(manager.clone()));
        match torrent::Torrents::start(manager.data_dir(), dir, host).await {
            Ok(t) => {
                t.watch(app.clone());
                let _ = app.state::<TorrentSlot>().0.set(t);
            }
            Err(e) => eprintln!("torrents did not start: {e:#}"),
        }
    });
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
            app.manage(TorrentSlot::default());
            app.manage(server::Capture::default());
            let counter = Arc::new(stats::Stats::load(manager.data_dir().join("stats.json")));
            app.manage(counter.clone());
            count_bytes(app.handle().clone(), manager.clone(), counter);
            start_torrents(app.handle().clone(), manager.clone());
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
            torrent_info,
            add_torrent,
            torrent_details,
            torrent_set_files,
            get_stats,
            refresh_url,
            set_capture,
            extension_status,
            open_extension_folder,
            open_chrome_extensions,
            clipboard_link,
            grab_page,
            pick_torrent_file,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Sahm")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                if let Some(m) = app.try_state::<Arc<Manager>>() {
                    m.save();
                }
                if let Some(s) = app.try_state::<Arc<stats::Stats>>() {
                    s.save();
                }
            }
        });
}
