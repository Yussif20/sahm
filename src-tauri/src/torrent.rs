//! Torrents: magnet links and .torrent files, through librqbit.
//!
//! librqbit keeps its own list of torrents (and their progress) in
//! `<data>/torrents/session`, so they carry on after a restart. Sahm adds a
//! little of its own in `<data>/torrents/meta.json` (when each was added and
//! finished) and shows every torrent as a row in the same list as other
//! downloads, with ids starting "t:".
//!
//! Sahm only downloads: it does not listen for incoming peers (no firewall
//! prompt, no open port) and stops sharing once a torrent is complete.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ManagedTorrent, Session, SessionOptions,
    SessionPersistenceConfig, TorrentStatsState,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

pub const PREFIX: &str = "t:";

/// One file inside a torrent, for choosing what to download.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentFile {
    pub index: usize,
    pub path: String,
    pub size: u64,
}

/// What the "add torrent" dialog shows before anything downloads.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentInfo {
    /// Hands the torrent back to `add` without fetching it again.
    pub key: String,
    pub name: String,
    pub size: u64,
    pub files: Vec<TorrentFile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentRequest {
    pub key: String,
    /// Indices of the files to download; empty = all of them.
    #[serde(default)]
    pub files: Vec<usize>,
    pub dir: Option<String>,
}

/// Sahm's own notes on a torrent, kept by info hash.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Meta {
    source: String,
    created_at: u64,
    finished_at: Option<u64>,
    /// Waiting for a free slot or the schedule (librqbit has it paused).
    queued: bool,
}

/// What torrents need from the rest of Sahm: the shared queue, the
/// schedule, the speed cap and the settings.
pub trait Host: Send + Sync + 'static {
    /// Queued work may start now (the schedule, when on, is open).
    fn queue_open(&self) -> bool;
    /// The schedule has an end time, so closing it sends running work back to the queue.
    fn schedule_ends(&self) -> bool;
    fn max_active(&self) -> usize;
    /// Other downloads running now, and their combined speed.
    fn others(&self) -> (usize, u64);
    /// Bytes per second for everything together, 0 = unlimited.
    fn global_limit(&self) -> u64;
    /// Keep sharing finished torrents, and the upload cap (0 = unlimited).
    fn seed(&self) -> (bool, u64);
    /// Torrents downloading, whether any are downloading or queued, and the
    /// one that just finished (if any).
    fn report(&self, active: usize, busy: bool, finished: Option<&TorrentView>);
}

