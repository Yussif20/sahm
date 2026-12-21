// Chrome's language: Arabic in an Arabic Chrome, English otherwise.
const msg = (key, ...subs) => chrome.i18n.getMessage(key, subs);
document.documentElement.lang = chrome.i18n.getUILanguage();
document.documentElement.dir = msg('@@bidi_dir');
document.querySelectorAll('[data-msg]').forEach((el) => { el.textContent = msg(el.dataset.msg); });
document.querySelectorAll('[data-msg-html]').forEach((el) => { el.innerHTML = msg(el.dataset.msgHtml); });

const enabled = document.getElementById('enabled');
const minSize = document.getElementById('minSize');
const status = document.getElementById('status');

const videoButton = document.getElementById('videoButton');
chrome.storage.local.get({ enabled: true, minSizeMB: 1, videoButton: true }).then((s) => {
  enabled.checked = s.enabled;
  videoButton.checked = s.videoButton;
  minSize.value = String(s.minSizeMB);
});

enabled.addEventListener('change', () => chrome.storage.local.set({ enabled: enabled.checked }));
videoButton.addEventListener('change', () => chrome.storage.local.set({ videoButton: videoButton.checked }));
minSize.addEventListener('change', () => chrome.storage.local.set({ minSizeMB: Number(minSize.value) }));

const grab = document.getElementById('grab-video');
const grabFiles = document.getElementById('grab-files');
let pageUrl = null;
let tabId = null;

chrome.runtime.sendMessage('status').then(async (running) => {
  status.className = `status ${running ? 'on' : 'off'}`;
  status.textContent = running
    ? msg('running')
    : msg('notRunning');
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  pageUrl = tab?.url;
  tabId = tab?.id;
  grab.hidden = !running || !/^https?:/i.test(pageUrl || '');
  grabFiles.hidden = grab.hidden;
});

grabFiles.addEventListener('click', async () => {
  grabFiles.disabled = true;
  const res = await chrome.runtime.sendMessage({ type: 'grab', tabId, url: pageUrl });
  if (res?.ok) {
    window.close(); // Sahm comes to the front with the list of files
  } else {
    grabFiles.disabled = false;
    status.className = 'status off';
    status.textContent = msg('cantReadPage', res?.error || '');
  }
});

grab.addEventListener('click', async () => {
  grab.disabled = true;
  const res = await chrome.runtime.sendMessage({ type: 'video', url: pageUrl });
  if (res?.ok) {
    window.close(); // Sahm comes to the front with the quality picker
  } else {
    grab.disabled = false;
    status.className = 'status off';
    status.textContent = msg('cantTake', res?.error || '');
  }
});
