// The clipboard card: shows the copied link, downloads it or goes away.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const SHOW_FOR = 15; // seconds; hovering the card pauses the countdown
const $ = (s) => document.querySelector(s);
let link = null;

function show(next) {
  link = next;
  $('#clip-head').textContent = link.kind === 'video' ? 'نسخت رابط فيديو' : 'نسخت رابط تحميل';
  $('#clip-name').textContent = link.kind === 'video' ? `فيديو من ${link.name}` : link.name;
  $('#clip-url').textContent = link.url;
  $('#clip-go').textContent = link.kind === 'video' ? 'اختار الجودة' : 'حمّل بسهم';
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
