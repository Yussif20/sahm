//! "Download from a page": reads a web page and lists the files it links to
//! or shows (videos, music, pictures, programs, archives, documents), so the
//! user can pick which to download.

use std::collections::HashSet;
use std::time::Duration;

use futures_util::StreamExt;
use percent_encoding::percent_decode_str;
use reqwest::header::{CONTENT_TYPE, RANGE, USER_AGENT};
use reqwest::{Client, StatusCode, Url};
use serde::Serialize;

use crate::engine::type_folder;

/// Pages often refuse anything that doesn't look like a browser.
const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_PAGE: usize = 8 << 20;
const MAX_FILES: usize = 500;
/// Sizes are looked up for this many files at most (one request each).
const MAX_SIZES: usize = 300;

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub url: String,
    pub name: String,
    /// Videos, Music, Pictures, Programs, Compressed or Documents.
    pub kind: &'static str,
    pub size: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub title: String,
    pub url: String,
    pub files: Vec<Found>,
}

pub async fn grab(client: &Client, url: &str) -> Result<Page, String> {
    let page_url = Url::parse(url.trim()).map_err(|_| tr!("الرابط مش صحيح", "The link is not valid").to_string())?;
    if !matches!(page_url.scheme(), "http" | "https") {
        return Err(tr!("الرابط لازم يبدأ بـ http أو https", "The link must start with http or https").into());
    }
    let resp = tokio::time::timeout(Duration::from_secs(30), client.get(page_url.clone()).header(USER_AGENT, BROWSER_UA).send())
        .await
        .map_err(|_| tr!("الصفحة ما ردتش", "The page didn't answer").to_string())?
        .map_err(|e| tr!("مقدرتش أفتح الصفحة: {e}", "Couldn't open the page: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(match status {
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => tr!("الصفحة دي محتاجة تسجيل دخول أو رافضة سهم", "This page needs a sign-in or refuses Sahm").into(),
            StatusCode::NOT_FOUND => tr!("الصفحة دي مش موجودة", "This page doesn't exist").into(),
            s => tr!("الصفحة ردت بخطأ {}", "The page answered with error {}", s.as_u16()),
        });
    }
    let final_url = resp.url().clone();
    let ctype = resp.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
    if !ctype.is_empty() && !ctype.contains("html") && !ctype.contains("xml") && !ctype.contains("text") {
        return Err(tr!("الرابط ده ملف مش صفحة. الصقه فوق وحمّله على طول", "This link is a file, not a page. Paste it at the top and download it directly").into());
    }
    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| tr!("الصفحة وقفت في النص: {e}", "The page stopped halfway: {e}"))?;
        body.extend_from_slice(&chunk);
        if body.len() > MAX_PAGE {
            break;
        }
    }
    let html = String::from_utf8_lossy(&body);
    Ok(from_html(client, &html, &final_url, None, &[]).await)
}

/// A page the browser already has open (sent by the extension, so pages
/// behind a login work too). `headers` (cookies, user agent, referer) go
/// with the size checks; cookies only to the page's own site.
pub async fn from_html(client: &Client, html: &str, page: &Url, title_hint: Option<&str>, headers: &[(String, String)]) -> Page {
    let mut files = find_files(html, page);
    fill_sizes(client, &mut files, page, headers).await;
    let title = title_hint
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(|| title(html))
        .unwrap_or_else(|| page.host_str().unwrap_or("").to_string());
    Page { title, url: page.to_string(), files }
}

/// The headers to send for `file`: cookies only to the site they came from.
pub fn headers_for(file: &str, page: &Url, headers: &[(String, String)]) -> Vec<(String, String)> {
    let same_site = Url::parse(file).ok().and_then(|u| u.host_str().map(str::to_string)) == page.host_str().map(str::to_string);
    headers
        .iter()
        .filter(|(k, _)| same_site || !k.eq_ignore_ascii_case("cookie"))
        .cloned()
        .collect()
}

