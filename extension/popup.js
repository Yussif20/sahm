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
    ? 'سهم شغال، التحميلات هتروحله'
    : 'سهم مش مفتوح، التحميلات هتفضل في كروم';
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
    status.textContent = `سهم ما قدرش يقرا الصفحة: ${res?.error || ''}`;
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
    status.textContent = `سهم ما قدرش ياخدها: ${res?.error || ''}`;
  }
});
