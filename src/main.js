const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (sel) => document.querySelector(sel);

const items = new Map(); // id -> view from the engine
const rows = new Map();  // id -> row element
let filter = 'all';
let settings = null;

const STATUS_TEXT = {
  connecting: L('بيتصل', 'Connecting'),
  downloading: L('شغال', 'Downloading'),
  paused: L('متوقف', 'Paused'),
  completed: L('خلص', 'Done'),
  failed: L('فشل', 'Failed'),
  queued: L('في الطابور', 'Queued'),
  waiting: L('مستني النت', 'Waiting for internet'),
};

const POWER_TEXT = {
  sleep: L('الكمبيوتر هينام', 'The PC will sleep'),
  shutdown: L('الكمبيوتر هيقفل', 'The PC will shut down'),
};

const CATEGORIES = {
  video: ['mp4', 'mkv', 'avi', 'mov', 'webm', 'flv', 'wmv', 'm4v', 'ts', '3gp'],
  audio: ['mp3', 'wav', 'flac', 'aac', 'ogg', 'm4a', 'opus', 'wma'],
  archive: ['zip', 'rar', '7z', 'tar', 'gz', 'xz', 'bz2', 'iso', 'zst'],
  program: ['exe', 'msi', 'apk', 'dmg', 'deb', 'rpm', 'appimage', 'msix', 'ipk'],
  doc: ['pdf', 'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'txt', 'epub', 'csv'],
  image: ['jpg', 'jpeg', 'png', 'gif', 'webp', 'svg', 'bmp', 'heic'],
};

const ICON = {
  pause: '<svg viewBox="0 0 24 24"><path d="M8 5v14M16 5v14"/></svg>',
  play: '<svg viewBox="0 0 24 24"><path d="M7 4.5v15l12-7.5z"/></svg>',
  retry: '<svg viewBox="0 0 24 24"><path d="M3 12a9 9 0 1 0 3-6.7L3 8M3 3v5h5"/></svg>',
};

const CONNECTION_CHOICES = [1, 2, 4, 6, 8, 12, 16, 24, 32];
const LIMIT_CHOICES = [0, 64, 128, 256, 512, 1024, 2048, 5120, 10240].map((k) => k * 1024);

// ---------- formatting ----------

function fmtBytes(n) {
  if (n == null) return '?';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
  const digits = i === 0 ? 0 : n < 10 ? 2 : n < 100 ? 1 : 0;
  return `${n.toFixed(digits)} ${units[i]}`;
}

function fmtDuration(sec) {
  if (!isFinite(sec) || sec < 0) return '';
  sec = Math.round(sec);
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  if (h) return L(`${h} س ${m} د`, `${h}h ${m}m`);
  if (m) return L(`${m} د ${s} ث`, `${m}m ${s}s`);
  return L(`${s} ث`, `${s}s`);
}

function filesText(n) {
  return L(`${n} ملف`, `${n} ${n === 1 ? 'file' : 'files'}`);
}

function peopleText(n) {
  return L(`${n} شخص`, `${n} ${n === 1 ? 'peer' : 'peers'}`);
}

const HASH_HINT = L('لو سيبتها فاضية، سهم هيحسب بصمة SHA-256 وتقارنها انت بعينك.',
  'Leave it empty and Sahm computes the SHA-256 for you to compare by eye.');

function limitLabel(bytes) {
  return bytes ? `${fmtBytes(bytes)}/s` : L('من غير حد', 'No limit');
}

function category(name) {
  const ext = (name.split('.').pop() || '').toLowerCase();
  for (const [cat, list] of Object.entries(CATEGORIES)) if (list.includes(ext)) return cat;
  return '';
}

function extLabel(name) {
  const parts = name.split('.');
  return parts.length > 1 ? parts.pop().slice(0, 4).toUpperCase() : 'FILE';
}

function isLive(v) {
  return v.status === 'downloading' || v.status === 'connecting' || v.status === 'waiting';
}

function groupOf(status) {
  return status === 'connecting' || status === 'downloading' || status === 'waiting' ? 'active' : status;
}

function toast(text, kind = '') {
  const el = document.createElement('div');
  el.className = `toast ${kind}`;
  el.textContent = text;
  $('#toasts').append(el);
  setTimeout(() => el.remove(), 4500);
}

async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    toast(String(e), 'error');
    throw e;
  }
}

// ---------- rendering ----------

function createRow(id) {
  const el = $('#row-tpl').content.firstElementChild.cloneNode(true);
  el.dataset.id = id;
  return el;
}

function renderBar(bar, v) {
  const total = v.size;
  const live = v.status === 'downloading' || v.status === 'connecting';
  // A video's earlier streams are done; yt-dlp's own downloads have no segments.
  const offset = v.video ? v.video.doneBytes : 0;
  if (!total) {
    bar.classList.toggle('indeterminate', live);
    bar.replaceChildren();
    if (v.status === 'completed') {
      const seg = document.createElement('div');
      seg.className = 'seg';
      seg.style.insetInlineStart = '0';
      seg.style.width = '100%';
      bar.append(seg);
    }
    return;
  }
  bar.classList.remove('indeterminate');
  const segs = v.status === 'completed' || v.video?.merging
    ? [{ start: 0, end: total - 1, pos: total, active: false }]
    : v.video?.viaYtdlp || v.torrent
      ? [{ start: 0, end: total - 1, pos: v.downloaded, active: live }]
      : [
        ...(offset ? [{ start: 0, end: offset - 1, pos: offset, active: false }] : []),
        ...[...v.segments].sort((a, b) => a.start - b.start)
          .map((s) => ({ ...s, start: s.start + offset, end: s.end + offset, pos: s.pos + offset })),
      ];
  while (bar.children.length < segs.length) {
    const d = document.createElement('div');
    d.className = 'seg';
    bar.append(d);
  }
  while (bar.children.length > segs.length) bar.lastChild.remove();
  segs.forEach((s, i) => {
    const d = bar.children[i];
    const done = Math.min(s.pos, s.end + 1) - s.start;
    d.style.insetInlineStart = `${(s.start / total) * 100}%`;
    d.style.width = `${(done / total) * 100}%`;
    d.classList.toggle('active', live && s.active && s.pos <= s.end);
  });
}

function render(v) {
  let el = rows.get(v.id);
  if (!el) {
    el = createRow(v.id);
    rows.set(v.id, el);
    // Newest first.
    const list = $('#list');
    const after = [...list.children].find((r) => items.get(r.dataset.id)?.createdAt < v.createdAt);
    list.insertBefore(el, after || null);
  }
  const name = v.fileName || v.video?.title || v.url;
  const live = isLive(v);
  const merging = live && v.video?.merging;
  el.className = `row ${v.status}`;

  const badge = el.querySelector('.badge');
  badge.className = `badge ${v.video && !v.fileName ? 'video' : category(name)}`;
  badge.textContent = v.torrent && v.torrent.files > 1 ? 'TOR'
    : v.fileName ? extLabel(v.fileName) : v.video ? 'VID' : '…';
  if (v.torrent && v.torrent.files > 1) badge.className = 'badge archive';

  el.querySelector('.name').textContent = name;
  el.querySelector('.name').title = v.url;
  const quality = el.querySelector('.quality');
  quality.hidden = !v.video?.label;
  quality.textContent = v.video?.label || '';
  const chip = el.querySelector('.chip');
  chip.className = `chip ${merging ? 'merging' : v.status}`;
  chip.textContent = merging ? (v.video.mp3 ? L('بيحوّل لـ MP3', 'Converting to MP3') : L('بيجمّع الصوت والصورة', 'Merging audio and video'))
    : v.video && v.status === 'connecting' ? L('بيقرا الصفحة', 'Reading the page')
      : v.torrent && v.status === 'connecting' ? L('بيدوّر على ناس', 'Finding peers')
        : STATUS_TEXT[v.status] || v.status;

  renderBar(el.querySelector('.bar'), v);

  el.querySelector('.size').textContent = v.status === 'completed'
    ? fmtBytes(v.size ?? v.downloaded)
    : `${fmtBytes(v.downloaded)} / ${fmtBytes(v.size)}`;
  el.querySelector('.pct').textContent = v.size && v.status !== 'completed'
    ? `${Math.min(100, (v.downloaded / v.size) * 100).toFixed(1)}%` : '';
  const seeding = !!v.torrent?.seeding;
  el.querySelector('.speed').textContent = v.status === 'downloading' && !merging ? `${fmtBytes(v.speed)}/s`
    : seeding ? `↑ ${fmtBytes(v.torrent.uploadSpeed)}/s` : '';
  const eta = v.status === 'downloading' && !merging && v.size && v.speed > 0
    ? fmtDuration(Math.max(0, v.size - v.downloaded) / v.speed) : '';
  el.querySelector('.eta').textContent = eta ? L(`باقي ${eta}`, `${eta} left`) : '';
  const activeConns = v.segments.filter((s) => s.active && s.pos <= s.end).length;
  const stream = v.video && v.video.streams.length > 1 && !v.video.viaYtdlp
    ? ` · ${v.video.stage === 0 ? L('الصورة', 'video') : L('الصوت', 'audio')}` : '';
  el.querySelector('.conns').textContent = seeding ? L(`بيرفع للناس · رفعت ${fmtBytes(v.torrent.uploaded)}`, `Sharing · uploaded ${fmtBytes(v.torrent.uploaded)}`)
    : v.status !== 'downloading' || merging ? ''
    : v.torrent ? peopleText(v.torrent.peers) + (v.torrent.files > 1 ? L(` · ${v.torrent.selected} من ${v.torrent.files} ملف`, ` · ${v.torrent.selected} of ${v.torrent.files} files`) : '')
    : v.video?.viaYtdlp ? L('بيحمّل عن طريق yt-dlp', 'Downloading through yt-dlp')
      : (v.resumable ? L(`${activeConns} اتصال`, `${activeConns} ${activeConns === 1 ? 'connection' : 'connections'}`) : L('اتصال واحد (السيرفر مش بيدعم التقسيم)', 'One connection (the server can\'t split)')) + stream;
  el.querySelector('.limit').textContent = v.speedLimit && v.status !== 'completed'
    ? L(`الحد ${limitLabel(v.speedLimit)}`, `Limit ${limitLabel(v.speedLimit)}`) : '';
  el.querySelector('.err').textContent = ['failed', 'waiting', 'completed'].includes(v.status) ? (v.error || '') : '';

  const toggle = el.querySelector('[data-act=toggle]');
  // A finished torrent that is still sharing can be stopped from here.
  toggle.hidden = v.status === 'completed' && !seeding;
  toggle.innerHTML = live ? ICON.pause : v.status === 'failed' ? ICON.retry : ICON.play;
  toggle.title = live ? L('إيقاف مؤقت', 'Pause') : v.status === 'failed' ? L('حاول تاني', 'Retry')
    : v.status === 'queued' ? L('ابدأ دلوقتي من غير ما يستنى', 'Start now, skip the queue') : L('كمّل', 'Resume');
  toggle.setAttribute('aria-label', toggle.title);
  if (seeding) {
    toggle.innerHTML = ICON.pause;
    toggle.title = L('وقّف الرفع', 'Stop sharing');
    toggle.setAttribute('aria-label', toggle.title);
  }
  el.querySelector('[data-act=open]').hidden = v.status !== 'completed';
  el.querySelector('[data-act=verify]').hidden = v.status !== 'completed';
  el.querySelector('[data-act=limit]').hidden = v.status === 'completed' || !!v.torrent;
  if (v.torrent && v.torrent.files > 1) el.querySelector('[data-act=verify]').hidden = true;
  el.querySelector('[data-act=details]').hidden = !v.torrent;
  el.querySelector('[data-act=refresh]').hidden = !!v.torrent || !!v.video || !['failed', 'paused', 'waiting'].includes(v.status);

  el.hidden = !isShown(v);
}

