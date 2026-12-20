const enabled = document.getElementById('enabled');
const minSize = document.getElementById('minSize');
const status = document.getElementById('status');

chrome.storage.local.get({ enabled: true, minSizeMB: 1 }).then((s) => {
  enabled.checked = s.enabled;
  minSize.value = String(s.minSizeMB);
});

enabled.addEventListener('change', () => chrome.storage.local.set({ enabled: enabled.checked }));
minSize.addEventListener('change', () => chrome.storage.local.set({ minSizeMB: Number(minSize.value) }));

const grab = document.getElementById('grab-video');
let pageUrl = null;

chrome.runtime.sendMessage('status').then(async (running) => {
  status.className = `status ${running ? 'on' : 'off'}`;
  status.textContent = running
    ? 'سهم شغال، التحميلات هتروحله'
    : 'سهم مش مفتوح، التحميلات هتفضل في كروم';
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  pageUrl = tab?.url;
  grab.hidden = !running || !/^https?:/i.test(pageUrl || '');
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
