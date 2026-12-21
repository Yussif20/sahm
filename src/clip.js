// The clipboard card: shows the copied link, downloads it or goes away.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const SHOW_FOR = 15; // seconds; hovering the card pauses the countdown
const $ = (s) => document.querySelector(s);
let link = null;

function show(next) {
  link = next;
  const TEXT = {
    video: [L('نسخت رابط فيديو', 'You copied a video link'), L(`فيديو من ${link.name}`, `Video from ${link.name}`), L('اختار الجودة', 'Pick quality')],
    torrent: [L('نسخت رابط تورنت', 'You copied a torrent link'), link.name, L('اختار الملفات', 'Pick files')],
    file: [L('نسخت رابط تحميل', 'You copied a download link'), link.name, L('حمّل بسهم', 'Download with Sahm')],
  }[link.kind] || [L('نسخت رابط', 'You copied a link'), link.name, L('حمّل بسهم', 'Download with Sahm')];
  $('#clip-head').textContent = TEXT[0];
  $('#clip-name').textContent = TEXT[1];
  $('#clip-url').textContent = link.url;
  $('#clip-go').textContent = TEXT[2];
  // Restart the countdown bar; it closes the card when it runs out.
  const bar = $('#clip-bar');
  bar.style.animation = 'none';
  void bar.offsetWidth;
  bar.style.animation = `drain ${SHOW_FOR}s linear forwards`;
}

$('#clip-bar').addEventListener('animationend', () => invoke('clip_dismiss'));

$('#clip-go').addEventListener('click', async () => {
  if (!link) return;
  $('#clip-go').disabled = true;
  try {
    await invoke('clip_accept', { url: link.url, kind: link.kind });
  } catch (err) {
    $('#clip-head').textContent = `${err}`;
    $('#clip-go').disabled = false;
  }
});
$('#clip-skip').addEventListener('click', () => invoke('clip_dismiss'));
$('#clip-close').addEventListener('click', () => invoke('clip_dismiss'));
$('#clip-stop').addEventListener('click', () => invoke('clip_stop'));
document.addEventListener('keydown', (e) => { if (e.key === 'Escape') invoke('clip_dismiss'); });

(async function init() {
  invoke('get_settings').then((s) => adoptLanguage(s.language)).catch(() => {});
  await listen('clip-link', (e) => show(e.payload));
  const first = await invoke('take_clip');
  if (first) show(first);
})();
