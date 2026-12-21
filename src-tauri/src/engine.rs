//! Multi-connection download engine.
//!
//! A download is split into byte-range segments, each fetched over its own
//! HTTP connection. When a connection finishes its segment it "steals" half of
//! the largest segment still in progress, so every connection stays busy until
//! the very end (dynamic segmentation).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use percent_encoding::percent_decode_str;
use reqwest::header::{HeaderMap, CONTENT_DISPOSITION, CONTENT_RANGE, RANGE};
use reqwest::{Client, StatusCode, Url};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager as _, Runtime, Wry};
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

use crate::video;

/// Never split a segment into pieces smaller than this.
const MIN_SPLIT: u64 = 1024 * 1024;
const MAX_RETRIES: u32 = 6;
/// An honest user agent. Pretending to be Chrome backfires: anti-bot setups
/// drop "Chrome" requests whose TLS handshake doesn't look like Chrome's.
const USER_AGENT: &str = concat!("Sahm/", env!("CARGO_PKG_VERSION"), " (download manager)");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Connecting,
    Downloading,
    Paused,
    Completed,
    Failed,
    /// Waiting for a free slot (or for the schedule) before it starts.
    Queued,
    /// The network dropped; it continues by itself when it's back.
    Waiting,
}

/// What to do with the computer once every download is done.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AfterDone {
    #[default]
    Nothing,
    Sleep,
    Shutdown,
}

/// A byte range `[start, end]` (inclusive). `pos` is the next byte to fetch.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Segment {
    pub start: u64,
    pub end: u64,
    pub pos: u64,
    /// A connection is working on this segment right now.
    #[serde(default)]
    pub active: bool,
}