// ---------- search ----------

let query = '';

function isShown(v) {
  if (filter !== 'all' && groupOf(v.status) !== filter) return false;
  if (!query) return true;
  const hay = `${v.fileName || ''} ${v.video?.title || ''} ${v.url || ''}`.toLowerCase();
  return query.split(/\s+/).every((w) => hay.includes(w));
}

function applySearch() {
  query = $('#search').value.trim().toLowerCase();
  for (const v of items.values()) {
    const el = rows.get(v.id);
    if (el) el.hidden = !isShown(v);
  }
  refreshSummary();
}

$('#search').addEventListener('input', applySearch);
$('#search').addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && e.target.value) {
    e.preventDefault();
    e.stopPropagation();
    e.target.value = '';
    applySearch();
  }
});
document.addEventListener('keydown', (e) => {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f' && !document.querySelector('dialog[open]')) {
    e.preventDefault();
    $('#search').focus();
    $('#search').select();
  }
});

// ---------- speed graph + daily totals ----------

const SPEED_POINTS = 120; // two minutes, one point a second
const speedHistory = new Array(SPEED_POINTS).fill(0);
let currentSpeed = 0;

function drawSpeed() {
  const canvas = $('#speed-graph');
  const w = canvas.clientWidth;
  const h = canvas.clientHeight;
  if (!w || !h) return;
  const dpr = window.devicePixelRatio || 1;
  if (canvas.width !== Math.round(w * dpr)) {
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
  }
  const ctx = canvas.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const peak = Math.max(...speedHistory);
  $('#speed-peak').textContent = peak > 0 ? L(`أعلى سرعة ${fmtBytes(peak)}/s`, `Peak ${fmtBytes(peak)}/s`) : '';
  const top = Math.max(peak * 1.2, 64 * 1024);
  const step = w / (SPEED_POINTS - 1);
  const y = (v) => h - 4 - (v / top) * (h - 14);
  // Now is on the right edge; older seconds go left.
  const x = (i) => w - i * step;
  ctx.beginPath();
  speedHistory.forEach((v, i) => (i ? ctx.lineTo(x(i), y(v)) : ctx.moveTo(x(i), y(v))));
  const line = ctx.createLinearGradient(w, 0, 0, 0);
  line.addColorStop(0, '#6f42f5');
  line.addColorStop(0.7, '#d6307f');
  line.addColorStop(1, '#f2783a');
  ctx.strokeStyle = line;
  ctx.lineWidth = 2;
  ctx.lineJoin = 'round';
  ctx.stroke();
  ctx.lineTo(x(SPEED_POINTS - 1), h);
  ctx.lineTo(x(0), h);
  ctx.closePath();
  const fill = ctx.createLinearGradient(0, 0, 0, h);
  fill.addColorStop(0, 'rgba(214, 48, 127, .32)');
  fill.addColorStop(1, 'rgba(111, 66, 245, 0)');
  ctx.fillStyle = fill;
  ctx.fill();
}

setInterval(() => {
  // Newest first: index 0 is now.
  speedHistory.unshift(currentSpeed);
  speedHistory.length = SPEED_POINTS;
  if (!document.hidden) drawSpeed();
}, 1000);
window.addEventListener('resize', drawSpeed);

