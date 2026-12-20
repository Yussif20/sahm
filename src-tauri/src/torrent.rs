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

use std::collections::{HashMap, HashSet};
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
#[serde(rename_all = "camelCase")]
struct Meta {
    source: String,
    created_at: u64,
    finished_at: Option<u64>,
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
}

pub struct Torrents {
    session: Arc<Session>,
    dir: PathBuf,
    meta: Mutex<HashMap<String, Meta>>,
    /// .torrent contents fetched for the add dialog, until the user decides.
    pending: Mutex<HashMap<String, (bytes::Bytes, String)>>,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Torrents {
    pub async fn start(data_dir: &Path, download_dir: PathBuf) -> anyhow::Result<Arc<Self>> {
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
        Ok(Arc::new(Self { session, dir, meta: Mutex::new(meta), pending: Mutex::new(HashMap::new()) }))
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
            let bytes = std::fs::read(source).map_err(|e| format!("مقدرتش أقرا ملف التورنت: {e}"))?;
            AddTorrent::from_bytes(bytes)
        };
        let opts = AddTorrentOptions { list_only: true, ..Default::default() };
        let resp = tokio::time::timeout(Duration::from_secs(180), self.session.add_torrent(add, Some(opts)))
            .await
            .map_err(|_| "مفيش حد شايل التورنت ده دلوقتي (3 دقايق ومحدش رد). جرّب تاني بعدين أو جرّب رابط تاني".to_string())?
            .map_err(|e| explain(&e))?;
        let list = match resp {
            AddTorrentResponse::ListOnly(l) => l,
            AddTorrentResponse::AlreadyManaged(..) => return Err("التورنت ده موجود في القايمة خلاص".into()),
            AddTorrentResponse::Added(..) => return Err("حصلت حاجة غريبة، جرّب تاني".into()),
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
            .ok_or_else(|| "افتح التورنت تاني".to_string())?;
        let dir = req.dir.filter(|d| !d.trim().is_empty()).unwrap_or_else(|| default_dir.to_string());
        let opts = AddTorrentOptions {
            only_files: (!req.files.is_empty()).then_some(req.files),
            output_folder: Some(dir),
            overwrite: true,
            ..Default::default()
        };
        let resp = self.session.add_torrent(AddTorrent::from_bytes(bytes), Some(opts)).await.map_err(|e| explain(&e))?;
        let handle = resp.into_handle().ok_or_else(|| "مقدرتش أضيف التورنت".to_string())?;
        let hash = handle.info_hash().as_string();
        self.meta
            .lock()
            .unwrap()
            .insert(hash.clone(), Meta { source, created_at: now(), finished_at: None });
        self.save_meta();
        Ok(self.view(&handle))
    }

    fn find(&self, id: &str) -> Result<Arc<ManagedTorrent>, String> {
        let hash = id.strip_prefix(PREFIX).unwrap_or(id);
        self.session
            .with_torrents(|all| all.map(|(_, t)| t.clone()).find(|t| t.info_hash().as_string() == hash))
            .ok_or_else(|| "التورنت ده مش موجود".to_string())
    }

    pub async fn pause(&self, id: &str) -> Result<TorrentView, String> {
        let t = self.find(id)?;
        if !t.is_paused() {
            self.session.pause(&t).await.map_err(|e| explain(&e))?;
        }
        Ok(self.view(&t))
    }

    pub async fn resume(&self, id: &str) -> Result<TorrentView, String> {
        let t = self.find(id)?;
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

    pub fn list(&self) -> Vec<TorrentView> {
        let all: Vec<_> = self.session.with_torrents(|all| all.map(|(_, t)| t.clone()).collect());
        all.iter().map(|t| self.view(t)).collect()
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
        let status = if stats.error.is_some() {
            "failed"
        } else if stats.finished {
            "completed"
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
            torrent: TorrentLive { peers, files, selected, eta },
        }
    }

    /// Sends every torrent's progress to the window once a second, and stops
    /// sharing a torrent once it is complete.
    pub fn watch(self: &Arc<Self>, app: AppHandle, on_finish: impl Fn(&TorrentView) + Send + 'static) {
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut last: HashMap<String, (&'static str, u64)> = HashMap::new();
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let all: Vec<_> = me.session.with_torrents(|all| all.map(|(_, t)| t.clone()).collect());
                let mut seen = HashSet::new();
                for t in all {
                    let mut view = me.view(&t);
                    seen.insert(view.id.clone());
                    if view.status == "completed" && !t.is_paused() {
                        // Done: stop uploading to others.
                        let _ = me.session.pause(&t).await;
                        let hash = t.info_hash().as_string();
                        let first = {
                            let mut meta = me.meta.lock().unwrap();
                            let m = meta.entry(hash).or_default();
                            let first = m.finished_at.is_none();
                            if first {
                                m.finished_at = Some(now());
                            }
                            first
                        };
                        if first {
                            me.save_meta();
                            view = me.view(&t);
                            on_finish(&view);
                        }
                    }
                    let key = (view.status, view.downloaded);
                    let changed = last.get(&view.id) != Some(&key) || view.status == "downloading";
                    if changed {
                        last.insert(view.id.clone(), key);
                        let _ = app.emit("download", &view);
                    }
                }
                last.retain(|id, _| seen.contains(id));
            }
        });
    }
}

fn explain(e: &anyhow::Error) -> String {
    explain_text(&format!("{e:#}"))
}

/// librqbit's errors in words a person can act on.
fn explain_text(e: &str) -> String {
    let low = e.to_lowercase();
    if low.contains("invalid magnet") || low.contains("magnet") && low.contains("parse") {
        "رابط الـ magnet ده مش سليم".into()
    } else if low.contains("bencode") || low.contains("deserializ") {
        "ملف التورنت ده بايظ أو مش ملف تورنت".into()
    } else if low.contains("no space") || low.contains("disk full") {
        "المساحة على الهارد خلصت".into()
    } else if low.contains("access is denied") || low.contains("permission denied") {
        "الويندوز مش مخلّيني أكتب في الفولدر ده، اختار فولدر تاني".into()
    } else {
        format!("التورنت فشل: {e}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let t = Torrents::start(&base.join("data"), out.clone()).await.unwrap();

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
