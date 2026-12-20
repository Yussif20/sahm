//! Local HTTP endpoint the browser extension hands downloads to.
//!
//! Listens on 127.0.0.1 only. Adding a download requires the request to come
//! from Sahm's own extension (its ID is pinned by the key in its manifest), so
//! web pages and other extensions can't push files onto the user's disk.

use std::io::Read;
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager as _, Runtime};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::engine::{AddRequest, Manager};

pub const PORT: u16 = 47201;
/// Derived from the public key in extension/manifest.json.
pub const EXTENSION_ID: &str = "hcbjmplicdhmdhhlkckollcjfdgpanbj";
const MAX_BODY: u64 = 64 * 1024;
/// A whole page's HTML, for "get the files on this page".
const MAX_PAGE_BODY: u64 = 12 << 20;

/// While the "new link" window is open: the download waiting for a fresh
/// link. The next download the browser hands over goes to it instead.
#[derive(Default)]
pub struct Capture(pub Mutex<Option<String>>);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrabBody {
    page_url: String,
    title: Option<String>,
    html: String,
    cookies: Option<String>,
    user_agent: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddBody {
    url: String,
    file_name: Option<String>,
    referrer: Option<String>,
    cookies: Option<String>,
    user_agent: Option<String>,
    /// The exact headers Chrome sent for this file, when the extension saw them.
    headers: Option<Vec<(String, String)>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VideoBody {
    url: String,
    /// Set when the extension caught the video in a page (the button over a
    /// player): that page, its title and the browser's cookies for the video.
    page_url: Option<String>,
    title: Option<String>,
    cookies: Option<String>,
    user_agent: Option<String>,
}

pub fn start<R: Runtime>(app: AppHandle<R>, manager: Arc<Manager<R>>) {
    start_on(app, manager, PORT);
}

fn start_on<R: Runtime>(app: AppHandle<R>, manager: Arc<Manager<R>>, port: u16) {
    std::thread::spawn(move || {
        let server = match Server::http(("127.0.0.1", port)) {
            Ok(s) => s,
            Err(e) => {
                // Usually another copy of Sahm already owns the port.
                eprintln!("sahm: browser bridge not started on port {port}: {e}");
                return;
            }
        };
        for mut req in server.incoming_requests() {
            let resp = handle(&app, &manager, &mut req, port);
            let _ = req.respond(resp);
        }
    });
}

type Resp = Response<std::io::Cursor<Vec<u8>>>;

fn json(status: u16, body: serde_json::Value) -> Resp {
    Response::from_string(body.to_string())
        .with_status_code(status)
        .with_header(Header::from_bytes("Content-Type", "application/json").unwrap())
}

fn header<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str())
}