function showStats(t) {
  $('#st-today').textContent = fmtBytes(t.today);
  $('#st-month').textContent = fmtBytes(t.month);
  $('#st-all').textContent = fmtBytes(t.all);
  const max = Math.max(...t.week, 1);
  const days = L(['الأحد', 'الاتنين', 'التلات', 'الأربع', 'الخميس', 'الجمعة', 'السبت'],
    ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday']);
  const box = $('#st-week');
  box.replaceChildren(...t.week.map((b, i) => {
    const bar = document.createElement('i');
    bar.style.height = `${Math.max(8, (b / max) * 100)}%`;
    const day = new Date(Date.now() - (t.week.length - 1 - i) * 86400000);
    bar.title = `${i === t.week.length - 1 ? L('النهارده', 'Today') : days[day.getDay()]}: ${fmtBytes(b)}`;
    if (i === t.week.length - 1) bar.className = 'today';
    return bar;
  }));
}

function refreshSummary() {
  const counts = { all: 0, active: 0, queued: 0, paused: 0, completed: 0, failed: 0 };
  let speed = 0;
  for (const v of items.values()) {
    counts.all++;
    counts[groupOf(v.status)]++;
    if (v.status === 'downloading') speed += v.speed;
  }
  for (const [k, n] of Object.entries(counts)) {
    document.querySelector(`[data-count=${k}]`).textContent = n;
  }
  $('#total-speed').textContent = `${fmtBytes(speed)}/s`;
  currentSpeed = speed;
  const anyVisible = [...rows.values()].some((r) => !r.hidden);
  $('#empty').classList.toggle('show', !anyVisible);
  $('#empty p').textContent = query ? L('مفيش حاجة بالاسم ده', 'Nothing by that name') : L('مفيش تحميلات هنا', 'No downloads here');
  $('#empty small').textContent = query ? L('جرّب كلمة تانية، أو امسح البحث بـ Esc', 'Try another word, or clear the search with Esc')
    : L('الصق رابط فوق، أو اضغط Ctrl+V في أي حتة', 'Paste a link above, or press Ctrl+V anywhere');
}

function upsert(v) {
  const prev = items.get(v.id);
  items.set(v.id, v);
  render(v);
  refreshSummary();
  if (prev && prev.status !== 'completed' && v.status === 'completed') {
    toast(L(`خلص: ${v.fileName}`, `Done: ${v.fileName}`), 'ok');
  } else if (prev && prev.status !== 'failed' && v.status === 'failed') {
    toast(`${L('فشل', 'Failed')}: ${v.fileName || v.video?.title || v.url}\n${v.error || ''}`, 'error');
  }
}

function drop(id) {
  items.delete(id);
  rows.get(id)?.remove();
  rows.delete(id);
  refreshSummary();
}

// ---------- adding downloads ----------

function extractUrls(text) {
  return (text.match(/https?:\/\/[^\s"'<>]+/gi) || []).map((u) => u.trim());
}

// Pages yt-dlp reads; a link to them is a page, not a file.
const VIDEO_SITES = /^https?:\/\/([^/]+\.)?(youtube\.com|youtu\.be|vimeo\.com|dailymotion\.com|dai\.ly|facebook\.com|fb\.watch|instagram\.com|tiktok\.com|twitter\.com|x\.com|twitch\.tv|reddit\.com|redd\.it|soundcloud\.com|bilibili\.com|ok\.ru|vk\.com|rumble\.com|streamable\.com|bitchute\.com|odysee\.com|ted\.com|archive\.org\/details)(\/|$)/i;

function isVideoPage(url) {
  return VIDEO_SITES.test(url);
}

async function addUrls(urls, dir, connections, headersOf = () => null) {
  let added = 0;
  for (const url of urls) {
    try {
      upsert(await call('add_download', { url, dir: dir || null, connections: connections || null, headers: headersOf(url) }));
      added++;
    } catch { /* toast already shown */ }
  }
  return added;
}

$('#quick-add').addEventListener('submit', async (e) => {
  e.preventDefault();
  const input = $('#url');
  if (isTorrentLink(input.value.trim())) {
    openTorrentDialog(input.value.trim());
    input.value = '';
    return;
  }
  const urls = extractUrls(input.value);
  if (!urls.length) {
    toast(L('الصق رابط يبدأ بـ http أو https', 'Paste a link starting with http or https'), 'error');
    return;
  }
  if (urls.length === 1 && isVideoPage(urls[0])) {
    openVideoDialog(urls[0]);
    input.value = '';
    return;
  }
  if (await addUrls(urls)) input.value = '';
});

function fillSelect(select, values, label, current) {
  select.replaceChildren(...values.map((v) => {
    const o = document.createElement('option');
    o.value = v;
    o.textContent = label(v);
    o.selected = v === current;
    return o;
  }));
}

function openAddDialog(text = '') {
  $('#add-urls').value = text || $('#url').value;
  $('#add-dir').value = settings.downloadDir;
  fillSelect($('#add-conns'), CONNECTION_CHOICES, (n) => `${n}`, settings.connections);
  $('#add-dialog').showModal();
  $('#add-urls').focus();
}

$('#open-add').addEventListener('click', () => openAddDialog());

$('#add-dialog form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const urls = extractUrls($('#add-urls').value);
  if (!urls.length) {
    toast(L('مفيش روابط صحيحة', 'No valid links'), 'error');
    return;
  }
  await addUrls(urls, $('#add-dir').value.trim(), Number($('#add-conns').value));
  $('#url').value = '';
  $('#add-dialog').close();
});

// Ctrl+V anywhere outside a text field adds the pasted links.
document.addEventListener('paste', (e) => {
  if (e.target.closest('input, textarea')) return;
  const text = e.clipboardData.getData('text');
  if (isTorrentLink(text.trim())) return openTorrentDialog(text.trim());
  const urls = extractUrls(text);
  if (urls.length === 1 && isVideoPage(urls[0])) openVideoDialog(urls[0]);
  else if (urls.length === 1) addUrls(urls);
  else if (urls.length > 1) openAddDialog(urls.join('\n'));
});

// ---------- torrents ----------

let torrentInfo = null;

function isTorrentLink(text) {
  return /^magnet:\?/i.test(text) || /^https?:\/\/\S+\.torrent(\?\S*)?$/i.test(text);
}

function openTorrentDialog(source = '') {
  torrentInfo = null;
  $('#torrent-src').value = source;
  $('#torrent-dir').value = settings.downloadDir;
  ['torrent-loading', 'torrent-error', 'torrent-meta'].forEach((id) => show(id, false));
  $('#torrent-go').disabled = true;
  if (!$('#torrent-dialog').open) $('#torrent-dialog').showModal();
  if (source) fetchTorrent();
  else $('#torrent-src').focus();
}

let torrentRun = 0;
async function fetchTorrent() {
  const source = $('#torrent-src').value.trim();
  if (!source) return;
  const run = ++torrentRun;
  torrentInfo = null;
  show('torrent-meta', false);
  show('torrent-error', false);
  show('torrent-loading', true);
  $('#torrent-go').disabled = true;
  try {
    const info = await invoke('torrent_info', { source });
    if (run !== torrentRun) return;
    torrentInfo = info;
    renderTorrentFiles(info);
  } catch (err) {
    if (run !== torrentRun) return;
    $('#torrent-error-text').textContent = `${err}`;
    show('torrent-error', true);
  } finally {
    if (run === torrentRun) show('torrent-loading', false);
  }
}

function renderTorrentFiles(info) {
  $('#torrent-name').textContent = info.name;
  $('#torrent-size').textContent = `${fmtBytes(info.size)} · ${filesText(info.files.length)}`;
  const box = $('#torrent-files');
  box.replaceChildren();
  for (const f of info.files) {
    const label = document.createElement('label');
    const cb = document.createElement('input');
    cb.type = 'checkbox';
    cb.checked = true;
    cb.value = f.index;
    cb.dataset.size = f.size;
    const t = document.createElement('span');
    t.className = 't';
    t.dir = 'auto';
    t.textContent = f.path;
    t.title = f.path;
    const d = document.createElement('span');
    d.className = 'd';
    d.textContent = fmtBytes(f.size);
    label.append(cb, t, d);
    box.append(label);
  }
  // One file: nothing to choose.
  show('torrent-files-box', info.files.length > 1);
  show('torrent-meta', true);
  updateTorrentCount();
}

function pickedTorrentFiles() {
  return [...document.querySelectorAll('#torrent-files input:checked')];
}

function updateTorrentCount() {
  const picked = pickedTorrentFiles();
  const size = picked.reduce((n, cb) => n + Number(cb.dataset.size), 0);
  const of = torrentInfo?.files.length || 0;
  $('#torrent-count').textContent = L(`اخترت ${picked.length} من ${of} · ${fmtBytes(size)}`, `${picked.length} of ${of} picked · ${fmtBytes(size)}`);
  $('#torrent-go').disabled = !torrentInfo || picked.length === 0;
  $('#torrent-go').textContent = torrentInfo && picked.length < torrentInfo.files.length
    ? L(`حمّل ${picked.length} ملف`, `Download ${filesText(picked.length)}`) : L('حمّل', 'Download');
}

$('#torrent-files').addEventListener('change', updateTorrentCount);
$('#torrent-all').addEventListener('click', () => {
  document.querySelectorAll('#torrent-files input').forEach((cb) => { cb.checked = true; });
  updateTorrentCount();
});
$('#torrent-none').addEventListener('click', () => {
  document.querySelectorAll('#torrent-files input').forEach((cb) => { cb.checked = false; });
  updateTorrentCount();
});
$('#torrent-fetch').addEventListener('click', fetchTorrent);
$('#torrent-src').addEventListener('keydown', (e) => {
  if (e.key === 'Enter') { e.preventDefault(); fetchTorrent(); }
});
$('#torrent-file').addEventListener('click', async () => {
  const path = await invoke('pick_torrent_file');
  if (path) { $('#torrent-src').value = path; fetchTorrent(); }
});
$('#open-torrent').addEventListener('click', () => openTorrentDialog());

$('#torrent-dialog form').addEventListener('submit', async (e) => {
  e.preventDefault();
  if (!torrentInfo) return;
  const picked = pickedTorrentFiles().map((cb) => Number(cb.value));
  const all = picked.length === torrentInfo.files.length;
  $('#torrent-go').disabled = true;
  try {
    const view = await call('add_torrent', {
      torrent: { key: torrentInfo.key, files: all ? [] : picked, dir: $('#torrent-dir').value.trim() || null },
    });
    upsert(view);
    $('#torrent-dialog').close();
    toast(L(`بدأ تحميل ${torrentInfo.name}`, `Started ${torrentInfo.name}`), 'ok');
  } catch {
    $('#torrent-go').disabled = false;
  }
});

// ---------- Chrome extension setup ----------

let extInfo = { seen: false, folder: null };

function renderExtension() {
  $('#ext-card').hidden = extInfo.seen;
  $('#ext-status').textContent = extInfo.seen ? L('متوصّلة ✓', 'Connected ✓') : L('لسه ما اتركبتش', 'Not installed yet');
  $('#ext-path').textContent = extInfo.folder || L('مش لاقي الفولدر، سطّب سهم تاني', 'Folder not found, reinstall Sahm');
  show('ext-wait', !extInfo.seen);
  show('ext-ok', extInfo.seen);
}

async function loadExtension() {
  extInfo = await invoke('extension_status').catch(() => extInfo);
  renderExtension();
}

document.querySelectorAll('[data-ext-setup]').forEach((b) => b.addEventListener('click', () => {
  $('#settings-dialog').close();
  loadExtension();
  $('#ext-dialog').showModal();
}));
$('#ext-chrome').addEventListener('click', () => call('open_chrome_extensions').catch(() => {}));
$('#ext-folder').addEventListener('click', () => call('open_extension_folder').catch(() => {}));
$('#ext-copy').addEventListener('click', async () => {
  if (!extInfo.folder) return;
  try {
    await navigator.clipboard.writeText(extInfo.folder);
    toast(L('اتنسخ، الصقه في Load unpacked', 'Copied, paste it in Load unpacked'), 'ok');
  } catch {
    toast(L('ما اتنسخش، علّم المكان وانسخه بإيدك', 'Could not copy, select the path and copy it by hand'), 'error');
  }
});

// ---------- quick speed limit (side pane) ----------

function renderQuickLimit() {
  fillSelect($('#quick-limit'), LIMIT_CHOICES, (b) => (b ? `${fmtBytes(b)}/s` : L('من غير حد', 'No limit')), settings.globalLimit);
  $('#quick-limit-row').classList.toggle('on', settings.globalLimit > 0);
}

$('#quick-limit').addEventListener('change', async () => {
  const limit = Number($('#quick-limit').value);
  try {
    settings = await call('save_settings', { settings: { ...settings, globalLimit: limit } });
    toast(limit ? L(`أقصى سرعة دلوقتي ${fmtBytes(limit)}/s`, `Top speed is now ${fmtBytes(limit)}/s`) : L('شلت حد السرعة', 'Speed limit removed'), 'ok');
  } catch { /* toast shown */ }
  renderQuickLimit();
});

// ---------- new link for a download ----------

let refreshId = null;

async function openRefreshDialog(id) {
  const v = items.get(id);
  if (!v) return;
  refreshId = id;
  $('#refresh-name').textContent = v.fileName || v.url;
  const old = document.createElement('bdi');
  old.textContent = v.url;
  $('#refresh-old').replaceChildren(L('الرابط القديم: ', 'Old link: '), old);
  $('#refresh-old').title = v.url;
  show('refresh-error', false);
  $('#refresh-go').disabled = false;
  $('#refresh-go').textContent = L('كمّل بالرابط الجديد', 'Continue with the new link');
  const copied = await invoke('clipboard_link').catch(() => null);
  $('#refresh-url').value = copied && copied !== v.url ? copied : '';
  $('#refresh-dialog').showModal();
  $('#refresh-url').focus();
  // While this is open, the next download the browser hands over is the new link.
  invoke('set_capture', { id }).catch(() => {});
}

$('#refresh-dialog').addEventListener('close', () => {
  refreshId = null;
  invoke('set_capture', { id: null }).catch(() => {});
});

function refreshCaptured({ ok, view, error }) {
  if (!$('#refresh-dialog').open) return;
  if (ok) {
    upsert(view);
    $('#refresh-dialog').close();
    toast(L('سهم مسك الرابط الجديد من المتصفح وكمّل التحميل', 'Sahm caught the new link from the browser and resumed'), 'ok');
  } else {
    $('#refresh-error').textContent = `${error}\n${L('المتصفح هيحمّل الرابط ده عادي. جرّب رابط تاني.', 'The browser will download that link itself. Try another link.')}`;
    show('refresh-error', true);
  }
}

$('#refresh-url').addEventListener('input', () => show('refresh-error', false));

$('#refresh-dialog form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const url = $('#refresh-url').value.trim();
  if (!url) return $('#refresh-url').focus();
  $('#refresh-go').disabled = true;
  $('#refresh-go').textContent = L('بيتأكد من الرابط…', 'Checking the link…');
  try {
    upsert(await invoke('refresh_url', { id: refreshId, url }));
    $('#refresh-dialog').close();
    toast(L('تمام، كمّل بالرابط الجديد', 'Done, resumed with the new link'), 'ok');
  } catch (err) {
    $('#refresh-error').textContent = String(err);
    show('refresh-error', true);
    $('#refresh-go').disabled = false;
    $('#refresh-go').textContent = L('كمّل بالرابط الجديد', 'Continue with the new link');
  }
});

// ---------- files from a page ----------

const KIND_TEXT = L(
  { Videos: 'فيديو', Music: 'صوت', Pictures: 'صور', Programs: 'برامج', Compressed: 'مضغوط', Documents: 'مستندات' },
  { Videos: 'Video', Music: 'Audio', Pictures: 'Pictures', Programs: 'Programs', Compressed: 'Archives', Documents: 'Documents' },
);
const SMALL_PICTURE = 30 * 1024;
let grabFiles = [];
let grabKind = 'all';
let grabRun = 0;
const grabPicked = new Set();
// Headers per file when the page came from the browser (its cookies...).
let grabHeaders = null;

async function openGrabDialog(url = '', fromBrowser = false) {
  grabFiles = [];
  grabPicked.clear();
  grabHeaders = null;
  ['grab-loading', 'grab-error', 'grab-result'].forEach((id) => show(id, false));
  $('#grab-go').disabled = true;
  $('#grab-go').textContent = L('حمّل', 'Download');
  $('#grab-dir').value = settings.downloadDir;
  if (!url && !fromBrowser) url = (await invoke('clipboard_link').catch(() => null)) || '';
  $('#grab-url').value = url;
  if (!$('#grab-dialog').open) $('#grab-dialog').showModal();
  $('#grab-url').focus();
  $('#grab-url').select();
}

function showGrabPage(page, fromBrowser) {
  grabFiles = page.files;
  grabPicked.clear();
  grabKind = 'all';
  $('#grab-filter').value = '';
  $('#grab-title').textContent = page.title;
  $('#grab-found').textContent = page.files.length ? L(`· لقيت ${page.files.length} ملف`, `· found ${filesText(page.files.length)}`) : '';
  if (!page.files.length) {
    $('#grab-error-text').textContent = fromBrowser
      ? L('ملقتش ملفات في الصفحة دي.', 'No files found on this page.')
      : L('ملقتش ملفات في الصفحة دي. لو الصفحة محتاجة تسجيل دخول أو بتجيب ملفاتها بعد ما تفتح، افتحها في المتصفح ودوس كليك يمين ← "هات كل الملفات اللي في الصفحة دي بسهم".',
        'No files found on this page. If it needs a sign-in or loads its files after opening, open it in the browser and right-click → "Get every file on this page with Sahm".');
    show('grab-error', true);
  } else {
    renderGrab();
    show('grab-result', true);
  }
}

async function fetchGrab() {
  const url = $('#grab-url').value.trim();
  if (!url) return;
  const run = ++grabRun;
  grabHeaders = null;
  ['grab-error', 'grab-result'].forEach((id) => show(id, false));
  $('#grab-loading p').textContent = L('بيقرا الصفحة ويشوف حجم كل ملف…', 'Reading the page and checking each file\'s size…');
  show('grab-loading', true);
  $('#grab-go').disabled = true;
  try {
    const page = await invoke('grab_page', { url });
    if (run !== grabRun) return;
    showGrabPage(page, false);
  } catch (err) {
    if (run !== grabRun) return;
    $('#grab-error-text').textContent = String(err);
    show('grab-error', true);
  } finally {
    if (run === grabRun) show('grab-loading', false);
  }
}

function grabVisible() {
  const words = $('#grab-filter').value.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const hideSmall = $('#grab-small').checked;
  return grabFiles.filter((f) => (grabKind === 'all' || f.kind === grabKind)
    && !(hideSmall && f.kind === 'Pictures' && f.size != null && f.size < SMALL_PICTURE)
    && words.every((w) => `${f.name} ${f.url}`.toLowerCase().includes(w)));
}

function renderGrab() {
  // Type chips with counts.
  const counts = {};
  for (const f of grabFiles) counts[f.kind] = (counts[f.kind] || 0) + 1;
  const chips = [['all', L('الكل', 'All'), grabFiles.length], ...Object.keys(KIND_TEXT).filter((k) => counts[k]).map((k) => [k, KIND_TEXT[k], counts[k]])];
  $('#grab-kinds').replaceChildren(...chips.map(([k, label, n]) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.dataset.kind = k;
    b.className = k === grabKind ? 'active' : '';
    b.textContent = label;
    const c = document.createElement('small');
    c.textContent = n;
    b.append(c);
    return b;
  }));
  const list = $('#grab-list');
  const shown = grabVisible();
  list.replaceChildren(...shown.map((f) => {
    const label = document.createElement('label');
    const cb = document.createElement('input');
    cb.type = 'checkbox';
    cb.value = f.url;
    cb.checked = grabPicked.has(f.url);
    const t = document.createElement('span');
    t.className = 't';
    t.dir = 'auto';
    t.textContent = f.name;
    t.title = f.url;
    const k = document.createElement('span');
    k.className = 'k';
    k.textContent = KIND_TEXT[f.kind] || '';
    const d = document.createElement('span');
    d.className = 'd';
    d.textContent = f.size != null ? fmtBytes(f.size) : '?';
    label.append(cb, t, k, d);
    return label;
  }));
  if (!shown.length) {
    const empty = document.createElement('div');
    empty.className = 'td-empty';
    empty.textContent = L('مفيش ملفات بالفلتر ده', 'No files match this filter');
    list.append(empty);
  }
  updateGrabCount();
}

function updateGrabCount() {
  const picked = grabFiles.filter((f) => grabPicked.has(f.url));
  const size = picked.reduce((n, f) => n + (f.size || 0), 0);
  $('#grab-count').textContent = picked.length ? L(`اخترت ${picked.length} · ${fmtBytes(size)}`, `${picked.length} picked · ${fmtBytes(size)}`)
    : L('اختار الملفات اللي عايزها', 'Pick the files you want');
  $('#grab-go').disabled = picked.length === 0;
  $('#grab-go').textContent = picked.length ? L(`حمّل ${picked.length} ملف`, `Download ${filesText(picked.length)}`) : L('حمّل', 'Download');
}

$('#open-grab').addEventListener('click', () => openGrabDialog());
$('#grab-fetch').addEventListener('click', fetchGrab);
$('#grab-url').addEventListener('keydown', (e) => {
  if (e.key === 'Enter') { e.preventDefault(); fetchGrab(); }
});
$('#grab-kinds').addEventListener('click', (e) => {
  const b = e.target.closest('button');
  if (!b) return;
  grabKind = b.dataset.kind;
  renderGrab();
});
$('#grab-filter').addEventListener('input', renderGrab);
$('#grab-filter').addEventListener('keydown', (e) => { if (e.key === 'Enter') e.preventDefault(); });
$('#grab-small').addEventListener('change', renderGrab);
$('#grab-list').addEventListener('change', (e) => {
  if (!e.target.matches('input[type=checkbox]')) return;
  if (e.target.checked) grabPicked.add(e.target.value);
  else grabPicked.delete(e.target.value);
  updateGrabCount();
});
$('#grab-all').addEventListener('click', () => {
  for (const f of grabVisible()) grabPicked.add(f.url);
  renderGrab();
});
$('#grab-none').addEventListener('click', () => {
  grabPicked.clear();
  renderGrab();
});

$('#grab-dialog form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const urls = grabFiles.filter((f) => grabPicked.has(f.url)).map((f) => f.url);
  if (!urls.length) return;
  $('#grab-go').disabled = true;
  const headers = grabHeaders;
  const added = await addUrls(urls, $('#grab-dir').value.trim(), null, (u) => headers?.get(u) || null);
  $('#grab-dialog').close();
  if (added) toast(L(`اتضاف ${added} ملف للتحميل`, `Added ${filesText(added)}`), 'ok');
});

