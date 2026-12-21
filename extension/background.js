// Hands browser downloads to the Sahm app running on this machine.

const SAHM = 'http://127.0.0.1:47201';
const DEFAULTS = { enabled: true, minSizeMB: 1 };

async function getSettings() {
  return { ...DEFAULTS, ...(await chrome.storage.local.get(Object.keys(DEFAULTS))) };
}

// Sahm's answer to /ping, or null when it isn't running.
async function sahmPing() {
  try {
    const r = await fetch(`${SAHM}/ping`, { signal: AbortSignal.timeout(1500) });
    return r.ok ? await r.json().catch(() => ({})) : null;
  } catch {
    return null;
  }
}

async function sahmRunning() {
  return !!(await sahmPing());
}

async function cookieHeader(url) {
  try {
    const list = await chrome.cookies.getAll({ url });
    return list.map((c) => `${c.name}=${c.value}`).join('; ') || null;
  } catch {
    return null;
  }
}

// ---------- the headers Chrome really sent ----------
// Some servers answer only requests that look exactly like the browser's.
// Chrome's own request headers are kept for a short while so a download
// handed to Sahm can carry the same ones. They never leave this machine.

const SENT_TTL = 2 * 60 * 1000;
const SENT_MAX = 300;
const sent = new Map(); // url -> { headers: [[name, value]], at }
// Headers that describe this one connection, not the browser: never forwarded.
const SKIP = /^(host|connection|content-length|range|if-.*|accept-encoding|te|upgrade|keep-alive|proxy-.*|expect|transfer-encoding)$/i;

chrome.webRequest.onSendHeaders.addListener(
  (d) => {
    if (d.method !== 'GET' || !d.requestHeaders) return;
    sent.delete(d.url); // re-insert so the newest stays last
    sent.set(d.url, {
      headers: d.requestHeaders.filter((h) => h.value && !SKIP.test(h.name)).map((h) => [h.name, h.value]),
      at: Date.now(),
    });
    if (sent.size > SENT_MAX) sent.delete(sent.keys().next().value);
  },
  { urls: ['http://*/*', 'https://*/*'], types: ['main_frame', 'sub_frame', 'media', 'other', 'xmlhttprequest'] },
  ['requestHeaders', 'extraHeaders'], // extraHeaders: include Cookie, Referer, Origin
);

function sentHeaders(...urls) {
  for (const u of urls) {
    const e = u && sent.get(u);
    if (e && Date.now() - e.at < SENT_TTL) return e.headers;
  }
  return null;
}

async function sendToSahm({ url, fileName, referrer, media = false, headers = null }) {
  const cookies = await cookieHeader(url);
  const res = await fetch(`${SAHM}/add`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      url,
      fileName: fileName || null,
      referrer: referrer || null,
      cookies,
      // Sessions and signed media links are often tied to the browser's user
      // agent, so send it along with cookies or for media. Otherwise Sahm uses its own.
      userAgent: cookies || media ? navigator.userAgent : null,
      // Chrome's exact request, when we saw it; wins over the guesses above.
      headers: headers || sentHeaders(url),
    }),
    // Sahm first checks it can fetch the file (up to 10 s).
    signal: AbortSignal.timeout(15000),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok || !data.ok) throw new Error(data.error || `HTTP ${res.status}`);
  flashBadge('✓', '#36c98a');
}

async function activeTabUrl() {
  try {
    const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
    return /^https?:/i.test(tab?.url || '') ? tab.url : null;
  } catch {
    return null;
  }
}

// Sites whose pages Sahm reads with yt-dlp (a quality picker opens in the app).
const VIDEO_SITES = /^https?:\/\/([^/]+\.)?(youtube\.com|youtu\.be|vimeo\.com|dailymotion\.com|dai\.ly|facebook\.com|fb\.watch|instagram\.com|tiktok\.com|twitter\.com|x\.com|twitch\.tv|reddit\.com|redd\.it|soundcloud\.com|bilibili\.com|ok\.ru|vk\.com|rumble\.com|streamable\.com|bitchute\.com|odysee\.com|ted\.com|archive\.org\/details)(\/|$)/i;

