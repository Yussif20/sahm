//! Video sites (YouTube and the ~1800 others yt-dlp knows).
//!
//! yt-dlp only *finds* the real media streams of a page. When they are plain
//! HTTP files, Sahm's own engine downloads them (many connections, pause,
//! speed limits) and ffmpeg joins video and audio at the end. Streams cut into
//! fragments (HLS/DASH) or tied to cookies are left to yt-dlp's own downloader.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

fn missing() -> String {
    tr!("أدوات الفيديو مش متسطّبة", "The video tools aren't installed")
}
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(120);

// ---------- tools ----------

pub struct Tools {
    pub ytdlp: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    /// yt-dlp needs a JavaScript runtime for YouTube's signature puzzles.
    pub deno: Option<PathBuf>,
    pub node: Option<PathBuf>,
    /// Sent with every request yt-dlp makes: the browser's Referer, cookies
    /// and User-Agent for a video caught in a page.
    pub headers: Vec<(String, String)>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolsStatus {
    pub ytdlp: Option<String>,
    pub ytdlp_version: Option<String>,
    pub ffmpeg: bool,
    pub js_runtime: Option<String>,
    /// Sahm can download the missing tools itself on this system.
    pub can_install: bool,
}

pub fn tools_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("tools")
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let file = exe(name);
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(&file)).find(|f| f.is_file())
}

/// Sahm's own copies first (kept up to date), then whatever is on the PATH.
pub fn find(data_dir: &Path) -> Tools {
    let own = |n: &str| {
        let p = tools_dir(data_dir).join(exe(n));
        p.is_file().then_some(p)
    };
    Tools {
        ytdlp: own("yt-dlp").or_else(|| which("yt-dlp")),
        ffmpeg: own("ffmpeg").or_else(|| which("ffmpeg")),
        deno: own("deno").or_else(|| which("deno")),
        node: which("node"),
        headers: Vec::new(),
    }
}

fn command(program: &Path) -> Command {
    let mut c = Command::new(program);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flashing up
    c
}

impl Tools {
    fn ytdlp(&self) -> Result<Command, String> {
        let mut c = command(self.ytdlp.as_deref().ok_or_else(missing)?);
        c.args(["--no-update", "--no-warnings", "--no-playlist", "--encoding", "utf-8"]);
        if let Some(f) = &self.ffmpeg {
            c.arg("--ffmpeg-location").arg(f);
        }
        if let Some(d) = &self.deno {
            c.arg("--js-runtimes").arg(format!("deno:{}", d.display()));
        } else if let Some(n) = &self.node {
            c.arg("--js-runtimes").arg(format!("node:{}", n.display()));
        }
        for (k, v) in &self.headers {
            c.arg("--add-header").arg(format!("{k}:{v}"));
        }
        Ok(c)
    }

    pub async fn status(&self) -> ToolsStatus {
        let mut version = None;
        if let Some(y) = &self.ytdlp {
            let mut c = command(y);
            c.arg("--version");
            if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(20), c.output()).await {
                version = Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
                    .filter(|v| !v.is_empty());
            }
        }
        ToolsStatus {
            ytdlp: self.ytdlp.as_ref().map(|p| p.display().to_string()),
            ytdlp_version: version,
            ffmpeg: self.ffmpeg.is_some(),
            js_runtime: if self.deno.is_some() {
                Some("deno".into())
            } else {
                self.node.as_ref().map(|_| "node".into())
            },
            can_install: cfg!(all(windows, target_arch = "x86_64")),
        }
    }
}

/// Downloads yt-dlp (always: it must stay current to keep up with the
/// sites), plus ffmpeg and deno when the system has none.
pub async fn install(
    client: &reqwest::Client,
    data_dir: &Path,
    mut on: impl FnMut(&str, u64, Option<u64>),
) -> Result<(), String> {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return Err(tr!("التسطيب التلقائي على ويندوز بس دلوقتي. سطّب yt-dlp و ffmpeg من مدير الحزم", "Automatic install is Windows-only for now. Install yt-dlp and ffmpeg from your package manager").into());
    }
    let dir = tools_dir(data_dir);
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    let have = find(data_dir);

    fetch(client, "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe", &dir.join("yt-dlp.exe"), |d, t| on("yt-dlp", d, t)).await?;
    if have.ffmpeg.is_none() {
        let zip = dir.join("ffmpeg.zip");
        fetch(client, "https://github.com/yt-dlp/FFmpeg-Builds/releases/latest/download/ffmpeg-master-latest-win64-gpl.zip", &zip, |d, t| on("ffmpeg", d, t)).await?;
        unzip(&zip, &dir, &["ffmpeg.exe", "ffprobe.exe"]).await?;
    }
    if have.deno.is_none() {
        let zip = dir.join("deno.zip");
        fetch(client, "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip", &zip, |d, t| on("deno", d, t)).await?;
        unzip(&zip, &dir, &["deno.exe"]).await?;
    }
    Ok(())
}