// ---------- torrent details ----------

let tdId = null;
let tdTimer = null;
let tdChosen = null; // file selection the user changed but hasn't saved
let tdLastPeers = new Map(); // address → bytes from them, for per-person speed
let tdLastAt = 0;

function openTorrentDetails(id) {
  tdId = id;
  tdChosen = null;
  tdLastPeers = new Map();
  $('#td-save').hidden = true;
  $('#td-files').replaceChildren();
  $('#td-peerlist').replaceChildren();
  showTdTab('files');
  if (!$('#td-dialog').open) $('#td-dialog').showModal();
  refreshTorrentDetails();
  clearInterval(tdTimer);
  tdTimer = setInterval(refreshTorrentDetails, 1000);
}

$('#td-dialog').addEventListener('close', () => {
  clearInterval(tdTimer);
  tdId = null;
});

function showTdTab(tab) {
  document.querySelectorAll('[data-td-tab]').forEach((b) => b.classList.toggle('active', b.dataset.tdTab === tab));
  show('td-files', tab === 'files');
  show('td-peerlist', tab === 'peers');
}
document.querySelectorAll('[data-td-tab]').forEach((b) => b.addEventListener('click', () => showTdTab(b.dataset.tdTab)));

async function refreshTorrentDetails() {
  const id = tdId;
  if (!id) return;
  let d;
  try {
    d = await invoke('torrent_details', { id });
  } catch (err) {
    clearInterval(tdTimer);
    $('#td-dialog').close();
    toast(String(err), 'error');
    return;
  }
  if (id !== tdId) return;
  renderTorrentDetails(d);
}