// `from`: the page a caught video plays in, so Sahm asks for it the way the
// browser did (Referer, cookies, User-Agent).
async function sendVideoPage(url, from = null) {
  const body = { url };
  if (from) {
    Object.assign(body, {
      pageUrl: from.pageUrl,
      title: from.title,
      cookies: await cookieHeader(url),
      userAgent: navigator.userAgent,
    });
  }
  const res = await fetch(`${SAHM}/video`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(5000),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok || !data.ok) throw new Error(data.error || `HTTP ${res.status}`);
  flashBadge('✓', '#36c98a');
}

// ---------- videos playing in pages (the button over a player) ----------
// Players fetch their video as an HLS/DASH playlist or as a file; the
// <video> itself often only shows a blob: address. What each tab fetched is
// kept (in session storage: the worker sleeps) so the button knows the real one.

const STREAM_TYPE = /^(application\/(x-mpegurl|vnd\.apple\.mpegurl|dash\+xml)|audio\/(x-)?mpegurl)\b/i;
const STREAM_EXT = /\.(m3u8|mpd)(\?|#|$)/i;
const FILE_TYPE = /^(video\/(?!mp2t)|audio\/(?!mpegurl|x-mpegurl))/i;
const SEGMENT = /\.(ts|m4s|aac|vtt|key)(\?|#|$)|[/_-](seg|segment|chunk|frag(ment)?)[-_]?\d/i;
const MIN_FILE = 2 * 1024 * 1024;

const tabKey = (tabId) => `media:${tabId}`;

function headerOf(headers, name) {
  return headers?.find((h) => h.name.toLowerCase() === name)?.value || '';
}

function mediaKind(details) {
  const url = details.url;
  const type = headerOf(details.responseHeaders, 'content-type');
  if (STREAM_TYPE.test(type) || STREAM_EXT.test(url)) return { kind: 'stream' };
  if (!FILE_TYPE.test(type) || SEGMENT.test(url)) return null;
  // A player reads a file in pieces: the whole size is after the "/".
  const range = headerOf(details.responseHeaders, 'content-range').match(/\/(\d+)/);
  const size = Number(range ? range[1] : headerOf(details.responseHeaders, 'content-length')) || 0;
  return size >= MIN_FILE ? { kind: 'file', size } : null;
}

async function rememberMedia(details) {
  if (details.tabId < 0 || !/^https?:/i.test(details.url)) return;
  const found = mediaKind(details);
  if (!found) return;
  const key = tabKey(details.tabId);
  const list = (await chrome.storage.session.get(key))[key] || [];
  if (list.some((m) => m.url === details.url)) return;
  list.push({ url: details.url, frameId: details.frameId, at: Date.now(), ...found });
  await chrome.storage.session.set({ [key]: list.slice(-40) });
}

// One write at a time: two playlists arriving together must both be kept.
let mediaWrites = Promise.resolve();
chrome.webRequest.onHeadersReceived.addListener(
  (d) => { mediaWrites = mediaWrites.then(() => rememberMedia(d)).catch(() => {}); },
  { urls: ['<all_urls>'], types: ['media', 'xmlhttprequest', 'other'] },
  ['responseHeaders'],
);
// A new page in the tab: what the old one played is gone.
chrome.tabs.onUpdated.addListener((tabId, change) => {
  if (change.url) chrome.storage.session.remove(tabKey(tabId));
});
chrome.tabs.onRemoved.addListener((tabId) => chrome.storage.session.remove(tabKey(tabId)));

// The best guess for "the video playing in this frame".
async function pickMedia(tabId, frameId) {
  const key = tabKey(tabId);
  const all = (await chrome.storage.session.get(key))[key] || [];
  const here = all.filter((m) => m.frameId === frameId);
  const list = here.length ? here : all;
  // A master playlist lists every quality; the first one fetched usually is it.
  const streams = list.filter((m) => m.kind === 'stream');
  const master = streams.find((m) => /master|playlist|manifest|index/i.test(m.url)) || streams[0];
  if (master) return master.url;
  const files = list.filter((m) => m.kind === 'file').sort((a, b) => b.size - a.size);
  return files[0]?.url || null;
}

// The button over a player was clicked.
async function grabPlayingVideo(msg, sender) {
  if (!(await sahmRunning())) throw new Error(chrome.i18n.getMessage('startSahmFirst'));
  const frameUrl = msg.pageUrl || sender.url;
  const topUrl = sender.tab?.url || frameUrl;
  // Sites yt-dlp knows: their page gives every quality.
  if (VIDEO_SITES.test(frameUrl)) return sendVideoPage(frameUrl);
  if (sender.frameId === 0 && VIDEO_SITES.test(topUrl)) return sendVideoPage(topUrl);
  const from = { pageUrl: frameUrl, title: msg.title || sender.tab?.title };
  if (/^https?:/i.test(msg.src || '')) return sendVideoPage(msg.src, from);
  const media = await pickMedia(sender.tab.id, sender.frameId);
  // Nothing caught: yt-dlp may still find the video in the page.
  return sendVideoPage(media || frameUrl, media ? from : null);
}

function flashBadge(text, color) {
  chrome.action.setBadgeBackgroundColor({ color });
  chrome.action.setBadgeText({ text });
  setTimeout(() => chrome.action.setBadgeText({ text: '' }), 3000);
}

function baseName(path) {
  return (path || '').split(/[\\/]/).pop();
}

async function shouldTake(item) {
  if (item.byExtensionId === chrome.runtime.id) return false;
  const url = item.finalUrl || item.url;
  // blob:, data: and file: downloads only exist inside the browser.
  if (!/^https?:/i.test(url)) return false;
  const ping = await sahmPing();
  if (!ping) return false;
  // Sahm is waiting for a fresh link for a stopped download: hand over
  // whatever the user clicks, whatever the size or the on/off switch.
  if (ping.capturing) return true;
  const settings = await getSettings();
  if (!settings.enabled) return false;
  const size = item.totalBytes > 0 ? item.totalBytes : item.fileSize;
  return !(size > 0 && size < settings.minSizeMB * 1024 * 1024);
}

// ---------- "get the files on this page" ----------

// Runs inside the page: its HTML as the user sees it now (after scripts and
// logins), plus the media addresses only the DOM knows (currentSrc).
function readPage() {
  const extra = [...document.querySelectorAll('video, audio, source, img, a[href]')]
    .map((e) => e.currentSrc || e.src || e.href)
    .filter((u) => typeof u === 'string' && /^https?:/i.test(u));
  const links = [...new Set(extra)].map((u) => `<a href="${u.replace(/"/g, '&quot;')}"></a>`).join('\n');
  const html = document.documentElement.outerHTML;
  return { title: document.title, html: `${html.slice(0, 10_000_000)}\n<!-- sahm -->\n${links}` };
}

async function grabPage(tabId, frameId, pageUrl) {
  if (!/^https?:/i.test(pageUrl || '')) throw new Error('not a web page');
  const [res] = await chrome.scripting.executeScript({
    target: frameId ? { tabId, frameIds: [frameId] } : { tabId },
    func: readPage,
  });
  const page = res?.result;
  if (!page) throw new Error('could not read the page');
  const cookies = await cookieHeader(pageUrl);
  const r = await fetch(`${SAHM}/grab`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ pageUrl, title: page.title, html: page.html, cookies, userAgent: navigator.userAgent }),
    signal: AbortSignal.timeout(15000),
  });
  const data = await r.json().catch(() => ({}));
  if (!r.ok || !data.ok) throw new Error(data.error || `HTTP ${r.status}`);
  flashBadge('✓', '#36c98a');
}