/// Downloads a tool over several connections (GitHub slows each one down).
async fn fetch(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    mut on: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    const PARTS: u64 = 8;
    let name = dest.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let fail = move |e: String| tr!("مش قادر أحمّل {name}: {e}", "Can't download {name}: {e}");

    // Follow the redirect once and learn the size.
    let probe = client
        .get(url)
        .header(reqwest::header::RANGE, "bytes=0-0")
        .send()
        .await
        .map_err(|e| fail(e.to_string()))?;
    if !probe.status().is_success() {
        return Err(fail(probe.status().to_string()));
    }
    let real_url = probe.url().to_string();
    let total = (probe.status() == reqwest::StatusCode::PARTIAL_CONTENT)
        .then(|| probe.headers().get(reqwest::header::CONTENT_RANGE)?.to_str().ok()?.rsplit('/').next()?.parse::<u64>().ok())
        .flatten();
    drop(probe);

    let tmp = dest.with_extension("download");
    let file = tokio::fs::File::create(&tmp).await.map_err(|e| fail(e.to_string()))?;
    let done = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));

    // Each part keeps its own position, so a dropped connection continues where it stopped.
    let ranges: Vec<(u64, u64)> = match total {
        Some(t) if t >= PARTS * 512 * 1024 => {
            file.set_len(t).await.map_err(|e| fail(e.to_string()))?;
            let size = t / PARTS;
            (0..PARTS).map(|i| (i * size, if i == PARTS - 1 { t - 1 } else { (i + 1) * size - 1 })).collect()
        }
        _ => vec![(0, u64::MAX)], // small or unknown size: one plain request
    };
    drop(file);

    let mut jobs = Vec::new();
    for (start, end) in ranges {
        let (client, url, tmp, done) = (client.clone(), real_url.clone(), tmp.clone(), done.clone());
        jobs.push(tokio::spawn(async move {
            use tokio::io::AsyncSeekExt;
            let mut file = tokio::fs::OpenOptions::new().write(true).open(&tmp).await.map_err(|e| e.to_string())?;
            let mut pos = start;
            let mut last_err = String::new();
            for attempt in 0..6u32 {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_secs(u64::from(attempt))).await;
                }
                let mut req = client.get(&url);
                if end != u64::MAX {
                    req = req.header(reqwest::header::RANGE, format!("bytes={pos}-{end}"));
                }
                let resp = match req.send().await {
                    Ok(r) if r.status().is_success() => r,
                    Ok(r) => {
                        last_err = r.status().to_string();
                        continue;
                    }
                    Err(e) => {
                        last_err = e.to_string();
                        continue;
                    }
                };
                file.seek(std::io::SeekFrom::Start(pos)).await.map_err(|e| e.to_string())?;
                let mut stream = resp.bytes_stream();
                let mut broke = false;
                while let Some(chunk) = stream.next().await {
                    match chunk {
                        Ok(c) => {
                            file.write_all(&c).await.map_err(|e| e.to_string())?;
                            pos += c.len() as u64;
                            done.fetch_add(c.len() as u64, Ordering::Relaxed);
                        }
                        Err(e) => {
                            last_err = e.to_string();
                            broke = true;
                            break;
                        }
                    }
                }
                if !broke && (end == u64::MAX || pos > end) {
                    file.flush().await.map_err(|e| e.to_string())?;
                    return Ok(());
                }
                if end == u64::MAX {
                    // No ranges: start the whole thing over.
                    done.fetch_sub(pos, Ordering::Relaxed);
                    pos = 0;
                    file.set_len(0).await.map_err(|e| e.to_string())?;
                }
            }
            Err(last_err)
        }));
    }

    let all = futures_util::future::join_all(jobs);
    tokio::pin!(all);
    let results = loop {
        tokio::select! {
            r = &mut all => break r,
            _ = tokio::time::sleep(Duration::from_millis(250)) => on(done.load(Ordering::Relaxed), total),
        }
    };
    for r in results {
        r.map_err(|e| fail(e.to_string()))?.map_err(&fail)?;
    }
    on(done.load(Ordering::Relaxed), total);
    let _ = tokio::fs::remove_file(dest).await;
    tokio::fs::rename(&tmp, dest).await.map_err(|e| fail(e.to_string()))
}