function tdCell(cls, text, dir) {
  const el = document.createElement('span');
  el.className = cls;
  el.textContent = text;
  if (dir) el.dir = dir;
  return el;
}

function tdHeader(...labels) {
  const row = document.createElement('div');
  row.className = 'td-row headr';
  for (const l of labels) row.append(tdCell('', l));
  return row;
}

function renderTorrentDetails(d) {
  const v = d.view;
  $('#td-name').textContent = v.fileName;
  const pct = v.size ? (v.downloaded / v.size) * 100 : 0;
  const bar = $('#td-bar');
  bar.style.width = `${pct}%`;
  bar.className = v.status === 'completed' ? 'done' : v.status === 'failed' ? 'failed' : '';
  const state = v.torrent.seeding ? L('خلص وبيرفع', 'Done, sharing')
    : v.status === 'connecting' ? L('بيدوّر على ناس', 'Finding peers') : STATUS_TEXT[v.status] || v.status;
  $('#td-status').textContent = v.status === 'completed' ? state : `${state} · \u2066${pct.toFixed(1)}%\u2069`;
  $('#td-done').textContent = `${fmtBytes(v.downloaded)} / ${fmtBytes(v.size)}`;
  $('#td-down').textContent = `${fmtBytes(v.speed)}/s`;
  $('#td-up').textContent = `${fmtBytes(v.torrent.uploadSpeed)}/s`;
  $('#td-uploaded').textContent = fmtBytes(v.torrent.uploaded);
  $('#td-eta').textContent = v.status === 'downloading' && v.torrent.eta ? fmtDuration(v.torrent.eta) : '—';
  $('#td-peers').textContent = peopleText(v.torrent.peers);
  $('#td-added').textContent = v.createdAt ? new Date(v.createdAt).toLocaleString(L('ar-EG-u-nu-latn', 'en-GB'), { dateStyle: 'medium', timeStyle: 'short' }) : '—';
  $('#td-dir').textContent = v.dir;
  $('#td-dir').title = v.dir;
  $('#td-hash').textContent = d.infoHash;

  // Files
  $('#td-files-n').textContent = `(${d.files.length})`;
  const files = $('#td-files');
  const keepScroll = files.scrollTop;
  const frag = [tdHeader('', L('الملف', 'File'), L('الحجم', 'Size'), L('اتحمّل', 'Done'), '')];
  for (const f of d.files) {
    const chosen = tdChosen ? tdChosen.has(f.index) : f.selected;
    const row = document.createElement('label');
    row.className = `td-row${chosen ? '' : ' off'}`;
    const cb = document.createElement('input');
    cb.type = 'checkbox';
    cb.checked = chosen;
    cb.dataset.index = f.index;
    cb.disabled = d.files.length === 1;
    const p = f.size ? (f.done / f.size) * 100 : 100;
    const prog = document.createElement('span');
    prog.className = 'prog';
    const pb = document.createElement('span');
    pb.className = 'bar';
    const fill = document.createElement('div');
    fill.style.width = `${p}%`;
    if (p >= 100) fill.className = 'done';
    pb.append(fill);
    prog.append(pb, tdCell('', `${p >= 100 ? 100 : p.toFixed(1)}%`));
    const done = f.done >= f.size;
    const state = done ? tdCell('st ok', L('خلص', 'Done'))
      : !f.selected ? tdCell('st off', L('مش هيتحمّل', 'Skipped'))
        : tdCell('st', v.status === 'downloading' ? L('بينزل', 'Downloading') : L('لسه', 'Pending'));
    const name = tdCell('t', f.path);
    name.title = f.path;
    row.append(cb, name, tdCell('n', fmtBytes(f.size)), prog, state);
    frag.push(row);
  }
  files.replaceChildren(...frag);
  files.scrollTop = keepScroll;

  // People
  const now = performance.now();
  const secs = tdLastAt ? (now - tdLastAt) / 1000 : 0;
  tdLastAt = now;
  $('#td-peers-n').textContent = `(${d.peers.length})`;
  const peers = $('#td-peerlist');
  if (!d.peers.length) {
    const empty = document.createElement('div');
    empty.className = 'td-empty';
    empty.textContent = v.status === 'paused' || v.status === 'queued' || (v.status === 'completed' && !v.torrent.seeding)
      ? L('التورنت مش شغال دلوقتي، فمفيش حد متوصّل', 'The torrent isn\'t running, so no one is connected') : L('بيدوّر على ناس…', 'Finding peers…');
    peers.replaceChildren(empty);
  } else {
    const list = [tdHeader(L('العنوان', 'Address'), L('البرنامج', 'Client'), L('خدت منه', 'Down'), L('إديته', 'Up'), L('السرعة', 'Speed'))];
    const next = new Map();
    for (const p of d.peers) {
      const before = tdLastPeers.get(p.addr);
      const rate = secs && before !== undefined ? Math.max(0, p.downloaded - before) / secs : 0;
      next.set(p.addr, p.downloaded);
      const row = document.createElement('div');
      row.className = 'td-row';
      row.append(
        tdCell('t', p.addr, 'ltr'),
        tdCell('t', p.client || '—', 'ltr'),
        tdCell('n', fmtBytes(p.downloaded)),
        tdCell('n', fmtBytes(p.uploaded)),
        tdCell('n', rate ? `${fmtBytes(rate)}/s` : '—'),
      );
      list.push(row);
    }
    tdLastPeers = next;
    const keep = peers.scrollTop;
    peers.replaceChildren(...list);
    peers.scrollTop = keep;
  }
}

$('#td-files').addEventListener('change', (e) => {
  if (!e.target.matches('input[type=checkbox]')) return;
  tdChosen = new Set([...document.querySelectorAll('#td-files input:checked')].map((cb) => Number(cb.dataset.index)));
  e.target.closest('.td-row').classList.toggle('off', !e.target.checked);
  $('#td-save').hidden = false;
  $('#td-save').disabled = tdChosen.size === 0;
  $('#td-save').textContent = tdChosen.size ? L(`احفظ الاختيار (${tdChosen.size} ملف)`, `Save selection (${filesText(tdChosen.size)})`) : L('اختار ملف واحد على الأقل', 'Pick at least one file');
});

$('#td-save').addEventListener('click', async () => {
  if (!tdChosen?.size) return;
  $('#td-save').disabled = true;
  try {
    const d = await call('torrent_set_files', { id: tdId, files: [...tdChosen] });
    tdChosen = null;
    $('#td-save').hidden = true;
    renderTorrentDetails(d);
    toast(L('اتغيّر اختيار الملفات', 'File selection changed'), 'ok');
  } catch {
    $('#td-save').disabled = false;
  }
});

