//! Watching the clipboard: when the user copies a link to a file or to a video
//! page anywhere in Windows, a small card offers to download it.
//!
//! The clipboard's sequence number changes on every copy, and reading it does
//! not open the clipboard, so checking it twice a second costs nothing. The
//! text itself is read only after a change.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager as _, WebviewUrl, WebviewWindowBuilder};

use crate::engine::{type_folder, Manager};

pub const WINDOW: &str = "clip";
const WIDTH: f64 = 400.0;
const HEIGHT: f64 = 150.0;
/// Gap between the card and the screen edge / taskbar.
const MARGIN: f64 = 14.0;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipLink {
    pub url: String,
    /// "file": downloads as is. "video": a page yt-dlp reads, so the quality
    /// dialog opens first.
    pub kind: &'static str,
    /// What the card shows: the file name, or the site for a video page.
    pub name: String,
}

/// The link waiting for the card to load and ask for it.
#[derive(Default)]
pub struct Pending(pub Mutex<Option<ClipLink>>);

pub fn start(app: AppHandle, manager: Arc<Manager>) {
    // Test copies leave the clipboard to the installed Sahm, unless told to watch.
    if std::env::var_os("SAHM_DATA_DIR").is_some() && std::env::var_os("SAHM_WATCH_CLIPBOARD").is_none() {
        return;
    }
    std::thread::spawn(move || {
        // Whatever was copied before Sahm started is old news.
        let mut last_seq = seq();
        let mut last_url = String::new();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let now = seq();
            if now == last_seq {
                continue;
            }
            last_seq = now;
            if !manager.settings().watch_clipboard || main_focused(&app) {
                continue;
            }
            let Some(text) = read_text() else { continue };
            let Some(link) = classify(&text) else { continue };
            // Copying the same link twice offers it once.
            if link.url == last_url {
                continue;
            }
            last_url = link.url.clone();
            offer(&app, link);
        }
    });
}

/// Copying inside Sahm itself (e.g. a link from a row) is not an offer.
fn main_focused(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false)
}

#[cfg(windows)]
fn seq() -> u32 {
    clipboard_win::raw::seq_num().map(|n| n.get()).unwrap_or(0)
}

/// Whatever text is on the clipboard now.
pub fn current_text() -> Option<String> {
    read_text()
}

#[cfg(windows)]
fn read_text() -> Option<String> {
    clipboard_win::get_clipboard_string().ok()
}

#[cfg(not(windows))]
fn seq() -> u32 {
    0
}

#[cfg(not(windows))]
fn read_text() -> Option<String> {
    None
}

/// A link worth offering: exactly one http(s) URL, pointing at a file type
/// Sahm knows or at a video on a site yt-dlp reads. Other text, other pages
/// and long copied passages are ignored.
pub fn classify(text: &str) -> Option<ClipLink> {
    let url = text.trim();
    if url.len() > 4096 || url.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some(name) = magnet_name(url) {
        return Some(ClipLink { url: url.to_string(), kind: "torrent", name });
    }
    let parsed = tauri::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.trim_start_matches("www.").to_lowercase();
    if is_video_page(&host, parsed.path(), parsed.query().unwrap_or("")) {
        return Some(ClipLink { url: url.to_string(), kind: "video", name: host });
    }
    let last = parsed.path_segments()?.filter(|s| !s.is_empty()).last()?;
    let name = percent_decode(last);
    if name.to_lowercase().ends_with(".torrent") {
        return Some(ClipLink { url: url.to_string(), kind: "torrent", name });
    }
    type_folder(&name)?;
    Some(ClipLink { url: url.to_string(), kind: "file", name })
}

/// A magnet link's display name ("dn="), or its hash when it has none.
fn magnet_name(url: &str) -> Option<String> {
    let query = url.strip_prefix("magnet:?")?;
    let mut hash = None;
    let mut name = None;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "xt" if v.starts_with("urn:btih:") || v.starts_with("urn:btmh:") => hash = Some(v[9..].to_string()),
            "dn" => name = Some(percent_decode(&v.replace('+', " "))),
            _ => {}
        }
    }
    let hash = hash?;
    Some(name.filter(|n| !n.is_empty()).unwrap_or(hash))
}

