//! Local HTTP endpoint the browser extension hands downloads to.
//!
//! Listens on 127.0.0.1 only. Adding a download requires the request to come
//! from Sahm's own extension (its ID is pinned by the key in its manifest), so
//! web pages and other extensions can't push files onto the user's disk.

use std::io::Read;
use std::sync::Arc;

use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager as _, Runtime};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::engine::{AddRequest, Manager};

pub const PORT: u16 = 47201;
/// Derived from the public key in extension/manifest.json.
pub const EXTENSION_ID: &str = "hcbjmplicdhmdhhlkckollcjfdgpanbj";
const MAX_BODY: u64 = 64 * 1024;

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
struct VideoBody {
    url: String,
}

pub fn start<R: Runtime>(app: AppHandle<R>, manager: Arc<Manager<R>>) {
    std::thread::spawn(move || {
        let server = match Server::http(("127.0.0.1", PORT)) {
            Ok(s) => s,
            Err(e) => {
                // Usually another copy of Sahm already owns the port.
                eprintln!("sahm: browser bridge not started on port {PORT}: {e}");
                return;
            }
        };
        for mut req in server.incoming_requests() {
            let resp = handle(&app, &manager, &mut req);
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

fn handle<R: Runtime>(app: &AppHandle<R>, m: &Arc<Manager<R>>, req: &mut Request) -> Resp {
    // Refuse DNS-rebinding tricks: the Host must be our own loopback address.
    let host_ok = matches!(header(req, "Host"), Some(h)
        if h == format!("127.0.0.1:{PORT}") || h == format!("localhost:{PORT}"));
    if !host_ok {
        return json(403, serde_json::json!({ "ok": false, "error": "bad host" }));
    }

    match (req.method(), req.url()) {
        (Method::Get, "/ping") => {
            json(200, serde_json::json!({ "ok": true, "app": "sahm", "version": env!("CARGO_PKG_VERSION") }))
        }
        (Method::Post, "/video") => {
            let body: VideoBody = match read_body(req) {
                Ok(b) => b,
                Err(r) => return r,
            };
            if !(body.url.starts_with("http://") || body.url.starts_with("https://")) {
                return json(400, serde_json::json!({ "ok": false, "error": "bad url" }));
            }
            // The app asks which quality; nothing downloads before the user picks.
            show_window(app);
            let _ = app.emit("video-request", serde_json::json!({ "url": body.url }));
            json(200, serde_json::json!({ "ok": true }))
        }
        (Method::Post, "/add") => {
            let body: AddBody = match read_body(req) {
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

/// Only Sahm's own extension may post, with a small JSON body.
fn read_body<T: serde::de::DeserializeOwned>(req: &mut Request) -> Result<T, Resp> {
    let expected = format!("chrome-extension://{EXTENSION_ID}");
    if header(req, "Origin") != Some(expected.as_str()) {
        return Err(json(403, serde_json::json!({ "ok": false, "error": "not allowed" })));
    }
    let mut raw = String::new();
    if req.as_reader().take(MAX_BODY).read_to_string(&mut raw).is_err() {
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