// ---------- video ----------

let videoInfo = null;
let tools = null;
let installing = false;

function show(id, on) {
  document.getElementById(id).hidden = !on;
}

function toolsText(t) {
  if (!t.ytdlp) return L('مش متسطّبة', 'Not installed');
  const parts = [`yt-dlp ${t.ytdlpVersion || ''}`.trim()];
  parts.push(t.ffmpeg ? 'ffmpeg ✓' : L('من غير ffmpeg', 'no ffmpeg'));
  if (!t.jsRuntime) parts.push(L('من غير deno (يوتيوب ممكن يقل)', 'no deno (YouTube may offer less)'));
  return parts.join(' · ');
}

// yt-dlp versions are dates (2026.03.03); sites change faster than that.
function ytdlpIsOld(t) {
  const m = /^(\d{4})\.(\d{2})\.(\d{2})/.exec(t?.ytdlpVersion || '');
  if (!m) return false;
  const age = Date.now() - new Date(+m[1], +m[2] - 1, +m[3]).getTime();
  return age > 45 * 24 * 3600 * 1000;
}

async function refreshTools() {
  tools = await invoke('video_tools');
  $('#tools-status').textContent = toolsText(tools) + (ytdlpIsOld(tools) ? L(' · قديمة، حدّثها', ' · old, update it') : '');
  return tools;
}

// A video caught by the button over a player: the browser's headers for it
// (Referer, cookies) and the page's title, kept while its link is in the box.
let videoFrom = null;

function openVideoDialog(url = '', from = null) {
  videoInfo = null;
  videoFrom = from && url ? { url, ...from } : null;
  $('#video-url').value = url;
  $('#video-dir').value = settings.downloadDir;
  ['video-tools', 'video-loading', 'video-error', 'video-meta', 'video-stale'].forEach((id) => show(id, false));
  $('#video-go').disabled = true;
  $('#video-go').textContent = L('حمّل', 'Download');
  if (!$('#video-dialog').open) $('#video-dialog').showModal();
  if (url) fetchVideo();
  else $('#video-url').focus();
}

async function fetchVideo() {
  const url = extractUrls($('#video-url').value)[0];
  if (!url) {
    toast(L('الصق رابط صفحة الفيديو', 'Paste the video page link'), 'error');
    return;
  }
  ['video-tools', 'video-error', 'video-meta'].forEach((id) => show(id, false));
  $('#video-go').disabled = true;
  const t = tools || await refreshTools();
  if (!t.ytdlp) {
    show('video-tools', true);
    return;
  }
  show('video-stale', ytdlpIsOld(t));
  show('video-loading', true);
  try {
    const from = videoFrom?.url === url ? videoFrom : null;
    const info = await invoke('video_info', { url, headers: from?.headers || null });
    if ($('#video-url').value.trim() !== url && extractUrls($('#video-url').value)[0] !== url) return;
    // A bare stream link has no title of its own ("master", "index"...).
    if (from?.title && info.site === 'Generic') info.title = from.title;
    info.headers = from?.headers || null;
    videoInfo = info;
    renderVideo(info);
  } catch (e) {
    $('#video-error-text').textContent = String(e);
    show('video-error', true);
  } finally {
    show('video-loading', false);
  }
}

function renderVideo(info) {
  const thumb = $('#video-thumb');
  if (info.thumbnail?.startsWith('https://')) thumb.src = info.thumbnail;
  else thumb.removeAttribute('src');
  $('#video-title').textContent = info.title;
  const list = info.entries || null;
  $('#video-sub').textContent = [info.uploader, info.site,
    list ? L(`قايمة فيها ${list.length} فيديو`, `Playlist of ${list.length} ${list.length === 1 ? 'video' : 'videos'}`) : info.duration ? fmtDuration(info.duration) : '']
    .filter(Boolean).join(' · ');
  show('video-list-hint', !list && !!playlistLink(info.url));
  const subs = info.subtitles || [];
  $('#video-subs').replaceChildren(new Option(L('من غير ترجمة', 'No subtitles'), ''), ...subs.map((s) => new Option(s.name, s.lang)));
  // The app's language by default when the video has it.
  $('#video-subs').value = subs.find((s) => s.lang.startsWith(LANG) && !list)?.lang || '';
  syncSubsRow();
  show('playlist', !!list);
  if (list) renderPlaylist(list);
  else $('#video-go').textContent = L('حمّل', 'Download');
  $('#video-options').replaceChildren(...info.options.map((o, i) => {
    const label = document.createElement('label');
    const input = document.createElement('input');
    input.type = 'radio';
    input.name = 'quality';
    input.value = i;
    input.checked = i === 0;
    const name = document.createElement('b');
    name.textContent = o.label;
    const meta = document.createElement('small');
    meta.textContent = `${o.ext.toUpperCase()}${o.size ? ` · ${fmtBytes(o.size)}` : ''}`;
    label.append(input, name, meta);
    return label;
  }));
  show('video-meta', true);
  $('#video-go').disabled = false;
  $('#video-go').focus();
}

// A YouTube video opened from inside a playlist: the playlist's own link.
function playlistLink(url) {
  try {
    const u = new URL(url);
    const list = u.searchParams.get('list');
    if (!list || !/(^|\.)(youtube\.com|youtu\.be)$/.test(u.hostname)) return null;
    return `https://www.youtube.com/playlist?list=${encodeURIComponent(list)}`;
  } catch {
    return null;
  }
}

$('#video-whole-list').addEventListener('click', () => {
  const link = videoInfo && playlistLink(videoInfo.url);
  if (!link) return;
  $('#video-url').value = link;
  fetchVideo();
});

function renderPlaylist(list) {
  $('#playlist-items').replaceChildren(...list.map((e, i) => {
    const label = document.createElement('label');
    const box = document.createElement('input');
    box.type = 'checkbox';
    box.checked = true;
    box.dataset.index = i;
    const n = document.createElement('span');
    n.className = 'n';
    n.textContent = i + 1;
    const t = document.createElement('span');
    t.className = 't';
    t.textContent = e.title;
    t.title = e.title;
    t.dir = 'auto';
    const d = document.createElement('span');
    d.className = 'd';
    d.textContent = e.duration ? fmtDuration(e.duration) : '';
    label.append(box, n, t, d);
    return label;
  }));
  updatePlaylistCount();
}

function pickedEntries() {
  return [...document.querySelectorAll('#playlist-items input:checked')].map((b) => Number(b.dataset.index));
}

function updatePlaylistCount() {
  const total = videoInfo?.entries?.length || 0;
  const n = pickedEntries().length;
  $('#playlist-count').textContent = L(`اخترت ${n} من ${total}`, `${n} of ${total} picked`);
  $('#video-go').textContent = n ? L(`حمّل ${n} فيديو`, `Download ${n} ${n === 1 ? 'video' : 'videos'}`) : L('حمّل', 'Download');
  $('#video-go').disabled = n === 0;
}

$('#playlist-items').addEventListener('change', updatePlaylistCount);

function chosenOption() {
  const picked = document.querySelector('#video-options input:checked');
  return videoInfo?.options[Number(picked?.value ?? 0)];
}

// No subtitles for audio downloads.
function syncSubsRow() {
  const has = (videoInfo?.subtitles || []).length > 0;
  show('video-subs-row', has && !chosenOption()?.audioOnly);
}
$('#video-options').addEventListener('change', syncSubsRow);
$('#playlist-all').addEventListener('click', () => {
  document.querySelectorAll('#playlist-items input').forEach((b) => { b.checked = true; });
  updatePlaylistCount();
});
$('#playlist-none').addEventListener('click', () => {
  document.querySelectorAll('#playlist-items input').forEach((b) => { b.checked = false; });
  updatePlaylistCount();
});

$('#open-video').addEventListener('click', () => {
  const url = extractUrls($('#url').value)[0] || '';
  $('#url').value = '';
  openVideoDialog(url);
});
$('#video-fetch').addEventListener('click', fetchVideo);
$('#video-url').addEventListener('keydown', (e) => {
  if (e.key === 'Enter') {
    e.preventDefault();
    fetchVideo();
  }
});

$('#video-dialog form').addEventListener('submit', async (e) => {
  e.preventDefault();
  if (!videoInfo) return;
  const choice = videoInfo.options[Number(new FormData(e.target).get('quality') ?? 0)];
  const extra = {
    audioOnly: !!choice.audioOnly,
    mp3: !!choice.mp3,
    subs: choice.audioOnly ? '' : $('#video-subs').value,
  };
  if (videoInfo.entries) {
    const picked = pickedEntries();
    try {
      const views = await call('add_playlist', {
        playlist: {
          title: videoInfo.title,
          format: choice.format,
          label: choice.label,
          dir: $('#video-dir').value.trim() || null,
          subfolder: $('#playlist-folder').checked,
          numbered: $('#playlist-numbered').checked,
          ...extra,
          entries: picked.map((i) => ({ ...videoInfo.entries[i], index: i + 1 })),
        },
      });
      views.forEach(upsert);
      $('#video-dialog').close();
      toast(L(`اتضاف ${views.length} فيديو، وهيتحمّلوا بالترتيب`, `Added ${views.length} videos; they download in order`), 'ok');
    } catch { /* toast shown */ }
    return;
  }
  try {
    upsert(await call('add_video', {
      video: {
        url: videoInfo.url,
        format: choice.format,
        label: choice.label,
        title: videoInfo.title,
        thumbnail: videoInfo.thumbnail || null,
        dir: $('#video-dir').value.trim() || null,
        headers: videoInfo.headers || [],
        ...extra,
      },
    }));
    $('#video-dialog').close();
  } catch { /* toast shown */ }
});