impl Segment {
    fn new(start: u64, end: u64) -> Self {
        Self { start, end, pos: start, active: false }
    }
    fn remaining(&self) -> u64 {
        if self.pos > self.end {
            0
        } else {
            (self.end - self.pos).saturating_add(1)
        }
    }
    fn done_bytes(&self) -> u64 {
        self.pos.min(self.end.saturating_add(1)) - self.start
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: String,
    pub url: String,
    pub file_name: String,
    pub dir: String,
    pub total: Option<u64>,
    pub resumable: bool,
    pub status: Status,
    pub segments: Vec<Segment>,
    pub connections: usize,
    /// Bytes per second, 0 = unlimited.
    pub speed_limit: u64,
    pub error: Option<String>,
    pub created_at: u64,
    pub finished_at: Option<u64>,
    /// Extra request headers from the browser (Cookie, Referer, User-Agent).
    /// Kept only until the download finishes, and never sent to the UI.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// File name the browser suggested; wins over the server's.
    #[serde(default)]
    pub name_hint: Option<String>,
    /// Set for a video page: `url` is then the page, and `segments`/`total`
    /// describe the stream being downloaded right now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<VideoJob>,
    /// Put the file in a folder for its type once its name is known.
    #[serde(default)]
    pub sort: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistRequest {
    pub title: String,
    pub format: String,
    pub label: String,
    pub dir: Option<String>,
    /// Put the videos in a folder named after the playlist.
    pub subfolder: bool,
    /// Start file names with their number in the playlist.
    pub numbered: bool,
    #[serde(default)]
    pub audio_only: bool,
    #[serde(default)]
    pub mp3: bool,
    #[serde(default)]
    pub subs: String,
    pub entries: Vec<PlaylistItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistItem {
    pub url: String,
    pub title: String,
    pub thumbnail: Option<String>,
    /// Position in the playlist, from 1.
    pub index: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VideoJob {
    /// yt-dlp format selector of the chosen quality.
    pub format: String,
    pub label: String,
    pub title: String,
    pub thumbnail: Option<String>,
    /// Video and audio come as separate streams on most sites.
    pub streams: Vec<StreamState>,
    /// Index of the stream being downloaded.
    pub stage: usize,
    /// Bytes of the streams already finished.
    pub done_bytes: u64,
    pub merging: bool,
    /// Fragmented streams: yt-dlp downloads them itself.
    pub via_ytdlp: bool,
    /// Put before the file name, e.g. "03 - " for the 3rd of a playlist.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    /// Turn the downloaded audio into an MP3.
    #[serde(default)]
    pub mp3: bool,
    /// Subtitle language to save next to the video ("" = none).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subs: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StreamState {
    pub format_id: String,
    pub ext: String,
    /// Known or estimated size.
    pub size: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoRequest {
    pub url: String,
    pub format: String,
    pub label: String,
    pub title: String,
    pub thumbnail: Option<String>,
    pub dir: Option<String>,
    #[serde(default)]
    pub audio_only: bool,
    #[serde(default)]
    pub mp3: bool,
    #[serde(default)]
    pub subs: String,
    /// From the browser, for a video caught in a page: Referer, cookies...
    #[serde(default)]
    pub headers: Vec<(String, String)>,
}

/// A download request, from the UI or the browser extension.
#[derive(Default)]
pub struct AddRequest {
    pub url: String,
    pub dir: Option<String>,
    pub connections: Option<usize>,
    pub file_name: Option<String>,
    pub headers: Vec<(String, String)>,
}

impl Record {
    fn downloaded(&self) -> u64 {
        if self.status == Status::Completed {
            if let Some(t) = self.total {
                return t;
            }
        }
        let base = self.video.as_ref().map_or(0, |v| v.done_bytes);
        base + self.segments.iter().map(Segment::done_bytes).sum::<u64>()
    }
    /// Size of the whole download (all streams of a video), if known.
    fn size(&self) -> Option<u64> {
        let Some(v) = &self.video else { return self.total };
        if self.status == Status::Completed || v.via_ytdlp {
            return self.total;
        }
        let current = self.total.or_else(|| v.streams.get(v.stage).and_then(|s| s.size));
        let rest = v.streams.iter().skip(v.stage + 1).map(|s| s.size).sum::<Option<u64>>();
        Some(v.done_bytes + current? + rest?)
    }
    fn final_path(&self) -> PathBuf {
        Path::new(&self.dir).join(&self.file_name)
    }
    fn part_path(&self) -> PathBuf {
        match &self.video {
            Some(v) => self.stream_part(v.stage),
            None => Path::new(&self.dir).join(format!("{}.part", self.file_name)),
        }
    }
    fn stream_part(&self, i: usize) -> PathBuf {
        Path::new(&self.dir).join(format!("{}.f{i}.part", self.file_name))
    }
    fn merge_path(&self) -> PathBuf {
        Path::new(&self.dir).join(format!("{}.merging", self.file_name))
    }
    /// Every unfinished file this download may have left on disk.
    fn part_files(&self) -> Vec<PathBuf> {
        let Some(v) = &self.video else { return vec![self.part_path()] };
        let mut out: Vec<PathBuf> =
            (0..v.streams.len().max(1)).map(|i| self.stream_part(i)).collect();
        out.push(self.merge_path());
        if v.via_ytdlp {
            // yt-dlp names its pieces "<stem>.f137.mp4.part", "<stem>.mp4.ytdl"...
            let stem = format!("{}.", split_ext(&self.file_name).0);
            if let Ok(entries) = std::fs::read_dir(&self.dir) {
                out.extend(entries.flatten().map(|e| e.path()).filter(|p| {
                    let n = p.file_name().unwrap_or_default().to_string_lossy();
                    n.starts_with(&stem) && [".part", ".ytdl", ".temp"].iter().any(|x| n.ends_with(x))
                }));
            }
        }
        out
    }
}

/// What the UI receives.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    #[serde(flatten)]
    pub rec: Record,
    pub downloaded: u64,
    /// Whole size (for a video: every stream), unlike `total`.
    pub size: Option<u64>,
    pub speed: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub download_dir: String,
    pub connections: usize,
    /// Bytes per second across all downloads, 0 = unlimited.
    pub global_limit: u64,
    /// Start hidden in the tray when Windows starts.
    pub launch_at_startup: bool,
    /// Downloads running at once; the rest wait in the queue.
    pub max_active: usize,
    /// Windows notification when a download finishes or fails.
    pub notify: bool,
    /// Queued downloads only start between these times ("HH:MM").
    pub schedule_on: bool,
    pub schedule_start: String,
    /// Empty = no end: once started they run until done.
    pub schedule_end: String,
    /// Files saved to the download folder go into Videos, Music,
    /// Programs... by type.
    pub sort_by_type: bool,
    /// Look for a new version of Sahm when it starts (and twice a day).
    pub auto_update: bool,
    /// Offer to download links copied anywhere in Windows.
    pub watch_clipboard: bool,
    /// Keep sharing finished torrents with others.
    pub torrent_seed: bool,
    /// Upload cap while sharing, bytes per second, 0 = unlimited.
    pub torrent_upload_limit: u64,
    /// "ar" or "en".
    pub language: String,
}

impl Default for Settings {
    fn default() -> Self {
        let dir = dirs::download_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            download_dir: dir.to_string_lossy().into_owned(),
            connections: 8,
            global_limit: 0,
            launch_at_startup: true,
            max_active: 3,
            notify: true,
            schedule_on: false,
            schedule_start: "02:00".into(),
            schedule_end: "08:00".into(),
            sort_by_type: true,
            auto_update: true,
            watch_clipboard: true,
            torrent_seed: false,
            torrent_upload_limit: 0,
            language: "ar".into(),
        }
    }
}

/// Paces writes to a byte rate. Shared by all connections of a download
/// (and one more instance shared by every download for the global cap).
struct Limiter {
    next: Mutex<Option<Instant>>,
}

impl Limiter {
    fn new() -> Self {
        Self { next: Mutex::new(None) }
    }
    async fn take(&self, bytes: u64, rate: u64) {
        if rate == 0 {
            return;
        }
        let delay = {
            let mut next = self.next.lock().unwrap();
            let now = Instant::now();
            let slot = match *next {
                Some(t) if t > now => t,
                _ => now,
            };
            *next = Some(slot + Duration::from_secs_f64(bytes as f64 / rate as f64));
            slot - now
        };
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }
}

struct Task {
    rec: Mutex<Record>,
    /// Set while the download is running; storing `true` asks it to stop.
    stop: Mutex<Option<Arc<AtomicBool>>>,
    speed: AtomicU64,
    removed: AtomicBool,
    /// Stopped by the schedule (not the user): goes back to the queue.
    requeue: AtomicBool,
    /// Shown on a finished download (subtitles missing, MP3 failed...).
    note: Mutex<Option<String>>,
    limiter: Limiter,
}

impl Task {
    fn new(rec: Record) -> Self {
        Self {
            rec: Mutex::new(rec),
            stop: Mutex::new(None),
            speed: AtomicU64::new(0),
            removed: AtomicBool::new(false),
            requeue: AtomicBool::new(false),
            note: Mutex::new(None),
            limiter: Limiter::new(),
        }
    }
    fn view(&self) -> View {
        let mut rec = self.rec.lock().unwrap().clone();
        rec.headers.clear();
        View {
            downloaded: rec.downloaded(),
            size: rec.size(),
            speed: self.speed.load(Ordering::Relaxed),
            rec,
        }
    }
}

/// State shared by the connections of one running download.
struct Shared {
    url: String,
    headers: Vec<(String, String)>,
    stop: Arc<AtomicBool>,
    /// An error that must stop every connection (disk full, file changed...).
    fatal: Mutex<Option<String>>,
    /// The last error a connection gave up on; reported if the download ends incomplete.
    last: Mutex<Option<String>>,
    /// Connections still alive.
    running: AtomicUsize,
}

impl Shared {
    fn halted(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || self.fatal.lock().unwrap().is_some()
    }
}

enum SegErr {
    /// Worth retrying. The flag says whether bytes arrived before it failed.
    Retry(String, bool),
    /// The server refuses more connections (429/503).
    Busy(String),
    Fatal(String),
}

struct Probe {
    file_name: String,
    total: Option<u64>,
    resumable: bool,
}

pub struct Manager<R: Runtime = Wry> {
    app: AppHandle<R>,
    client: Client,
    tasks: Mutex<HashMap<String, Arc<Task>>>,
    settings: Mutex<Settings>,
    global: Limiter,
    data_dir: PathBuf,
    save_lock: Mutex<()>,
    /// Downloads that were running when the app last closed.
    interrupted: Mutex<Vec<String>>,
    /// Starting queued downloads happens one caller at a time.
    pump_lock: Mutex<()>,
    after_done: Mutex<AfterDone>,
    /// Something finished since `after_done` was chosen.
    finished_any: AtomicBool,
    /// Bumped to cancel a pending sleep/shutdown countdown.
    after_token: AtomicU64,
    /// Torrents downloading right now: they take queue slots too.
    torrents_active: AtomicUsize,
    /// Torrents downloading or waiting in the queue.
    torrents_busy: AtomicBool,
}

impl<R: Runtime> Manager<R> {
    pub fn new(app: AppHandle<R>) -> Result<Arc<Self>, String> {
        // SAHM_DATA_DIR keeps a test copy away from the real downloads.
        let data_dir = match std::env::var_os("SAHM_DATA_DIR") {
            Some(d) => PathBuf::from(d),
            None => app.path().app_data_dir().map_err(|e| e.to_string())?,
        };
        std::fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
        let settings: Settings = read_json(&data_dir.join("settings.json")).unwrap_or_default();
        crate::i18n::set(&settings.language);
        let records: Vec<Record> = read_json(&data_dir.join("downloads.json")).unwrap_or_default();

        let client = Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;

        let mut tasks = HashMap::new();
        let mut interrupted = Vec::new();
        for mut rec in records {
            // The app was closed mid-download: pick those up again at start.
            if matches!(rec.status, Status::Connecting | Status::Downloading | Status::Waiting) {
                rec.status = Status::Paused;
                interrupted.push(rec.id.clone());
            }
            for s in &mut rec.segments {
                s.active = false;
            }
            if let Some(v) = &mut rec.video {
                v.merging = false;
            }
            tasks.insert(rec.id.clone(), Arc::new(Task::new(rec)));
        }

        Ok(Arc::new(Self {
            app,
            client,
            tasks: Mutex::new(tasks),
            settings: Mutex::new(settings),
            global: Limiter::new(),
            data_dir,
            save_lock: Mutex::new(()),
            interrupted: Mutex::new(interrupted),
            pump_lock: Mutex::new(()),
            after_done: Mutex::new(AfterDone::Nothing),
            finished_any: AtomicBool::new(false),
            torrents_active: AtomicUsize::new(0),
            torrents_busy: AtomicBool::new(false),
            after_token: AtomicU64::new(0),
        }))
    }

    // ---------- public API (called from Tauri commands) ----------

    pub fn list(&self) -> Vec<View> {
        let mut views: Vec<View> = self.all_tasks().iter().map(|t| t.view()).collect();
        views.sort_by_key(|v| std::cmp::Reverse(v.rec.created_at));
        views
    }

    pub fn add(self: &Arc<Self>, req: AddRequest) -> Result<View, String> {
        let AddRequest { url, dir, connections, file_name, headers } = req;
        let url = check_url(&url)?;
        let settings = self.settings();
        let (dir, sort) = self.target_dir(dir);
        let rec = Record {
            sort,
            id: uuid::Uuid::new_v4().to_string(),
            url,
            file_name: String::new(),
            dir,
            total: None,
            resumable: false,
            status: Status::Connecting,
            segments: Vec::new(),
            connections: connections.unwrap_or(settings.connections).clamp(1, 32),
            speed_limit: 0,
            error: None,
            created_at: now_ms(),
            finished_at: None,
            headers: clean_headers(headers),
            name_hint: file_name.map(|n| sanitize(&n)).filter(|n| !n.is_empty()),
            video: None,
        };
        Ok(self.insert(rec))
    }

    pub fn add_video(self: &Arc<Self>, req: VideoRequest) -> Result<View, String> {
        let url = check_url(&req.url)?;
        let settings = self.settings();
        let (mut dir, sort) = self.target_dir(req.dir);
        if sort {
            dir = Path::new(&dir).join(video_folder(req.audio_only || req.mp3)).to_string_lossy().into_owned();
        }
        let rec = Record {
            sort: false,
            id: uuid::Uuid::new_v4().to_string(),
            url,
            file_name: String::new(),
            dir,
            total: None,
            resumable: false,
            status: Status::Connecting,
            segments: Vec::new(),
            connections: settings.connections,
            speed_limit: 0,
            error: None,
            created_at: now_ms(),
            finished_at: None,
            headers: clean_headers(req.headers),
            name_hint: None,
            video: Some(VideoJob {
                format: req.format,
                label: req.label,
                title: req.title,
                thumbnail: req.thumbnail.filter(|t| t.starts_with("https://")),
                mp3: req.mp3,
                subs: if req.mp3 { String::new() } else { req.subs },
                ..Default::default()
            }),
        };
        Ok(self.insert(rec))
    }

    /// Adds several videos of a playlist, in order, into their own folder.
    pub fn add_playlist(self: &Arc<Self>, req: PlaylistRequest) -> Result<Vec<View>, String> {
        if req.entries.is_empty() {
            return Err(tr!("اختار فيديو واحد على الأقل", "Pick at least one video").into());
        }
        let (mut base, sort) = self.target_dir(req.dir);
        if sort {
            base = Path::new(&base).join(video_folder(req.audio_only || req.mp3)).to_string_lossy().into_owned();
        }
        let folder = sanitize(&req.title);
        let dir = if req.subfolder && !folder.is_empty() {
            Path::new(&base).join(folder).to_string_lossy().into_owned()
        } else {
            base
        };
        std::fs::create_dir_all(&dir).map_err(|e| tr!("مش قادر أعمل الفولدر: {e}", "Can't create the folder: {e}"))?;
        let width = req.entries.iter().map(|e| e.index).max().unwrap_or(1).to_string().len().max(2);
        let now = now_ms();
        let mut views = Vec::new();
        for (i, e) in req.entries.into_iter().enumerate() {
            let url = check_url(&e.url)?;
            let rec = Record {
                sort: false,
                id: uuid::Uuid::new_v4().to_string(),
                url,
                file_name: String::new(),
                dir: dir.clone(),
                total: None,
                resumable: false,
                status: Status::Queued,
                segments: Vec::new(),
                connections: self.settings().connections,
                speed_limit: 0,
                error: None,
                // Keeps the playlist order in the queue.
                created_at: now + i as u64,
                finished_at: None,
                headers: Vec::new(),
                name_hint: None,
                video: Some(VideoJob {
                    format: req.format.clone(),
                    label: req.label.clone(),
                    title: e.title,
                    thumbnail: e.thumbnail.filter(|t| t.starts_with("https://")),
                    prefix: if req.numbered { format!("{:0width$} - ", e.index) } else { String::new() },
                    mp3: req.mp3,
                    subs: if req.mp3 { String::new() } else { req.subs.clone() },
                    ..Default::default()
                }),
            };
            let task = Arc::new(Task::new(rec));
            views.push(task.view());
            self.tasks.lock().unwrap().insert(views.last().unwrap().rec.id.clone(), task);
        }
        self.pump();
        self.save();
        Ok(views)
    }

    /// The folder a new download goes to, and whether it should be sorted
    /// by type (only when it goes to the default download folder).
    fn target_dir(&self, dir: Option<String>) -> (String, bool) {
        let s = self.settings();
        let norm = |d: &str| d.trim().trim_end_matches(['/', '\\']).replace('/', "\\").to_lowercase();
        match dir.filter(|d| !d.trim().is_empty()) {
            Some(d) if norm(&d) != norm(&s.download_dir) => (d.trim().to_string(), false),
            _ => (s.download_dir, s.sort_by_type),
        }
    }

    fn insert(self: &Arc<Self>, mut rec: Record) -> View {
        rec.status = Status::Queued;
        let task = Arc::new(Task::new(rec.clone()));
        self.tasks.lock().unwrap().insert(rec.id.clone(), task.clone());
        self.pump();
        self.save();
        task.view()
    }

    /// Can Sahm fetch this link with these headers? A hand-off from the
    /// browser is refused when it can't, so the browser keeps the download
    /// instead of losing it (some servers only answer the browser itself).
    pub async fn reachable(&self, url: &str, headers: &[(String, String)]) -> Result<(), String> {
        let url = check_url(url)?;
        let headers = clean_headers(headers.to_vec());
        let resp = tokio::time::timeout(
            Duration::from_secs(10),
            self.request(&url, &headers).header(RANGE, "bytes=0-0").send(),
        )
        .await
        .map_err(|_| tr!("السيرفر ما ردش", "The server didn't answer").to_string())?
        .map_err(|e| net_msg(&e))?;
        let st = resp.status();
        // Busy servers are fine: the engine waits and retries.
        if st.is_success() || st == StatusCode::TOO_MANY_REQUESTS || st == StatusCode::SERVICE_UNAVAILABLE {
            Ok(())
        } else {
            Err(http_msg(st))
        }
    }

    pub async fn video_info(&self, url: &str, headers: Vec<(String, String)>) -> Result<video::VideoInfo, String> {
        let url = check_url(url)?;
        let mut tools = video::find(&self.data_dir);
        tools.headers = clean_headers(headers);
        video::info(&tools, &url).await
    }

    pub async fn video_tools(&self) -> video::ToolsStatus {
        video::find(&self.data_dir).status().await
    }

    pub async fn install_video_tools(&self) -> Result<video::ToolsStatus, String> {
        let app = self.app.clone();
        video::install(&self.client, &self.data_dir, |tool, done, total| {
            let _ = app.emit("tools-progress", serde_json::json!({ "tool": tool, "done": done, "total": total }));
        })
        .await?;
        Ok(self.video_tools().await)
    }

    /// Continues the downloads that were running when Sahm was closed
    /// (through the queue, so the limit still holds), and keeps the queue
    /// and the schedule moving from then on.
    pub fn resume_interrupted(self: &Arc<Self>) {
        let ids = std::mem::take(&mut *self.interrupted.lock().unwrap());
        for id in ids {
            if let Ok(task) = self.get(&id) {
                let mut rec = task.rec.lock().unwrap();
                rec.status = Status::Queued;
                rec.error = None;
            }
        }
        self.pump();
        let me = self.clone();
        tauri::async_runtime::spawn(async move { me.ticker().await });
    }

    pub fn pause(&self, id: &str) -> Result<(), String> {
        let task = self.get(id)?;
        if let Some(stop) = task.stop.lock().unwrap().as_ref() {
            stop.store(true, Ordering::SeqCst);
            return Ok(());
        }
        // Not running yet: take it out of the queue.
        let changed = {
            let mut rec = task.rec.lock().unwrap();
            let queued = rec.status == Status::Queued;
            if queued {
                rec.status = Status::Paused;
            }
            queued
        };
        if changed {
            self.emit(&task);
            self.save();
        }
        Ok(())
    }

    /// Chooses what happens once every download is done.
    pub fn set_after_done(&self, action: AfterDone) {
        *self.after_done.lock().unwrap() = action;
        self.finished_any.store(false, Ordering::SeqCst);
        // Also cancels a countdown already running.
        self.after_token.fetch_add(1, Ordering::SeqCst);
    }

    pub fn after_done(&self) -> AfterDone {
        *self.after_done.lock().unwrap()
    }

    pub fn resume(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let task = self.get(id)?;
        {
            let mut rec = task.rec.lock().unwrap();
            if rec.status == Status::Completed || task.stop.lock().unwrap().is_some() {
                return Ok(());
            }
            rec.status = Status::Connecting;
            rec.error = None;
        }
        self.start(task);
        Ok(())
    }

    /// Gives a download a fresh link (the old one expired) and carries on
    /// from where it stopped. The new link must be for the same file: when
    /// both sizes are known they have to match.
    /// `headers`: the browser's, when the new link came from it (cookies...).
    pub async fn refresh_url(self: &Arc<Self>, id: &str, url: &str, new_headers: Vec<(String, String)>) -> Result<View, String> {
        let task = self.get(id)?;
        let url = check_url(url)?;
        let downloaded = task.view().downloaded;
        let new_headers = clean_headers(new_headers);
        let (old_total, old_headers, is_video, done) = {
            let r = task.rec.lock().unwrap();
            (r.total, r.headers.clone(), r.video.is_some(), r.status == Status::Completed)
        };
        if done {
            return Err(tr!("التحميل ده خلص خلاص", "This download is already done").into());
        }
        if is_video {
            return Err(tr!("الفيديوهات سهم بيجيب لها رابط جديد لوحده. دوس كمّل بس", "Sahm gets a new link for videos by itself. Just click Resume").into());
        }
        let headers = if new_headers.is_empty() { old_headers } else { new_headers };
        let probe = self.probe(&url, &headers).await?;
        if let (Some(old), Some(new)) = (old_total, probe.total) {
            if old != new {
                return Err(tr!("الرابط ده لملف تاني: حجمه {} والملف اللي بتحمّله {}", "This link is for another file: its size is {} and the download's is {}",
                    human_size(new),
                    human_size(old)
                ));
            }
        }
        if downloaded > 0 && !probe.resumable {
            return Err(tr!("الرابط الجديد سيرفره مش بيسمح بالتكملة، فمقدرش أكمّل عليه اللي نزل", "The new link's server doesn't allow resuming, so the downloaded part can't be continued").into());
        }
        // Stop it first if it is running, and wait for its connections to let go.
        if let Some(stop) = task.stop.lock().unwrap().as_ref() {
            stop.store(true, Ordering::SeqCst);
        }
        for _ in 0..100 {
            if task.stop.lock().unwrap().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        {
            let mut r = task.rec.lock().unwrap();
            r.url = url;
            r.headers = headers;
            if r.total.is_none() {
                r.total = probe.total;
            }
            r.resumable = probe.resumable;
            r.error = None;
            r.status = Status::Paused;
        }
        self.save();
        self.resume(id)?;
        Ok(task.view())
    }

    pub fn remove(&self, id: &str, delete_file: bool) -> Result<(), String> {
        let task = self
            .tasks
            .lock()
            .unwrap()
            .remove(id)
            .ok_or_else(|| tr!("التحميل مش موجود", "Download not found").to_string())?;
        task.removed.store(true, Ordering::SeqCst);
        if let Some(stop) = task.stop.lock().unwrap().as_ref() {
            stop.store(true, Ordering::SeqCst);
        }
        self.save();

        let rec = task.rec.lock().unwrap().clone();
        tauri::async_runtime::spawn(async move {
            // Wait for the connections to let go of the file (Windows locks open files).
            for _ in 0..100 {
                if task.stop.lock().unwrap().is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if !rec.file_name.is_empty() {
                for p in rec.part_files() {
                    let _ = tokio::fs::remove_file(p).await;
                }
                if delete_file && rec.status == Status::Completed {
                    let _ = tokio::fs::remove_file(rec.final_path()).await;
                }
            }
        });
        Ok(())
    }

    pub fn set_limit(&self, id: &str, bytes_per_sec: u64) -> Result<(), String> {
        let task = self.get(id)?;
        task.rec.lock().unwrap().speed_limit = bytes_per_sec;
        self.emit(&task);
        self.save();
        Ok(())
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    pub fn save_settings(self: &Arc<Self>, mut s: Settings) -> Result<Settings, String> {
        s.connections = s.connections.clamp(1, 32);
        s.max_active = s.max_active.clamp(1, 20);
        if s.schedule_on {
            if parse_hm(&s.schedule_start).is_none() {
                return Err(tr!("وقت بداية الجدولة مش مظبوط", "The schedule start time is not valid").into());
            }
            if !s.schedule_end.trim().is_empty() && parse_hm(&s.schedule_end).is_none() {
                return Err(tr!("وقت نهاية الجدولة مش مظبوط", "The schedule end time is not valid").into());
            }
        }
        if s.language != "en" {
            s.language = "ar".into();
        }
        crate::i18n::set(&s.language);
        s.download_dir = s.download_dir.trim().to_string();
        if s.download_dir.is_empty() {
            return Err(tr!("اختار فولدر التحميل", "Pick a download folder").into());
        }
        std::fs::create_dir_all(&s.download_dir)
            .map_err(|e| tr!("مش قادر أعمل الفولدر: {e}", "Can't create the folder: {e}"))?;
        *self.settings.lock().unwrap() = s.clone();
        write_json(&self.data_dir.join("settings.json"), &s);
        self.pump();
        Ok(s)
    }

    pub fn open(&self, id: &str, reveal: bool) -> Result<(), String> {
        let rec = self.get(id)?.rec.lock().unwrap().clone();
        let done = rec.status == Status::Completed;
        if reveal {
            let target = if done { rec.final_path() } else { rec.part_path() };
            if !rec.file_name.is_empty() && target.exists() {
                platform::reveal(&target)
            } else {
                platform::open(Path::new(&rec.dir))
            }
        } else if done {
            platform::open(&rec.final_path())
        } else {
            Err(tr!("التحميل لسه ما خلصش", "The download hasn't finished yet").into())
        }
    }

    /// Where a finished download's file is, for checking its hash.
    pub fn finished_path(&self, id: &str) -> Result<PathBuf, String> {
        let rec = self.get(id)?.rec.lock().unwrap().clone();
        if rec.status != Status::Completed {
            return Err(tr!("التحميل لسه ما خلصش", "The download hasn't finished yet").into());
        }
        Ok(rec.final_path())
    }

    pub fn save(&self) {
        let _guard = self.save_lock.lock().unwrap();
        let mut recs: Vec<Record> =
            self.all_tasks().iter().map(|t| t.rec.lock().unwrap().clone()).collect();
        recs.sort_by_key(|r| r.created_at);
        write_json(&self.data_dir.join("downloads.json"), &recs);
    }

    // ---------- internals ----------

    fn all_tasks(&self) -> Vec<Arc<Task>> {
        self.tasks.lock().unwrap().values().cloned().collect()
    }

    fn get(&self, id: &str) -> Result<Arc<Task>, String> {
        self.tasks
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| tr!("التحميل مش موجود", "Download not found").to_string())
    }

    fn emit(&self, task: &Task) {
        if !task.removed.load(Ordering::SeqCst) {
            let _ = self.app.emit("download", task.view());
        }
    }

    fn start(self: &Arc<Self>, task: Arc<Task>) {
        let stop = Arc::new(AtomicBool::new(false));
        *task.stop.lock().unwrap() = Some(stop.clone());
        let me = self.clone();
        tauri::async_runtime::spawn(async move { me.run(task, stop).await });
    }

    async fn run(self: Arc<Self>, task: Arc<Task>, stop: Arc<AtomicBool>) {
        self.emit(&task);
        let mut result = self.download(&task, &stop).await;
        // The network dropped: wait for it instead of failing, then carry on.
        while result.is_err() && !stop.load(Ordering::SeqCst) && self.offline(&task).await {
            task.speed.store(0, Ordering::Relaxed);
            {
                let mut rec = task.rec.lock().unwrap();
                rec.status = Status::Waiting;
                rec.error = Some(tr!("النت فاصل، هكمّل لوحدي أول ما يرجع", "No internet, resuming by itself once it's back").into());
                for s in &mut rec.segments {
                    s.active = false;
                }
            }
            self.emit(&task);
            self.save();
            match self.wait_for_network(&task, &stop).await {
                Some(true) => {
                    {
                        let mut rec = task.rec.lock().unwrap();
                        rec.status = Status::Connecting;
                        rec.error = None;
                    }
                    self.emit(&task);
                    result = self.download(&task, &stop).await;
                }
                Some(false) => result = Ok(false), // paused while waiting
                None => break,                      // waited too long: report the error
            }
        }
        task.speed.store(0, Ordering::Relaxed);
        let finished = matches!(result, Ok(true));
        let failed = result.is_err();
        {
            let mut rec = task.rec.lock().unwrap();
            match result {
                Ok(true) => {
                    rec.status = Status::Completed;
                    rec.finished_at = Some(now_ms());
                    rec.error = task.note.lock().unwrap().take();
                    rec.headers.clear();
                }
                Ok(false) if task.requeue.swap(false, Ordering::SeqCst) => rec.status = Status::Queued,
                Ok(false) => rec.status = Status::Paused,
                Err(e) => {
                    rec.status = Status::Failed;
                    rec.error = Some(e);
                }
            }
            for s in &mut rec.segments {
                s.active = false;
            }
            if let Some(v) = &mut rec.video {
                v.merging = false;
            }
        }
        *task.stop.lock().unwrap() = None;
        self.emit(&task);
        self.save();
        if !task.removed.load(Ordering::SeqCst) && (finished || failed) {
            self.notify(&task, finished);
        }
        if finished {
            self.finished_any.store(true, Ordering::SeqCst);
        }
        self.pump();
        self.check_after_done();
    }

    // ---------- queue, schedule, notifications ----------

    /// Starts queued downloads while there is room (and the schedule allows).
    fn pump(self: &Arc<Self>) {
        let s = self.settings();
        if s.schedule_on && !in_window(&s, local_minutes()) {
            return;
        }
        let _guard = self.pump_lock.lock().unwrap();
        let tasks = self.all_tasks();
        let mut running = tasks.iter().filter(|t| t.stop.lock().unwrap().is_some()).count()
            + self.torrents_active.load(Ordering::SeqCst);
        let mut queued: Vec<(u64, Arc<Task>)> = tasks
            .into_iter()
            .filter_map(|t| {
                let rec = t.rec.lock().unwrap();
                (rec.status == Status::Queued).then(|| (rec.created_at, t.clone()))
            })
            .collect();
        queued.sort_by_key(|(at, _)| *at);
        for (_, task) in queued {
            if running >= s.max_active.max(1) {
                break;
            }
            task.rec.lock().unwrap().status = Status::Connecting;
            self.start(task);
            running += 1;
        }
    }

    /// Runs for the life of the app: starts the queue when the schedule
    /// opens and sends running downloads back to the queue when it closes.
    async fn ticker(self: Arc<Self>) {
        let mut was_open: Option<bool> = None;
        loop {
            let s = self.settings();
            let open = !s.schedule_on || in_window(&s, local_minutes());
            if s.schedule_on && !open && was_open == Some(true) && !s.schedule_end.trim().is_empty() {
                for task in self.all_tasks() {
                    if let Some(stop) = task.stop.lock().unwrap().as_ref() {
                        task.requeue.store(true, Ordering::SeqCst);
                        stop.store(true, Ordering::SeqCst);
                    }
                }
            }
            was_open = Some(open);
            self.pump();
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    }

    /// Is the network down (as opposed to the server refusing us)?
    async fn offline(&self, task: &Task) -> bool {
        let (url, headers) = {
            let rec = task.rec.lock().unwrap();
            (rec.url.clone(), rec.headers.clone())
        };
        let probe = self.request(&url, &headers).header(RANGE, "bytes=0-0").send();
        if matches!(tokio::time::timeout(Duration::from_secs(10), probe).await, Ok(Ok(_))) {
            return false;
        }
        // The server didn't answer. If the internet itself works, the server
        // is the problem and waiting won't help (Windows' own online check).
        let check = self.client.get("http://www.msftconnecttest.com/connecttest.txt").send();
        !matches!(tokio::time::timeout(Duration::from_secs(10), check).await, Ok(Ok(_)))
    }

    /// Some(true) = the network is back, Some(false) = paused, None = gave up.
    async fn wait_for_network(&self, task: &Task, stop: &AtomicBool) -> Option<bool> {
        let deadline = Instant::now() + Duration::from_secs(12 * 3600);
        let mut wait = Duration::from_secs(5);
        while Instant::now() < deadline {
            let until = Instant::now() + wait;
            while Instant::now() < until {
                if stop.load(Ordering::SeqCst) {
                    return Some(false);
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            if !self.offline(task).await {
                return Some(true);
            }
            wait = (wait * 2).min(Duration::from_secs(30));
        }
        None
    }

    fn notify(&self, task: &Task, ok: bool) {
        let rec = task.rec.lock().unwrap().clone();
        let name = if rec.file_name.is_empty() {
            rec.video.as_ref().map(|v| v.title.clone()).unwrap_or(rec.url.clone())
        } else {
            rec.file_name.clone()
        };
        if ok {
            self.notify_text(&tr!("خلص التحميل", "Download finished"), &name);
        } else {
            self.notify_text(&tr!("التحميل فشل", "Download failed"), &format!("{name}\n{}", rec.error.unwrap_or_default()));
        }
    }

    /// A Windows notification, unless turned off or Sahm is in front.
    pub fn notify_text(&self, title: &str, body: &str) {
        if !self.settings().notify {
            return;
        }
        // No popup while the user is looking at Sahm itself.
        if let Some(w) = self.app.get_webview_window("main") {
            if w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false) {
                return;
            }
        }
        use tauri_plugin_notification::NotificationExt;
        if self.app.try_state::<tauri_plugin_notification::Notification<R>>().is_none() {
            return; // plugin not loaded (tests)
        }
        let _ = self.app.notification().builder().title(title).body(body).show();
    }

    /// Opens a file or folder, or shows it selected in Explorer.
    pub fn open_path(&self, path: &Path, reveal: bool) -> Result<(), String> {
        if !path.exists() {
            return platform::open(path.parent().unwrap_or(path));
        }
        if reveal { platform::reveal(path) } else { platform::open(path) }
    }

    // ---------- torrents (torrent.rs) share the queue and after-done ----------

    /// Downloads (not torrents) running now.
    pub fn running(&self) -> usize {
        self.all_tasks().iter().filter(|t| t.stop.lock().unwrap().is_some()).count()
    }

    /// Combined speed of the running downloads (not torrents).
    pub fn speed(&self) -> u64 {
        self.all_tasks()
            .iter()
            .filter(|t| t.stop.lock().unwrap().is_some())
            .map(|t| t.view().speed)
            .sum()
    }

    /// Queued work may start now (the schedule, when on, is open).
    pub fn queue_open(&self) -> bool {
        let s = self.settings();
        !s.schedule_on || in_window(&s, local_minutes())
    }

    /// The torrents' share of the queue. A torrent finishing (`finished`)
    /// counts for the after-done action like any download.
    pub fn torrents_report(self: &Arc<Self>, active: usize, busy: bool, finished: bool) {
        let before = self.torrents_active.swap(active, Ordering::SeqCst);
        let was_busy = self.torrents_busy.swap(busy, Ordering::SeqCst);
        if finished {
            self.finished_any.store(true, Ordering::SeqCst);
        }
        if active < before {
            self.pump();
        }
        if (was_busy && !busy) || finished {
            self.check_after_done();
        }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Everything is done: sleep or shut down if the user asked for it,
    /// after a minute the user can cancel in.
    fn check_after_done(&self) {
        let action = self.after_done();
        if action == AfterDone::Nothing || !self.finished_any.load(Ordering::SeqCst) {
            return;
        }
        let busy = self.all_tasks().iter().any(|t| {
            t.stop.lock().unwrap().is_some() || {
                let st = t.rec.lock().unwrap().status;
                matches!(st, Status::Queued | Status::Waiting)
            }
        }) || self.torrents_busy.load(Ordering::SeqCst);
        if busy {
            return;
        }
        *self.after_done.lock().unwrap() = AfterDone::Nothing;
        self.finished_any.store(false, Ordering::SeqCst);
        let token = self.after_token.fetch_add(1, Ordering::SeqCst) + 1;
        const SECONDS: u64 = 60;
        let _ = self.app.emit("after-done", serde_json::json!({ "action": action, "seconds": SECONDS }));
        crate::server::show_window(&self.app);
        let app = self.app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(SECONDS)).await;
            let Some(m) = app.try_state::<Arc<Manager<R>>>() else { return };
            if m.after_token.load(Ordering::SeqCst) == token {
                m.save();
                platform::power(action);
            }
        });
    }

    /// Ok(true) = finished, Ok(false) = paused by the user.
    async fn download(self: &Arc<Self>, task: &Arc<Task>, stop: &Arc<AtomicBool>) -> Result<bool, String> {
        if task.rec.lock().unwrap().video.is_some() {
            // Video sites (YouTube) sometimes refuse a media link mid-way;
            // a fresh link usually works. Progress is kept between tries.
            let mut tries = 0;
            loop {
                let result = self.download_video(task, stop).await;
                match &result {
                    Err(e) if tries < 2 && e.contains("403") && !stop.load(Ordering::SeqCst) => {
                        tries += 1;
                        tokio::time::sleep(Duration::from_secs(3 * tries)).await;
                    }
                    Ok(true) => {
                        self.after_video(task).await;
                        return result;
                    }
                    _ => return result,
                }
            }
        }
        let (url, headers, hint, dir, id, has_name, can_continue) = {
            let r = task.rec.lock().unwrap();
            (
                r.url.clone(),
                r.headers.clone(),
                r.name_hint.clone(),
                r.dir.clone(),
                r.id.clone(),
                !r.file_name.is_empty(),
                r.resumable && !r.segments.is_empty(),
            )
        };

        if !can_continue {
            // New download, or one the server can't resume: ask the server about the file.
            let probe = self.probe(&url, &headers).await?;
            if stop.load(Ordering::SeqCst) {
                return Ok(false);
            }
            let base = hint.unwrap_or(probe.file_name);
            let sort = task.rec.lock().unwrap().sort;
            let dir = match type_folder(&base) {
                Some(f) if sort && !has_name => Path::new(&dir).join(f).to_string_lossy().into_owned(),
                _ => dir,
            };
            let name = (!has_name).then(|| self.unique_name(&dir, &base, &id));
            let mut r = task.rec.lock().unwrap();
            if let Some(n) = name {
                r.file_name = n;
                r.dir = dir;
                r.sort = false;
            }
            r.total = probe.total;
            r.resumable = probe.resumable;
            r.segments = plan_segments(probe.total, probe.resumable, r.connections);
        }

        let part = task.rec.lock().unwrap().part_path();
        if !self.transfer(task, stop, &url, &headers, &part, can_continue).await? {
            return Ok(false);
        }

        let final_path = {
            let mut r = task.rec.lock().unwrap();
            if r.final_path().exists() {
                r.file_name = free_name(&r.dir, &r.file_name);
            }
            r.final_path()
        };
        tokio::fs::rename(&part, &final_path)
            .await
            .map_err(|e| tr!("الملف اتحمل بس مش قادر أغير اسمه: {e}", "The file downloaded but can't be renamed: {e}"))?;
        Ok(true)
    }

    /// A video page: fresh stream links from yt-dlp, each stream through the
    /// engine, then ffmpeg joins them.
    async fn download_video(self: &Arc<Self>, task: &Arc<Task>, stop: &Arc<AtomicBool>) -> Result<bool, String> {
        let mut tools = video::find(&self.data_dir);
        let (page, format, dir, id, has_name) = {
            let r = task.rec.lock().unwrap();
            tools.headers = r.headers.clone();
            let v = r.video.as_ref().unwrap();
            (r.url.clone(), v.format.clone(), r.dir.clone(), r.id.clone(), !r.file_name.is_empty())
        };
        // YouTube hands out some links that refuse every request (403) next
        // to good ones for the same video: test them, ask again if refused.
        let mut res = video::resolve(&tools, &page, &format).await?;
        for _ in 0..5 {
            if stop.load(Ordering::SeqCst) {
                return Ok(false);
            }
            let mut refused = false;
            for s in res.streams.iter().filter(|s| s.direct) {
                let probe = self.request(&s.url, &s.headers).header(RANGE, "bytes=0-0").send();
                if let Ok(Ok(r)) = tokio::time::timeout(Duration::from_secs(15), probe).await {
                    if r.status() == StatusCode::FORBIDDEN {
                        refused = true;
                        break;
                    }
                }
            }
            if !refused {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            res = video::resolve(&tools, &page, &format).await?;
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let direct = res.streams.iter().all(|s| s.direct);
        if direct && res.streams.len() > 1 && tools.ffmpeg.is_none() {
            return Err(tr!("محتاج ffmpeg عشان يدمج الصوت مع الصورة؛ سطّب أدوات الفيديو من الإعدادات", "ffmpeg is needed to merge audio and video; install the video tools from Settings").into());
        }
        if !has_name {
            let title = sanitize(&res.title);
            let title = if title.is_empty() { "video".to_string() } else { title };
            let prefix = task.rec.lock().unwrap().video.as_ref().map(|v| v.prefix.clone()).unwrap_or_default();
            let name = self.unique_name(&dir, &format!("{prefix}{title}.{}", res.ext), &id);
            task.rec.lock().unwrap().file_name = name;
        }

        // The site may now offer different streams for this quality: start over.
        let stale = {
            let mut r = task.rec.lock().unwrap();
            let v = r.video.as_ref().unwrap();
            let same = v.via_ytdlp == !direct
                && v.streams.iter().map(|s| &s.format_id).eq(res.streams.iter().map(|s| &s.format_id));
            if same {
                Vec::new()
            } else {
                let stale = r.part_files();
                let v = r.video.as_mut().unwrap();
                v.streams = res
                    .streams
                    .iter()
                    .map(|s| StreamState { format_id: s.format_id.clone(), ext: s.ext.clone(), size: s.size })
                    .collect();
                v.stage = 0;
                v.done_bytes = 0;
                v.via_ytdlp = !direct;
                if v.title.is_empty() {
                    v.title = res.title.clone();
                }
                r.segments.clear();
                r.total = None;
                r.resumable = false;
                stale
            }
        };
        for p in stale {
            let _ = tokio::fs::remove_file(p).await;
        }

        if !direct {
            return self.download_via_ytdlp(task, stop, &tools, &page, &format, &res.ext).await;
        }

        loop {
            let (stage, can_continue) = {
                let r = task.rec.lock().unwrap();
                (r.video.as_ref().unwrap().stage, r.resumable && !r.segments.is_empty())
            };
            let Some(src) = res.streams.get(stage) else { break };
            if !can_continue {
                let probe = self.probe(&src.url, &src.headers).await?;
                if stop.load(Ordering::SeqCst) {
                    return Ok(false);
                }
                let mut r = task.rec.lock().unwrap();
                r.total = probe.total;
                r.resumable = probe.resumable;
                r.segments = plan_segments(probe.total, probe.resumable, r.connections);
            }
            let part = task.rec.lock().unwrap().part_path();
            if !self.transfer(task, stop, &src.url, &src.headers, &part, can_continue).await? {
                return Ok(false);
            }
            {
                let mut r = task.rec.lock().unwrap();
                let got = r.total.unwrap_or_else(|| r.segments.iter().map(Segment::done_bytes).sum());
                r.segments.clear();
                r.total = None;
                r.resumable = false;
                let v = r.video.as_mut().unwrap();
                v.streams[stage].size = Some(got);
                v.done_bytes += got;
                v.stage += 1;
            }
            self.save();
        }

        let (parts, merge_path, final_path) = {
            let mut r = task.rec.lock().unwrap();
            r.video.as_mut().unwrap().merging = true;
            // The parts carry the current name: take them before any rename.
            let parts: Vec<PathBuf> = (0..res.streams.len()).map(|i| r.stream_part(i)).collect();
            let merge_path = r.merge_path();
            if r.final_path().exists() {
                r.file_name = free_name(&r.dir, &r.file_name);
            }
            (parts, merge_path, r.final_path())
        };
        self.emit(task);

        if let [only] = parts.as_slice() {
            tokio::fs::rename(only, &final_path)
                .await
                .map_err(|e| tr!("الملف اتحمل بس مش قادر أغير اسمه: {e}", "The file downloaded but can't be renamed: {e}"))?;
        } else {
            let ffmpeg = tools.ffmpeg.as_deref().ok_or(tr!("محتاج ffmpeg عشان يدمج الصوت مع الصورة", "ffmpeg is needed to merge audio and video"))?;
            video::merge(ffmpeg, &parts, &merge_path, &res.ext).await?;
            tokio::fs::rename(&merge_path, &final_path)
                .await
                .map_err(|e| tr!("الملف اتحمل بس مش قادر أغير اسمه: {e}", "The file downloaded but can't be renamed: {e}"))?;
            for p in &parts {
                let _ = tokio::fs::remove_file(p).await;
            }
        }
        let len = tokio::fs::metadata(&final_path).await.map(|m| m.len()).ok();
        task.rec.lock().unwrap().total = len;
        Ok(true)
    }

    /// After a video is saved: MP3 conversion and subtitles. Neither may
    /// lose the downloaded file, so failures only leave a note.
    async fn after_video(self: &Arc<Self>, task: &Arc<Task>) {
        let mut tools = video::find(&self.data_dir);
        let (page, dir, file_name, job, id) = {
            let r = task.rec.lock().unwrap();
            tools.headers = r.headers.clone();
            (r.url.clone(), r.dir.clone(), r.file_name.clone(), r.video.clone().unwrap_or_default(), r.id.clone())
        };
        let mut notes = Vec::new();
        if job.mp3 && !file_name.to_lowercase().ends_with(".mp3") {
            {
                let mut r = task.rec.lock().unwrap();
                if let Some(v) = &mut r.video {
                    v.merging = true; // shows "working on it" in the list
                }
            }
            self.emit(task);
            let input = Path::new(&dir).join(&file_name);
            let name = self.unique_name(&dir, &format!("{}.mp3", split_ext(&file_name).0), &id);
            let out = Path::new(&dir).join(&name);
            match tools.ffmpeg.as_deref() {
                None => notes.push(tr!("ما اتحولش لـ MP3: محتاج ffmpeg", "Not converted to MP3: ffmpeg is needed").to_string()),
                Some(ff) => match video::to_mp3(ff, &input, &out).await {
                    Ok(()) => {
                        let _ = tokio::fs::remove_file(&input).await;
                        let len = tokio::fs::metadata(&out).await.map(|m| m.len()).ok();
                        let mut r = task.rec.lock().unwrap();
                        r.file_name = name;
                        r.total = len;
                    }
                    Err(e) => notes.push(e),
                },
            }
            if let Some(v) = &mut task.rec.lock().unwrap().video {
                v.merging = false;
            }
        }
        if !job.subs.is_empty() {
            let stem = {
                let r = task.rec.lock().unwrap();
                Path::new(&r.dir).join(split_ext(&r.file_name).0)
            };
            if let Err(e) = video::subtitles(&tools, &page, &job.subs, &stem).await {
                notes.push(e);
            }
        }
        if !notes.is_empty() {
            *task.note.lock().unwrap() = Some(notes.join(" · "));
        }
    }

    async fn download_via_ytdlp(
        self: &Arc<Self>,
        task: &Arc<Task>,
        stop: &Arc<AtomicBool>,
        tools: &video::Tools,
        page: &str,
        format: &str,
        ext: &str,
    ) -> Result<bool, String> {
        let (stem, connections) = {
            let mut r = task.rec.lock().unwrap();
            r.status = Status::Downloading;
            (Path::new(&r.dir).join(split_ext(&r.file_name).0), r.connections)
        };
        self.emit(task);
        let mut last_emit = Instant::now();
        let file = video::download_with_ytdlp(tools, page, format, &stem, ext, connections, stop, |p| {
            {
                let mut r = task.rec.lock().unwrap();
                r.total = p.total;
                if let Some(v) = &mut r.video {
                    v.done_bytes = p.done;
                }
            }
            task.speed.store(p.speed, Ordering::Relaxed);
            if last_emit.elapsed() > Duration::from_millis(400) {
                self.emit(task);
                last_emit = Instant::now();
            }
        })
        .await?;
        let Some(file) = file else { return Ok(false) };
        let len = tokio::fs::metadata(&file).await.map(|m| m.len()).ok();
        let mut r = task.rec.lock().unwrap();
        if let Some(name) = file.file_name() {
            r.file_name = name.to_string_lossy().into_owned();
        }
        r.total = len;
        Ok(true)
    }

    /// Downloads `url` into `part` using the segments in the record.
    /// Ok(true) = every byte is there, Ok(false) = stopped by the user.
    async fn transfer(
        self: &Arc<Self>,
        task: &Arc<Task>,
        stop: &Arc<AtomicBool>,
        url: &str,
        headers: &[(String, String)],
        part: &Path,
        can_continue: bool,
    ) -> Result<bool, String> {
        let (total, resumable, connections) = {
            let mut r = task.rec.lock().unwrap();
            // Resuming, but the partial file is gone: start over.
            if can_continue && !part.exists() {
                r.segments = plan_segments(r.total, r.resumable, r.connections);
            }
            (r.total, r.resumable, r.connections)
        };

        if let Some(dir) = part.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|e| tr!("مش قادر أعمل الفولدر: {e}", "Can't create the folder: {e}"))?;
        }

        if total == Some(0) {
            File::create(part).await.map_err(|e| e.to_string())?;
            return Ok(true);
        }

        {
            let file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(!resumable)
                .open(&part)
                .await
                .map_err(|e| tr!("مش قادر أفتح الملف: {e}", "Can't open the file: {e}"))?;
            if let (true, Some(t)) = (resumable, total) {
                let len = file.metadata().await.map(|m| m.len()).unwrap_or(0);
                if len != t {
                    file.set_len(t)
                        .await
                        .map_err(|e| tr!("مفيش مساحة كفاية على الهارد: {e}", "Not enough disk space: {e}"))?;
                }
            }
        }

        task.rec.lock().unwrap().status = Status::Downloading;
        self.emit(task);

        let shared = Arc::new(Shared {
            url: url.to_string(),
            headers: headers.to_vec(),
            stop: stop.clone(),
            fatal: Mutex::new(None),
            last: Mutex::new(None),
            running: AtomicUsize::new(0),
        });
        let workers = if resumable { connections } else { 1 };
        shared.running.store(workers, Ordering::SeqCst);
        let handles: Vec<_> = (0..workers)
            .map(|i| {
                let me = self.clone();
                let (task, shared, part) = (task.clone(), shared.clone(), part.to_path_buf());
                tauri::async_runtime::spawn(async move {
                    // Open connections gradually instead of in one burst, which
                    // servers with per-IP limits treat as abuse.
                    tokio::time::sleep(Duration::from_millis(150 * i as u64)).await;
                    me.worker(task, shared, part).await
                })
            })
            .collect();

        let reporting = Arc::new(AtomicBool::new(true));
        let reporter = tauri::async_runtime::spawn(self.clone().report(task.clone(), reporting.clone()));
        for h in handles {
            let _ = h.await;
        }
        reporting.store(false, Ordering::SeqCst);
        let _ = reporter.await;

        if let Some(e) = shared.fatal.lock().unwrap().take() {
            return Err(e);
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let complete = {
            let r = task.rec.lock().unwrap();
            r.total == Some(0) || r.segments.iter().all(|s| s.remaining() == 0)
        };
        if !complete {
            let last = shared.last.lock().unwrap().take();
            return Err(last.unwrap_or_else(|| tr!("التحميل وقف قبل ما يخلص", "The download stopped before finishing").into()));
        }
        Ok(true)
    }

    /// One connection: keeps taking segments until there is nothing left to take.
    async fn worker(self: Arc<Self>, task: Arc<Task>, sh: Arc<Shared>, part: PathBuf) {
        let mut file = match OpenOptions::new().write(true).open(&part).await {
            Ok(f) => f,
            Err(e) => {
                *sh.fatal.lock().unwrap() = Some(tr!("مش قادر أفتح الملف: {e}", "Can't open the file: {e}"));
                sh.running.fetch_sub(1, Ordering::SeqCst);
                return;
            }
        };

        let mut left_early = false;
        while !sh.halted() {
            let Some(idx) = claim(&task) else { break };
            let mut attempts = 0;
            let mut gave_up = false;
            loop {
                if sh.halted() {
                    break;
                }
                let outcome = match self.fetch_segment(&task, idx, &mut file, &sh).await {
                    // The server has enough connections from us: hand this
                    // segment to the others and close this connection for good.
                    // The last connection never leaves (the swap refuses to go
                    // below 1, even when two connections race here).
                    Err(SegErr::Busy(_))
                        if sh
                            .running
                            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n > 1).then(|| n - 1))
                            .is_ok() =>
                    {
                        left_early = true;
                        gave_up = true;
                        break;
                    }
                    Err(SegErr::Busy(e)) => Err(SegErr::Retry(e, false)),
                    other => other,
                };
                match outcome {
                    Ok(()) => break,
                    Err(SegErr::Fatal(e)) | Err(SegErr::Busy(e)) => {
                        sh.fatal.lock().unwrap().get_or_insert(e);
                        break;
                    }
                    Err(SegErr::Retry(e, progressed)) => {
                        if progressed {
                            attempts = 0;
                        }
                        attempts += 1;
                        if attempts > MAX_RETRIES {
                            *sh.last.lock().unwrap() = Some(e);
                            gave_up = true;
                            break;
                        }
                        let wait = Duration::from_secs((1u64 << attempts.min(4)).min(15));
                        let until = Instant::now() + wait;
                        while Instant::now() < until && !sh.halted() {
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    }
                }
            }
            // Free the segment so another connection can pick it up.
            task.rec.lock().unwrap().segments[idx].active = false;
            if gave_up {
                break;
            }
        }
        if !left_early {
            sh.running.fetch_sub(1, Ordering::SeqCst);
        }
        let _ = file.flush().await;
    }

    async fn fetch_segment(
        &self,
        task: &Task,
        idx: usize,
        file: &mut File,
        sh: &Shared,
    ) -> Result<(), SegErr> {
        let (pos, end, resumable, total) = {
            let mut r = task.rec.lock().unwrap();
            let resumable = r.resumable;
            let total = r.total;
            let s = &mut r.segments[idx];
            if !resumable {
                // A server without range support always sends from byte 0.
                s.pos = s.start;
            }
            (s.pos, s.end, resumable, total)
        };
        if pos > end {
            return Ok(());
        }

        let mut req = self.request(&sh.url, &sh.headers);
        if resumable {
            req = req.header(RANGE, format!("bytes={pos}-{end}"));
        }
        let resp = req.send().await.map_err(|e| SegErr::Retry(net_msg(&e), false))?;
        let st = resp.status();
        if resumable && st != StatusCode::PARTIAL_CONTENT || !st.is_success() {
            let msg = if st.is_success() {
                tr!("السيرفر بطّل يقبل التحميل المتقطع", "The server stopped accepting split downloads").to_string()
            } else {
                http_msg(st)
            };
            if st == StatusCode::TOO_MANY_REQUESTS || st == StatusCode::SERVICE_UNAVAILABLE {
                return Err(SegErr::Busy(msg));
            }
            let retryable =
                st.is_success() || st.is_server_error() || st == StatusCode::REQUEST_TIMEOUT;
            return Err(if retryable { SegErr::Retry(msg, false) } else { SegErr::Fatal(msg) });
        }
        if let (true, Some(t)) = (resumable, total) {
            if let Some(server_total) = content_range_total(resp.headers()) {
                if server_total != t {
                    return Err(SegErr::Fatal(tr!("الملف اتغير على السيرفر، ابدأ التحميل من الأول", "The file changed on the server, start the download over").into()));
                }
            }
        }

        // Without range support every request is a fresh full download, and
        // its size can differ from the probe's (dynamic pages, a Range header
        // that changed the answer...). Trust this response, not the probe.
        let total = if resumable {
            total
        } else {
            let len = resp.content_length();
            let mut r = task.rec.lock().unwrap();
            r.total = len;
            r.segments[idx].end = len.map(|l| l.saturating_sub(1)).unwrap_or(u64::MAX);
            len
        };

        let mut stream = resp.bytes_stream();
        let mut progressed = false;
        while let Some(chunk) = stream.next().await {
            if sh.halted() {
                return Ok(());
            }
            let chunk = chunk.map_err(|e| SegErr::Retry(net_msg(&e), progressed))?;

            // Reserve the bytes first: another connection may shrink this segment at any time.
            let (offset, take, limit) = {
                let mut r = task.rec.lock().unwrap();
                let limit = r.speed_limit;
                let s = &mut r.segments[idx];
                if s.pos > s.end {
                    return Ok(());
                }
                let take = (chunk.len() as u64).min(s.remaining()) as usize;
                let offset = s.pos;
                s.pos += take as u64;
                (offset, take, limit)
            };

            if let Err(e) = write_at(file, offset, &chunk[..take]).await {
                task.rec.lock().unwrap().segments[idx].pos = offset;
                return Err(SegErr::Fatal(tr!("مشكلة في الكتابة على الهارد: {e}", "Problem writing to disk: {e}")));
            }
            progressed = true;
            if take < chunk.len() {
                return Ok(()); // reached the (possibly shrunk) end of the segment
            }

            task.limiter.take(take as u64, limit).await;
            let global = self.settings.lock().unwrap().global_limit;
            self.global.take(take as u64, global).await;
        }

        // The server closed the stream.
        let mut r = task.rec.lock().unwrap();
        let s = &r.segments[idx];
        if s.pos > s.end {
            return Ok(());
        }
        if !resumable {
            match total {
                // Size was unknown: whatever we got is the whole file.
                None => {
                    let got = s.pos;
                    r.segments[idx].end = got.saturating_sub(1);
                    r.total = Some(got);
                    return Ok(());
                }
                // Empty file: nothing was ever expected.
                Some(t) if s.pos >= t => return Ok(()),
                Some(_) => {}
            }
        }
        Err(SegErr::Retry(tr!("الاتصال اتقفل قبل ما الجزء يخلص", "The connection closed before the part finished").into(), progressed))
    }

    /// Sends progress to the UI twice a second and saves state every few seconds.
    async fn report(self: Arc<Self>, task: Arc<Task>, running: Arc<AtomicBool>) {
        let mut last = task.rec.lock().unwrap().downloaded();
        let mut last_at = Instant::now();
        let mut smooth = 0f64;
        let mut ticks = 0u32;
        while running.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let now = task.rec.lock().unwrap().downloaded();
            let secs = last_at.elapsed().as_secs_f64().max(0.001);
            let instant = now.saturating_sub(last) as f64 / secs;
            smooth = if smooth == 0.0 { instant } else { smooth * 0.7 + instant * 0.3 };
            task.speed.store(smooth as u64, Ordering::Relaxed);
            last = now;
            last_at = Instant::now();
            self.emit(&task);
            ticks += 1;
            if ticks % 10 == 0 {
                self.save();
            }
        }
    }

    fn request(&self, url: &str, headers: &[(String, String)]) -> reqwest::RequestBuilder {
        headers
            .iter()
            .fold(self.client.get(url), |req, (k, v)| req.header(k.as_str(), v.as_str()))
    }

    async fn probe(&self, url: &str, headers: &[(String, String)]) -> Result<Probe, String> {
        let resp = self
            .request(url, headers)
            .header(RANGE, "bytes=0-0")
            .send()
            .await
            .map_err(|e| net_msg(&e))?;
        let st = resp.status();
        if !st.is_success() {
            return Err(http_msg(st));
        }
        let headers = resp.headers();
        let file_name = headers
            .get(CONTENT_DISPOSITION)
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
            .and_then(|cd| filename_from_disposition(&cd))
            .or_else(|| name_from_url(resp.url()))
            .map(|n| sanitize(&n))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "download".into());

        let (total, resumable) = if st == StatusCode::PARTIAL_CONTENT {
            match content_range_total(headers) {
                Some(t) => (Some(t), true),
                None => (None, false),
            }
        } else {
            (resp.content_length(), false)
        };
        Ok(Probe { file_name, total, resumable })
    }

    /// A file name in `dir` not used by another download or an existing file.
    fn unique_name(&self, dir: &str, name: &str, own_id: &str) -> String {
        let taken: Vec<String> = self
            .all_tasks()
            .iter()
            .filter_map(|t| {
                let r = t.rec.lock().unwrap();
                (r.id != own_id && r.dir == dir && !r.file_name.is_empty())
                    .then(|| r.file_name.to_lowercase())
            })
            .collect();
        let (stem, ext) = split_ext(name);
        for i in 0u32.. {
            let cand = if i == 0 { name.to_string() } else { format!("{stem} ({i}){ext}") };
            let base = Path::new(dir);
            if !taken.contains(&cand.to_lowercase())
                && !base.join(&cand).exists()
                && !base.join(format!("{cand}.part")).exists()
            {
                return cand;
            }
        }
        unreachable!()
    }
}

/// Picks a segment for a connection: an idle unfinished one, or else the
/// second half of the biggest segment another connection is working on.
fn claim(task: &Task) -> Option<usize> {
    let mut r = task.rec.lock().unwrap();
    if let Some(i) = r.segments.iter().position(|s| !s.active && s.remaining() > 0) {
        r.segments[i].active = true;
        return Some(i);
    }
    if !r.resumable {
        return None;
    }
    let (i, rem) = r
        .segments
        .iter()
        .enumerate()
        .filter(|(_, s)| s.active)
        .map(|(i, s)| (i, s.remaining()))
        .max_by_key(|&(_, rem)| rem)?;
    if rem < 2 * MIN_SPLIT {
        return None;
    }
    let s = &mut r.segments[i];
    let mid = s.pos + rem / 2;
    let mut new = Segment::new(mid, s.end);
    new.active = true;
    s.end = mid - 1;
    r.segments.push(new);
    Some(r.segments.len() - 1)
}

fn plan_segments(total: Option<u64>, resumable: bool, connections: usize) -> Vec<Segment> {
    match (total, resumable) {
        (Some(t), true) if t > 0 => {
            let n = (connections as u64).min((t / MIN_SPLIT).max(1));
            let size = t / n;
            (0..n)
                .map(|i| {
                    let start = i * size;
                    let end = if i == n - 1 { t - 1 } else { (i + 1) * size - 1 };
                    Segment::new(start, end)
                })
                .collect()
        }
        (Some(t), _) => vec![Segment::new(0, t.saturating_sub(1))],
        (None, _) => vec![Segment::new(0, u64::MAX)],
    }
}

async fn write_at(file: &mut File, offset: u64, data: &[u8]) -> std::io::Result<()> {
    file.seek(std::io::SeekFrom::Start(offset)).await?;
    file.write_all(data).await
}

fn content_range_total(headers: &HeaderMap) -> Option<u64> {
    let v = headers.get(CONTENT_RANGE)?.to_str().ok()?;
    v.rsplit('/').next()?.trim().parse().ok()
}

fn filename_from_disposition(cd: &str) -> Option<String> {
    let mut plain = None;
    for part in cd.split(';') {
        let part = part.trim();
        let lower = part.to_ascii_lowercase();
        if lower.starts_with("filename*=") {
            let v = part[10..].trim().trim_matches('"');
            // RFC 5987: charset'lang'percent-encoded
            let encoded = v.splitn(3, '\'').nth(2).unwrap_or(v);
            return Some(percent_decode_str(encoded).decode_utf8_lossy().into_owned());
        } else if lower.starts_with("filename=") {
            plain = Some(part[9..].trim().trim_matches('"').to_string());
        }
    }
    plain
}

fn name_from_url(url: &Url) -> Option<String> {
    let seg = url.path_segments()?.filter(|s| !s.is_empty()).last()?;
    Some(percent_decode_str(seg).decode_utf8_lossy().into_owned())
}

/// Keeps only headers that describe the browser (who it is, what it accepts,
/// its session), never ones about a single connection (Host, Range,
/// Accept-Encoding...), and only valid ones, each name once.
fn clean_headers(headers: Vec<(String, String)>) -> Vec<(String, String)> {
    const ALLOWED: [&str; 10] = [
        "cookie", "referer", "user-agent", "origin", "accept", "accept-language",
        "authorization", "upgrade-insecure-requests", "dnt", "priority",
    ];
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        let allowed = ALLOWED.contains(&lower.as_str())
            || lower.starts_with("sec-fetch-")
            || lower.starts_with("sec-ch-ua");
        if allowed
            && !v.is_empty()
            && reqwest::header::HeaderName::from_bytes(k.as_bytes()).is_ok()
            && reqwest::header::HeaderValue::from_str(&v).is_ok()
            && !out.iter().any(|(o, _)| o.eq_ignore_ascii_case(&k))
        {
            out.push((k, v));
        }
    }
    out
}

fn human_size(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{v:.2} {}", UNITS[i]) }
}

fn check_url(url: &str) -> Result<String, String> {
    let url = url.trim();
    let parsed = Url::parse(url).map_err(|_| tr!("الرابط مش صحيح", "The link is not valid").to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(tr!("الرابط لازم يبدأ بـ http أو https", "The link must start with http or https").into());
    }
    Ok(url.to_string())
}

fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    trimmed.chars().take(200).collect()
}

fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// A name for `name` in `dir` that no existing file uses.
fn free_name(dir: &str, name: &str) -> String {
    let (stem, ext) = split_ext(name);
    (1u32..)
        .map(|i| format!("{stem} ({i}){ext}"))
        .find(|c| !Path::new(dir).join(c).exists())
        .unwrap()
}

fn net_msg(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        tr!("السيرفر مش بيرد (timeout)", "The server isn't answering (timeout)").into()
    } else if e.is_connect() {
        tr!("مش قادر أوصل للسيرفر، اتأكد من النت", "Can't reach the server, check your internet").into()
    } else {
        // reqwest's own message is vague; the root cause is at the end of the chain.
        let mut cause: &dyn std::error::Error = e;
        while let Some(next) = cause.source() {
            cause = next;
        }
        tr!("مشكلة في الاتصال: {cause}", "Connection problem: {cause}")
    }
}

