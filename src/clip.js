// The clipboard card: shows the copied link, downloads it or goes away.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const SHOW_FOR = 15; // seconds; hovering the card pauses the countdown
const $ = (s) => document.querySelector(s);
let link = null;

function show(next) {
  link = next;
  const TEXT = {
    video: ['نسخت رابط فيديو', `فيديو من ${link.name}`, 'اختار الجودة'],
    torrent: ['نسخت رابط تورنت', link.name, 'اختار الملفات'],
    file: ['نسخت رابط تحميل', link.name, 'حمّل بسهم'],
  }[link.kind] || ['نسخت رابط', link.name, 'حمّل بسهم'];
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
  await listen('clip-link', (e) => show(e.payload));
  const first = await invoke('take_clip');
  if (first) show(first);
})();