const TOOL_NAMES = { 'yt-dlp': 'yt-dlp', ffmpeg: 'ffmpeg', deno: 'deno' };

document.querySelectorAll('[data-install-tools]').forEach((btn) => {
  btn.addEventListener('click', async () => {
    if (installing) return;
    installing = true;
    document.querySelectorAll('[data-install-tools]').forEach((b) => { b.disabled = true; });
    try {
      tools = await call('install_video_tools');
      $('#tools-status').textContent = toolsText(tools);
      show('video-stale', false);
      document.querySelectorAll('[data-tools-progress]').forEach((el) => { el.textContent = L('خلاص ✓', 'Done ✓'); });
      toast(L('أدوات الفيديو جاهزة', 'Video tools are ready'), 'ok');
      if ($('#video-dialog').open && $('#video-url').value.trim()) fetchVideo();
    } catch {
      document.querySelectorAll('[data-tools-progress]').forEach((el) => { el.textContent = ''; });
    } finally {
      installing = false;
      document.querySelectorAll('[data-install-tools]').forEach((b) => { b.disabled = false; });
    }
  });
});

// ---------- settings ----------

$('#open-settings').addEventListener('click', () => {
  $('#set-dir').value = settings.downloadDir;
  fillSelect($('#set-conns'), CONNECTION_CHOICES, (n) => `${n}`, settings.connections);
  fillSelect($('#set-limit'), LIMIT_CHOICES, limitLabel, settings.globalLimit);
  $('#set-startup').checked = settings.launchAtStartup;
  fillSelect($('#set-max'), MAX_CHOICES, (n) => `${n}`, settings.maxActive);
  $('#set-notify').checked = settings.notify;
  $('#set-sort').checked = settings.sortByType;
  $('#set-autoupdate').checked = settings.autoUpdate;
  $('#set-clipboard').checked = settings.watchClipboard;
  $('#set-seed').checked = settings.torrentSeed;
  fillSelect($('#set-upload'), LIMIT_CHOICES, limitLabel, settings.torrentUploadLimit);
  $('#update-status').textContent = '';
  $('#set-lang').value = settings.language === 'en' ? 'en' : 'ar';
  $('#set-schedule').checked = settings.scheduleOn;
  $('#set-sched-start').value = settings.scheduleStart;
  $('#set-sched-end').value = settings.scheduleEnd;
  syncScheduleFields();
  $('#settings-dialog').showModal();
  refreshTools().catch(() => {});
});

$('#settings-dialog form').addEventListener('submit', async (e) => {
  e.preventDefault();
  try {
    settings = await call('save_settings', {
      settings: {
        downloadDir: $('#set-dir').value.trim(),
        connections: Number($('#set-conns').value),
        globalLimit: Number($('#set-limit').value),
        launchAtStartup: $('#set-startup').checked,
        maxActive: Number($('#set-max').value),
        notify: $('#set-notify').checked,
        sortByType: $('#set-sort').checked,
        autoUpdate: $('#set-autoupdate').checked,
        watchClipboard: $('#set-clipboard').checked,
        torrentSeed: $('#set-seed').checked,
        torrentUploadLimit: Number($('#set-upload').value),
        scheduleOn: $('#set-schedule').checked,
        scheduleStart: $('#set-sched-start').value || '02:00',
        scheduleEnd: $('#set-sched-end').value,
        language: $('#set-lang').value,
      },
    });
    if (settings.language !== LANG) return adoptLanguage(settings.language);
    renderScheduleNote();
    renderQuickLimit();
    $('#settings-dialog').close();
    toast(L('اتحفظت الإعدادات', 'Settings saved'), 'ok');
  } catch { /* toast shown */ }
});

const MAX_CHOICES = [1, 2, 3, 4, 5, 6, 8, 10];

function syncScheduleFields() {
  $('#schedule-times').classList.toggle('off', !$('#set-schedule').checked);
}
$('#set-schedule').addEventListener('change', syncScheduleFields);

function renderScheduleNote() {
  const note = $('#schedule-note');
  note.hidden = !settings.scheduleOn;
  note.textContent = settings.scheduleEnd
    ? L(`مجدول من ${settings.scheduleStart} لـ ${settings.scheduleEnd}`, `Scheduled ${settings.scheduleStart} to ${settings.scheduleEnd}`)
    : L(`مجدول من ${settings.scheduleStart}`, `Scheduled from ${settings.scheduleStart}`);
  note.title = L('التحميلات اللي في الطابور بتبدأ في الوقت ده بس (من الإعدادات)', 'Queued downloads only start at this time (see Settings)');
}

// ---------- language ----------

$('#lang-toggle').textContent = L('EN', 'ع');
$('#lang-toggle').title = L('English', 'العربية');
$('#lang-toggle').setAttribute('aria-label', $('#lang-toggle').title);
$('#lang-toggle').addEventListener('click', async () => {
  try {
    settings = await call('save_settings', { settings: { ...settings, language: LANG === 'en' ? 'ar' : 'en' } });
    adoptLanguage(settings.language);
  } catch { /* toast shown */ }
});

// ---------- after everything is done ----------

function showPower(action) {
  document.querySelectorAll('[data-power]').forEach((b) => {
    const on = b.dataset.power === action;
    b.classList.toggle('on', on);
    b.setAttribute('aria-checked', on);
  });
}

document.querySelectorAll('[data-power]').forEach((btn) => {
  btn.setAttribute('role', 'radio');
  btn.addEventListener('click', () => {
    const action = btn.dataset.power;
    showPower(action);
    call('set_after_done', { action }).catch(() => {});
    if (action !== 'nothing') toast(L(`تمام، ${POWER_TEXT[action]} لما كل التحميلات تخلص`, `OK, ${POWER_TEXT[action].toLowerCase()} when all downloads finish`), 'ok');
  });
});

let powerTimer = null;
function startPowerCountdown({ action, seconds }) {
  showPower('nothing');
  $('#power-title').textContent = L(`${POWER_TEXT[action] || ''} كمان`, `${POWER_TEXT[action] || ''} in`);
  let left = seconds;
  const tick = () => { $('#power-count').textContent = `${left}`; left--; };
  tick();
  clearInterval(powerTimer);
  powerTimer = setInterval(() => {
    if (left < 0) { clearInterval(powerTimer); return; }
    tick();
  }, 1000);
  $('#power-dialog').showModal();
}
$('#power-dialog form').addEventListener('submit', async (e) => {
  e.preventDefault();
  clearInterval(powerTimer);
  await call('set_after_done', { action: 'nothing' }).catch(() => {});
  $('#power-dialog').close();
  toast(L('اتلغى', 'Cancelled'), 'ok');
});
$('#power-dialog').addEventListener('cancel', (e) => e.preventDefault());

document.querySelectorAll('[data-pick]').forEach((btn) => {
  btn.addEventListener('click', async () => {
    const dir = await call('pick_folder');
    if (dir) document.getElementById(btn.dataset.pick).value = dir;
  });
});

document.querySelectorAll('[data-close]').forEach((btn) => {
  btn.addEventListener('click', () => btn.closest('dialog').close());
});

// ---------- row actions ----------

let pendingId = null;

$('#list').addEventListener('click', async (e) => {
  const btn = e.target.closest('[data-act]');
  if (!btn) return;
  const id = btn.closest('.row').dataset.id;
  const v = items.get(id);
  if (!v) return;
  switch (btn.dataset.act) {
    case 'toggle':
      if (isLive(v) || v.torrent?.seeding) await call('pause_download', { id });
      else await call('resume_download', { id });
      break;
    case 'details':
      openTorrentDetails(id);
      break;
    case 'refresh':
      openRefreshDialog(id);
      break;
    case 'open':
      await call('open_download', { id });
      break;
    case 'folder':
      await call('reveal_download', { id });
      break;
    case 'limit':
      pendingId = id;
      $('#limit-name').textContent = v.fileName || v.video?.title || v.url;
      fillSelect($('#limit-value'), LIMIT_CHOICES, limitLabel, v.speedLimit);
      $('#limit-dialog').showModal();
      break;
    case 'verify':
      openHashDialog(v);
      break;
    case 'remove':
      pendingId = id;
      $('#remove-name').textContent = v.fileName || v.video?.title || v.url;
      $('#remove-file').checked = false;
      $('#remove-file-row').hidden = v.status !== 'completed';
      $('#remove-dialog').showModal();
      break;
  }
});

// ---------- checking a file's hash ----------

let hashId = null;
let hashRun = 0;

async function openHashDialog(v) {
  hashId = v.id;
  hashRun++;
  $('#hash-name').textContent = v.fileName || v.video?.title || v.url;
  $('#hash-expected').value = '';
  $('#hash-hint').textContent = HASH_HINT;
  $('#hash-working').hidden = true;
  $('#hash-result').hidden = true;
  $('#hash-go').disabled = false;
  $('#hash-dialog').showModal();
  // Just copied the hash from the download page? Fill it in.
  const copied = await invoke('clipboard_hash').catch(() => null);
  if (copied && !$('#hash-expected').value) {
    $('#hash-expected').value = copied;
    $('#hash-hint').textContent = L('لقيت بصمة في الحافظة وحطيتها، دوس "اتأكد".', 'Found a hash on the clipboard and filled it in, click "Check".');
  }
}