/// Every file the page links to or embeds, first appearance first.
pub fn find_files(html: &str, page: &Url) -> Vec<Found> {
    let base = base_href(html).and_then(|b| page.join(&b).ok()).unwrap_or_else(|| page.clone());
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in candidates(html) {
        let raw = decode_entities(raw.trim()).replace("\\/", "/");
        let low = raw.to_lowercase();
        if raw.is_empty() || ["javascript:", "mailto:", "data:", "tel:", "#", "blob:"].iter().any(|p| low.starts_with(p)) {
            continue;
        }
        let Ok(mut url) = base.join(&raw) else { continue };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        url.set_fragment(None);
        let Some(name) = url
            .path_segments()
            .and_then(|mut s| s.next_back())
            .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(kind) = type_folder(&name) else { continue };
        if seen.insert(url.to_string()) {
            out.push(Found { url: url.to_string(), name, kind, size: None });
            if out.len() >= MAX_FILES {
                break;
            }
        }
    }
    out
}

/// Attribute values that can hold a link (href, src, srcset, poster,
/// data-src...) and absolute links written anywhere else (scripts, text).
fn candidates(html: &str) -> Vec<&str> {
    const ATTRS: [&str; 8] = ["href", "src", "data-src", "data-href", "data-url", "data-original", "poster", "content"];
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        // An attribute name starts after whitespace inside a tag.
        if bytes[i].is_ascii_whitespace() {
            let rest = &lower[i + 1..];
            // The name must end right there ("src" is not "srcset").
            let named = |a: &str| rest.starts_with(a) && rest[a.len()..].starts_with(|c: char| c == '=' || c.is_ascii_whitespace());
            let srcset = named("srcset") || named("data-srcset");
            let attr = if srcset {
                Some(if named("srcset") { 6 } else { 11 })
            } else {
                ATTRS.iter().find(|a| named(a)).map(|a| a.len())
            };
            if let Some(attr) = attr {
                let mut j = i + 1 + attr;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'=' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let (start, end) = match bytes.get(j) {
                        Some(&q @ (b'"' | b'\'')) => {
                            let e = html[j + 1..].find(q as char).map_or(bytes.len(), |e| j + 1 + e);
                            (j + 1, e)
                        }
                        Some(_) => {
                            let e = html[j..].find(|c: char| c.is_whitespace() || c == '>').map_or(bytes.len(), |e| j + e);
                            (j, e)
                        }
                        None => (j, j),
                    };
                    if let Some(value) = html.get(start..end) {
                        if srcset {
                            // "a.jpg 1x, b.jpg 2x"
                            out.extend(value.split(',').filter_map(|p| p.split_whitespace().next()));
                        } else {
                            out.push(value);
                        }
                    }
                    i = end.max(i + 1);
                    continue;
                }
            }
        }
        i += 1;
    }
    // Links inside scripts and text: http(s)://... up to a quote, space or bracket.
    let mut from = 0;
    while let Some(pos) = lower[from..].find("http") {
        let start = from + pos;
        let rest = &lower[start..];
        if rest.starts_with("http://") || rest.starts_with("https://") || rest.starts_with("http:\\/\\/") || rest.starts_with("https:\\/\\/") {
            let end = html[start..]
                .find(|c: char| c.is_whitespace() || "\"'<>()[]{}`,".contains(c))
                .map_or(html.len(), |e| start + e);
            if let Some(v) = html.get(start..end) {
                out.push(v);
            }
            from = end.max(start + 4);
        } else {
            from = start + 4;
        }
    }
    out
}

fn base_href(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let tag = lower.find("<base ")?;
    let end = lower[tag..].find('>')? + tag;
    let href = lower[tag..end].find("href=")? + tag + 5;
    let quote = html.as_bytes().get(href).copied()?;
    let (start, stop) = if quote == b'"' || quote == b'\'' {
        (href + 1, html[href + 1..end].find(quote as char)? + href + 1)
    } else {
        (href, end)
    };
    Some(decode_entities(html.get(start..stop)?.trim()))
}