fn http_msg(st: StatusCode) -> String {
    match st.as_u16() {
        401 => tr!("الملف محتاج تسجيل دخول (401)", "The file needs a sign-in (401)").into(),
        403 => tr!("الرابط محمي أو انتهى (403)", "The link is protected or expired (403)").into(),
        404 => tr!("الملف مش موجود على السيرفر (404)", "The file isn't on the server (404)").into(),
        410 => tr!("الرابط انتهى (410)", "The link expired (410)").into(),
        429 => tr!("السيرفر بيقول طلبات كتير، استنى شوية (429)", "The server says too many requests, wait a bit (429)").into(),
        503 => tr!("السيرفر مشغول دلوقتي (503)", "The server is busy right now (503)").into(),
        code => tr!("السيرفر رد بخطأ {code}", "The server answered with error {code}"),
    }
}

/// The folder a file of this name goes to when sorting by type.
pub(crate) fn type_folder(name: &str) -> Option<&'static str> {
    let ext = split_ext(name).1.trim_start_matches('.').to_lowercase();
    let is = |list: &[&str]| list.contains(&ext.as_str());
    Some(if is(&["mp4", "mkv", "avi", "mov", "webm", "flv", "wmv", "m4v", "ts", "3gp", "mpg", "mpeg"]) {
        "Videos"
    } else if is(&["mp3", "wav", "flac", "aac", "ogg", "m4a", "opus", "wma"]) {
        "Music"
    } else if is(&["zip", "rar", "7z", "tar", "gz", "xz", "bz2", "iso", "zst", "tgz"]) {
        "Compressed"
    } else if is(&["exe", "msi", "apk", "dmg", "deb", "rpm", "appimage", "msix", "msixbundle", "appx"]) {
        "Programs"
    } else if is(&["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "epub", "csv", "odt", "rtf"]) {
        "Documents"
    } else if is(&["jpg", "jpeg", "png", "gif", "webp", "svg", "bmp", "heic", "avif"]) {
        "Pictures"
    } else {
        return None;
    })
}