$('#hash-dialog form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const run = ++hashRun;
  const expected = $('#hash-expected').value.trim();
  $('#hash-go').disabled = true;
  $('#hash-result').hidden = true;
  $('#hash-working').hidden = false;
  $('#hash-bar').style.width = '0%';
  $('#hash-progress').textContent = '';
  try {
    const r = await invoke('verify_file', { id: hashId, expected: expected || null });
    if (run !== hashRun) return;
    const box = $('#hash-result');
    box.classList.remove('ok', 'bad');
    if (r.matched === true) {
      box.classList.add('ok');
      $('#hash-verdict').textContent = L('✓ الملف سليم، البصمة مطابقة', '✓ The file is intact, the hash matches');
    } else if (r.matched === false) {
      box.classList.add('bad');
      $('#hash-verdict').textContent = L('✗ البصمة مختلفة: الملف بايظ أو اتغيّر، الأحسن تحمّله تاني', '✗ The hash differs: the file is damaged or changed, better download it again');
    } else {
      $('#hash-verdict').textContent = L('دي بصمة الملف، قارنها باللي على الموقع', 'This is the file\'s hash, compare it with the one on the site');
    }
    $('#hash-algo').textContent = r.algo;
    $('#hash-value').textContent = r.hash;
    box.hidden = false;
  } catch (err) {
    if (run === hashRun) toast(`${err}`, 'error');
  } finally {
    if (run === hashRun) {
      $('#hash-working').hidden = true;
      $('#hash-go').disabled = false;
    }
  }
});

$('#hash-expected').addEventListener('input', () => {
  $('#hash-hint').textContent = HASH_HINT;
  $('#hash-result').hidden = true;
});

$('#hash-copy').addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText($('#hash-value').textContent);
    toast(L('اتنسخت البصمة', 'Hash copied'), 'ok');
  } catch {
    toast(L('مقدرتش أنسخ، حدّد البصمة وانسخها بإيدك', 'Could not copy, select the hash and copy it by hand'), 'error');
  }
});

// Double-click a finished download to open it.
$('#list').addEventListener('dblclick', (e) => {
  const row = e.target.closest('.row');
  if (!row || e.target.closest('button')) return;
  const v = items.get(row.dataset.id);
  if (v?.status === 'completed') call('open_download', { id: row.dataset.id }).catch(() => {});
  else if (v?.torrent) openTorrentDetails(v.id);
});

$('#limit-dialog form').addEventListener('submit', async (e) => {
  e.preventDefault();
  await call('set_speed_limit', { id: pendingId, limit: Number($('#limit-value').value) }).catch(() => {});
  $('#limit-dialog').close();
});

$('#remove-dialog form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const id = pendingId;
  try {
    await call('remove_download', { id, deleteFile: $('#remove-file').checked });
    drop(id);
  } catch { /* toast shown */ }
  $('#remove-dialog').close();
});

// ---------- filters ----------

document.querySelectorAll('.tab').forEach((tab) => {
  tab.addEventListener('click', () => {
    filter = tab.dataset.filter;
    document.querySelectorAll('.tab').forEach((t) => t.classList.toggle('active', t === tab));
    $('#list-title').textContent = tab.querySelector('.nm').textContent;
    for (const v of items.values()) render(v);
    refreshSummary();
  });
});

// ---------- updates ----------

let pendingUpdate = null;

function showUpdate(info) {
  pendingUpdate = info;
  $('#update-version').textContent = `${info.current} ← ${info.version}`;
  $('#update-notes').textContent = info.notes || '';
  $('#update-card').hidden = false;
}

// quiet: the automatic check says nothing when it can't reach GitHub.
async function checkUpdate(quiet) {
  try {
    const info = await invoke('check_update');
    if (info) showUpdate(info);
    return info;
  } catch (err) {
    if (!quiet) throw err;
    return null;
  }
}

$('#check-update').addEventListener('click', async () => {
  const status = $('#update-status');
  const btn = $('#check-update');
  btn.disabled = true;
  status.textContent = L('بيدوّر…', 'Checking…');
  try {
    const info = await checkUpdate(false);
    status.textContent = info ? L(`في نسخة جديدة: ${info.version}، دوس "حدّث دلوقتي" على اليمين`, `New version ${info.version} is out, click "Update now" on the left`)
      : L('انت على آخر نسخة', 'You have the latest version');
  } catch (err) {
    status.textContent = `${err}`;
  } finally {
    btn.disabled = false;
  }
});

$('#update-go').addEventListener('click', async () => {
  if (!pendingUpdate) return;
  const btn = $('#update-go');
  btn.disabled = true;
  btn.textContent = L('بينزّل…', 'Downloading…');
  $('#update-progress').hidden = false;
  $('#update-progress').textContent = '';
  try {
    await invoke('install_update');
  } catch (err) {
    toast(`${err}`, 'error');
    btn.disabled = false;
    btn.textContent = L('حدّث دلوقتي', 'Update now');
    $('#update-progress').hidden = true;
  }
});

// ---------- start ----------

(async function init() {
  settings = await invoke('get_settings');
  adoptLanguage(settings.language);
  renderScheduleNote();
  showPower(await invoke('get_after_done'));
  const list = await invoke('list_downloads');
  // The engine returns newest first; insert oldest first so each goes on top.
  for (const v of list.reverse()) upsert(v);
  refreshSummary();
  await listen('download', (event) => {
    // Ignore events for rows the user already removed.
    if (items.has(event.payload.id) || ['connecting', 'queued'].includes(event.payload.status)) upsert(event.payload);
  });
  showStats(await invoke('get_stats'));
  renderQuickLimit();
  await listen('refresh-captured', (event) => refreshCaptured(event.payload));
  loadExtension();
  await listen('extension-seen', () => {
    const waiting = $('#ext-dialog').open && !extInfo.seen;
    extInfo.seen = true;
    renderExtension();
    if (waiting) toast(L('إضافة كروم اشتغلت ✓', 'Chrome extension connected ✓'), 'ok');
  });
  await listen('grab-started', ({ payload }) => {
    const run = ++grabRun;
    openGrabDialog(payload.url, true).then(() => {
      if (run !== grabRun) return;
      $('#grab-loading p').textContent = L('سهم قرا الصفحة من المتصفح، وبيشوف حجم كل ملف…', 'Sahm read the page from the browser and is checking each file\'s size…');
      show('grab-loading', true);
    });
  });
  await listen('grab-result', ({ payload }) => {
    if (!$('#grab-dialog').open) return;
    show('grab-loading', false);
    showGrabPage(payload.page, true);
    grabHeaders = new Map(payload.headers.map((h) => [h.url, h.headers]));
  });
  await listen('stats', (event) => showStats(event.payload));
  drawSpeed();
  await listen('after-done', (event) => startPowerCountdown(event.payload));
  await listen('video-request', ({ payload }) => openVideoDialog(payload.url,
    payload.headers?.length || payload.title ? { headers: payload.headers, title: payload.title } : null));
  await listen('tools-progress', ({ payload: p }) => {
    const pct = p.total ? ` ${Math.floor((p.done / p.total) * 100)}%` : ` ${fmtBytes(p.done)}`;
    document.querySelectorAll('[data-tools-progress]').forEach((el) => {
      el.textContent = L(`بينزّل ${TOOL_NAMES[p.tool] || p.tool}…${pct}`, `Downloading ${TOOL_NAMES[p.tool] || p.tool}…${pct}`);
    });
  });
  // "Stop watching" on the clipboard card changes a setting from outside.
  await listen('settings-changed', (event) => { settings = event.payload; renderQuickLimit(); });
  await listen('torrent-request', (event) => openTorrentDialog(event.payload.source));
  // A .torrent file dropped on the window.
  await listen('tauri://drag-drop', (event) => {
    const file = (event.payload.paths || []).find((p) => /\.torrent$/i.test(p));
    if (file) openTorrentDialog(file);
  });
  await listen('hash-progress', ({ payload: p }) => {
    if (p.id !== hashId || !p.total) return;
    $('#hash-bar').style.width = `${(p.done / p.total) * 100}%`;
    $('#hash-progress').textContent = `${fmtBytes(p.done)} / ${fmtBytes(p.total)}`;
  });
  await listen('update-progress', ({ payload: p }) => {
    $('#update-progress').textContent = p.total
      ? `${Math.floor((p.done / p.total) * 100)}% · ${fmtBytes(p.done)} ${L('من', 'of')} ${fmtBytes(p.total)}`
      : fmtBytes(p.done);
    if (p.total && p.done >= p.total) $('#update-go').textContent = L('بيسطّب…', 'Installing…');
  });
  $('#app-version').textContent = await invoke('app_version');
  // Look for a new version a little after starting, then twice a day.
  setTimeout(() => { if (settings.autoUpdate) checkUpdate(true); }, 8000);
  setInterval(() => { if (settings.autoUpdate) checkUpdate(true); }, 12 * 60 * 60 * 1000);
  $('#url').focus();
})();