fn handle<R: Runtime>(app: &AppHandle<R>, m: &Arc<Manager<R>>, req: &mut Request, port: u16) -> Resp {
    // Refuse DNS-rebinding tricks: the Host must be our own loopback address.
    let host_ok = matches!(header(req, "Host"), Some(h)
        if h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"));
    if !host_ok {
        return json(403, serde_json::json!({ "ok": false, "error": "bad host" }));
    }

    match (req.method(), req.url()) {
        (Method::Get, "/ping") => {
            if header(req, "Origin") == Some(format!("chrome-extension://{EXTENSION_ID}").as_str()) {
                mark_extension_seen(app, m);
            }
            let capturing = app.try_state::<Capture>().is_some_and(|c| c.0.lock().unwrap().is_some());
            json(200, serde_json::json!({ "ok": true, "app": "sahm", "version": env!("CARGO_PKG_VERSION"), "capturing": capturing }))
        }
        (Method::Post, "/grab") => {
            let body: GrabBody = match read_body(req, MAX_PAGE_BODY) {
                Ok(b) => b,
                Err(r) => return r,
            };
            let Ok(page) = reqwest::Url::parse(&body.page_url) else {
                return json(400, serde_json::json!({ "ok": false, "error": "bad url" }));
            };
            if !matches!(page.scheme(), "http" | "https") {
                return json(400, serde_json::json!({ "ok": false, "error": "bad url" }));
            }
            let mut headers = vec![("Referer".to_string(), page.to_string())];
            if let Some(v) = body.cookies.filter(|v| !v.is_empty()) {
                headers.push(("Cookie".to_string(), v));
            }
            if let Some(v) = body.user_agent.filter(|v| !v.is_empty()) {
                headers.push(("User-Agent".to_string(), v));
            }
            show_window(app);
            let _ = app.emit("grab-started", serde_json::json!({ "url": page.as_str(), "title": body.title }));
            let (app, m) = (app.clone(), m.clone());
            tauri::async_runtime::spawn(async move {
                let result = crate::grab::from_html(m.client(), &body.html, &page, body.title.as_deref(), &headers).await;
                // Each file keeps only the headers meant for its site.
                let files: Vec<_> = result
                    .files
                    .iter()
                    .map(|f| serde_json::json!({ "url": f.url, "headers": crate::grab::headers_for(&f.url, &page, &headers) }))
                    .collect();
                let _ = app.emit("grab-result", serde_json::json!({ "page": result, "headers": files }));
            });
            json(200, serde_json::json!({ "ok": true }))
        }
        (Method::Post, "/video") => {
            let body: VideoBody = match read_body(req, MAX_BODY) {
                Ok(b) => b,
                Err(r) => return r,
            };
            if !(body.url.starts_with("http://") || body.url.starts_with("https://")) {
                return json(400, serde_json::json!({ "ok": false, "error": "bad url" }));
            }
            // The browser's own request, so the site serves yt-dlp the same video.
            let mut headers = Vec::new();
            if let Some(p) = body.page_url.filter(|p| p.starts_with("http://") || p.starts_with("https://")) {
                headers.push(("Referer".to_string(), p));
            }
            if let Some(v) = body.cookies.filter(|v| !v.is_empty()) {
                headers.push(("Cookie".to_string(), v));
            }
            if let Some(v) = body.user_agent.filter(|v| !v.is_empty()) {
                headers.push(("User-Agent".to_string(), v));
            }
            // The app asks which quality; nothing downloads before the user picks.
            show_window(app);
            let _ = app.emit("video-request", serde_json::json!({ "url": body.url, "headers": headers, "title": body.title }));
            json(200, serde_json::json!({ "ok": true }))
        }
        (Method::Post, "/add") => {
            let body: AddBody = match read_body(req, MAX_BODY) {
                Ok(b) => b,
                Err(r) => return r,
            };

            // Chrome's real request first; the extension's guesses only fill
            // in what it lacks (the engine keeps the first of each name).
            let mut headers = body.headers.unwrap_or_default();
            if let Some(v) = body.cookies.filter(|v| !v.is_empty()) {
                headers.push(("Cookie".to_string(), v));
            }
            if let Some(v) = body.referrer.filter(|v| v.starts_with("http")) {
                headers.push(("Referer".to_string(), v));
            }
            if let Some(v) = body.user_agent.filter(|v| !v.is_empty()) {
                headers.push(("User-Agent".to_string(), v));
            }

            // The "new link" window is waiting: this is the fresh link for
            // a download that stopped, not a new download.
            let waiting = app.try_state::<Capture>().and_then(|c| c.0.lock().unwrap().clone());
            if let Some(id) = waiting {
                let result = tauri::async_runtime::block_on(m.refresh_url(&id, &body.url, headers));
                show_window(app);
                return match result {
                    Ok(view) => {
                        if let Some(c) = app.try_state::<Capture>() {
                            *c.0.lock().unwrap() = None;
                        }
                        let _ = app.emit("refresh-captured", serde_json::json!({ "ok": true, "view": view }));
                        json(200, serde_json::json!({ "ok": true, "id": id }))
                    }
                    Err(e) => {
                        // Not the same file: the browser downloads it as usual.
                        let _ = app.emit("refresh-captured", serde_json::json!({ "ok": false, "error": e, "url": body.url }));
                        json(409, serde_json::json!({ "ok": false, "error": e }))
                    }
                };
            }
            let add = AddRequest {
                url: body.url,
                file_name: body.file_name,
                headers,
                ..Default::default()
            };
            if let Err(e) = tauri::async_runtime::block_on(m.reachable(&add.url, &add.headers)) {
                // 409: the extension lets the browser download it as usual.
                return json(409, serde_json::json!({ "ok": false, "error": e }));
            }
            match m.add(add) {
                Ok(view) => {
                    show_window(app);
                    json(200, serde_json::json!({ "ok": true, "id": view.rec.id }))
                }
                Err(e) => json(400, serde_json::json!({ "ok": false, "error": e })),
            }
        }
        _ => json(404, serde_json::json!({ "ok": false, "error": "not found" })),
    }
}

/// Whether Sahm's extension ever reached this copy of Sahm (a file in the
/// data folder, so the "add the extension" card stays away once it's done).
pub fn extension_seen(data_dir: &std::path::Path) -> bool {
    data_dir.join("extension-seen").exists()
}

fn mark_extension_seen<R: Runtime>(app: &AppHandle<R>, m: &Manager<R>) {
    static MARKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if MARKED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let file = m.data_dir().join("extension-seen");
    if !file.exists() {
        let _ = std::fs::write(&file, chrono::Local::now().to_rfc3339());
    }
    let _ = app.emit("extension-seen", ());
}

/// Only Sahm's own extension may post, with a small JSON body.
fn read_body<T: serde::de::DeserializeOwned>(req: &mut Request, limit: u64) -> Result<T, Resp> {
    let expected = format!("chrome-extension://{EXTENSION_ID}");
    if header(req, "Origin") != Some(expected.as_str()) {
        return Err(json(403, serde_json::json!({ "ok": false, "error": "not allowed" })));
    }
    let mut raw = String::new();
    if req.as_reader().take(limit).read_to_string(&mut raw).is_err() {
        return Err(json(400, serde_json::json!({ "ok": false, "error": "bad body" })));
    }
    serde_json::from_str(&raw)
        .map_err(|e| json(400, serde_json::json!({ "ok": false, "error": e.to_string() })))
}

pub fn show_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("main") {
        // If the window got minimized behind the toolkit's back (e.g. the app
        // was started minimized), its own state says "not minimized" and
        // unminimize() does nothing: sync that state first.
        if w.is_minimized().unwrap_or(false) {
            let _ = w.minimize();
        }
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use tauri::Listener;

    /// The extension's side of "get the files on this page" and of catching a
    /// fresh link, against a real server and real files.
    #[test]
    #[ignore]
    fn live_extension_bridge() {
        const TEST_PORT: u16 = 47299;
        let dir = std::env::temp_dir().join(format!("sahm-bridge-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = tauri::test::mock_app();
        app.manage(Capture::default());
        let m = Manager::new(app.handle().clone()).unwrap();
        start_on(app.handle().clone(), m.clone(), TEST_PORT);
        std::thread::sleep(Duration::from_millis(300));

        let events: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
        for name in ["grab-result", "refresh-captured"] {
            let ev = events.clone();
            app.listen(name, move |e| {
                ev.lock().unwrap().push((name.to_string(), serde_json::from_str(e.payload()).unwrap()));
            });
        }
        let wait_event = |name: &str| {
            let started = Instant::now();
            loop {
                let found = {
                    let mut list = events.lock().unwrap();
                    let v = list.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
                    list.retain(|(n, _)| n != name);
                    v
                };
                if let Some(v) = found {
                    return v;
                }
                assert!(started.elapsed() < Duration::from_secs(60), "no {name} event");
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        let base = format!("http://127.0.0.1:{TEST_PORT}");
        let origin = format!("chrome-extension://{EXTENSION_ID}");
        let client = reqwest::blocking::Client::new();
        let post = |path: &str, body: serde_json::Value| {
            client.post(format!("{base}{path}")).header("Origin", &origin).json(&body).send().unwrap()
        };
        let ping = || client.get(format!("{base}/ping")).send().unwrap().json::<serde_json::Value>().unwrap();

        // The extension saying hello marks it as installed; a web page can't.
        let seen = || extension_seen(m.data_dir());
        let _ = std::fs::remove_file(m.data_dir().join("extension-seen"));
        client.get(format!("{base}/ping")).header("Origin", "https://evil.example").send().unwrap();
        assert!(!seen());
        client.get(format!("{base}/ping")).header("Origin", &origin).send().unwrap();
        assert!(seen(), "the extension's ping marks it");

        // Only Sahm's extension may post.
        let stranger = client.post(format!("{base}/grab")).header("Origin", "https://evil.example").json(&serde_json::json!({})).send().unwrap();
        assert_eq!(stranger.status().as_u16(), 403);

        // 1. A page the browser has open.
        let html = r#"<html><body><a href="debian-13.8.0-amd64-netinst.iso">netinst</a>
            <a href="/debian-cd/current/amd64/iso-cd/debian-edu-13.8.0-amd64-netinst.iso">edu</a>
            <a href="SHA256SUMS">sums</a><a href="../">up</a></body></html>"#;
        let r = post("/grab", serde_json::json!({ "pageUrl": "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/", "title": "Test files", "html": html, "cookies": "s=1" }));
        assert!(r.status().is_success());
        let got = wait_event("grab-result");
        let files = got["page"]["files"].as_array().unwrap();
        let names: Vec<_> = files.iter().map(|f| f["name"].as_str().unwrap()).collect();
        println!("grabbed: {names:?}, sizes {:?}", files.iter().map(|f| f["size"].clone()).collect::<Vec<_>>());
        assert_eq!(got["page"]["title"], "Test files");
        assert_eq!(names, ["debian-13.8.0-amd64-netinst.iso", "debian-edu-13.8.0-amd64-netinst.iso"]);
        assert_eq!(files[0]["size"], 794820608);
        let hdrs = got["headers"][0]["headers"].as_array().unwrap();
        assert!(hdrs.iter().any(|h| h[0] == "Cookie"), "same-site files keep the cookies");

        // 2. A stopped download catches its new link from the browser.
        let id = m.add(crate::engine::AddRequest { url: "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/debian-13.8.0-amd64-netinst.iso".into(), dir: Some(dir.to_string_lossy().into()), connections: Some(2), ..Default::default() }).unwrap().rec.id;
        let started = Instant::now();
        while m.list().into_iter().find(|v| v.rec.id == id).unwrap().downloaded < 5 << 20 {
            assert!(started.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(200));
        }
        m.pause(&id).unwrap();
        let count = m.list().len();
        assert_eq!(ping()["capturing"], false);
        *app.state::<Capture>().0.lock().unwrap() = Some(id.clone());
        assert_eq!(ping()["capturing"], true);

        // The wrong file: refused, the browser keeps it, still waiting.
        let r = post("/add", serde_json::json!({ "url": "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/debian-edu-13.8.0-amd64-netinst.iso" }));
        assert_eq!(r.status().as_u16(), 409);
        let ev = wait_event("refresh-captured");
        println!("wrong file: {}", ev["error"]);
        assert_eq!(ev["ok"], false);
        assert_eq!(ping()["capturing"], true);

        // The same file on a new link: taken, the download carries on.
        let r = post("/add", serde_json::json!({ "url": "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/debian-13.8.0-amd64-netinst.iso?new=1", "cookies": "s=2" }));
        assert!(r.status().is_success());
        let ev = wait_event("refresh-captured");
        assert_eq!(ev["ok"], true);
        assert_eq!(ev["view"]["url"], "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/debian-13.8.0-amd64-netinst.iso?new=1");
        assert_eq!(ping()["capturing"], false);
        assert_eq!(m.list().len(), count, "no second download was added");
        let _ = m.remove(&id, true);
        std::thread::sleep(Duration::from_millis(500));
        let _ = std::fs::remove_dir_all(dir);
    }
}