/// Pages of one video (not a site's home page or a profile).
fn is_video_page(host: &str, path: &str, query: &str) -> bool {
    let on = |site: &str| host == site || host.ends_with(&format!(".{site}"));
    let has = |part: &str| path.contains(part);
    (on("youtube.com") && ((path == "/watch" && query.contains("v=")) || has("/shorts/") || has("/live/") || (path == "/playlist" && query.contains("list="))))
        || (on("youtu.be") && path.len() > 1)
        || (on("tiktok.com") && has("/video/"))
        || (on("instagram.com") && (has("/reel/") || has("/reels/") || has("/p/") || has("/tv/")))
        || ((on("twitter.com") || on("x.com")) && has("/status/"))
        || (on("facebook.com") && (has("/videos/") || has("/reel/") || path.starts_with("/watch")))
        || (on("fb.watch") && path.len() > 1)
        || (on("vimeo.com") && path[1..].split('/').next().is_some_and(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())))
        || (on("dailymotion.com") && has("/video/"))
        || (on("dai.ly") && path.len() > 1)
        || (on("twitch.tv") && (has("/videos/") || has("/clip/")))
        || (on("soundcloud.com") && path.trim_matches('/').split('/').count() == 2)
        || (on("ted.com") && has("/talks/"))
        || (on("reddit.com") && has("/comments/"))
        || (on("streamable.com") && path.len() > 1)
        || (on("rumble.com") && path.ends_with(".html"))
        || (on("bilibili.com") && has("/video/"))
}

fn percent_decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned()
}

/// Shows the card in the corner above the clock, without taking the focus
/// from whatever the user is working in.
fn offer(app: &AppHandle, link: ClipLink) {
    if let Some(w) = app.get_webview_window(WINDOW) {
        // Already showing: swap in the new link.
        let _ = w.emit("clip-link", &link);
        let _ = w.show();
        return;
    }
    // The card's page asks for this once it has loaded.
    *app.state::<Pending>().0.lock().unwrap() = Some(link);
    let mut builder = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App("clip.html".into()))
        .title(tr!("سهم", "Sahm"))
        .inner_size(WIDTH, HEIGHT)
        .resizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .shadow(true)
        .visible(true);
    if let Ok(Some(m)) = app.primary_monitor() {
        let scale = m.scale_factor();
        let area = m.work_area();
        let x = (area.position.x as f64 + area.size.width as f64) / scale - WIDTH - MARGIN;
        let y = (area.position.y as f64 + area.size.height as f64) / scale - HEIGHT - MARGIN;
        builder = builder.position(x, y);
    }
    let _ = builder.build();
}

pub fn close(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(WINDOW) {
        let _ = w.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(text: &str) -> Option<&'static str> {
        classify(text).map(|l| l.kind)
    }

    #[test]
    fn picks_download_links() {
        assert_eq!(kind("https://example.com/files/setup.exe"), Some("file"));
        assert_eq!(kind("  https://cdn.example.com/a/b/Movie%20Name.mkv?token=1  "), Some("file"));
        assert_eq!(classify("https://x.org/My%20Book.pdf").unwrap().name, "My Book.pdf");
        assert_eq!(kind("https://www.youtube.com/watch?v=abc"), Some("video"));
        assert_eq!(kind("https://youtu.be/abc"), Some("video"));
        assert_eq!(kind("https://www.tiktok.com/@a/video/123"), Some("video"));
        assert_eq!(kind("https://x.com/a/status/1"), Some("video"));
        assert_eq!(kind("https://vimeo.com/12345"), Some("video"));
        assert_eq!(kind("https://www.youtube.com/playlist?list=PL1"), Some("video"));
        let m = classify("magnet:?xt=urn:btih:e75a1a6b922815d64cfa9b8904208d3a85143495&dn=debian+netinst.iso&tr=udp%3A%2F%2Fx").unwrap();
        assert_eq!((m.kind, m.name.as_str()), ("torrent", "debian netinst.iso"));
        assert_eq!(kind("magnet:?xt=urn:btih:e75a1a6b922815d64cfa9b8904208d3a85143495"), Some("torrent"));
        assert_eq!(kind("https://example.com/files/linux.iso.torrent"), Some("torrent"));
        assert_eq!(kind("magnet:?dn=nothing"), None);
    }

    #[test]
    fn ignores_everything_else() {
        assert_eq!(kind("https://www.youtube.com/"), None);
        assert_eq!(kind("https://www.youtube.com/@channel"), None);
        assert_eq!(kind("https://vimeo.com/about"), None);
        assert_eq!(kind("https://example.com/page"), None);
        assert_eq!(kind("https://example.com/index.html"), None);
        assert_eq!(kind("ftp://example.com/a.zip"), None);
        assert_eq!(kind("see https://example.com/a.zip"), None);
        assert_eq!(kind("just some text"), None);
        assert_eq!(kind("https://example.com/a.zip\nhttps://example.com/b.zip"), None);
    }
}