fn title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open = lower.find("<title")?;
    let start = lower[open..].find('>')? + open + 1;
    let end = lower[start..].find("</title")? + start;
    let t = decode_entities(html.get(start..end)?.trim());
    (!t.is_empty()).then(|| t.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest[..rest.len().min(10)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..semi];
        let ch = match ent {
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "nbsp" => Some(' '),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Asks each server for the file's size (a one-byte request), 8 at a time.
async fn fill_sizes(client: &Client, files: &mut [Found], page: &Url, headers: &[(String, String)]) {
    let urls: Vec<(usize, String)> = files.iter().take(MAX_SIZES).map(|f| f.url.clone()).enumerate().collect();
    let sizes: Vec<(usize, Option<u64>)> = futures_util::stream::iter(urls)
        .map(|(i, url)| async move {
            let mut req = client.get(&url).header(USER_AGENT, BROWSER_UA).header(RANGE, "bytes=0-0");
            for (k, v) in headers_for(&url, page, headers) {
                req = req.header(k.as_str(), v.as_str());
            }
            let req = req.send();
            let size = match tokio::time::timeout(Duration::from_secs(8), req).await {
                Ok(Ok(resp)) if resp.status() == StatusCode::PARTIAL_CONTENT => resp
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.rsplit('/').next())
                    .and_then(|t| t.parse().ok()),
                Ok(Ok(resp)) if resp.status().is_success() => resp.content_length(),
                _ => None,
            };
            (i, size)
        })
        .buffer_unordered(8)
        .collect()
        .await;
    for (i, size) in sizes {
        files[i].size = size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_files_in_html() {
        let page = Url::parse("https://example.com/dir/page.html").unwrap();
        let html = r##"<html><head><title> My &amp; Page </title></head><body>
            <a href="setup.exe">Setup</a>
            <a href='/files/song%20one.mp3'>song</a>
            <a href=../docs/guide.pdf>guide</a>
            <a href="page2.html">next page</a>
            <a href="#top">top</a> <a href="javascript:void(0)">x</a>
            <img src="pics/cat.jpg" srcset="pics/cat-2x.jpg 2x, pics/cat-3x.jpg 3x">
            <video poster="poster.webp"><source src="https://cdn.example.net/v/clip.mp4?token=a&amp;b=1"></video>
            <a href="setup.exe">Setup again</a>
            <script>var f = "https:\/\/cdn.example.net\/big.zip"; var g = 'https://example.com/a.iso';</script>
        </body></html>"##;
        let files = find_files(html, &page);
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            ["setup.exe", "song one.mp3", "guide.pdf", "cat.jpg", "cat-2x.jpg", "cat-3x.jpg", "poster.webp", "clip.mp4", "big.zip", "a.iso"]
        );
        assert_eq!(files[0].url, "https://example.com/dir/setup.exe");
        assert_eq!(files[2].url, "https://example.com/docs/guide.pdf");
        assert_eq!(files[7].url, "https://cdn.example.net/v/clip.mp4?token=a&b=1");
        assert_eq!(files[8].url, "https://cdn.example.net/big.zip");
        assert_eq!((files[0].kind, files[1].kind, files[3].kind), ("Programs", "Music", "Pictures"));
        assert_eq!(title(html).as_deref(), Some("My & Page"));
    }

    #[test]
    fn cookies_stay_on_their_site() {
        let page = Url::parse("https://site.com/p").unwrap();
        let h = vec![("Cookie".to_string(), "a=1".to_string()), ("Referer".to_string(), "https://site.com/p".to_string())];
        assert_eq!(headers_for("https://site.com/f.zip", &page, &h).len(), 2);
        assert_eq!(headers_for("https://cdn.other.net/f.zip", &page, &h), vec![h[1].clone()]);
    }

    #[test]
    fn honours_base_href() {
        let page = Url::parse("https://example.com/a/b.html").unwrap();
        let html = r#"<base href="https://mirror.example.org/pub/"><a href="x.zip">x</a>"#;
        assert_eq!(find_files(html, &page)[0].url, "https://mirror.example.org/pub/x.zip");
    }

    /// A real directory listing: SAHM_TEST_PAGE or Debian's netinst folder.
    #[tokio::test]
    #[ignore]
    async fn live_grab() {
        let url = std::env::var("SAHM_TEST_PAGE").unwrap_or_else(|_| "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/".into());
        let client = Client::builder().build().unwrap();
        let page = grab(&client, &url).await.unwrap();
        println!("{} — {} files", page.title, page.files.len());
        for f in page.files.iter().take(10) {
            println!("  {:<11} {:>12?}  {}", f.kind, f.size, f.name);
        }
        assert!(page.files.iter().any(|f| f.name.ends_with(".iso") && f.size.unwrap_or(0) > 100 << 20));
    }
}
