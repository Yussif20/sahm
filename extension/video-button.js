// The "Download with Sahm" button over videos playing in a page (runs in every frame).
// It only shows a button; the extension's worker finds the real video address.
(() => {
  if (window.__sahmVideoButton) return;
  window.__sahmVideoButton = true;

  const MIN_W = 200;
  const MIN_H = 110;
  const msg = (key) => chrome.i18n.getMessage(key);
  const LABEL = msg('buttonLabel');
  const DIR = msg('@@bidi_dir');
  let enabled = true;
  let host = null;
  let btn = null;
  let label = null;
  let current = null; // the <video> the button belongs to
  let hideTimer = 0;
  let frame = 0;

  chrome.storage.local.get({ videoButton: true }).then((s) => { enabled = s.videoButton; });
  chrome.storage.onChanged.addListener((c) => {
    if (!c.videoButton) return;
    enabled = c.videoButton.newValue;
    if (!enabled) hide();
  });

  function build() {
    host = document.createElement('sahm-video-button');
    host.style.cssText = 'all:initial;position:fixed;z-index:2147483647;top:0;left:0;display:none;';
    const root = host.attachShadow({ mode: 'closed' });
    root.innerHTML = `<style>
      button { all: initial; box-sizing: border-box; display: inline-flex; align-items: center; gap: 7px; height: 32px;
        padding: 0 14px 0 11px; border-radius: 16px; cursor: pointer; direction: ${DIR}; white-space: nowrap;
        background: linear-gradient(135deg, #6f42f5, #d6307f 65%, #f2783a 125%); color: #fff;
        font: 700 13px/1 Tajawal, "Segoe UI", Tahoma, system-ui, sans-serif;
        box-shadow: 0 6px 18px rgba(0, 0, 0, .4), inset 0 0 0 1px rgba(255, 255, 255, .18);
        opacity: .93; transition: opacity .15s, transform .15s; }
      button:hover { opacity: 1; transform: translateY(-1px); }
      button:disabled { cursor: default; }
      svg { width: 16px; height: 16px; flex: none; fill: none; stroke: #fff; stroke-width: 2.4; stroke-linecap: round; stroke-linejoin: round; }
    </style><button type="button" title="${msg('buttonTitle')}"><svg viewBox="0 0 24 24"><path d="M12 4v11m-5-5 5 5 5-5M5 20h14"/></svg><span></span></button>`;
    btn = root.querySelector('button');
    label = root.querySelector('span');
    label.textContent = LABEL;
    // The page under the button must not see these (players pause on click).
    for (const type of ['pointerdown', 'mousedown', 'mouseup', 'click', 'dblclick']) {
      host.addEventListener(type, (e) => e.stopPropagation());
    }
    btn.addEventListener('click', send);
    host.addEventListener('mouseenter', () => clearTimeout(hideTimer));
    host.addEventListener('mouseleave', () => hideSoon());
    attach();
  }

  // In full screen only the full-screen element is drawn: live inside it.
  function attach() {
    const fs = document.fullscreenElement;
    const parent = fs && fs.tagName !== 'VIDEO' ? fs : document.documentElement;
    if (host.parentNode !== parent) parent.appendChild(host);
  }

  function big(v) {
    const r = v.getBoundingClientRect();
    return r.width >= MIN_W && r.height >= MIN_H ? r : null;
  }

  function videoAt(x, y) {
    for (const v of document.querySelectorAll('video')) {
      const r = big(v);
      if (r && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return v;
    }
    return null;
  }

  function place() {
    const r = current && current.isConnected && big(current);
    if (!r || r.bottom < 0 || r.top > innerHeight) {
      host.style.display = 'none';
      return;
    }
    host.style.display = 'block';
    const w = host.offsetWidth || 120;
    host.style.top = `${Math.max(r.top, 0) + 10}px`;
    host.style.left = `${Math.max(Math.min(r.right, innerWidth) - w - 10, 4)}px`;
  }

  // Follow the video while it scrolls or resizes.
  function follow() {
    place();
    frame = current ? requestAnimationFrame(follow) : 0;
  }

  function show(v) {
    if (!enabled) return;
    if (!host) build();
    clearTimeout(hideTimer);
    attach();
    if (current !== v) {
      current = v;
      label.textContent = LABEL;
      btn.disabled = false;
    }
    if (!frame) follow();
  }

  function hide() {
    current = null;
    if (host) host.style.display = 'none';
  }

  function hideSoon(ms = 1500) {
    clearTimeout(hideTimer);
    hideTimer = setTimeout(hide, ms);
  }

  async function send() {
    if (!current || btn.disabled) return;
    btn.disabled = true;
    label.textContent = msg('sending');
    const src = current.currentSrc || current.src || '';
    let res;
    try {
      res = await chrome.runtime.sendMessage({ type: 'video-button', src, pageUrl: location.href, title: document.title });
    } catch {
      res = { ok: false, error: msg('reloadPage') }; // the extension was updated meanwhile
    }
    label.textContent = res?.ok ? msg('sent') : res?.error || msg('sahmNotRunning');
    setTimeout(() => {
      btn.disabled = false;
      label.textContent = LABEL;
    }, 2500);
  }

  // Players lay their controls over the video, so the pointer is checked
  // against the video's box rather than waiting for its own mouse events.
  let lastMove = 0;
  document.addEventListener('mousemove', (e) => {
    if (!enabled) return;
    const now = performance.now();
    if (now - lastMove < 100) return;
    lastMove = now;
    const v = videoAt(e.clientX, e.clientY);
    if (v) show(v);
    else if (current) hideSoon();
  }, { capture: true, passive: true });

  // A video that starts playing shows the button for a moment.
  document.addEventListener('play', (e) => {
    const v = e.target;
    if (v instanceof HTMLVideoElement && big(v)) {
      show(v);
      hideSoon(4000);
    }
  }, true);

  document.addEventListener('fullscreenchange', () => {
    if (host) attach();
  });
})();