/// A torrent as a row: the same fields the list uses for any download.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentView {
    pub id: String,
    pub url: String,
    pub file_name: String,
    pub dir: String,
    pub total: Option<u64>,
    pub size: Option<u64>,
    pub downloaded: u64,
    pub speed: u64,
    pub status: &'static str,
    pub error: Option<String>,
    pub created_at: u64,
    pub finished_at: Option<u64>,
    pub resumable: bool,
    pub segments: Vec<()>,
    pub connections: usize,
    pub speed_limit: u64,
    pub torrent: TorrentLive,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentLive {
    pub peers: usize,
    pub files: usize,
    pub selected: usize,
    /// Seconds, when librqbit can tell.
    pub eta: Option<u64>,
    /// Finished and still sharing with others.
    pub seeding: bool,
    pub upload_speed: u64,
    pub uploaded: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentFileState {
    pub index: usize,
    pub path: String,
    pub size: u64,
    /// Bytes of this file downloaded and checked.
    pub done: u64,
    pub selected: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerInfo {
    pub addr: String,
    /// The other side's program (e.g. "qBittorrent 4.6"), when it says.
    pub client: String,
    /// Bytes we got from them / sent them since connecting.
    pub downloaded: u64,
    pub uploaded: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentDetails {
    pub info_hash: String,
    pub view: TorrentView,
    pub files: Vec<TorrentFileState>,
    pub peers: Vec<PeerInfo>,
}

pub struct Torrents {
    session: Arc<Session>,
    dir: PathBuf,
    meta: Mutex<HashMap<String, Meta>>,
    /// .torrent contents fetched for the add dialog, until the user decides.
    pending: Mutex<HashMap<String, (bytes::Bytes, String)>>,
    host: Arc<dyn Host>,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Torrents {
    pub async fn start(data_dir: &Path, download_dir: PathBuf, host: Arc<dyn Host>) -> anyhow::Result<Arc<Self>> {
        let dir = data_dir.join("torrents");
        std::fs::create_dir_all(&dir)?;
        let opts = SessionOptions {
            persistence: Some(SessionPersistenceConfig::Json { folder: Some(dir.join("session")) }),
            fastresume: true,
            // Outgoing connections only: no open port, no firewall prompt.
            listen: None,
            dht: Some(librqbit::DhtSessionConfig {
                persistence: Some(librqbit::dht::DhtPersistenceConfig {
                    config_filename: Some(dir.join("dht.json")),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let session = Session::new_with_opts(download_dir, opts).await?;
        let meta = std::fs::read(dir.join("meta.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Ok(Arc::new(Self { session, dir, meta: Mutex::new(meta), pending: Mutex::new(HashMap::new()), host }))
    }

    fn save_meta(&self) {
        let meta = self.meta.lock().unwrap().clone();
        if let Ok(json) = serde_json::to_vec_pretty(&meta) {
            let tmp = self.dir.join("meta.json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(tmp, self.dir.join("meta.json"));
            }
        }
    }

    /// Reads a magnet link, a .torrent link, or a .torrent file on disk, and
    /// lists its files. A magnet first has to find peers that know the file
    /// list, which can take a while.
    pub async fn inspect(&self, source: &str) -> Result<TorrentInfo, String> {
        let source = source.trim();
        let add = if source.starts_with("magnet:") || source.starts_with("http://") || source.starts_with("https://") {
            AddTorrent::from_url(source.to_string())
        } else {
            let bytes = std::fs::read(source).map_err(|e| tr!("مقدرتش أقرا ملف التورنت: {e}", "Couldn't read the torrent file: {e}"))?;
            AddTorrent::from_bytes(bytes)
        };
        let opts = AddTorrentOptions { list_only: true, ..Default::default() };
        let resp = tokio::time::timeout(Duration::from_secs(180), self.session.add_torrent(add, Some(opts)))
            .await
            .map_err(|_| tr!("مفيش حد شايل التورنت ده دلوقتي (3 دقايق ومحدش رد). جرّب تاني بعدين أو جرّب رابط تاني", "No one is sharing this torrent right now (no answer in 3 minutes). Try again later or try another link").to_string())?
            .map_err(|e| explain(&e))?;
        let list = match resp {
            AddTorrentResponse::ListOnly(l) => l,
            AddTorrentResponse::AlreadyManaged(..) => return Err(tr!("التورنت ده موجود في القايمة خلاص", "This torrent is already in the list").into()),
            AddTorrentResponse::Added(..) => return Err(tr!("حصلت حاجة غريبة، جرّب تاني", "Something odd happened, try again").into()),
        };
        let key = list.info_hash.as_string();
        let name = list.info.name().map(|n| n.to_string()).unwrap_or_else(|| key.clone());
        let files: Vec<TorrentFile> = list
            .info
            .iter_file_details()
            .enumerate()
            .map(|(index, f)| TorrentFile {
                index,
                path: f.filename.to_pathbuf().to_string_lossy().into_owned(),
                size: f.len,
            })
            .collect();
        let size = files.iter().map(|f| f.size).sum();
        self.pending.lock().unwrap().insert(key.clone(), (list.torrent_bytes, source.to_string()));
        Ok(TorrentInfo { key, name, size, files })
    }

    /// Starts downloading a torrent the dialog showed, with the chosen files.
    pub async fn add(&self, req: TorrentRequest, default_dir: &str) -> Result<TorrentView, String> {
        let (bytes, source) = self
            .pending
            .lock()
            .unwrap()
            .remove(&req.key)
            .ok_or_else(|| tr!("افتح التورنت تاني", "Open the torrent again").to_string())?;
        let dir = req.dir.filter(|d| !d.trim().is_empty()).unwrap_or_else(|| default_dir.to_string());
        // Like any download: straight away if there is room, else the queue.
        let start_now =
            self.host.queue_open() && self.host.others().0 + self.active() < self.host.max_active().max(1);
        let opts = AddTorrentOptions {
            paused: !start_now,
            only_files: (!req.files.is_empty()).then_some(req.files),
            output_folder: Some(dir),
            overwrite: true,
            ..Default::default()
        };
        let resp = self.session.add_torrent(AddTorrent::from_bytes(bytes), Some(opts)).await.map_err(|e| explain(&e))?;
        let handle = resp.into_handle().ok_or_else(|| tr!("مقدرتش أضيف التورنت", "Couldn't add the torrent").to_string())?;
        let hash = handle.info_hash().as_string();
        self.meta
            .lock()
            .unwrap()
            .insert(hash.clone(), Meta { source, created_at: now(), finished_at: None, queued: !start_now });
        self.save_meta();
        Ok(self.view(&handle))
    }

    fn find(&self, id: &str) -> Result<Arc<ManagedTorrent>, String> {
        let hash = id.strip_prefix(PREFIX).unwrap_or(id);
        self.session
            .with_torrents(|all| all.map(|(_, t)| t.clone()).find(|t| t.info_hash().as_string() == hash))
            .ok_or_else(|| tr!("التورنت ده مش موجود", "Torrent not found").to_string())
    }

    fn all(&self) -> Vec<Arc<ManagedTorrent>> {
        self.session.with_torrents(|all| all.map(|(_, t)| t.clone()).collect())
    }

    /// Torrents downloading now (not paused, queued or finished).
    fn active(&self) -> usize {
        self.all().iter().filter(|t| !t.is_paused() && !t.stats().finished).count()
    }

    fn set_queued(&self, t: &ManagedTorrent, queued: bool) {
        let hash = t.info_hash().as_string();
        let changed = {
            let mut meta = self.meta.lock().unwrap();
            let m = meta.entry(hash).or_default();
            std::mem::replace(&mut m.queued, queued) != queued
        };
        if changed {
            self.save_meta();
        }
    }

    pub async fn pause(&self, id: &str) -> Result<TorrentView, String> {
        let t = self.find(id)?;
        self.set_queued(&t, false);
        if !t.is_paused() {
            self.session.pause(&t).await.map_err(|e| explain(&e))?;
        }
        Ok(self.view(&t))
    }

    /// Starts now, without waiting for the queue (like other downloads).
    pub async fn resume(&self, id: &str) -> Result<TorrentView, String> {
        let t = self.find(id)?;
        self.set_queued(&t, false);
        if t.is_paused() {
            self.session.unpause(&t).await.map_err(|e| explain(&e))?;
        }
        Ok(self.view(&t))
    }

    pub async fn remove(&self, id: &str, delete_files: bool) -> Result<(), String> {
        let t = self.find(id)?;
        let hash = t.info_hash().as_string();
        self.session
            .delete(librqbit::api::TorrentIdOrHash::Id(t.id()), delete_files)
            .await
            .map_err(|e| explain(&e))?;
        self.meta.lock().unwrap().remove(&hash);
        self.save_meta();
        Ok(())
    }

    /// Where the torrent's files are: its own folder for many files, or the
    /// file itself for one.
    pub fn path(&self, id: &str) -> Result<PathBuf, String> {
        let t = self.find(id)?;
        let out = t.output_folder().to_path_buf();
        let single = t
            .with_metadata(|m| {
                let files: Vec<_> = m.info.iter_file_details().collect();
                (files.len() == 1).then(|| files[0].filename.to_pathbuf())
            })
            .ok()
            .flatten();
        Ok(match single {
            Some(rel) => out.join(rel),
            None => out,
        })
    }

    /// Everything the details window shows: files with their progress and
    /// the people downloading from / to us.
    pub fn details(&self, id: &str) -> Result<TorrentDetails, String> {
        let t = self.find(id)?;
        let view = self.view(&t);
        let stats = t.stats();
        let only = t.only_files();
        let files = t
            .with_metadata(|m| {
                m.info
                    .iter_file_details()
                    .enumerate()
                    .map(|(index, f)| TorrentFileState {
                        index,
                        path: f.filename.to_pathbuf().to_string_lossy().into_owned(),
                        size: f.len,
                        done: stats.file_progress.get(index).copied().unwrap_or(0).min(f.len),
                        selected: only.as_ref().is_none_or(|o| o.contains(&index)),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut peers: Vec<PeerInfo> = t
            .live()
            .map(|live| {
                live.per_peer_stats_snapshot(Default::default())
                    .peers
                    .into_iter()
                    .map(|(addr, p)| PeerInfo {
                        addr,
                        client: p.client_name.unwrap_or_default(),
                        downloaded: p.counters.fetched_bytes,
                        uploaded: p.counters.uploaded_bytes,
                    })
                    .collect()
            })
            .unwrap_or_default();
        peers.sort_by(|a, b| b.downloaded.cmp(&a.downloaded));
        Ok(TorrentDetails { info_hash: t.info_hash().as_string(), view, files, peers })
    }

    /// Changes which files of a torrent download (at least one).
    pub async fn set_files(&self, id: &str, files: Vec<usize>) -> Result<TorrentDetails, String> {
        if files.is_empty() {
            return Err(tr!("اختار ملف واحد على الأقل", "Pick at least one file").into());
        }
        let t = self.find(id)?;
        let set: std::collections::HashSet<usize> = files.into_iter().collect();
        self.session.update_only_files(&t, &set).await.map_err(|e| explain(&e))?;
        self.details(id)
    }

    pub fn list(&self) -> Vec<TorrentView> {
        self.all().iter().map(|t| self.view(t)).collect()
    }

    fn view(&self, t: &Arc<ManagedTorrent>) -> TorrentView {
        let hash = t.info_hash().as_string();
        let stats = t.stats();
        let meta = self.meta.lock().unwrap().get(&hash).cloned().unwrap_or_default();
        let (files, name) = t
            .with_metadata(|m| (m.info.iter_file_details().count(), m.info.name().map(|n| n.to_string())))
            .unwrap_or((0, None));
        let selected = t.only_files().map_or(files, |f| f.len());
        let peers = stats.live.as_ref().map_or(0, |l| l.snapshot.peer_stats.live as usize);
        let speed = stats.live.as_ref().map_or(0, |l| l.download_speed.as_bytes());
        let left = stats.total_bytes.saturating_sub(stats.progress_bytes);
        let eta = (speed > 0 && left > 0).then(|| left / speed);
        let paused = t.is_paused();
        let status = if stats.error.is_some() {
            "failed"
        } else if stats.finished {
            "completed"
        } else if paused && meta.queued {
            "queued"
        } else {
            match stats.state {
                TorrentStatsState::Paused => "paused",
                TorrentStatsState::Initializing { paused: true } => "paused",
                TorrentStatsState::Initializing { .. } => "connecting",
                TorrentStatsState::Live if peers == 0 && speed == 0 => "connecting",
                TorrentStatsState::Live => "downloading",
                TorrentStatsState::Error => "failed",
            }
        };
        TorrentView {
            id: format!("{PREFIX}{hash}"),
            url: meta.source,
            file_name: name.or_else(|| t.name()).unwrap_or_else(|| hash.clone()),
            dir: t.output_folder().to_string_lossy().into_owned(),
            total: Some(stats.total_bytes),
            size: Some(stats.total_bytes),
            // While initializing, librqbit counts the bytes it has checked on
            // disk, not what is downloaded.
            downloaded: if matches!(stats.state, TorrentStatsState::Initializing { .. }) && !stats.finished {
                0
            } else {
                stats.progress_bytes
            },
            speed: if status == "downloading" { speed } else { 0 },
            status,
            error: stats.error.clone().map(|e| explain_text(&e)),
            created_at: meta.created_at,
            finished_at: meta.finished_at,
            resumable: true,
            segments: Vec::new(),
            connections: peers,
            speed_limit: 0,
            torrent: TorrentLive {
                peers,
                files,
                selected,
                eta,
                seeding: stats.finished && !paused && stats.error.is_none(),
                upload_speed: stats.live.as_ref().map_or(0, |l| l.upload_speed.as_bytes()),
                uploaded: stats.uploaded_bytes,
            },
        }
    }

    /// Runs once a second: sends progress to the window, starts queued
    /// torrents when there is room, follows the schedule and speed cap, and
    /// stops sharing finished torrents (unless the user wants to share).
    pub fn watch(self: &Arc<Self>, app: AppHandle) {
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut last: HashMap<String, (&'static str, u64, u64)> = HashMap::new();
            let mut was_open: Option<bool> = None;
            let mut caps = (None, None);
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                for view in me.tick(&mut was_open, &mut caps).await {
                    let key = (view.status, view.downloaded, view.torrent.uploaded);
                    if last.get(&view.id) != Some(&key) || view.status == "downloading" || view.torrent.seeding {
                        last.insert(view.id.clone(), key);
                        let _ = app.emit("download", &view);
                    }
                }
            }
        });
    }

    async fn tick(
        &self,
        was_open: &mut Option<bool>,
        caps: &mut (Option<NonZeroU32>, Option<NonZeroU32>),
    ) -> Vec<TorrentView> {
        let host = &self.host;
        let open = host.queue_open();
        let (others, others_speed) = host.others();
        let (seed, up_limit) = host.seed();

        // Speed caps. The global cap is shared with other downloads: torrents
        // get what those leave (never less than a tenth, so they don't stall).
        let global = host.global_limit();
        let down = (global > 0).then(|| global.saturating_sub(others_speed).max(global / 10));
        let want = (to_bps(down), to_bps((up_limit > 0).then_some(up_limit)));
        if want != *caps {
            self.session.ratelimits.set_download_bps(want.0);
            self.session.ratelimits.set_upload_bps(want.1);
            *caps = want;
        }

        // The schedule just closed: running torrents go back to the queue.
        let closing = *was_open == Some(true) && !open && host.schedule_ends();
        *was_open = Some(open);

        let all = self.all();
        let mut finished = None;
        let mut queued = Vec::new();
        let mut active = 0;
        for t in &all {
            let stats = t.stats();
            let paused = t.is_paused();
            if stats.finished {
                if !paused && !seed {
                    let _ = self.session.pause(t).await;
                }
                let hash = t.info_hash().as_string();
                let first = {
                    let mut meta = self.meta.lock().unwrap();
                    let m = meta.entry(hash).or_default();
                    m.queued = false;
                    m.finished_at.is_none().then(|| m.finished_at = Some(now())).is_some()
                };
                if first {
                    self.save_meta();
                    finished = Some(t.clone());
                }
            } else if !paused && stats.error.is_none() {
                if closing {
                    let _ = self.session.pause(t).await;
                    self.set_queued(t, true);
                    queued.push(t.clone());
                } else {
                    active += 1;
                }
            } else if paused && self.meta.lock().unwrap().get(&t.info_hash().as_string()).is_some_and(|m| m.queued) {
                queued.push(t.clone());
            }
        }

        // Start queued torrents, oldest first, while there is room.
        if open && !closing {
            queued.sort_by_key(|t| self.meta.lock().unwrap().get(&t.info_hash().as_string()).map_or(0, |m| m.created_at));
            let room = host.max_active().max(1).saturating_sub(others + active);
            let start: Vec<_> = queued.drain(..room.min(queued.len())).collect();
            for t in start {
                self.set_queued(&t, false);
                if self.session.unpause(&t).await.is_ok() {
                    active += 1;
                } else {
                    self.set_queued(&t, true);
                    queued.push(t);
                }
            }
        }

        let views: Vec<_> = all.iter().map(|t| self.view(t)).collect();
        let done = finished.map(|t| self.view(&t));
        host.report(active, active > 0 || !queued.is_empty(), done.as_ref());
        views
    }
}

fn to_bps(v: Option<u64>) -> Option<NonZeroU32> {
    v.and_then(|b| NonZeroU32::new(b.min(u32::MAX as u64) as u32))
}

fn explain(e: &anyhow::Error) -> String {
    explain_text(&format!("{e:#}"))
}

/// librqbit's errors in words a person can act on.
fn explain_text(e: &str) -> String {
    let low = e.to_lowercase();
    if low.contains("invalid magnet") || low.contains("magnet") && low.contains("parse") {
        tr!("رابط الـ magnet ده مش سليم", "This magnet link isn't valid").into()
    } else if low.contains("bencode") || low.contains("deserializ") {
        tr!("ملف التورنت ده بايظ أو مش ملف تورنت", "This torrent file is damaged or not a torrent file").into()
    } else if low.contains("no space") || low.contains("disk full") {
        tr!("المساحة على الهارد خلصت", "The disk is full").into()
    } else if low.contains("access is denied") || low.contains("permission denied") {
        tr!("الويندوز مش مخلّيني أكتب في الفولدر ده، اختار فولدر تاني", "Windows won't let Sahm write to this folder, pick another one").into()
    } else {
        tr!("التورنت فشل: {e}", "Torrent failed: {e}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Stands in for the rest of Sahm.
    #[derive(Default)]
    struct TestHost {
        max: AtomicUsize,
        closed: AtomicBool,
        last: Mutex<(usize, bool)>,
    }

    impl Host for TestHost {
        fn queue_open(&self) -> bool {
            !self.closed.load(Ordering::SeqCst)
        }
        fn schedule_ends(&self) -> bool {
            true
        }
        fn max_active(&self) -> usize {
            self.max.load(Ordering::SeqCst)
        }
        fn others(&self) -> (usize, u64) {
            (0, 0)
        }
        fn global_limit(&self) -> u64 {
            0
        }
        fn seed(&self) -> (bool, u64) {
            (false, 0)
        }
        fn report(&self, active: usize, busy: bool, _: Option<&TorrentView>) {
            *self.last.lock().unwrap() = (active, busy);
        }
    }

    fn host(max: usize) -> Arc<TestHost> {
        let h = TestHost::default();
        h.max.store(max, Ordering::SeqCst);
        Arc::new(h)
    }

    /// Queue and schedule with two real torrents (Debian netinst and the
    /// Debian DVD's first disc), without downloading much: one slot, so the
    /// second waits; closing the schedule queues the first too.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_torrent_queue() {
        let urls = [
            "https://cdimage.debian.org/debian-cd/current/amd64/bt-cd/debian-13.8.0-amd64-netinst.iso.torrent",
            "https://cdimage.debian.org/debian-cd/current/amd64/bt-dvd/debian-13.8.0-amd64-DVD-1.iso.torrent",
        ];
        let base = std::env::temp_dir().join(format!("sahm-torrent-{}", uuid::Uuid::new_v4()));
        let out = base.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let h = host(1);
        let t = Torrents::start(&base.join("data"), out.clone(), h.clone()).await.unwrap();
        let mut ids = Vec::new();
        for url in urls {
            let info = t.inspect(url).await.unwrap();
            let v = t.add(TorrentRequest { key: info.key, files: vec![], dir: None }, &out.to_string_lossy()).await.unwrap();
            ids.push(v.id);
        }
        let status = |id: &str| t.list().into_iter().find(|v| v.id == id).unwrap().status;
        assert_ne!(status(&ids[0]), "queued");
        assert_eq!(status(&ids[1]), "queued");

        let (mut open, mut caps) = (None, (None, None));
        t.tick(&mut open, &mut caps).await;
        assert_eq!(*h.last.lock().unwrap(), (1, true));
        assert_eq!(status(&ids[1]), "queued", "no room yet");

        // Pausing the first frees its slot for the second.
        t.pause(&ids[0]).await.unwrap();
        t.tick(&mut open, &mut caps).await;
        assert_eq!(status(&ids[0]), "paused");
        assert_ne!(status(&ids[1]), "queued");

        // The schedule closes: the running one goes back to the queue.
        h.closed.store(true, Ordering::SeqCst);
        t.tick(&mut open, &mut caps).await;
        assert_eq!(status(&ids[1]), "queued");
        assert_eq!(*h.last.lock().unwrap(), (0, true));

        // It opens again: the queued one starts.
        h.closed.store(false, Ordering::SeqCst);
        t.tick(&mut open, &mut caps).await;
        assert_ne!(status(&ids[1]), "queued");

        for id in &ids {
            t.remove(id, true).await.unwrap();
        }
        t.tick(&mut open, &mut caps).await;
        assert_eq!(*h.last.lock().unwrap(), (0, false));
        let _ = std::fs::remove_dir_all(base);
    }

    /// Downloads the first 20 MB of Debian's netinst image through BitTorrent,
    /// then removes it. SAHM_TEST_TORRENT can point at another .torrent URL.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_torrent() {
        let url = std::env::var("SAHM_TEST_TORRENT").unwrap_or_else(|_| {
            "https://cdimage.debian.org/debian-cd/current/amd64/bt-cd/debian-13.8.0-amd64-netinst.iso.torrent".into()
        });
        let base = std::env::temp_dir().join(format!("sahm-torrent-{}", uuid::Uuid::new_v4()));
        let out = base.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let t = Torrents::start(&base.join("data"), out.clone(), host(3)).await.unwrap();

        let started = std::time::Instant::now();
        let info = t.inspect(&url).await.unwrap();
        println!("info in {:?}: {} ({} files, {} bytes) hash {}", started.elapsed(), info.name, info.files.len(), info.size, info.key);
        assert!(!info.files.is_empty());

        let view = t
            .add(TorrentRequest { key: info.key.clone(), files: vec![], dir: Some(out.to_string_lossy().into()) }, "")
            .await
            .unwrap();
        let id = view.id.clone();
        let mut best = 0;
        for _ in 0..240 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let v = t.list().into_iter().find(|v| v.id == id).unwrap();
            best = v.downloaded;
            if v.status == "downloading" && v.downloaded > 20 << 20 {
                println!("{} MB in {:?}, {} peers, {} B/s", v.downloaded >> 20, started.elapsed(), v.torrent.peers, v.speed);
                break;
            }
        }
        assert!(best > 20 << 20, "only {best} bytes in 2 minutes");

        let d = t.details(&id).unwrap();
        println!("details: {} files, {} peers, first file {} of {} bytes", d.files.len(), d.peers.len(), d.files[0].done, d.files[0].size);
        assert!(d.files[0].done > 0 && d.files[0].selected);
        assert!(!d.peers.is_empty() && d.peers.iter().any(|p| p.downloaded > 0));
        assert!(t.set_files(&id, vec![]).await.is_err());
        assert!(t.set_files(&id, vec![0]).await.unwrap().files[0].selected);

        let paused = t.pause(&id).await.unwrap();
        assert_eq!(paused.status, "paused");
        let resumed = t.resume(&id).await.unwrap();
        assert_ne!(resumed.status, "paused");
        assert!(t.path(&id).unwrap().starts_with(&out));
        t.remove(&id, true).await.unwrap();
        assert!(t.list().is_empty());
        let _ = std::fs::remove_dir_all(base);
    }
}