fn video_folder(audio: bool) -> &'static str {
    if audio { "Music" } else { "Videos" }
}

/// "HH:MM" -> minutes after midnight.
fn parse_hm(t: &str) -> Option<u32> {
    let (h, m) = t.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Is `now` (minutes after midnight) inside the schedule? Handles windows
/// that cross midnight (23:00 -> 07:00).
fn in_window(s: &Settings, now: u32) -> bool {
    let Some(start) = parse_hm(&s.schedule_start) else { return true };
    match parse_hm(&s.schedule_end) {
        None => now >= start,
        Some(end) if start <= end => now >= start && now < end,
        Some(end) => now >= start || now < end,
    }
}

fn local_minutes() -> u32 {
    use chrono::Timelike;
    let t = chrono::Local::now();
    t.hour() * 60 + t.minute()
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) {
    if let Ok(bytes) = serde_json::to_vec_pretty(value) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, &bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

mod platform {
    use std::path::Path;
    use std::process::Command;

    fn spawn(cmd: &mut Command) -> Result<(), String> {
        cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
    }

    #[cfg(windows)]
    pub fn open(path: &Path) -> Result<(), String> {
        spawn(Command::new("explorer").arg(path))
    }
    #[cfg(windows)]
    pub fn reveal(path: &Path) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        spawn(Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())))
    }

    #[cfg(target_os = "macos")]
    pub fn open(path: &Path) -> Result<(), String> {
        spawn(Command::new("open").arg(path))
    }
    #[cfg(target_os = "macos")]
    pub fn reveal(path: &Path) -> Result<(), String> {
        spawn(Command::new("open").arg("-R").arg(path))
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn open(path: &Path) -> Result<(), String> {
        spawn(Command::new("xdg-open").arg(path))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn reveal(path: &Path) -> Result<(), String> {
        spawn(Command::new("xdg-open").arg(path.parent().unwrap_or(path)))
    }

    /// Sleeps or shuts down the computer.
    #[cfg(windows)]
    pub fn power(action: super::AfterDone) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = match action {
            super::AfterDone::Nothing => return,
            super::AfterDone::Shutdown => Command::new("shutdown").args(["/s", "/t", "0"]).creation_flags(CREATE_NO_WINDOW).spawn(),
            // Real sleep (rundll32's SetSuspendState hibernates when hibernation is on).
            super::AfterDone::Sleep => Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Application]::SetSuspendState('Suspend', $false, $false)",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn(),
        };
    }
    #[cfg(not(windows))]
    pub fn power(action: super::AfterDone) {
        let _ = match action {
            super::AfterDone::Nothing => return,
            super::AfterDone::Shutdown => Command::new("shutdown").args(["-h", "now"]).spawn(),
            super::AfterDone::Sleep => Command::new("systemctl").arg("suspend").spawn(),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_disposition() {
        assert_eq!(
            filename_from_disposition("attachment; filename=\"a b.zip\"").as_deref(),
            Some("a b.zip")
        );
        assert_eq!(
            filename_from_disposition("attachment; filename*=UTF-8''%D9%85%D9%84%D9%81.pdf").as_deref(),
            Some("ملف.pdf")
        );
    }

    #[test]
    fn plans_cover_whole_file() {
        let segs = plan_segments(Some(10 * MIN_SPLIT + 7), true, 8);
        assert_eq!(segs.len(), 8);
        assert_eq!(segs[0].start, 0);
        assert_eq!(segs.last().unwrap().end, 10 * MIN_SPLIT + 6);
        for w in segs.windows(2) {
            assert_eq!(w[0].end + 1, w[1].start);
        }
        // Small files get fewer connections.
        assert_eq!(plan_segments(Some(3 * MIN_SPLIT), true, 8).len(), 3);
    }

    /// Real download over the network, with a pause and resume halfway.
    /// Run with: cargo test --lib -- --ignored --nocapture
    /// Then compare the printed file against a plain download of the same URL.
    #[test]
    #[ignore]
    fn live_download_with_pause_resume() {
        let url = std::env::var("SAHM_TEST_URL")
            .unwrap_or_else(|_| "https://proof.ovh.net/files/100Mb.dat".into());
        let dir = std::env::temp_dir().join("sahm-live-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let app = tauri::test::mock_app();
        let m = Manager::new(app.handle().clone()).unwrap();
        let id = m.add(AddRequest { url, dir: Some(dir.to_string_lossy().into()), connections: Some(8), ..Default::default() }).unwrap().rec.id;
        let view = |m: &Manager<tauri::test::MockRuntime>| m.list().into_iter().find(|v| v.rec.id == id).unwrap();
        let wait = |m: &Manager<tauri::test::MockRuntime>, what: &str, done: &dyn Fn(&View) -> bool| {
            let started = Instant::now();
            loop {
                let v = view(m);
                assert_ne!(v.rec.status, Status::Failed, "failed: {:?}", v.rec.error);
                if done(&v) {
                    return v;
                }
                assert!(started.elapsed() < Duration::from_secs(300), "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(200));
            }
        };

        let v = wait(&m, "40%", &|v| v.rec.total.is_some_and(|t| v.downloaded * 10 >= t * 4));
        let busy = v.rec.segments.iter().filter(|s| s.active).count();
        println!("at 40%: {} segments, {busy} active, speed {} KB/s", v.rec.segments.len(), v.speed / 1024);
        assert!(v.rec.resumable, "server should support ranges");
        assert!(busy > 1, "expected several connections");

        m.pause(&id).unwrap();
        let v = wait(&m, "pause", &|v| v.rec.status == Status::Paused);
        println!("paused at {} bytes", v.downloaded);
        m.resume(&id).unwrap();

        let started = Instant::now();
        let v = wait(&m, "finish", &|v| v.rec.status == Status::Completed);
        println!("resumed and finished in {:.1}s, {} segments in the end", started.elapsed().as_secs_f64(), v.rec.segments.len());
        let path = v.rec.final_path();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), v.rec.total.unwrap());
        assert!(!v.rec.part_path().exists());
        println!("FILE={}", path.display());
    }

    /// A download whose link gets swapped halfway: a link to a different
    /// file is refused, one to the same file carries on to the end.
    #[test]
    #[ignore]
    fn live_refresh_link() {
        let url = "https://proof.ovh.net/files/100Mb.dat";
        let dir = std::env::temp_dir().join(format!("sahm-refresh-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = tauri::test::mock_app();
        let m = Manager::new(app.handle().clone()).unwrap();
        let id = m.add(AddRequest { url: url.into(), dir: Some(dir.to_string_lossy().into()), connections: Some(4), ..Default::default() }).unwrap().rec.id;
        let view = || m.list().into_iter().find(|v| v.rec.id == id).unwrap();
        let started = Instant::now();
        while !view().rec.total.is_some_and(|t| view().downloaded * 10 >= t * 3) {
            assert!(started.elapsed() < Duration::from_secs(300));
            std::thread::sleep(Duration::from_millis(200));
        }
        let before = view().downloaded;

        let wrong = tauri::async_runtime::block_on(m.refresh_url(&id, "https://proof.ovh.net/files/10Mb.dat", vec![]));
        let err = wrong.err().expect("a link to another file must be refused");
        println!("other file: {err}");
        assert!(err.contains("لملف تاني"));

        let fresh = format!("{url}?fresh=1");
        let v = tauri::async_runtime::block_on(m.refresh_url(&id, &fresh, vec![])).unwrap();
        assert_eq!(v.rec.url, fresh);
        assert!(v.downloaded >= before, "kept what was downloaded: {} < {before}", v.downloaded);
        while view().rec.status != Status::Completed {
            assert_ne!(view().rec.status, Status::Failed, "{:?}", view().rec.error);
            assert!(started.elapsed() < Duration::from_secs(600));
            std::thread::sleep(Duration::from_millis(200));
        }
        let v = view();
        println!("finished in {:.1}s on the new link", started.elapsed().as_secs_f64());
        assert_eq!(std::fs::metadata(v.rec.final_path()).unwrap().len(), 100 * 1024 * 1024);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A video page through yt-dlp + the engine, with a pause in the middle.
    /// SAHM_TEST_VIDEO is the page, SAHM_TEST_FORMAT the yt-dlp selector.
    #[test]
    #[ignore]
    fn live_video() {
        let url = std::env::var("SAHM_TEST_VIDEO")
            .unwrap_or_else(|_| "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into());
        let format = std::env::var("SAHM_TEST_FORMAT").unwrap_or_else(|_| "18".into());
        let dir = std::env::temp_dir().join("sahm-video-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let app = tauri::test::mock_app();
        let m = Manager::new(app.handle().clone()).unwrap();
        // SAHM_TEST_REFERER: a stream caught in a page, asked for as the browser did.
        let headers: Vec<(String, String)> =
            std::env::var("SAHM_TEST_REFERER").map(|r| vec![("Referer".into(), r)]).unwrap_or_default();
        let info = tauri::async_runtime::block_on(m.video_info(&url, headers.clone())).unwrap();
        println!("{} | {} options: {:?}", info.title, info.options.len(),
            info.options.iter().map(|o| (&o.label, o.size)).collect::<Vec<_>>());

        let started = Instant::now();
        let id = m
            .add_video(VideoRequest {
                url,
                format,
                label: "test".into(),
                title: info.title.clone(),
                thumbnail: info.thumbnail.clone(),
                dir: Some(dir.to_string_lossy().into()),
                audio_only: false,
                mp3: std::env::var("SAHM_TEST_MP3").is_ok(),
                subs: std::env::var("SAHM_TEST_SUBS").unwrap_or_default(),
                headers: headers.clone(),
            })
            .unwrap()
            .rec
            .id;
        let view = |m: &Manager<tauri::test::MockRuntime>| m.list().into_iter().find(|v| v.rec.id == id).unwrap();
        let wait = |m: &Manager<tauri::test::MockRuntime>, what: &str, done: &dyn Fn(&View) -> bool| {
            let started = Instant::now();
            loop {
                let v = view(m);
                assert_ne!(v.rec.status, Status::Failed, "failed: {:?}", v.rec.error);
                if done(&v) {
                    return v;
                }
                assert!(started.elapsed() < Duration::from_secs(600), "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(200));
            }
        };

        let v = wait(&m, "30%", &|v| v.size.is_some_and(|t| v.downloaded * 10 >= t * 3));
        let busy = v.rec.segments.iter().filter(|s| s.active).count();
        println!("at 30%: {} streams, ytdlp={} active connections {busy}, speed {} KB/s",
            v.rec.video.as_ref().unwrap().streams.len(), v.rec.video.as_ref().unwrap().via_ytdlp, v.speed / 1024);
        m.pause(&id).unwrap();
        let v = wait(&m, "pause", &|v| v.rec.status == Status::Paused);
        println!("paused at {} of {:?}", v.downloaded, v.size);
        m.resume(&id).unwrap();

        let v = wait(&m, "finish", &|v| v.rec.status == Status::Completed);
        println!("done in {:.1}s", started.elapsed().as_secs_f64());
        let path = v.rec.final_path();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), v.rec.total.unwrap());
        for p in v.rec.part_files() {
            assert!(!p.exists(), "left behind: {}", p.display());
        }
        println!("FILE={}", path.display());
    }

    /// Straight download, for timing against curl.
    /// SAHM_TEST_URL and SAHM_TEST_CONNS pick the file and connection count.
    #[test]
    #[ignore]
    fn live_speed() {
        let url = std::env::var("SAHM_TEST_URL")
            .unwrap_or_else(|_| "https://ash-speed.hetzner.com/100MB.bin".into());
        let conns = std::env::var("SAHM_TEST_CONNS").ok().and_then(|c| c.parse().ok()).unwrap_or(8);
        let dir = std::env::temp_dir().join("sahm-speed-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let app = tauri::test::mock_app();
        let m = Manager::new(app.handle().clone()).unwrap();
        let started = Instant::now();
        let id = m.add(AddRequest { url, dir: Some(dir.to_string_lossy().into()), connections: Some(conns), ..Default::default() }).unwrap().rec.id;
        let mut last_print = Instant::now();
        loop {
            let v = m.list().into_iter().find(|v| v.rec.id == id).unwrap();
            assert_ne!(v.rec.status, Status::Failed, "failed: {:?}", v.rec.error);
            if v.rec.status == Status::Completed {
                let secs = started.elapsed().as_secs_f64();
                println!(
                    "{conns} connections: {:.1}s, {:.2} MB/s, {} segments",
                    secs,
                    v.rec.total.unwrap() as f64 / secs / 1048576.0,
                    v.rec.segments.len()
                );
                break;
            }
            if last_print.elapsed() > Duration::from_secs(5) {
                let busy = v.rec.segments.iter().filter(|s| s.active).count();
                println!("  {:>5.1}s  {:>6.2} MB/s  {busy} active", started.elapsed().as_secs_f64(), v.speed as f64 / 1048576.0);
                last_print = Instant::now();
            }
            assert!(started.elapsed() < Duration::from_secs(400), "timed out");
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    #[test]
    fn keeps_only_browser_headers() {
        let h = |k: &str, v: &str| (k.to_string(), v.to_string());
        let kept = clean_headers(vec![
            h("Host", "evil"), h("Range", "bytes=0-"), h("Accept-Encoding", "gzip"),
            h("Sec-Fetch-Mode", "navigate"), h("sec-ch-ua", "\"Chrome\""), h("Referer", "https://a/"),
            h("referer", "https://b/"), h("Cookie", "a=1"), h("X-Custom", "1"), h("Accept", "bad\nvalue"),
        ]);
        let names: Vec<&str> = kept.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["Sec-Fetch-Mode", "sec-ch-ua", "Referer", "Cookie"]);
    }

    /// Queue: with max 1 only one download runs, the rest wait their turn.
    /// SAHM_TEST_URL = a small file.
    #[test]
    #[ignore]
    fn live_queue() {
        let url = std::env::var("SAHM_TEST_URL").unwrap();
        let tmp = std::env::temp_dir().join(format!("sahm-queue-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("SAHM_DATA_DIR", &tmp);
        let app = tauri::test::mock_app();
        let m = Manager::new(app.handle().clone()).unwrap();
        let mut s = m.settings();
        s.download_dir = tmp.to_string_lossy().into_owned();
        s.max_active = 1;
        m.save_settings(s).unwrap();
        let ids: Vec<String> = (0..3)
            .map(|_| m.add(AddRequest { url: url.clone(), ..Default::default() }).unwrap().rec.id)
            .collect();
        let statuses = |m: &Manager<_>| ids.iter().map(|id| m.get(id).unwrap().rec.lock().unwrap().status).collect::<Vec<_>>();
        let first = statuses(&m);
        println!("right after adding: {first:?}");
        assert_eq!(first.iter().filter(|s| **s == Status::Queued).count(), 2);
        let started = Instant::now();
        let mut most_running = 0;
        loop {
            let now = statuses(&m);
            let running = now.iter().filter(|s| matches!(s, Status::Connecting | Status::Downloading)).count();
            most_running = most_running.max(running);
            if now.iter().all(|s| *s == Status::Completed) {
                break;
            }
            assert!(!now.contains(&Status::Failed), "{now:?}");
            assert!(started.elapsed() < Duration::from_secs(300));
            std::thread::sleep(Duration::from_millis(50));
        }
        println!("all done in {:.1}s, most running at once: {most_running}", started.elapsed().as_secs_f64());
        assert_eq!(most_running, 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Playlist: videos land numbered, in order, in the playlist's folder.
    /// SAHM_TEST_DATA = a data dir whose tools/ holds yt-dlp; SAHM_TEST_VIDEO = playlist.
    #[test]
    #[ignore]
    fn live_playlist_download() {
        let data = std::env::var("SAHM_TEST_DATA").unwrap();
        std::env::set_var("SAHM_DATA_DIR", &data);
        let app = tauri::test::mock_app();
        let m = Manager::new(app.handle().clone()).unwrap();
        let out = Path::new(&data).join("out");
        let mut s = m.settings();
        s.download_dir = out.to_string_lossy().into_owned();
        s.max_active = 1;
        m.save_settings(s).unwrap();
        let tools = video::find(Path::new(&data));
        let info = tauri::async_runtime::block_on(video::info(&tools, &std::env::var("SAHM_TEST_VIDEO").unwrap())).unwrap();
        let entries = info.entries.unwrap();
        let opt = info.options.iter().find(|o| o.label == "360p").unwrap();
        let views = m.add_playlist(PlaylistRequest {
            title: info.title.clone(),
            format: opt.format.clone(),
            label: opt.label.clone(),
            dir: None,
            subfolder: true,
            numbered: true,
            audio_only: false,
            mp3: false,
            subs: String::new(),
            entries: entries.iter().take(2).enumerate().map(|(i, e)| PlaylistItem {
                url: e.url.clone(), title: e.title.clone(), thumbnail: e.thumbnail.clone(), index: i + 1,
            }).collect(),
        }).unwrap();
        let started = Instant::now();
        loop {
            let st: Vec<(Status, String, Option<String>)> = views.iter().map(|v| {
                let r = m.get(&v.rec.id).unwrap().rec.lock().unwrap().clone();
                (r.status, r.file_name, r.error)
            }).collect();
            if st.iter().all(|s| s.0 == Status::Completed) {
                println!("done in {:.0}s", started.elapsed().as_secs_f64());
                for s in &st { println!("  {}", s.1); }
                break;
            }
            assert!(!st.iter().any(|s| s.0 == Status::Failed), "{st:?}");
            assert!(started.elapsed() < Duration::from_secs(600), "{st:?}");
            std::thread::sleep(Duration::from_millis(500));
        }
        for e in std::fs::read_dir(out.join(sanitize(&info.title))).unwrap() {
            let e = e.unwrap();
            println!("FILE {} {}", e.file_name().to_string_lossy(), e.metadata().unwrap().len());
        }
    }

    /// A dead server with working internet is a real failure, not "offline".
    #[test]
    #[ignore]
    fn live_offline_check() {
        let tmp = std::env::temp_dir().join(format!("sahm-off-{}", uuid::Uuid::new_v4()));
        std::env::set_var("SAHM_DATA_DIR", &tmp);
        let app = tauri::test::mock_app();
        let m = Manager::new(app.handle().clone()).unwrap();
        let rec = |url: &str| Task::new(Record {
            id: "x".into(), url: url.into(), file_name: String::new(), dir: String::new(), total: None,
            resumable: false, status: Status::Paused, segments: vec![], connections: 1, speed_limit: 0,
            error: None, created_at: 0, finished_at: None, headers: vec![], name_hint: None, video: None, sort: false,
        });
        tauri::async_runtime::block_on(async {
            assert!(!m.offline(&rec("http://127.0.0.1:9/file")).await, "dead server counted as offline");
            assert!(!m.offline(&rec("https://cdn.kernel.org/")).await);
        });
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sorts_by_type() {
        assert_eq!(type_folder("Movie.MKV"), Some("Videos"));
        assert_eq!(type_folder("song.mp3"), Some("Music"));
        assert_eq!(type_folder("setup.exe"), Some("Programs"));
        assert_eq!(type_folder("a.tar.gz"), Some("Compressed"));
        assert_eq!(type_folder("book.pdf"), Some("Documents"));
        assert_eq!(type_folder("noext"), None);
        assert_eq!(type_folder("data.bin"), None);
    }

    #[test]
    fn schedule_windows() {
        let mut s = Settings { schedule_start: "02:00".into(), schedule_end: "08:00".into(), ..Default::default() };
        assert!(!in_window(&s, 60));
        assert!(in_window(&s, 120));
        assert!(in_window(&s, 7 * 60 + 59));
        assert!(!in_window(&s, 8 * 60));
        // Crossing midnight.
        s.schedule_start = "23:00".into();
        s.schedule_end = "07:00".into();
        assert!(in_window(&s, 23 * 60 + 30));
        assert!(in_window(&s, 3 * 60));
        assert!(!in_window(&s, 12 * 60));
        // No end: open from the start time until midnight.
        s.schedule_end = String::new();
        assert!(in_window(&s, 23 * 60 + 1));
        assert!(!in_window(&s, 22 * 60));
        assert_eq!(parse_hm("7:05"), Some(425));
        assert_eq!(parse_hm("24:00"), None);
        assert_eq!(parse_hm("x"), None);
    }

    #[test]
    fn sanitizes_names() {
        assert_eq!(sanitize("a/b:c?.txt. "), "a_b_c_.txt");
        assert_eq!(split_ext("video.mp4"), ("video", ".mp4"));
        assert_eq!(split_ext(".bashrc"), (".bashrc", ""));
    }
}