// Decide before Chrome picks a file name, so no "Save as" dialog or partial
// file appears for downloads Sahm takes over.
chrome.downloads.onDeterminingFilename.addListener((item, suggest) => {
  (async () => {
    if (!(await shouldTake(item))) return suggest();
    try {
      await sendToSahm({
        url: item.finalUrl || item.url,
        fileName: baseName(item.filename),
        // Without a referrer from Chrome, the page the user is on is the best guess.
        referrer: item.referrer || await activeTabUrl(),
        media: /^(video|audio)\//i.test(item.mime || ''),
        headers: sentHeaders(item.finalUrl, item.url),
      });
    } catch (e) {
      // Sahm refused or vanished: let Chrome download it as usual.
      console.warn('Sahm did not take the download:', e);
      flashBadge('!', '#ff5d6c');
      return suggest();
    }
    await chrome.downloads.cancel(item.id).catch(() => {});
    await chrome.downloads.erase({ id: item.id }).catch(() => {});
  })();
  return true; // we answer asynchronously
});

// Say hello to Sahm right away, so it knows the extension is in.
chrome.runtime.onStartup.addListener(() => { sahmPing(); });

chrome.runtime.onInstalled.addListener(() => {
  sahmPing();
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({ id: 'sahm-link', title: chrome.i18n.getMessage('menuLink'), contexts: ['link'] });
    chrome.contextMenus.create({
      id: 'sahm-media',
      title: chrome.i18n.getMessage('menuMedia'),
      contexts: ['video', 'audio', 'image'],
    });
    chrome.contextMenus.create({
      id: 'sahm-grab',
      title: chrome.i18n.getMessage('menuGrab'),
      contexts: ['page', 'frame', 'link', 'image'],
    });
    chrome.contextMenus.create({
      id: 'sahm-page-video',
      title: chrome.i18n.getMessage('menuPageVideo'),
      contexts: ['page', 'video', 'frame'],
    });
  });
});