/// Pulls the named files (wherever they sit in the archive) into `dir`.
async fn unzip(zip: &Path, dir: &Path, wanted: &'static [&'static str]) -> Result<(), String> {
    let (zip, dir) = (zip.to_path_buf(), dir.to_path_buf());
    tokio::task::spawn_blocking(move || {
        let file = std::fs::File::open(&zip).map_err(|e| e.to_string())?;
        let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
        let mut found = 0;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
            let name = entry.name().map_err(|e| e.to_string())?.into_owned();
            let base = name.rsplit('/').next().unwrap_or("").to_string();
            if wanted.contains(&base.as_str()) {
                let mut out = std::fs::File::create(dir.join(&base)).map_err(|e| e.to_string())?;
                std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
                found += 1;
            }
        }
        drop(archive);
        let _ = std::fs::remove_file(&zip);
        if found == 0 {
            return Err(tr!("الملف المضغوط مفيهوش {}", "The archive doesn't contain {}", wanted.join(", ")));
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- reading a page ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoInfo {
    pub url: String,
    pub title: String,
    pub thumbnail: Option<String>,
    pub duration: Option<f64>,
    pub uploader: Option<String>,
    pub site: Option<String>,
    pub options: Vec<VideoOption>,
    pub subtitles: Vec<SubOption>,
    /// Set when the link is a playlist / channel / season: its videos.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<Vec<PlaylistEntry>>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistEntry {
    pub url: String,
    pub title: String,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct VideoOption {
    pub label: String,
    /// yt-dlp format selector.
    pub format: String,
    pub audio_only: bool,
    pub ext: String,
    pub size: Option<u64>,
    /// Saved as MP3 after downloading.
    #[serde(default)]
    pub mp3: bool,
}

async fn dump(tools: &Tools, url: &str, format: Option<&str>) -> Result<Value, String> {
    let info = run_json(tools, url, format, false).await?;
    if info["_type"] == "playlist" {
        return Err(tr!("الرابط ده قايمة تشغيل؛ افتح فيديو واحد منها", "This link is a playlist; open one video from it").into());
    }
    Ok(info)
}

/// `playlist`: read a playlist's list of videos only (fast), not each video.
async fn run_json(tools: &Tools, url: &str, format: Option<&str>, playlist: bool) -> Result<Value, String> {
    let mut c = tools.ytdlp()?;
    c.arg("-J");
    if playlist {
        // A playlist is listed without opening each video; a single video
        // (even one inside a list, thanks to --no-playlist) comes back whole.
        c.arg("--flat-playlist");
    }
    if let Some(f) = format {
        c.arg("-f").arg(f);
    }
    c.arg("--").arg(url); // a "URL" can never pose as an option
    let out = tokio::time::timeout(EXTRACT_TIMEOUT, c.output())
        .await
        .map_err(|_| tr!("yt-dlp أخد وقت أطول من اللازم، جرّب تاني", "yt-dlp took too long, try again").to_string())?
        .map_err(|e| tr!("مش قادر أشغّل yt-dlp: {e}", "Can't run yt-dlp: {e}"))?;
    if !out.status.success() {
        return Err(ytdlp_error(&String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| tr!("رد yt-dlp مش مفهوم: {e}", "Couldn't understand yt-dlp's answer: {e}"))
}

/// The videos of a flat playlist dump (nested playlists, like a channel's
/// tabs, are opened one level down).
fn playlist_entries(info: &Value) -> Vec<PlaylistEntry> {
    let mut out = Vec::new();
    for e in info["entries"].as_array().into_iter().flatten() {
        if e["_type"] == "playlist" || e["entries"].is_array() {
            out.extend(playlist_entries(e));
            continue;
        }
        let url = [&e["url"], &e["webpage_url"], &e["original_url"]]
            .into_iter()
            .filter_map(|v| v.as_str())
            .find(|u| u.starts_with("http://") || u.starts_with("https://"));
        let Some(url) = url else { continue };
        let thumbnail = e["thumbnails"]
            .as_array()
            .and_then(|t| t.last())
            .and_then(|t| t["url"].as_str())
            .or_else(|| e["thumbnail"].as_str())
            .filter(|t| t.starts_with("https://"))
            .map(str::to_string);
        out.push(PlaylistEntry {
            url: url.to_string(),
            title: e["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("").to_string(),
            duration: e["duration"].as_f64(),
            thumbnail,
        });
    }
    for (i, e) in out.iter_mut().enumerate() {
        if e.title.is_empty() {
            e.title = tr!("فيديو {}", "Video {}", i + 1);
        }
    }
    out
}

/// One quality for every video of a playlist: the best up to a height.
fn playlist_options() -> Vec<VideoOption> {
    let mut v: Vec<VideoOption> = [1080, 720, 480, 360]
        .into_iter()
        .map(|h| VideoOption {
            label: format!("{h}p"),
            format: format!("bv*[height<={h}][ext=mp4]+ba[ext=m4a]/bv*[height<={h}]+ba/b[height<={h}]/b"),
            audio_only: false,
            ext: "mp4".into(),
            size: None,
            mp3: false,
        })
        .collect();
    v.insert(0, VideoOption {
        label: tr!("أحسن جودة", "Best quality").into(),
        format: "bv*[ext=mp4]+ba[ext=m4a]/bv*+ba/b".into(),
        audio_only: false,
        ext: "mp4".into(),
        size: None,
        mp3: false,
    });
    v.push(VideoOption {
        label: tr!("صوت بس", "Audio only").into(),
        format: "ba[ext=m4a]/ba".into(),
        audio_only: true,
        ext: "m4a".into(),
        size: None,
        mp3: false,
    });
    v.push(mp3_option());
    v
}

fn ytdlp_error(stderr: &str) -> String {
    let line = stderr
        .lines()
        .rev()
        .find(|l| l.contains("ERROR"))
        .or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("")
        .trim();
    let line = line.split_once("ERROR:").map_or(line, |(_, r)| r).trim();
    let lower = line.to_lowercase();
    if lower.contains("unsupported url") {
        tr!("الموقع ده مش مدعوم أو الصفحة مفيهاش فيديو", "This site isn't supported or the page has no video").into()
    } else if lower.contains("sign in") || lower.contains("login") || lower.contains("cookies") {
        tr!("الفيديو محتاج تسجيل دخول: {line}", "The video needs a sign-in: {line}")
    } else if lower.contains("private") {
        tr!("الفيديو ده خاص: {line}", "This video is private: {line}")
    } else if line.is_empty() {
        tr!("yt-dlp فشل من غير ما يقول السبب", "yt-dlp failed without saying why").into()
    } else {
        format!("yt-dlp: {line}")
    }
}

fn size_of(f: &Value) -> Option<u64> {
    ["filesize", "filesize_approx"]
        .iter()
        .find_map(|k| f[*k].as_u64().or_else(|| f[*k].as_f64().map(|x| x as u64)))
}

/// Like `size_of`, else bitrate × duration (streaming formats report no size).
fn estimate(f: &Value, duration: Option<f64>) -> Option<u64> {
    size_of(f).or_else(|| {
        let kbps = f["tbr"].as_f64().filter(|x| *x > 0.0)?;
        Some((kbps * 125.0 * duration.filter(|d| *d > 0.0)?) as u64)
    })
}

fn has(f: &Value, codec: &str) -> bool {
    matches!(f[codec].as_str(), Some(c) if c != "none")
}

/// The container that can hold this video and audio without re-encoding.
fn merged_ext(video: &str, audio: &str) -> String {
    match (video, audio) {
        ("mp4", "m4a" | "mp4") => "mp4",
        ("webm", "webm") => "webm",
        _ => "mkv",
    }
    .into()
}

/// The choices shown to the user, best quality first, then audio only.
fn options(info: &Value) -> Vec<VideoOption> {
    let single = [info.clone()];
    let formats: Vec<&Value> = info["formats"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_else(|| single.iter().collect());
    let usable: Vec<&Value> = formats
        .into_iter()
        .filter(|f| f["ext"] != "mhtml" && f["url"].is_string())
        .collect();

    let num = |f: &Value, k: &str| f[k].as_f64().unwrap_or(0.0);
    let duration = info["duration"].as_f64();
    let size_of = |f: &Value| estimate(f, duration);
    let best_audio = usable
        .iter()
        .filter(|f| has(f, "acodec") && !has(f, "vcodec"))
        .max_by(|a, b| {
            let key = |f: &Value| (f["ext"] == "m4a", num(f, "abr").max(num(f, "tbr")));
            key(a).partial_cmp(&key(b)).unwrap()
        })
        .copied();
    let height = |f: &Value| f["height"].as_u64().unwrap_or(0);
    let videos: Vec<&Value> =
        usable.iter().copied().filter(|f| has(f, "vcodec") && height(f) > 0).collect();

    let mut heights: Vec<u64> = videos.iter().map(|f| height(f)).collect();
    heights.sort_unstable_by(|a, b| b.cmp(a));
    heights.dedup();

    let mut out = Vec::new();
    for h in heights {
        // Mirror the selector below: a video-only stream plus the best audio,
        // mp4 preferred (it plays everywhere); else a stream that has both.
        let only_video = videos
            .iter()
            .filter(|f| height(f) == h && !has(f, "acodec"))
            .max_by(|a, b| {
                let key = |f: &Value| (f["ext"] == "mp4", num(f, "tbr"));
                key(a).partial_cmp(&key(b)).unwrap()
            });
        let (size, ext) = match (only_video, best_audio) {
            (Some(v), Some(a)) => (
                size_of(v).zip(size_of(a)).map(|(x, y)| x + y),
                merged_ext(v["ext"].as_str().unwrap_or(""), a["ext"].as_str().unwrap_or("")),
            ),
            _ => {
                let Some(both) = videos
                    .iter()
                    .filter(|f| height(f) == h && has(f, "acodec"))
                    .max_by(|a, b| num(a, "tbr").partial_cmp(&num(b, "tbr")).unwrap())
                else {
                    continue;
                };
                (size_of(both), both["ext"].as_str().unwrap_or("mp4").to_string())
            }
        };
        out.push(VideoOption {
            label: format!("{h}p"),
            format: format!(
                "bv[height={h}][ext=mp4]+ba[ext=m4a]/bv[height={h}]+ba/b[height={h}]/bv*[height={h}]+ba"
            ),
            audio_only: false,
            ext,
            size,
            mp3: false,
        });
    }
    if out.is_empty() && !usable.is_empty() {
        // Sites that don't report resolutions.
        out.push(VideoOption {
            label: tr!("أحسن جودة", "Best quality").into(),
            format: "bv*+ba/b".into(),
            audio_only: false,
            ext: info["ext"].as_str().unwrap_or("mp4").to_string(),
            size: size_of(info),
            mp3: false,
        });
    }
    if let Some(a) = best_audio {
        out.push(VideoOption {
            label: tr!("صوت بس", "Audio only").into(),
            format: "ba[ext=m4a]/ba".into(),
            audio_only: true,
            ext: a["ext"].as_str().unwrap_or("m4a").to_string(),
            size: size_of(a),
            mp3: false,
        });
        out.push(mp3_option());
    }
    out
}

fn mp3_option() -> VideoOption {
    VideoOption {
        label: "MP3".into(),
        format: "ba[ext=m4a]/ba/b".into(),
        audio_only: true,
        ext: "mp3".into(),
        size: None,
        mp3: true,
    }
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct SubOption {
    pub lang: String,
    pub name: String,
}

/// Subtitles the video has; auto-made ones only for Arabic and English
/// (sites like YouTube auto-translate into every language, mostly badly).
fn subtitle_options(info: &Value) -> Vec<SubOption> {
    let mut out: Vec<SubOption> = Vec::new();
    let name_of = |lang: &str, list: &Value| {
        list.as_array()
            .and_then(|a| a.iter().find_map(|f| f["name"].as_str()))
            .filter(|n| !n.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| lang.to_string())
    };
    if let Some(subs) = info["subtitles"].as_object() {
        let mut keys: Vec<&String> = subs.keys().filter(|k| *k != "live_chat").collect();
        // Arabic and English first.
        keys.sort_by_key(|k| (!k.starts_with("ar"), !k.starts_with("en"), (*k).clone()));
        for k in keys {
            out.push(SubOption { lang: k.clone(), name: name_of(k, &subs[k.as_str()]) });
        }
    }
    if let Some(auto) = info["automatic_captions"].as_object() {
        for lang in ["ar", "en"] {
            if auto.contains_key(lang) && !out.iter().any(|s| s.lang == lang) {
                out.push(SubOption { lang: lang.into(), name: tr!("{} (تلقائية)", "{} (auto)", name_of(lang, &auto[lang])) });
            }
        }
    }
    out
}

/// Saves the subtitles in `lang` as `<stem>.<lang>.srt`.
pub async fn subtitles(tools: &Tools, page: &str, lang: &str, stem: &Path) -> Result<(), String> {
    let mut c = tools.ytdlp()?;
    // yt-dlp reads % in -o as a template: keep the file's own % literal.
    let template = format!("{}.%(ext)s", stem.to_string_lossy().replace('%', "%%"));
    c.args(["--skip-download", "--write-subs", "--write-auto-subs", "--sub-langs", lang]);
    if tools.ffmpeg.is_some() {
        c.args(["--convert-subs", "srt"]);
    }
    c.arg("-o").arg(template).arg("--").arg(page);
    let out = tokio::time::timeout(EXTRACT_TIMEOUT, c.output())
        .await
        .map_err(|_| tr!("الترجمة أخدت وقت أطول من اللازم", "The subtitles took too long").to_string())?
        .map_err(|e| tr!("مش قادر أشغّل yt-dlp: {e}", "Can't run yt-dlp: {e}"))?;
    if !out.status.success() {
        return Err(tr!("ما قدرتش أحمّل الترجمة: {}", "Couldn't download the subtitles: {}", ytdlp_error(&String::from_utf8_lossy(&out.stderr))));
    }
    let dir = stem.parent().unwrap_or(Path::new("."));
    let base = format!("{}.", stem.file_name().unwrap_or_default().to_string_lossy());
    let found = std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        n.starts_with(&base) && (n.ends_with(".srt") || n.ends_with(".vtt") || n.ends_with(".ass"))
    });
    if found {
        Ok(())
    } else {
        Err(tr!("مفيش ترجمة ({lang}) للفيديو ده", "No ({lang}) subtitles for this video"))
    }
}

/// Re-encodes any audio (or video's audio) to an MP3.
pub async fn to_mp3(ffmpeg: &Path, input: &Path, out: &Path) -> Result<(), String> {
    let tmp = out.with_extension("mp3.tmp");
    let mut c = command(ffmpeg);
    c.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(input)
        .args(["-vn", "-c:a", "libmp3lame", "-q:a", "2", "-f", "mp3"])
        .arg(&tmp);
    let res = c.output().await.map_err(|e| tr!("مش قادر أشغّل ffmpeg: {e}", "Can't run ffmpeg: {e}"))?;
    if !res.status.success() {
        let _ = tokio::fs::remove_file(&tmp).await;
        let err = String::from_utf8_lossy(&res.stderr);
        return Err(tr!("ما اتحولش لـ MP3: {}", "Not converted to MP3: {}", err.lines().last().unwrap_or("").trim()));
    }
    tokio::fs::rename(&tmp, out).await.map_err(|e| tr!("ما اتحولش لـ MP3: {e}", "Not converted to MP3: {e}"))
}

pub async fn info(tools: &Tools, url: &str) -> Result<VideoInfo, String> {
    let text = |info: &Value, k: &str| info[k].as_str().map(str::to_string).filter(|s| !s.is_empty());
    let info = run_json(tools, url, None, true).await?;
    if info["_type"] == "playlist" {
        let entries = playlist_entries(&info);
        if entries.is_empty() {
            return Err(tr!("القايمة دي فاضية أو مش قادر أقرا الفيديوهات اللي فيها", "This playlist is empty or its videos can't be read").into());
        }
        return Ok(VideoInfo {
            url: url.to_string(),
            title: text(&info, "title").unwrap_or_else(|| "playlist".into()),
            thumbnail: entries.iter().find_map(|e| e.thumbnail.clone()),
            duration: None,
            uploader: text(&info, "uploader").or_else(|| text(&info, "channel")),
            site: text(&info, "extractor_key"),
            options: playlist_options(),
            subtitles: vec![
                SubOption { lang: "ar".into(), name: tr!("عربي (لو موجودة)", "Arabic (if any)").into() },
                SubOption { lang: "en".into(), name: tr!("English (لو موجودة)", "English (if any)").into() },
            ],
            entries: Some(entries),
        });
    }
    let options = options(&info);
    if options.is_empty() {
        return Err(tr!("مش لاقي فيديو ينفع يتحمّل في الصفحة دي", "No downloadable video found on this page").into());
    }
    Ok(VideoInfo {
        url: url.to_string(),
        title: text(&info, "title").unwrap_or_else(|| "video".into()),
        thumbnail: text(&info, "thumbnail"),
        duration: info["duration"].as_f64(),
        uploader: text(&info, "uploader").or_else(|| text(&info, "channel")),
        site: text(&info, "extractor_key"),
        options,
        subtitles: subtitle_options(&info),
        entries: None,
    })
}

// ---------- downloading ----------

pub struct Stream {
    pub format_id: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub ext: String,
    pub size: Option<u64>,
    /// A plain HTTP file Sahm's engine can fetch itself.
    pub direct: bool,
}

pub struct Resolved {
    pub title: String,
    /// Extension of the final file.
    pub ext: String,
    pub streams: Vec<Stream>,
}

/// Fresh media links for a chosen quality (they expire after a few hours,
/// so this runs every time a download starts or resumes).
pub async fn resolve(tools: &Tools, url: &str, format: &str) -> Result<Resolved, String> {
    let info = dump(tools, url, Some(format)).await?;
    let list: Vec<Value> = info["requested_formats"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| vec![info.clone()]);
    let streams: Vec<Stream> = list
        .iter()
        .map(|f| {
            let mut headers: Vec<(String, String)> = f["http_headers"]
                .as_object()
                .map(|h| {
                    h.iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            // Cookies the site set while yt-dlp read the page.
            if let Some(c) = f["cookies"].as_str().map(cookie_header).filter(|c| !c.is_empty()) {
                headers.push(("Cookie".into(), c));
            }
            headers.retain(|(_, v)| reqwest::header::HeaderValue::from_str(v).is_ok());
            let protocol = f["protocol"].as_str().unwrap_or("");
            Stream {
                format_id: f["format_id"].as_str().unwrap_or("").to_string(),
                url: f["url"].as_str().unwrap_or("").to_string(),
                headers,
                ext: f["ext"].as_str().unwrap_or("mp4").to_string(),
                size: size_of(f),
                direct: matches!(protocol, "http" | "https") && f["url"].is_string(),
            }
        })
        .collect();
    if streams.is_empty() {
        return Err(tr!("مش لاقي الجودة دي", "That quality isn't available").into());
    }
    let ext = match streams.as_slice() {
        [one] => one.ext.clone(),
        [v, a, ..] => merged_ext(&v.ext, &a.ext),
        [] => unreachable!(),
    };
    Ok(Resolved {
        title: info["title"].as_str().unwrap_or("video").to_string(),
        ext,
        streams,
    })
}

/// yt-dlp lists cookies Set-Cookie style ("a=1; Domain=x; Path=/; b=2; ...");
/// a request wants just "a=1; b=2".
fn cookie_header(raw: &str) -> String {
    const ATTRS: [&str; 8] =
        ["domain", "path", "expires", "max-age", "samesite", "secure", "httponly", "comment"];
    raw.split(';')
        .filter_map(|p| {
            let (k, v) = p.trim().split_once('=')?;
            let k = k.trim();
            (!k.is_empty() && !ATTRS.contains(&k.to_ascii_lowercase().as_str()))
                .then(|| format!("{k}={}", v.trim()))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Joins the downloaded streams into one file without re-encoding.
pub async fn merge(ffmpeg: &Path, inputs: &[PathBuf], out: &Path, ext: &str) -> Result<(), String> {
    let mut c = command(ffmpeg);
    c.args(["-hide_banner", "-loglevel", "error", "-y"]);
    for i in inputs {
        c.arg("-i").arg(i);
    }
    for i in 0..inputs.len() {
        c.arg("-map").arg(i.to_string());
    }
    let muxer = match ext {
        "mp4" | "m4a" => "mp4",
        "webm" => "webm",
        _ => "matroska",
    };
    c.args(["-c", "copy", "-f", muxer]).arg(out);
    let res = c.output().await.map_err(|e| tr!("مش قادر أشغّل ffmpeg: {e}", "Can't run ffmpeg: {e}"))?;
    if !res.status.success() {
        let err = String::from_utf8_lossy(&res.stderr);
        let _ = tokio::fs::remove_file(out).await;
        return Err(tr!("ffmpeg فشل يدمج الصوت مع الصورة: {}", "ffmpeg failed to merge audio and video: {}",
            err.lines().last().unwrap_or("").trim()
        ));
    }
    Ok(())
}

pub struct Progress {
    pub done: u64,
    pub total: Option<u64>,
    pub speed: u64,
}

/// Lets yt-dlp download by itself (fragmented streams). Ok(None) = stopped.
pub async fn download_with_ytdlp(
    tools: &Tools,
    url: &str,
    format: &str,
    out_stem: &Path,
    merge_ext: &str,
    connections: usize,
    stop: &AtomicBool,
    mut on: impl FnMut(Progress),
) -> Result<Option<PathBuf>, String> {
    let mut c = tools.ytdlp()?;
    let template = format!("{}.%(ext)s", out_stem.display().to_string().replace('%', "%%"));
    c.args(["-f", format, "-N"])
        .arg(connections.clamp(1, 16).to_string())
        .args(["--newline", "--progress", "--no-simulate", "--no-mtime"])
        .args(["--progress-template", "download:SAHM %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s %(progress.speed)s %(info.format_id)s"])
        .args(["--print", "after_move:SAHMFILE %(filepath)s", "--merge-output-format", merge_ext, "-o"])
        .arg(template)
        .arg("--")
        .arg(url);
    let mut child = c.spawn().map_err(|e| tr!("مش قادر أشغّل yt-dlp: {e}", "Can't run yt-dlp: {e}"))?;

    // Read both pipes: progress can arrive on either.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(bool, String)>();
    for (is_err, pipe) in [
        (false, child.stdout.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)),
        (true, child.stderr.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)),
    ] {
        let Some(pipe) = pipe else { continue };
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(pipe).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let _ = tx.send((is_err, l));
            }
        });
    }
    drop(tx);

    // Latest (done, total) of each format: video and audio download one
    // after the other, and with parallel fragments the count can dip.
    let mut per_format: Vec<(String, u64, Option<u64>)> = Vec::new();
    let mut file = None;
    let mut errors = String::new();
    loop {
        tokio::select! {
            msg = rx.recv() => {
                let Some((is_err, line)) = msg else { break };
                if let Some(rest) = line.strip_prefix("SAHM ") {
                    let parts: Vec<&str> = rest.split(' ').collect();
                    let num = |i: usize| parts.get(i).and_then(|x| x.parse::<f64>().ok());
                    let done = num(0).unwrap_or(0.0) as u64;
                    let total = num(1).or(num(2)).map(|x| x as u64);
                    let id = parts.get(4).unwrap_or(&"").to_string();
                    match per_format.iter_mut().find(|f| f.0 == id) {
                        Some(f) => {
                            f.1 = f.1.max(done);
                            f.2 = total.or(f.2);
                        }
                        None => per_format.push((id, done, total)),
                    }
                    on(Progress {
                        done: per_format.iter().map(|f| f.1).sum(),
                        total: per_format.iter().map(|f| f.2).sum::<Option<u64>>(),
                        speed: num(3).unwrap_or(0.0) as u64,
                    });
                } else if let Some(p) = line.strip_prefix("SAHMFILE ") {
                    file = Some(PathBuf::from(p.trim()));
                } else if is_err {
                    errors.push_str(&line);
                    errors.push('\n');
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(300)) => {
                if stop.load(Ordering::SeqCst) {
                    let _ = child.kill().await;
                    return Ok(None);
                }
            }
        }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    if stop.load(Ordering::SeqCst) {
        return Ok(None);
    }
    if !status.success() {
        return Err(ytdlp_error(&errors));
    }
    file.map(Some).ok_or_else(|| tr!("yt-dlp خلص بس مش عارف الملف اتحفظ فين", "yt-dlp finished but the saved file can't be found").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_quality_options() {
        let info = serde_json::json!({
            "ext": "mp4",
            "formats": [
                {"format_id": "sb0", "ext": "mhtml", "url": "x"},
                {"format_id": "18", "ext": "mp4", "url": "x", "vcodec": "avc1", "acodec": "mp4a", "height": 360, "filesize": 100, "tbr": 300.0},
                {"format_id": "137", "ext": "mp4", "url": "x", "vcodec": "avc1", "acodec": "none", "height": 1080, "filesize": 1000, "tbr": 4000.0},
                {"format_id": "248", "ext": "webm", "url": "x", "vcodec": "vp9", "acodec": "none", "height": 1080, "filesize": 900, "tbr": 3000.0},
                {"format_id": "140", "ext": "m4a", "url": "x", "vcodec": "none", "acodec": "mp4a", "abr": 128.0, "filesize": 50},
                {"format_id": "251", "ext": "webm", "url": "x", "vcodec": "none", "acodec": "opus", "abr": 160.0, "filesize": 60}
            ]
        });
        let o = options(&info);
        let labels: Vec<&str> = o.iter().map(|x| x.label.as_str()).collect();
        assert_eq!(labels, ["1080p", "360p", "صوت بس", "MP3"]);
        assert_eq!((o[0].ext.as_str(), o[0].size), ("mp4", Some(1050)));
        // 360p only exists with audio inside.
        assert_eq!((o[1].ext.as_str(), o[1].size), ("mp4", Some(100)));
        assert!(o[2].audio_only);
        assert_eq!(o[2].ext, "m4a");
    }

    /// SAHM_TEST_VIDEO = a playlist link.
    #[test]
    #[ignore]
    fn live_playlist() {
        let url = std::env::var("SAHM_TEST_VIDEO").unwrap();
        let dir = std::env::var("APPDATA").map(|a| std::path::PathBuf::from(a).join("com.sahm.downloader")).unwrap();
        let started = std::time::Instant::now();
        let info = tauri::async_runtime::block_on(info(&find(&dir), &url)).unwrap();
        let entries = info.entries.expect("not read as a playlist");
        println!("{} ({} videos) in {:.1}s", info.title, entries.len(), started.elapsed().as_secs_f64());
        for e in entries.iter().take(3) {
            println!("  {} | {} | {:?}", e.title, e.url, e.duration);
        }
    }

    #[test]
    fn reads_playlists() {
        let info = serde_json::json!({
            "_type": "playlist", "title": "Season 1",
            "entries": [
                {"url": "https://www.youtube.com/watch?v=a", "title": "Ep 1", "duration": 60.0,
                 "thumbnails": [{"url": "https://i.ytimg.com/s.jpg"}, {"url": "https://i.ytimg.com/b.jpg"}]},
                {"url": "b", "webpage_url": "https://site.test/b", "title": ""},
                {"url": "not-a-link"},
                {"_type": "playlist", "entries": [{"url": "https://site.test/c", "title": "Ep 3"}]}
            ]
        });
        let e = playlist_entries(&info);
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].thumbnail.as_deref(), Some("https://i.ytimg.com/b.jpg"));
        assert_eq!(e[1].url, "https://site.test/b");
        assert_eq!(e[1].title, "فيديو 2");
        assert_eq!(e[2].title, "Ep 3");
        assert_eq!(playlist_options().len(), 7);
        let subs = subtitle_options(&serde_json::json!({
            "subtitles": {"fr": [{"name": "French"}], "en": [{"name": "English"}], "live_chat": []},
            "automatic_captions": {"ar": [{"name": "Arabic"}], "en": [{}], "de": [{}]}
        }));
        let got: Vec<(&str, &str)> = subs.iter().map(|s| (s.lang.as_str(), s.name.as_str())).collect();
        assert_eq!(got, [("en", "English"), ("fr", "French"), ("ar", "Arabic (تلقائية)")]);
    }

    #[test]
    fn picks_container() {
        assert_eq!(merged_ext("mp4", "m4a"), "mp4");
        assert_eq!(merged_ext("webm", "webm"), "webm");
        assert_eq!(merged_ext("webm", "m4a"), "mkv");
    }

    /// Needs ffmpeg/ffprobe on the PATH.
    #[test]
    #[ignore]
    fn merges_video_and_audio() {
        let dir = std::env::temp_dir().join("sahm-merge-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ffmpeg = which("ffmpeg").expect("ffmpeg on PATH");
        let make = |args: &[&str]| {
            let ok = std::process::Command::new(&ffmpeg).args(["-v", "error", "-y"]).args(args).status().unwrap();
            assert!(ok.success());
        };
        let (v, a) = (dir.join("v.part"), dir.join("a.part"));
        make(&["-f", "lavfi", "-i", "testsrc=duration=3:size=320x240:rate=25", "-c:v", "libx264", "-f", "mp4", v.to_str().unwrap()]);
        make(&["-f", "lavfi", "-i", "sine=duration=3", "-c:a", "aac", "-f", "mp4", a.to_str().unwrap()]);
        let out = dir.join("out.merging");
        tauri::async_runtime::block_on(merge(&ffmpeg, &[v, a], &out, "mp4")).unwrap();
        let probe = std::process::Command::new(which("ffprobe").unwrap())
            .args(["-v", "error", "-show_entries", "stream=codec_type", "-of", "csv=p=0"])
            .arg(&out)
            .output()
            .unwrap();
        let kinds = String::from_utf8_lossy(&probe.stdout).split_whitespace().collect::<Vec<_>>().join(",");
        assert_eq!(kinds, "video,audio");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Multi-connection tool fetch, against a plain test file.
    /// SAHM_TEST_URL picks the file.
    #[test]
    #[ignore]
    fn live_fetch() {
        let url = std::env::var("SAHM_TEST_URL").unwrap();
        let dest = std::env::temp_dir().join("sahm-fetch-test.bin");
        let client = reqwest::Client::builder().user_agent("Sahm-test").build().unwrap();
        let started = std::time::Instant::now();
        tauri::async_runtime::block_on(fetch(&client, &url, &dest, |_, _| {})).unwrap();
        let len = std::fs::metadata(&dest).unwrap().len();
        println!("{len} bytes in {:.1}s = {:.2} MB/s", started.elapsed().as_secs_f64(), len as f64 / 1048576.0 / started.elapsed().as_secs_f64());
        println!("FILE={}", dest.display());
    }

    #[test]
    fn turns_cookies_into_a_header() {
        let raw = "ia-csrf=abc; Domain=.archive.org; Path=/; Secure; Expires=1800297577; donation=x1; Domain=.archive.org; Path=/";
        assert_eq!(cookie_header(raw), "ia-csrf=abc; donation=x1");
    }

    #[test]
    fn explains_errors() {
        assert!(ytdlp_error("ERROR: Unsupported URL: https://x").contains("مش مدعوم"));
        assert!(ytdlp_error("ERROR: [youtube] x: Private video").contains("خاص"));
    }
}