async function handleMenu(info, tab) {
  if (info.menuItemId === 'sahm-grab') {
    // Inside an iframe: that frame's page; otherwise the tab's.
    const inFrame = info.frameId && info.frameUrl;
    return grabPage(tab.id, inFrame ? info.frameId : 0, inFrame ? info.frameUrl : info.pageUrl);
  }
  if (info.menuItemId === 'sahm-page-video') {
    // Players hand the <video> a blob: URL; the page is what yt-dlp can read.
    const page = info.frameUrl && VIDEO_SITES.test(info.frameUrl) ? info.frameUrl : info.pageUrl;
    return sendVideoPage(page);
  }
  const url = info.menuItemId === 'sahm-link' ? info.linkUrl : info.srcUrl;
  // A blob: video only lives in the page: let yt-dlp read the page instead.
  if (info.menuItemId === 'sahm-media' && info.mediaType !== 'image' && !/^https?:/i.test(url || '')) {
    return sendVideoPage(info.frameUrl || info.pageUrl);
  }
  if (!url || !/^https?:/i.test(url)) throw new Error('not an http link');
  // A link to a video page (not a file): pick the quality in Sahm.
  if (info.menuItemId === 'sahm-link' && VIDEO_SITES.test(url)) return sendVideoPage(url);
  // A player inside an iframe checks the Referer against its own page.
  return sendToSahm({
    url,
    referrer: info.frameUrl || info.pageUrl,
    media: info.menuItemId === 'sahm-media',
  });
}

chrome.contextMenus.onClicked.addListener((info, tab) => {
  handleMenu(info, tab).catch((e) => {
    console.warn('Sahm did not take it:', e);
    flashBadge('!', '#ff5d6c');
  });
});

chrome.runtime.onMessage.addListener((msg, sender, reply) => {
  // The popup asks whether Sahm is running.
  if (msg === 'status') {
    sahmRunning().then(reply);
    return true;
  }
  // The button over a video in a page.
  if (msg?.type === 'video-button' && sender.tab) {
    grabPlayingVideo(msg, sender).then(() => reply({ ok: true }), (e) => reply({ ok: false, error: String(e.message || e) }));
    return true;
  }
  // The popup's "get the files on this page" button.
  if (msg?.type === 'grab' && msg.tabId) {
    grabPage(msg.tabId, 0, msg.url).then(() => reply({ ok: true }), (e) => reply({ ok: false, error: String(e.message || e) }));
    return true;
  }
  // The popup's "download this page's video" button.
  if (msg?.type === 'video' && /^https?:/i.test(msg.url || '')) {
    sendVideoPage(msg.url).then(() => reply({ ok: true }), (e) => reply({ ok: false, error: String(e.message || e) }));
    return true;
  }
});
