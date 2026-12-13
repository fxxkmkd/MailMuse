/**
 * MailMuse UI.
 *
 * Vanilla ES modules: no build step, no framework, so the whole client can be
 * audited alongside the Rust server. Structure:
 *   state → render*() → delegated events → api()
 */

import { api, boot, runtime } from './api.js';
import { modelConsentEndpoint } from './consent.js';
import { blockedEmailPolicyTag, findRemoteCssImage, REMOTE_IMAGES_EMAIL_CSP, sanitizeEmailCss } from './email-security.js';
import { bindStaticLabels, currentLanguage, languages, setLanguage, t } from './i18n.js';
import { replyRecipients } from './reply.js';
import { reservedShortcut, shortcutBindings, shortcutConflict, shortcutKey, shortcuts } from './shortcuts.js';
import { zipFiles } from './zip.js';

const uiText = (source, values) => t(source, values);

const TAU = window.__TAURI__;
const isTauri = Boolean(runtime.tauri);

/* ------------------------------------------------------------------ helpers */

const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];

const esc = (value = '') =>
  String(value)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');

const translatorLabel = (id) => state.translators?.find((t) => t.id === id)?.label || id;

const icon = (name, cls = '') => `<svg class="${cls}"><use href="#i-${name}"/></svg>`;

/* Macaron avatar palette: a stable hue per sender, rendered by CSS as a soft
   tinted disc with matching dark (light themes) or bright (dark themes)
   initials. Only the hue travels through the inline style. */
const AVATAR_HUES = [210, 262, 320, 348, 18, 36, 152, 178];
function hueFor(text = '') {
  let hash = 0;
  const key = String(text).trim().toLowerCase();
  for (const ch of key) hash = (hash * 31 + ch.charCodeAt(0)) % 9973;
  return AVATAR_HUES[hash % AVATAR_HUES.length];
}
const avatarStyle = (email = '') => `--av-h:${hueFor(email)}`;
const initials = (name = '', email = '') => {
  const source = (name || email || '?').trim();
  if (!source) return '?';
  const parts = source.split(/[\s._-]+/).filter(Boolean);
  if (parts.length >= 2 && /[\u4e00-\u9fa5]/.test(parts[0])) return parts[0].slice(-2);
  if (parts.length >= 2) return (parts[0][0] + parts[1][0]).toUpperCase();
  return source.slice(0, 2).toUpperCase();
};

function fmtDate(iso) {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  const now = new Date();
  const sameDay = d.toDateString() === now.toDateString();
  const locale = currentLanguage();
  if (sameDay) return d.toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit' });
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (d.toDateString() === yesterday.toDateString()) return t('昨天');
  if (d.getFullYear() === now.getFullYear()) return d.toLocaleDateString(locale, { month: 'numeric', day: 'numeric' });
  return d.toLocaleDateString(locale, { year: 'numeric', month: 'numeric', day: 'numeric' });
}

function fmtFull(iso) {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleString(currentLanguage(), { year: 'numeric', month: 'long', day: 'numeric', hour: '2-digit', minute: '2-digit' });
}

const fmtSize = (bytes = 0) => {
  if (!bytes) return '';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
};

function relativeTime(iso) {
  if (!iso) return '';
  const diff = Date.now() - new Date(iso).getTime();
  const mins = Math.round(diff / 60000);
  if (mins < 1) return t('刚刚');
  if (mins < 60) return t('{value} 分钟前', { value: mins });
  const hours = Math.round(mins / 60);
  if (hours < 24) return t('{value} 小时前', { value: hours });
  return fmtDate(iso);
}

/* ----------------------------------------------------- email HTML rendering */

/**
 * Scrub an email's CSS. `<style>` blocks are kept (newsletters and corporate
 * signatures are built almost entirely out of them), but the handful of
 * declarations that can execute or escape the frame are neutralised.
 *
 * `stripRemoteUrls` also removes `url(http…)` references — used together with
 * the image blocking so a blocked message can't leak a request through a
 * background image in its own stylesheet. Every stripped url is parked by
 * `blockRemoteContent` beforehand when it appears inline; stylesheet urls are
 * cosmetic enough to simply drop.
 */
const sanitizeCss = sanitizeEmailCss;

/** Attributes that are always removed: scripts, inline handlers, form targets. */
const DANGEROUS_ATTR = /^(on[a-z-]+|srcdoc|formaction|ping|xlink:href|http-equiv)$/i;

/** The placeholder shown where a remote image was blocked. A tiny inline SVG
 *  (no network, obviously) styled by the frame's own CSS — see the
 *  `.remote-img-blocked` rules injected with the document below. */
const BLOCKED_IMG_PLACEHOLDER =
  'data:image/svg+xml;utf8,' +
  encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 80">` +
      `<rect width="120" height="80" rx="6" fill="#f1f3f4"/>` +
      `<g fill="none" stroke="#9aa0a6" stroke-width="2.4" stroke-linecap="round">` +
      `<rect x="38" y="22" width="44" height="34" rx="4"/>` +
      `<circle cx="52" cy="33" r="3.6"/>` +
      `<path d="M42 52l10-9 7 6 6-5 13 8"/>` +
      `</g></svg>`,
  );

const REMOTE_URL = /^\s*(https?:)?\/\//i;

/** Sender allow-list for remote images, persisted locally (localStorage). */
const IMAGE_ALLOW_KEY = 'mailmuse.imageAllowlist';
const REMOTE_IMAGES_KEY = 'mailmuse.remoteImages'; // 'block' (default) | 'allow'

function imageAllowlist() {
  try {
    const raw = JSON.parse(localStorage.getItem(IMAGE_ALLOW_KEY) || '[]');
    return Array.isArray(raw) ? raw.filter((v) => typeof v === 'string') : [];
  } catch {
    return [];
  }
}

function senderAllowedRemoteImages(email) {
  return imageAllowlist().includes(String(email || '').toLowerCase());
}

function setSenderAllowedRemoteImages(email) {
  const entry = String(email || '').toLowerCase();
  if (!entry) return;
  const list = imageAllowlist();
  if (!list.includes(entry)) list.push(entry);
  try {
    localStorage.setItem(IMAGE_ALLOW_KEY, JSON.stringify(list));
  } catch { /* ignore */ }
}

/** The user's global preference; "block" is the safe default. */
function remoteImagesMode() {
  return localStorage.getItem(REMOTE_IMAGES_KEY) === 'allow' ? 'allow' : 'block';
}

/** Whether remote images in a message from `email` should load by default. */
function shouldBlockRemoteImages(fromEmail) {
  return remoteImagesMode() === 'block' && !senderAllowedRemoteImages(fromEmail);
}

/** Count the remote-image touchpoints in a message body: <img src=http>,
 *  <source srcset> and inline background-image url(http…). Used for the
 *  banner and the placeholder decoration. */
function countRemoteImages(html) {
  if (!html) return 0;
  const doc = new DOMParser().parseFromString(html, 'text/html');
  let count = 0;
  doc.querySelectorAll('img[src],img[srcset],source[srcset],[background]').forEach((node) => {
    const values = ['src', 'srcset', 'background']
      .map((name) => node.getAttribute(name) || '')
      .filter(Boolean);
    if (values.some((value) => /(?:^|[\s,])(?:https?:)?\/\/[^\s,]+/i.test(value))) count += 1;
  });
  doc.querySelectorAll('[style*="url("]').forEach((node) => {
    if (REMOTE_URL.test(extractStyleUrl(node.getAttribute('style')))) count += 1;
  });
  return count;
}

/** First url(...) of an inline style, or ''. */
function extractStyleUrl(style) {
  const match = /url\(\s*['"]?([^'")]+)/i.exec(style || '');
  return match ? match[1] : '';
}

/**
 * Turn a message body into a self-contained, inert HTML document.
 *
 * The document is rendered inside `<iframe sandbox="allow-same-origin">`, so
 * the mail's own `<style>`/`<table width align bgcolor>` layout survives while
 * its scripts cannot run and its CSS cannot leak into the app shell. Getting
 * this wrong is what made IMAP mail look "broken" next to EWS: the old
 * `sanitize()` stripped every `<style>` element and the table attributes that
 * carry the entire layout of a newsletter.
 *
 * With `blockRemote` the tracking-pixel protection applies: every remote
 * (`http`) image is swapped for a placeholder, the real URL parked in
 * `data-blocked-src` for the click-to-load restore, and inline
 * `background-image: url(http…)` declarations are parked the same way. `cid:`
 * and `data:image/` sources are local to the message and stay untouched.
 */
function emailDocument(html, { blockRemote = false } = {}) {
  const doc = new DOMParser().parseFromString(html || '', 'text/html');

  // Anything that can execute, navigate the frame, or load remote resources
  // implicitly. `link` would pull remote stylesheets, `meta` could redirect,
  // `base` would rewrite every relative URL.
  doc
    .querySelectorAll('script,iframe,frame,frameset,object,embed,applet,link,meta,base,form,input,button,textarea,select,option,video,audio,track,svg image,svg feImage,svg use')
    .forEach((node) => node.remove());

  const styleBlocks = [];
  doc.querySelectorAll('style').forEach((node) => {
    styleBlocks.push(sanitizeCss(node.textContent, { stripRemoteUrls: blockRemote }));
    node.remove(); // re-injected into <head> once, below
  });

  doc.querySelectorAll('*').forEach((node) => {
    for (const attr of [...node.attributes]) {
      const name = attr.name.toLowerCase();
      if (DANGEROUS_ATTR.test(name)) {
        node.removeAttribute(attr.name);
        continue;
      }
      if ((name === 'href' || name === 'src' || name === 'srcset' || name === 'background') &&
          /^\s*(javascript|vbscript|data:text\/html)/i.test(attr.value)) {
        node.removeAttribute(attr.name);
        continue;
      }
      // Inline email styles are always scrubbed. In blocked mode, park the
      // original remote background URL for the explicit click-to-load action.
      if (name === 'style') {
        const remoteBackground = blockRemote ? findRemoteCssImage(attr.value) : '';
        if (remoteBackground) node.setAttribute('data-blocked-bg', remoteBackground);
        node.setAttribute('style', sanitizeCss(attr.value, { stripRemoteUrls: blockRemote }));
      }
    }
    if (node.tagName === 'A') {
      node.setAttribute('target', '_blank');
      node.setAttribute('rel', 'noopener noreferrer');
    }
  });

  // Remote-content blocking runs after the dangerous-attribute pass so it
  // sees the final attribute set.
  if (blockRemote) {
    blockRemoteContent(doc);
  }

  // Body-level colours (`<body bgcolor=…>`) are part of the message design.
  const bg = doc.body.getAttribute('bgcolor');
  const bodyBackground = bg && /^[#a-z0-9(),.%\s-]+$/i.test(bg) ? `body{background:${bg} !important}` : '';

  // Mail is authored for a light canvas: render it on white with dark text,
  // like every other desktop client. Inheriting the app's dark theme would put
  // light-grey text on white for any message that does not set its own colour.
  const base = `
    html{background:#fff;color-scheme:light;overflow-x:auto}
    body{margin:0;padding:2px 0;background:#fff;color:#202124;
      font:14px/1.65 -apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Microsoft YaHei",sans-serif;
      overflow-wrap:anywhere;word-break:break-word}
    img{max-width:100%;height:auto}
    table{max-width:100%;border-collapse:collapse}
    a{color:#0b57d0}
    blockquote{margin:10px 0;padding:6px 0 6px 14px;border-left:3px solid rgba(128,128,128,.35);color:inherit;opacity:.85}
    pre{white-space:pre-wrap;overflow-wrap:anywhere}
  `;

  const blockedCss = blockRemote
    ? `
    img.remote-img-blocked{cursor:zoom-out;outline:1px dashed #bdc1c6;outline-offset:-1px;
      background:#f1f3f4;border-radius:6px;object-fit:cover;object-position:center}
    .remote-img-note{display:inline-flex;align-items:center;gap:6px;margin:4px 0;padding:2px 8px;
      border-radius:6px;background:#f1f3f4;color:#5f6368;font-size:11.5px;cursor:pointer}
  `
    : '';

  return [
    '<!doctype html><html><head><meta charset="utf-8">',
    blockedEmailPolicyTag(blockRemote),
    `<style>${base}</style>`,
    styleBlocks.length ? `<style>${styleBlocks.join('\n')}</style>` : '',
    bodyBackground ? `<style>${bodyBackground}</style>` : '',
    blockedCss ? `<style>${blockedCss}</style>` : '',
    '</head><body>',
    doc.body.innerHTML,
    '</body></html>',
  ].join('');
}

/** Swap every remote image for a placeholder, parking the real address in
 *  data-attributes so a click can restore exactly this one image. */
function blockRemoteContent(doc) {
  doc.querySelectorAll('img[src]').forEach((img) => {
    const src = img.getAttribute('src') || '';
    if (!REMOTE_URL.test(src)) return; // cid: / data: / relative stay local
    img.setAttribute('data-blocked-src', src);
    img.setAttribute('src', BLOCKED_IMG_PLACEHOLDER);
    img.classList.add('remote-img-blocked');
  });
  doc.querySelectorAll('source[srcset]').forEach((source) => {
    const srcset = source.getAttribute('srcset') || '';
    if (!REMOTE_URL.test(srcset)) return;
    source.setAttribute('data-blocked-srcset', srcset);
    source.removeAttribute('srcset');
  });
  doc.querySelectorAll('img[srcset]').forEach((img) => {
    const srcset = img.getAttribute('srcset') || '';
    if (!/(?:^|[\s,])(?:https?:)?\/\/[^\s,]+/i.test(srcset)) return;
    img.setAttribute('data-blocked-srcset', srcset);
    img.removeAttribute('srcset');
  });
  doc.querySelectorAll('[background]').forEach((node) => {
    const background = node.getAttribute('background') || '';
    if (!REMOTE_URL.test(background)) return;
    node.setAttribute('data-blocked-background', background);
    node.removeAttribute('background');
  });
}

/** Size a mail frame to its content. `contentDocument` can be replaced when
 *  the srcdoc finishes loading, so it is re-read on every call. */
function fitEmailFrame(frame) {
  const doc = frame.contentDocument;
  if (!doc?.body) return;
  const height = Math.max(doc.documentElement?.scrollHeight || 0, doc.body.scrollHeight || 0);
  if (height > 0 && Math.abs(height + 2 - parseFloat(frame.style.height || '0')) > 1) {
    frame.style.height = `${height + 2}px`;
  }
}

/** Route link clicks to the browser, restore blocked images on demand, and
 *  keep the height in sync with images. */
function wireEmailFrame(frame) {
  const doc = frame.contentDocument;
  if (!doc?.body) return;
  // Clicks do not bubble out of a frame, so the document-level link handler in
  // bindEvents() never sees them: install one inside the frame. A new document
  // is created for each srcdoc load, so this never stacks up.
  doc.addEventListener('click', (event) => {
    const img = event.target.closest?.('img');
    if (img) {
      event.preventDefault();
      if (img.classList.contains('remote-img-blocked')) {
        rebuildEmailFrameForRemoteImages(frame, img.getAttribute('data-blocked-src'));
      } else if (img.src) {
        openImageLightbox(img.src);
      }
      return;
    }
    const link = event.target.closest?.('a[href]');
    if (!link) return;
    event.preventDefault();
    const href = link.getAttribute('href') || '';
    if (/^(https?:|mailto:|tel:)/i.test(href)) openExternal(href);
  });

  fitEmailFrame(frame);
  doc.querySelectorAll('img').forEach((img) => {
    if (!img.complete) img.addEventListener('load', () => fitEmailFrame(frame), { once: true, passive: true });
  });
  requestAnimationFrame(() => fitEmailFrame(frame));
  setTimeout(() => fitEmailFrame(frame), 300);

  // Late layout (web fonts, images without dimensions) keeps changing the
  // height; observe the document root instead of guessing more timeouts.
  if (typeof ResizeObserver === 'function' && !frame.dataset.observed) {
    frame.dataset.observed = '1';
    const observer = new ResizeObserver(() => fitEmailFrame(frame));
    observer.observe(doc.documentElement);
  }
}

/** Bring one blocked image back. The URL travelled through the srcdoc inside
 *  a data-attribute, so restoring it is purely local — no re-render needed. */
function restoreImage(img) {
  const src = img.getAttribute('data-blocked-src');
  if (!src) return;
  img.classList.remove('remote-img-blocked');
  img.removeAttribute('data-blocked-src');
  img.src = src;
}

/** Restore every blocked image across all open message frames (the banner's
 *  「显示图片」 button). */
function restoreAllBlockedImages() {
  $$('#thread-messages iframe.email-frame').forEach((frame) => {
    rebuildEmailFrameForRemoteImages(frame);
  });
}

/** Recreate one frame with remote-image permission after an explicit click. */
function rebuildEmailFrameForRemoteImages(frame, requestedSrc = null) {
  const current = frame.contentDocument;
  if (!current?.documentElement) return;
  const doc = new DOMParser().parseFromString(current.documentElement.outerHTML, 'text/html');
  const policy = doc.querySelector('meta[http-equiv="Content-Security-Policy"]');
  if (!policy) return;
  policy.setAttribute('content', REMOTE_IMAGES_EMAIL_CSP);
  doc.querySelectorAll('img.remote-img-blocked[data-blocked-src]').forEach((img) => {
    if (requestedSrc === null || img.getAttribute('data-blocked-src') === requestedSrc) {
      restoreImage(img);
    }
  });
  if (requestedSrc === null) {
    doc.querySelectorAll('[data-blocked-bg]').forEach((node) => {
      node.style.backgroundImage = `url("${node.getAttribute('data-blocked-bg')}")`;
      node.removeAttribute('data-blocked-bg');
    });
    doc.querySelectorAll('source[data-blocked-srcset]').forEach((source) => {
      source.setAttribute('srcset', source.getAttribute('data-blocked-srcset'));
      source.removeAttribute('data-blocked-srcset');
    });
    doc.querySelectorAll('img[data-blocked-srcset]').forEach((img) => {
      img.setAttribute('srcset', img.getAttribute('data-blocked-srcset'));
      img.removeAttribute('data-blocked-srcset');
    });
    doc.querySelectorAll('[data-blocked-background]').forEach((node) => {
      node.setAttribute('background', node.getAttribute('data-blocked-background'));
      node.removeAttribute('data-blocked-background');
    });
  }
  frame.srcdoc = `<!doctype html>${doc.documentElement.outerHTML}`;
}

function fitEmailFrames(root = document) {
  $$('iframe.email-frame', root).forEach((frame) => {
    if (frame.dataset.wired === '1') return;
    frame.dataset.wired = '1';
    // `srcdoc` parses asynchronously and swaps contentDocument under us, so the
    // frame must be re-measured (and re-wired) on its load event.
    frame.addEventListener('load', () => wireEmailFrame(frame));
    wireEmailFrame(frame);
  });
}

/**
 * Open a URL in the system default browser, never inside the app window.
 *
 * Returns whether a browser was actually launched. The Tauri dialog/opener
 * plugins both ship an IIFE that patches globals, but `window.open` inside
 * WebView2 can silently do nothing, so the plugin API is tried first and the
 * raw IPC command second. Callers that care can surface a "copy this link"
 * fallback when both fail.
 */
async function openExternal(url) {
  if (isTauri) {
    const viaApi = TAU?.opener?.openUrl;
    if (typeof viaApi === 'function') {
      try {
        await viaApi(url);
        return true;
      } catch (err) {
        console.warn('[mailmuse] opener.openUrl 失败，改用 IPC', err);
      }
    }
    const invoke = TAU?.core?.invoke;
    if (invoke) {
      try {
        await invoke('plugin:opener|open_url', { url });
        return true;
      } catch (err) {
        console.warn('[mailmuse] plugin:opener|open_url 失败', err);
      }
    }
    return false;
  }
  const win = window.open(url, '_blank', 'noopener,noreferrer');
  return Boolean(win);
}

/**
 * Ask the user before a destructive action.
 *
 * `window.confirm` cannot be used here: the Tauri dialog plugin replaces it
 * with an **async** function that returns a Promise, and a Promise is always
 * truthy — so `if (!confirm(...)) return;` silently let every delete through.
 * `dialog.ask` resolves to a real boolean; the browser build falls back to the
 * native confirm, awaited in case it is the patched variant.
 */
async function askConfirm(message, { title = '请确认', kind = 'warning' } = {}) {
  const ask = TAU?.dialog?.ask;
  if (isTauri && typeof ask === 'function') {
    try {
      return Boolean(await ask(message, { title, kind }));
    } catch (err) {
      console.warn('[mailmuse] 原生确认框不可用，回退到 confirm', err);
    }
  }
  const answer = window.confirm(message);
  return answer instanceof Promise ? Boolean(await answer) : Boolean(answer);
}

/** Decode a base64 data envelope into a Blob (typed from its MIME). */
function blobFromEnvelope(env) {
  const bin = atob(env.data);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new Blob([bytes], { type: env.mime || 'application/octet-stream' });
}

/** Fallback: trigger a browser download (works in WebView2 and plain browsers). */
function triggerDownload(blob, filename) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename || '';
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 2000);
}

function toast(message, type = 'ok', ms = 3600, onClick) {
  const stack = $('#toasts');
  const node = document.createElement(onClick ? 'button' : 'div');
  node.className = `toast ${type === 'error' ? 'error' : ''}`;
  node.innerHTML = `${icon(type === 'error' ? 'alert' : 'check')}<span>${esc(message)}</span>`;
  if (onClick) {
    node.type = 'button';
    node.addEventListener('click', () => {
      onClick();
      node.remove();
    });
  }
  stack.appendChild(node);
  setTimeout(() => {
    node.style.transition = 'opacity .2s, transform .2s';
    node.style.opacity = '0';
    node.style.transform = 'translateY(6px)';
    setTimeout(() => node.remove(), 220);
  }, ms);
}

/* -------------------------------------------------------------------- state */

const state = {
  accounts: [],
  settings: null,
  vault: null,
  providers: [],
  aiProviders: [],
  translators: [],
  capabilities: {},
  oauth: null,
  folder: 'inbox',
  /** The account whose folders are listed and queried. `null` = unified view
   *  across every account (the「所有收件箱」entry). This is the single source
   *  of truth for list isolation: every /mail/threads and /mail/thread call
   *  sends it verbatim, which is what stops account #2's mail from showing
   *  under account #1. */
  accountId: null,
  /** The「未读」favorite: unified inbox filtered to unread. */
  unreadOnly: false,
  /** Unread badge per account id, maintained from sync events + light polls. */
  unreadByAccount: {},
  inboxUnreadByAccount: {},
  /** Folder names synced from each server (lazily fetched on first expand). */
  serverFolders: {},
  /** Which account subtrees are expanded (persisted to localStorage). */
  expandedAccounts: [],
  query: '',
  aiAnswer: '',
  listMode: '',
  threads: [],
  total: 0,
  unread: 0,
  /** Monotonic id of the newest list request. Responses are applied only when
   *  they are still the latest: a sync event and a folder click fire together,
   *  and the *older* query landing last would otherwise repaint the list from
   *  a snapshot taken before the new mail was indexed — the "only 所有收件箱
   *  updates, the account view stays stale until I sync by hand" report. */
  listSeq: 0,
  /** Rows appended so far / whether the server has no older mail left. */
  moreLoaded: 0,
  loadingMore: false,
  noMoreThreads: false,
  activeId: null,
  thread: null,
  localDraftPreview: null,
  cloudDraftPreview: null,
  /** Row selection (thread ids) driven by the toolbar select-all checkbox. */
  selected: new Set(),
  /** Thread ids with a 删除 / 归档 / 移动 in flight. The row disappears from the
   *  list the instant it is clicked, so this is what stops a second click on the
   *  same row (or a keyboard repeat) from firing a duplicate request — the
   *  "找不到该邮件" toast users saw when they double-clicked a delete button. */
  pendingIds: new Set(),
  /** Threads the open 「移动到…」 picker acts on, and where it popped up. */
  moveIds: [],
  movePoint: { x: 0, y: 0 },
  /** Click position of the open context menu, so 「移动到…」 can open its
   *  picker exactly where the menu was instead of at (0,0). */
  ctxPoint: { x: 0, y: 0 },
  aiTab: 'summary',
  ai: { summary: null, tasks: null, draft: null, loading: false, threadId: null },
  translation: null,
  compose: { mode: 'new', thread: null, minimized: false, files: [] },
  localDrafts: [],
  scheduled: [],
  composeFileCache: {},
  settingsTab: 'accounts',
  /** Auto-discovery: last result, which address it belongs to, and the run in
   *  flight (so a second click cannot start a duplicate probe). */
  discovery: null,
  discoveryEmail: '',
  discoveryPick: '',
  discovering: '',
  discoverSeq: 0,
  loadingThreads: false,
  demo: false,
  /** Inbox focus: 'all' | 'high' | 'low' — maps to the priority filter. */
  focus: 'all',
  /** Local address book. `list` is what the contacts page renders, `byEmail`
   *  is the lookup the reader/composer use, and `counts` fills the capsules. */
  contacts: { list: [], byEmail: new Map(), counts: {}, groups: [], query: '', group: '全部' },
  /** Contact currently being edited (null = the form is a "new contact" form). */
  editingContact: null,
  /** Which address the mini popover is filing, and from where. */
  contactPop: null,
};

const accountFor = (id) => state.accounts.find((a) => a.id === id);
/** The account currently selected in the tree (may be none — unified view). */
const selectedAccount = () => (state.accountId ? accountFor(state.accountId) : null);
/** Identity used by the composer / signatures / avatars: the selected account,
 *  falling back to the first one when the unified view is active. */
const currentAccount = () => selectedAccount() || state.accounts[0] || null;

/* ------------------------------------------------------- sidebar expansion */

const EXPANDED_KEY = 'mailmuse.expandedAccounts';

function loadExpanded() {
  try {
    const raw = JSON.parse(localStorage.getItem(EXPANDED_KEY) || '[]');
    state.expandedAccounts = Array.isArray(raw) ? raw.filter((id) => typeof id === 'string') : [];
  } catch {
    state.expandedAccounts = [];
  }
}

function saveExpanded() {
  try {
    localStorage.setItem(EXPANDED_KEY, JSON.stringify(state.expandedAccounts));
  } catch { /* private mode / quota: expansion is cosmetic, ignore */ }
}

function toggleExpanded(accountId) {
  if (state.expandedAccounts.includes(accountId)) {
    state.expandedAccounts = state.expandedAccounts.filter((id) => id !== accountId);
  } else {
    state.expandedAccounts = [...state.expandedAccounts, accountId];
  }
  saveExpanded();
}

/* --------------------------------------------------------------------- boot */

async function init() {
  updateStaticLabels = bindStaticLabels(document.body);
  const preferredLanguage = getSavedLanguage();
  applyLanguage(preferredLanguage);
  updateShortcutHints();
  applyStoredTheme();
  await initWindowControls();

  let bootstrapData;
  try {
    bootstrapData = await boot();
  } catch (err) {
    toast(t('无法加载配置：{value}', { value: err.message }), 'error', 6000);
    await revealMainWindow();
    return;
  }

  if (runtime.tauri && bootstrapData.vault?.status !== 'unlocked') {
    state.vault = bootstrapData.vault || { status: 'invalid_metadata' };
    showVaultGate(state.vault, {
      chooseLanguage: shouldChooseVaultLanguage(state.vault, preferredLanguage),
    });
    await revealMainWindow();
    return;
  }

  state.demo = Boolean(runtime.demo);
  state.accounts = bootstrapData.accounts || [];
  state.vault = bootstrapData.vault || null;
  state.settings = bootstrapData.settings;
  state.providers = bootstrapData.providers || [];
  state.aiProviders = bootstrapData.aiProviders || [];
  state.translators = bootstrapData.translators || [];
  state.capabilities = bootstrapData.capabilities || {};
  state.oauth = bootstrapData.oauth || null;
  state.version = bootstrapData.version;
  const loadWarnings = [
    state.settings?.loadError,
    bootstrapData.accountLoadWarning,
    bootstrapData.dataLoadWarning,
    bootstrapData.vaultMigrationWarning
      ? `本地加密迁移尚未完成：${bootstrapData.vaultMigrationWarning}`
      : null,
  ].filter(Boolean);
  if (loadWarnings.length) toast(loadWarnings.join(' '), 'error', 10000);

  applyTheme(state.settings?.appearance?.theme || 'system');
  applyFontScale(state.settings?.appearance?.fontScale || 1);
  document.documentElement.dataset.demo = state.demo ? 'true' : 'false';

  // Pane layout: the local choice wins (it is instant); a fresh install
  // inherits whatever the settings file remembers.
  if (!localStorage.getItem(PANE_KEY) && state.settings?.appearance?.readingPane === 'off') {
    localStorage.setItem(PANE_KEY, 'single');
  }
  applyPaneLayout();

  loadExpanded();
  renderAccountTree();
  renderViews();
  renderEngineStatus();
  bindEvents();
  initVoice();
  await revealMainWindow();
  await loadThreads({ silent: true });
  refreshUnreadCounts();
  // Address book first so the composer's autocomplete is warm; a failure here
  // must not block the mailbox, so it is fire-and-forget with its own toast.
  loadContacts().catch(() => {});
  // Default landing: the unified「所有收件箱」; nothing expanded yet (the tree
  // expands when the user picks an account, Outlook-style).

  if (state.demo) {
    toast('当前是演示数据：启动 Rust 后端即可连接真实邮箱', 'ok', 5200);
  }
  startEvents();
  bindVaultActivity();

  // Deep link: ?ai=1 opens the summary tab, ?ai=tasks / ?ai=draft open that tab.
  const aiParam = new URLSearchParams(location.search).get('ai');
  // Wide screens land on the first thread anyway; a deep link forces the reading
  // pane open even on narrow screens, where the list would otherwise stay alone.
  if (!state.activeId && state.threads.length && (window.innerWidth > 1080 || aiParam)) {
    await openThread(state.threads[0].id, { silent: true });
  }
  if (aiParam) openAiPanel(['tasks', 'draft'].includes(aiParam) ? aiParam : 'summary');
}

/** Measure the first layout before showing the frameless window, so WebView's
 *  partially sized startup frame is never exposed. */
async function revealMainWindow() {
  if (!runtime.tauri) return;
  const api = window.__TAURI__?.window;
  const current = api?.getCurrentWindow?.() || api?.getCurrent?.();
  if (!current?.show) return;

  // Read the final shell geometry so the first visible frame uses its real size.
  document.documentElement.getBoundingClientRect();
  $('#app')?.getBoundingClientRect();
  try { await current.show(); } catch { /* Keep boot usable if showing is denied. */ }
}

function getSavedLanguage() {
  try {
    const value = localStorage.getItem('mailmuse.language');
    return Object.hasOwn(languages, value) ? value : null;
  } catch {
    return null;
  }
}

function saveLanguagePreference(value) {
  try { localStorage.setItem('mailmuse.language', value); } catch { /* Session language still applies. */ }
}

function shouldChooseVaultLanguage(vault, preferredLanguage) {
  return vault?.status === 'setup_required' && !preferredLanguage;
}

function showVaultGate(vault, { chooseLanguage = false } = {}) {
  const gate = $('#vault-gate');
  const languageStep = $('#vault-language-step');
  const form = $('#vault-form');
  const setup = vault?.status === 'setup_required';
  const level = $('#vault-level');
  const levelWrap = $('#vault-level-wrap');
  const passwordWrap = $('#vault-password-wrap');
  const confirmWrap = $('#vault-confirm-wrap');
  const password = $('#vault-password');
  const confirm = $('#vault-confirm');
  const submit = $('#vault-submit');
  const error = $('#vault-error');
  const warning = $('#vault-warning');
  const help = $('#vault-level-help');

  const copy = (english) => {
    const source = english ? {
      languageTitle: 'Choose your language',
      languageDescription: 'Select a language to continue to local data protection.',
      chooseLevel: 'Select a security level',
      setupTitle: 'Protect local mail before you begin',
      setupDescription: 'MailMuse encrypts locally stored mail, account credentials, drafts, and attachments. Choose a security level; existing data is migrated in place during setup.',
      unlockTitle: 'Unlock local mail data',
      invalidDescription: 'The vault configuration is not recognized. Your original data files are still present. Restore a matching vault.json backup.',
      credentialDescription: 'The operating system credential store could not provide the MailMuse device key. Check the current OS user’s keychain or credential manager and try again.',
      lockedDescription: 'This data folder is protected by a master password. Unlocking keeps mail data available for this app session.',
      level: 'Security level',
      convenient: 'Convenient · Auto-unlock with the OS credential store',
      portable: 'Portable · Master-password encryption; move the data folder between devices',
      strict: 'Strict · Master password; auto-lock after 5 minutes idle',
      password: 'Master password',
      confirm: 'Confirm master password',
      set: 'Set up and encrypt',
      unlock: 'Unlock',
      warning: 'MailMuse cannot reset a Portable or Strict master password. If you forget it and have no backup, the data cannot be recovered.',
      strictHelp: 'The data key is protected by an Argon2id master password. MailMuse locks after 5 minutes of inactivity and pauses background sync.',
      portableHelp: 'The data key is protected by an Argon2id master password. Use that password to open the encrypted data folder on another device.',
      convenientHelp: 'The OS credential store unlocks automatically and supports background mail sync. The key is tied to this OS user account.',
      passwordShort: 'The master password must be at least 12 characters.',
      passwordMismatch: 'The passwords do not match.',
      encrypting: 'Encrypting local data…',
      unlocking: 'Unlocking…',
    } : {
      languageTitle: '先选择界面语言 / Choose your language',
      languageDescription: '请选择中文或 English，再设置本地邮件数据的安全等级。',
      chooseLevel: '请选择安全等级',
      setupTitle: '先加密，再开始使用',
      setupDescription: 'MailMuse 会加密保存在本机的邮件、账号凭据、草稿和附件。请选择安全等级；旧数据会在初始化时就地迁移。',
      unlockTitle: '解锁本地邮件数据',
      invalidDescription: '保险库配置无法识别。原始数据文件仍保留，请恢复匹配的 vault.json 备份。',
      credentialDescription: '系统凭据库目前无法提供 MailMuse 的设备密钥。请检查当前操作系统账户的钥匙串/凭据管理器后重试。',
      lockedDescription: '此数据目录使用主密码保护。输入主密码后，邮件数据会在本次应用运行期间解锁。',
      level: '安全等级',
      convenient: '便捷 · 使用系统凭据库自动解锁',
      portable: '便携 · 主密码加密，可迁移数据目录',
      strict: '严格 · 主密码、5 分钟空闲自动锁定',
      password: '主密码',
      confirm: '确认主密码',
      set: '设置并加密',
      unlock: '解锁',
      warning: '便携/严格等级无法通过 MailMuse 重置主密码。忘记主密码且没有备份时，数据无法恢复。',
      strictHelp: '使用 Argon2id 主密码保护数据密钥；空闲 5 分钟后自动锁定，并停止后续后台同步。',
      portableHelp: '使用 Argon2id 主密码保护数据密钥。输入主密码即可在另一台设备打开加密数据目录。',
      convenientHelp: '使用系统凭据库自动解锁，支持后台收信。密钥与当前操作系统用户账户关联。',
      passwordShort: '主密码至少需要 12 个字符。',
      passwordMismatch: '两次输入的主密码不一致。',
      encrypting: '正在加密本地数据…',
      unlocking: '正在解锁…',
    };
    return english ? source : Object.fromEntries(
      Object.entries(source).map(([key, value]) => [key, t(value)]),
    );
  };
  let text = copy(currentLanguage() === 'en');

  const render = () => {
    const currentCopy = text;
    gate.hidden = false;
    $('#app').inert = true;
    languageStep.hidden = !chooseLanguage;
    form.hidden = chooseLanguage;
    levelWrap.hidden = !setup;
    if (!setup) level.value = vault?.level || 'convenient';
    $('#vault-title').textContent = chooseLanguage ? currentCopy.languageTitle : setup ? currentCopy.setupTitle : currentCopy.unlockTitle;
    $('#vault-description').textContent = chooseLanguage
      ? currentCopy.languageDescription
      : setup
        ? currentCopy.setupDescription
        : vault?.status === 'invalid_metadata'
          ? currentCopy.invalidDescription
          : vault?.status === 'credential_unavailable'
            ? currentCopy.credentialDescription
            : currentCopy.lockedDescription;
    $('#vault-level-label').textContent = currentCopy.level;
    level.options[0].textContent = currentCopy.chooseLevel;
    level.options[1].textContent = currentCopy.convenient;
    level.options[2].textContent = currentCopy.portable;
    level.options[3].textContent = currentCopy.strict;
    $('#vault-password-label').textContent = currentCopy.password;
    $('#vault-confirm-label').textContent = currentCopy.confirm;
    submit.textContent = setup ? currentCopy.set : currentCopy.unlock;
    submit.disabled = vault?.status === 'invalid_metadata';
    warning.hidden = !setup;
    warning.textContent = currentCopy.warning;
    error.hidden = true;
  };

  gate.querySelectorAll('[data-vault-language]').forEach((button) => {
    button.onclick = () => {
      const selectedLanguage = button.dataset.vaultLanguage;
      saveLanguagePreference(selectedLanguage);
      applyLanguage(selectedLanguage);
      text = copy(currentLanguage() === 'en');
      chooseLanguage = false;
      render();
      if (setup) level.focus();
      else if (!passwordWrap.hidden) password.focus();
      else submit.focus();
    };
  });
  render();

  const updateLevel = () => {
    if (setup && !level.value) {
      passwordWrap.hidden = true;
      confirmWrap.hidden = true;
      help.textContent = text.chooseLevel;
      return;
    }
    const selected = setup ? level.value : vault?.level;
    const portable = selected === 'portable' || selected === 'strict';
    passwordWrap.hidden = !portable;
    confirmWrap.hidden = !setup || !portable;
    password.autocomplete = setup ? 'new-password' : 'current-password';
    help.textContent = selected === 'strict'
      ? t('使用 Argon2id 主密码保护数据密钥；空闲 5 分钟后自动锁定，并停止后续后台同步。')
      : selected === 'portable'
        ? t('使用 Argon2id 主密码保护数据密钥。输入主密码即可在另一台设备打开加密数据目录。')
        : t('使用系统凭据库自动解锁，支持后台收信。密钥与当前操作系统用户账户关联。');
  };
  updateLevel();
  level.onchange = updateLevel;
  if (chooseLanguage) languageStep.querySelector('[data-vault-language]')?.focus();

  $('#vault-form').onsubmit = async (event) => {
    event.preventDefault();
    error.hidden = true;
    const selected = setup ? level.value : vault?.level;
    const isPortable = selected === 'portable' || selected === 'strict';
    const passphrase = isPortable ? password.value : '';
    if (setup && isPortable && [...passphrase].length < 12) {
      error.textContent = t('主密码至少需要 12 个字符。');
      error.hidden = false;
      return;
    }
    if (setup && isPortable && passphrase !== confirm.value) {
      error.textContent = t('两次输入的主密码不一致。');
      error.hidden = false;
      return;
    }
    submit.disabled = true;
    submit.textContent = t(setup ? '正在加密本地数据…' : '正在解锁…');
    try {
      await api(setup ? '/vault/setup' : '/vault/unlock', {
        method: 'POST',
        body: setup
          ? { level: selected, password: passphrase || undefined }
          : { password: passphrase || undefined },
      });
      password.value = '';
      confirm.value = '';
      location.reload();
    } catch (err) {
      error.textContent = err.message || String(err);
      error.hidden = false;
      submit.disabled = false;
      submit.textContent = t(setup ? '设置并加密' : '解锁');
    }
  };
}

let lastVaultTouchAt = 0;
function bindVaultActivity() {
  if (!runtime.tauri || state.vault?.level !== 'strict') return;
  const touch = () => {
    const now = Date.now();
    if (now - lastVaultTouchAt < 10_000) return;
    lastVaultTouchAt = now;
    api('/vault/touch').catch(() => {});
  };
  document.addEventListener('pointerdown', touch, { passive: true });
  document.addEventListener('pointermove', touch, { passive: true });
  document.addEventListener('keydown', touch);
  document.addEventListener('wheel', touch, { passive: true });
  document.addEventListener('touchstart', touch, { passive: true });
}

/* ------------------------------------------------------------------- events */

let eventSource = null;
let eventUnlisten = null;
let fileDropUnlisten = null;
/** Coalesces the burst of `flags`/`move` events a bulk action produces (one
 *  per message) into a single list reload. */
let eventListTimer = 0;

/** Coalesce sync/body/flag events before refreshing the visible list. */
function scheduleEventListRefresh(delay = 240) {
  clearTimeout(eventListTimer);
  eventListTimer = setTimeout(() => {
    eventListTimer = 0;
    loadThreads({ silent: true });
  }, delay);
}

/**
 * Real-time push. Under Tauri the backend `emit`s `mail:event` whenever an
 * IDLE-driven sync lands new mail; in demo mode there is no push at all. The
 * single guard below keeps the listener from being registered twice across
 * re-boots.
 */
function startEvents() {
  if (eventSource || eventUnlisten) return;
  if (state.demo) return;

  if (isTauri && !fileDropUnlisten && TAU?.webview?.getCurrentWebview) {
    TAU.webview.getCurrentWebview().onDragDropEvent(async (event) => {
      const payload = event?.payload;
      if (payload?.type !== 'drop' || $('#compose').hidden || !Array.isArray(payload.paths) || !payload.paths.length) return;
      const rect = $('#compose-card').getBoundingClientRect();
      const scale = window.devicePixelRatio || 1;
      const pos = payload.position || {};
      const inside = (x, y) => x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;
      if (!inside(pos.x, pos.y) && !inside(pos.x / scale, pos.y / scale)) return;
      try {
        const result = await api('/files/read-dropped', { method: 'POST', body: { paths: payload.paths } });
        const files = (result.files || []).map(({ name, data }) => {
          const raw = atob(data);
          const bytes = Uint8Array.from(raw, (char) => char.charCodeAt(0));
          return new File([bytes], name, { type: 'application/octet-stream' });
        });
        await addDroppedComposeFiles(files);
      } catch (error) {
        toast(t('读取拖入文件失败：{value}', { value: error.message || error }), 'error', 5000);
      }
    }).then((unlisten) => { fileDropUnlisten = unlisten; }).catch(() => {});
  }

  if (isTauri && TAU?.event?.listen) {
    TAU.event.listen('vault:locked', () => location.reload()).catch(() => {});
    TAU.event
      .listen('mail:event', (event) => {
        const payload = event?.payload;
        // A queued "定时发送" message went out (or failed) while the user was
        // doing something else.
        if (payload?.type === 'scheduled') {
          if (payload.ok) toast(payload.subject
            ? t('定时邮件已发送：{value}', { value: payload.subject })
            : t('定时邮件已发送'), 'ok', 5200);
          else toast(t('定时邮件发送失败：{value}', { value: payload.error || t('未知错误') }), 'error', 8000);
          if (state.folder === 'drafts') loadThreads({ silent: true });
          return;
        }

        if (payload?.type === 'body') {
          const belongs =
            state.accountId === null || !payload.accountId || state.accountId === payload.accountId;
          if (belongs) {
            scheduleEventListRefresh();
            const completed = new Set(payload.messageIds || []);
            if (state.thread?.id && state.activeId === state.thread.id &&
                state.thread.messages.some((message) => completed.has(message.id))) {
              void refreshOpenThreadBody(state.thread.id, payload.messageIds || []);
            }
          }
          return;
        }

        // Flags (read/unread/star) and moves are pushed after the store has
        // been written. Re-running the census here is what keeps the sidebar
        // honest when the change came from another window, another device's
        // sync, or our own batch that only touched part of the list.
        if (payload?.type === 'flags' || payload?.type === 'move') {
          const belongs =
            state.accountId === null || !payload.accountId || state.accountId === payload.accountId;
          if (belongs) {
            scheduleEventListRefresh();
            // Keep the open reader in step when the change came from another
            // window — but not when it is the echo of our own markSeen, which
            // already updated `state.thread` (re-opening would collapse the
            // expansion and reset the AI panel for nothing).
            const staleEcho =
              payload.type === 'flags' &&
              state.thread?.id &&
              (payload.messageIds || []).some((id) => {
                const m = state.thread.messages.find((x) => x.id === id);
                return m && payload.seen !== undefined && m.flags.seen !== payload.seen;
              });
            if (staleEcho) openThread(state.thread.id, { silent: true });
          }
          refreshUnreadCountsSoon(30);
          return;
        }

        handleSyncEvent(payload);
      })
      .then((unlisten) => {
        eventUnlisten = unlisten;
        setLiveBadge(true);
      })
      .catch(() => setLiveBadge(false));

    // OAuth finished (success or failure): refresh the account list.
    TAU.event.listen('oauth:complete', async (event) => {
      const payload = event?.payload;
      if (!payload) return;
      if (payload.ok) {
        toast(t('已连接 {value}，正在同步…', { value: payload.email }), 'ok', 5200);
        await refreshBootstrap();
        await loadThreads();
      } else {
        toast(payload.error || '授权未完成', 'error', 7000);
      }
    });
    return;
  }

  // Legacy browser path (plain file:// open without Tauri): keep the SSE
  // fallback so the demo-less browser mode still refreshes on its own.
  if (!window.EventSource) return;
  try {
    eventSource = new EventSource('/api/events');
    eventSource.addEventListener('mail', (event) => {
      let payload = null;
      try {
        payload = JSON.parse(event.data);
      } catch {
        return;
      }
      handleSyncEvent(payload);
    });
    eventSource.onopen = () => setLiveBadge(true);
    eventSource.onerror = () => setLiveBadge(false);
  } catch {
    eventSource = null;
    setLiveBadge(false);
  }
}

function handleSyncEvent(payload) {
  if (payload?.type !== 'sync') return;
  setLiveBadge(true);
  if (!payload.messagesChanged && !payload.newMessages) return;

  const { accountId, accountEmail, newMessages, newReadMessages } = payload;
  if (newMessages > 0) {
    const account = state.accounts.find((acc) => acc.id === accountId);
    const who = accountEmail || account?.email || accountId;
    const read = newReadMessages ? t('（{value} 封同步时已读）', { value: newReadMessages }) : '';
    toast(
      `${who ? `${who} · ` : ''}${t('收到 {value} 封新邮件', { value: newMessages })}${read}${account ? t(' · 查看收件箱') : ''}`,
      'ok',
      6000,
      account ? () => {
        if (state.accounts.some((acc) => acc.id === accountId)) selectAccount(accountId, 'inbox');
      } : undefined,
    );
  }

  if (state.accountId === null || !accountId || state.accountId === accountId) {
    scheduleEventListRefresh();
  }
  refreshUnreadCountsSoon(100);
}

function setLiveBadge(on) {
  const el = $('#live-status');
  if (el) el.hidden = !on;
}

/* -------------------------------------------------------------------- theme */

/**
 * The palette set. Each id maps to a token block in `css/app.css`; `mode` is
 * what the *native* window chrome should be — all five light palettes ask for
 * a light frame, so a warm page never sits under a black frame. `bg` (sidebar
 * / window colour), `rail` (the white mail panel) and `accent` only feed the
 * picker's swatch preview.
 */
const THEMES = [
  { id: 'system', label: '跟随系统', note: '跟随桌面明暗', mode: 'auto', bg: '#f3f4f6', rail: '#161920', accent: '#0d63af' },
  { id: 'light', label: '冷灰', note: '纯白 · 冷灰蓝', mode: 'light', bg: '#f3f4f6', rail: '#ffffff', accent: '#0d63af' },
  { id: 'dark', label: '经典深色', note: '石墨 · 暗蓝灰', mode: 'dark', bg: '#101216', rail: '#161920', accent: '#7cb6ef' },
  { id: 'sand', label: '暖纸', note: '米白 · 暖纸', mode: 'light', bg: '#f2f2ef', rail: '#fcfbf9', accent: '#8a4e00' },
  { id: 'sage', label: '薄荷', note: '森绿 · 薄荷', mode: 'light', bg: '#f0f3f0', rail: '#fcfdfb', accent: '#2c6349' },
  { id: 'ocean', label: '天空', note: '深海蓝 · 雾蓝', mode: 'light', bg: '#f1f2f5', rail: '#fcfdfe', accent: '#14568c' },
  { id: 'lavender', label: '香芋', note: '靛紫 · 芋紫', mode: 'light', bg: '#f3f2f5', rail: '#fdfcfe', accent: '#5b3fa8' },
  { id: 'midnight', label: '午夜蓝', note: '藏青 · 青蓝', mode: 'dark', bg: '#0e1526', rail: '#141d31', accent: '#38bdf8' },
];
const THEME_BY_ID = new Map(THEMES.map((t) => [t.id, t]));
const DEFAULT_THEME = 'system';

const systemColorScheme = window.matchMedia('(prefers-color-scheme: dark)');
let nativeSystemDark;
let nativeThemeQueue = Promise.resolve();
let nativeThemeMode;
const systemPrefersDark = () => nativeSystemDark ?? systemColorScheme.matches;

/** Concrete theme id: `system` resolves through the OS, anything unknown falls
 *  back to `system` rather than leaving `data-theme` pointing at no token set. */
function resolvedTheme(id) {
  if (id === 'system' || !THEME_BY_ID.has(id)) return systemPrefersDark() ? 'dark' : 'light';
  return id;
}

/** True when the theme paints a dark page — drives the native title bar. */
function isDarkTheme(id) {
  return (THEME_BY_ID.get(resolvedTheme(id))?.mode || 'light') === 'dark';
}

const currentThemeChoice = () => document.documentElement.dataset.themeChoice || DEFAULT_THEME;

function applyStoredTheme() {
  applyTheme(localStorage.getItem('mailmuse.theme') || DEFAULT_THEME, { persist: false });
}

/**
 * Write a theme to `<html>`, remember it, and mirror its brightness onto the
 * native window.
 *
 * `data-theme` always receives the *concrete* id so CSS never needs duplicate
 * `prefers-color-scheme` blocks; the user's choice (including `system`) is kept
 * in `data-theme-choice`, `localStorage` and, when `save` is set, the settings
 * file.
 */
function applyTheme(id = DEFAULT_THEME, { persist = true, save = false, syncNative = true } = {}) {
  const choice = THEME_BY_ID.has(id) ? id : DEFAULT_THEME;
  const resolved = resolvedTheme(choice);
  const dark = isDarkTheme(choice);

  document.documentElement.dataset.theme = resolved;
  document.documentElement.dataset.themeChoice = choice;
  if (persist) localStorage.setItem('mailmuse.theme', choice);

  const btn = $('#btn-theme');
  if (btn) {
    btn.innerHTML = icon(dark ? 'sun' : 'moon');
    btn.title = `${t('主题')} · ${t(THEME_BY_ID.get(choice)?.label || choice)}`;
  }
  syncThemeChecks(choice);
  renderThemePop();
  if (syncNative) syncNativeTheme(choice === 'system' ? 'system' : dark ? 'dark' : 'light');

  if (save && state.settings?.appearance) {
    state.settings.appearance.theme = choice;
    saveSettings({}, { quiet: true }).catch(() => {});
  }
  return choice;
}

/** Keep every theme entry point (topbar popover, settings tab) in sync. */
function syncThemeChecks(choice) {
  $$('[data-theme-set]').forEach((el) => {
    const on = el.dataset.themeSet === choice;
    el.classList.toggle('active', on);
    el.setAttribute('aria-checked', on ? 'true' : 'false');
  });
}

function renderThemePop() {
  const pop = $('#theme-pop');
  if (!pop) return;
  const choice = currentThemeChoice();
  pop.innerHTML = `
    <div class="theme-pop-head"><strong>${t('主题')}</strong><span>${t('主题会自动保存')}</span></div>
    ${THEMES.map(
      (t) => `<button class="theme-option ${t.id === choice ? 'active' : ''}" data-theme-set="${t.id}"
        role="menuitemradio" aria-checked="${t.id === choice}" title="${esc(themeLabel(t))}">
        <span class="theme-swatch" style="--sw-bg:linear-gradient(135deg,${t.bg} 55%,${t.rail});--sw-accent:${t.accent}"></span>
        <span class="label"><b>${esc(themeLabel(t))}</b><i>${esc(themeNote(t))}</i></span>
      </button>`,
    ).join('')}`;
}

function themeLabel(theme) {
  return t(theme.label);
}

function themeNote(theme) {
  return currentLanguage() === 'zh-CN' ? theme.note : t(theme.mode === 'dark' ? '深色' : theme.mode === 'light' ? '浅色' : '跟随系统');
}

function toggleThemePop(force) {
  const pop = $('#theme-pop');
  if (!pop) return;
  const open = typeof force === 'boolean' ? force : pop.hidden;
  if (open) renderThemePop();
  pop.hidden = !open;
  $('#btn-theme')?.setAttribute('aria-expanded', open ? 'true' : 'false');
}

/**
 * Tell the OS which window chrome to draw.
 *
 * The main window is frameless (`decorations: false` in tauri.conf.json), so
 * this now only steers the native shadow/border and any OS-drawn chrome that
 * may come back (for example when decorations are re-enabled). Two independent
 * paths, both optional: the webview's own window API (needs
 * `core:window:allow-set-theme`) and a Rust command that calls
 * `Window::set_theme` directly. In a plain browser both are absent and the
 * failure is swallowed on purpose — theming must never break the page.
 */
function syncNativeTheme(mode) {
  if (!TAU?.core?.invoke || mode === nativeThemeMode) return;
  nativeThemeMode = mode;
  if (mode !== 'system') nativeSystemDark = undefined;
  nativeThemeQueue = nativeThemeQueue.then(async () => {
    if (mode !== nativeThemeMode) return;
    const result = await TAU.core.invoke('set_window_theme', { theme: mode });
    if (mode === 'system' && currentThemeChoice() === 'system') {
      nativeSystemDark = result.theme === 'dark';
      applyTheme('system', { persist: false, syncNative: false });
    }
  }).catch(() => {
    if (mode === nativeThemeMode) nativeThemeMode = undefined;
  });
}

function applyFontScale(scale) {
  document.documentElement.style.setProperty('--font-scale', scale);
}

systemColorScheme.addEventListener('change', () => {
  if (currentThemeChoice() === 'system' && nativeSystemDark === undefined) {
    applyTheme('system', { persist: false, syncNative: false });
  }
});
TAU?.window?.getCurrentWindow?.()?.onThemeChanged?.(({ payload }) => {
  if (currentThemeChoice() !== 'system') return;
  nativeSystemDark = payload === 'dark';
  applyTheme('system', { persist: false, syncNative: false });
})?.catch(() => {});
window.addEventListener('focus', () => {
  if (currentThemeChoice() !== 'system') return;
  nativeThemeMode = undefined;
  syncNativeTheme('system');
});

/* ------------------------------------------------------------ pane layout */

const PANE_KEY = 'mailmuse.pane';
const LIST_WIDTH_KEY = 'mailmuse.listWidth';

function bindPaneResizer() {
  const mail = $('#mail');
  const handle = $('#pane-resizer');
  const list = $('#list-pane');
  const saved = Number(localStorage.getItem(LIST_WIDTH_KEY));
  if (saved > 0) mail.style.setProperty('--preferred-list-w', `${saved}px`);

  function updateValues() {
    if (!handle.offsetWidth) return;
    handle.setAttribute('aria-valuemin', '240');
    handle.setAttribute('aria-valuemax', String(Math.max(240, mail.clientWidth - 368)));
    handle.setAttribute('aria-valuenow', String(list.offsetWidth));
    fitEmailFrames($('#reader'));
  }

  function setWidth(width) {
    const next = Math.round(Math.max(240, Math.min(width, mail.clientWidth - 368)));
    mail.style.setProperty('--preferred-list-w', `${next}px`);
    localStorage.setItem(LIST_WIDTH_KEY, String(next));
    updateValues();
  }

  let offset = 0;
  handle.addEventListener('pointerdown', (event) => {
    if (event.button !== 0) return;
    offset = event.clientX - handle.getBoundingClientRect().left;
    handle.setPointerCapture(event.pointerId);
    handle.focus();
  });
  handle.addEventListener('pointermove', (event) => {
    if (handle.hasPointerCapture(event.pointerId)) {
      setWidth(event.clientX - mail.getBoundingClientRect().left - offset);
    }
  });
  handle.addEventListener('keydown', (event) => {
    const width = {
      ArrowLeft: list.offsetWidth - 24,
      ArrowRight: list.offsetWidth + 24,
      Home: 240,
      End: mail.clientWidth - 368,
    }[event.key];
    if (width === undefined) return;
    event.preventDefault();
    setWidth(width);
  });
  new ResizeObserver(updateValues).observe(list);
}

/**
 * Three-pane (list and reading pane side by side) is the default on wide
 * windows; `single` is the classic "click opens the mail" layout. The choice
 * lives in localStorage so it is applied before the first list render, and is
 * mirrored into `appearance.readingPane` so it survives a reinstall.
 */
function threePanePreferred() {
  return localStorage.getItem(PANE_KEY) !== 'single';
}

function applyPaneLayout() {
  const on = threePanePreferred();
  const mail = $('#mail');
  mail.classList.toggle('three-pane', on);
  const btn = $('#btn-layout');
  if (btn) {
    btn.classList.toggle('on', on);
    btn.setAttribute('aria-pressed', on ? 'true' : 'false');
    btn.title = on ? '切换为单栏阅读' : '切换为三栏阅读';
    btn.setAttribute('aria-label', btn.title);
  }
  // Switching to single pane with nothing open must hide the reader again;
  // three pane always keeps the column (empty state while nothing is open).
  if (on) $('#reader').hidden = false;
  else if (!mail.classList.contains('reading')) $('#reader').hidden = true;
}

function togglePaneLayout() {
  localStorage.setItem(PANE_KEY, threePanePreferred() ? 'single' : 'split');
  applyPaneLayout();
  if (state.settings?.appearance) {
    state.settings.appearance.readingPane = threePanePreferred() ? 'right' : 'off';
    saveSettings({}, { quiet: true }).catch(() => {});
  }
}

/** Close the open thread. In three-pane mode the reader column stays put and
 *  shows its placeholder instead of the layout collapsing around the list. */
function closeReaderPane() {
  const mail = $('#mail');
  mail.classList.remove('reading');
  $('#reader').hidden = !mail.classList.contains('three-pane');
}

/* ------------------------------------------------------- window controls */

/**
 * Frameless window: the topbar is the title bar (it carries
 * `data-tauri-drag-region`), and the three caption buttons drive the window
 * through the webview's `window` API. The controls only appear when the
 * window really is undecorated — a browser preview keeps them hidden.
 */
async function initWindowControls() {
  const controls = $('#win-controls');
  if (!controls) return;
  const win = window.__TAURI__?.window;
  const current = win?.getCurrentWindow?.() || win?.getCurrent?.();
  if (!current) return;

  const topbar = $('#topbar');
  topbar?.addEventListener('pointerdown', (event) => {
    if (event.button !== 0 || event.isPrimary === false) return;
    const target = event.target instanceof Element ? event.target : null;
    if (!target || target.closest(
      'button, a, input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role="button"], .searchbox, [data-tauri-drag-region="false"]',
    )) return;
    try { Promise.resolve(current.startDragging?.()).catch(() => {}); } catch { /* Window closed during pointer down. */ }
  });

  const syncMaximized = async () => {
    try {
      const maximized = await current.isMaximized();
      document.documentElement.classList.toggle('maximized', Boolean(maximized));
      const use = $('#win-max-icon use');
      if (use) use.setAttribute('href', maximized ? '#i-restore' : '#i-maximize');
      $('#win-max').title = maximized ? '还原' : '最大化';
      $('#win-max').setAttribute('aria-label', $('#win-max').title);
    } catch {
      // Permission missing or window gone: keep the last known state.
    }
  };

  try {
    if (await current.isDecorated()) return;
    controls.hidden = false;
    $('#win-min').addEventListener('click', () => current.minimize().catch(() => {}));
    $('#win-max').addEventListener('click', () => {
      current.toggleMaximize().catch(() => {});
    });
    $('#win-close').addEventListener('click', () => current.close().catch(() => {}));
    await syncMaximized();
    // Maximize / restore / snap all resize the window: re-read the state.
    current.onResized?.(() => syncMaximized()).catch(() => {});
  } catch {
    // Not running inside Tauri: nothing to control.
  }
}

/* ------------------------------------------------------------------ renders */

/** Folder entries shown under each expanded account. Fixed roles first (they
 *  always exist), then whatever the server listed beyond them. */
const TREE_FOLDERS = [
  { role: 'inbox', label: '收件箱', icon: 'i-inbox' },
  // `starred` is not a server folder: the list request turns it into
  // `starred=true` + an empty `folder`, which is the 重要 virtual view scoped
  // to this account. Same union of stars and auto-promoted mail as the
  // global one, just without the other accounts.
  { role: 'starred', label: '重要', icon: 'i-star' },
  { role: 'sent', label: '已发送', icon: 'i-send' },
  { role: 'drafts', label: '草稿', icon: 'i-draft' },
  { role: 'spam', label: '垃圾邮件', icon: 'i-spam' },
  { role: 'trash', label: '已删除', icon: 'i-trash' },
  { role: 'archive', label: '归档', icon: 'i-archive' },
];

/** The Outlook-style account tree: one collapsed header row per account,
 *  expanding to that account's own folders. Clicking a header selects the
 *  account (accountId = id, folder = inbox) and expands it — the default state
 *  keeps every non-active account collapsed to a single row. */
function renderAccountTree() {
  const wrap = $('#account-tree');
  if (!wrap) return;
  if (!state.accounts.length) {
    wrap.innerHTML = `<div class="acc-empty">${t('还没有账号')}</div>`;
    return;
  }
  wrap.innerHTML = state.accounts
    .map((acc) => {
      const expanded = state.expandedAccounts.includes(acc.id);
      const active = state.accountId === acc.id;
      const unread = state.unreadByAccount[acc.id] || 0;
      const warn = acc.status && acc.status !== 'ok' ? `<span class="acc-warn">${icon('alert')}</span>` : '';
      const folders = expanded
        ? `<div class="acc-folders" data-folders-for="${esc(acc.id)}">
            ${TREE_FOLDERS.map(
              (f) => `<button class="acc-folder ${active && state.folder === f.role && !state.unreadOnly ? 'active' : ''}"
                  data-acc-folder="${esc(acc.id)}" data-folder="${f.role}">
                  <svg><use href="#${f.icon}"/></svg><span>${t(f.label)}</span>
                </button>`,
            ).join('')}
            ${(state.serverFolders[acc.id] || [])
              // Only folders the backend could not map to a system role are
              // shown here: INBOX / [Gmail]/已删除邮件 / 已发送… already have
              // their row among the fixed roles above, and raw wire names like
              // `&V4NXPpCuTvY-` are decoded server-side before they arrive.
              .filter((f) => typeof f === 'object' ? f.role === 'custom' : !TREE_FOLDERS.some((x) => nameMatchesRole(f, x.role)))
              .map(
                (f) => {
                  const name = typeof f === 'object' ? f.name : f;
                  return `<button class="acc-folder ${active && state.folder === name ? 'active' : ''}"
                  data-acc-folder="${esc(acc.id)}" data-folder-name="${esc(name)}">
                  <svg><use href="#i-doc"/></svg><span>${esc(name)}</span>
                </button>`;
                },
              ).join('')}
          </div>`
        : '';
      const label = acc.displayName || acc.email;
      // Two-line header: display name on top, the actual address below —
      // skipped when the name is empty or *is* the address.
      const subtitle = acc.displayName && acc.displayName !== acc.email
        ? `<span class="acc-mail">${esc(acc.email)}</span>`
        : '';
      return `<div class="acc-node ${active ? 'active' : ''}">
        <button class="acc-head" data-acc="${esc(acc.id)}" title="${esc(acc.email)}">
          <span class="acc-arrow ${expanded ? 'open' : ''}">▸</span>
          <span class="account-dot" style="${avatarStyle(acc.email)}">${esc(initials(acc.displayName, acc.email))}</span>
          <span class="acc-id">
            <span class="addr">${esc(label)}</span>
            ${subtitle}
          </span>
          ${warn}
          <em class="acc-badge ${unread ? '' : 'zero'}">${unread || ''}</em>
        </button>
        ${folders}
      </div>`;
    })
    .join('');
}

function nameMatchesRole(name, role) {
  const aliases = { inbox: ['inbox', '收件箱'], sent: ['sent'], trash: ['trash', 'deleted'], spam: ['spam', 'junk'] };
  const pool = aliases[role] || [role];
  return pool.some((a) => name.toLowerCase().includes(a));
}

function renderViews() {
  // Favorites: highlight the composite view this list belongs to.
  const isUnified = state.accountId === null;
  $$('#folders .folder').forEach((btn) => {
    const view = btn.dataset.view;
    const active =
      isUnified &&
      ((view === 'all' && state.folder === 'inbox' && !state.unreadOnly) ||
        (view === 'unread' && state.folder === 'inbox' && state.unreadOnly) ||
        (view === 'flagged' && state.folder === 'starred'));
    btn.classList.toggle('active', active);
  });
  const allCount = Object.values(state.inboxUnreadByAccount).reduce((sum, n) => sum + n, 0);
  const unreadCount = Object.values(state.unreadByAccount).reduce((sum, n) => sum + n, 0);
  const counter = $('#folders [data-count="all"]');
  if (counter) counter.textContent = allCount || '';
  const unreadCounter = $('#folders [data-count="unread"]');
  if (unreadCounter) unreadCounter.textContent = unreadCount || '';
  // The focus switch belongs to the inbox list; the virtual favorites and the
  // other folders have their own meaning and must not show it.
  const focusBar = $('#focus-bar');
  if (focusBar) {
    const inbox = isUnified ? state.folder === 'inbox' && !state.unreadOnly : state.folder === 'inbox';
    focusBar.hidden = !inbox;
  }
  $('#app').classList.toggle('rail-collapsed', localStorage.getItem('mailmuse.rail') === 'collapsed');
}

/** Point the whole UI at one account (or `null` for unified). Every list /
 *  thread query derives its isolation from `state.accountId`, so this one
 *  assignment is the switch. */
function selectAccount(accountId, folder = 'inbox', { silent = false } = {}) {
  state.accountId = accountId;
  state.folder = folder || 'inbox';
  state.unreadOnly = false;
  // 重点 / 低优 only make sense inside a mailbox; a folder switch starts fresh.
  state.focus = 'all';
  $$('#focus-bar .focus-tab').forEach((btn) => btn.classList.toggle('active', btn.dataset.focus === 'all'));
  state.query = '';
  const search = $('#search');
  if (search) search.value = '';
  hideAiBanner();
  clearSelection();
  state.activeId = null;
  state.thread = null;
  closeReaderPane();
  if (accountId && !state.expandedAccounts.includes(accountId)) {
    state.expandedAccounts = [...state.expandedAccounts, accountId];
    saveExpanded();
    fetchServerFolders(accountId);
  }
  renderViews();
  renderAccountTree();
  loadThreads({ silent });
}

/** Server-side folder names for one account (IMAP LIST), fetched once per
 *  expansion so the tree mirrors what actually exists. The backend returns
 *  `{ name, role }` with decoded names and a role for every system folder —
 *  keeping the role here is what lets the tree hide `[Gmail]/…` duplicates.
 *  Best-effort: a slow or offline server simply leaves the fixed roles above. */
async function fetchServerFolders(accountId) {
  if (state.serverFolders[accountId]) return;
  try {
    const list = (await api(`/accounts/${accountId}/folders`)) || [];
    state.serverFolders[accountId] = list
      .map((f) => (typeof f === 'string' ? { name: f, role: 'custom' } : f))
      .filter((f) => f && f.name);
    if (state.expandedAccounts.includes(accountId)) renderAccountTree();
  } catch {
    state.serverFolders[accountId] = [];
  }
}

let unreadRefreshTimer = 0;
let unreadRefreshSeq = 0;

/** Coalesce bursts of flag changes (a thread's children, a bulk selection,
 *  the event that echoes them back) into one census. */
function refreshUnreadCountsSoon(delay = 60) {
  ++unreadRefreshSeq;
  clearTimeout(unreadRefreshTimer);
  unreadRefreshTimer = setTimeout(() => {
    unreadRefreshTimer = 0;
    refreshUnreadCounts();
  }, delay);
}

/** Light unread census per account: one tiny /mail/threads query each (the
 *  response carries the unread total even at limit 1), run concurrently.
 *  Refreshed at boot, after account changes, and after every flag/sync event.
 *
 *  The census asks with an **empty folder**, exactly like the 未读 virtual
 *  view: the backend then applies one shared predicate (inbox/archive/custom
 *  yes; junk/trash/drafts/sent no) to both the list and the total, so the
 *  badge can never count a row the 未读 list would not show. */
async function refreshUnreadCounts() {
  if (!state.accounts.length) return;
  const seq = ++unreadRefreshSeq;
  const results = await Promise.allSettled(
    state.accounts.map(async (acc) => {
      const data = await api('/mail/threads', { query: { accountId: acc.id, folder: '', limit: 1 } });
      return [acc.id, data.unread ?? 0, data.inboxUnread ?? data.unread ?? 0];
    }),
  );
  if (seq !== unreadRefreshSeq) return; // a newer census is already on the wire
  // Rebuild the map from the accounts that still exist; keep the previous
  // number for an account whose census failed (offline), and drop removed ones
  // so their badge cannot be summed into 所有收件箱 forever.
  const next = {};
  const nextInbox = {};
  for (const acc of state.accounts) {
    next[acc.id] = state.unreadByAccount[acc.id] || 0;
    nextInbox[acc.id] = state.inboxUnreadByAccount[acc.id] || 0;
  }
  for (const result of results) {
    if (result.status === 'fulfilled') {
      const [id, count, inboxCount] = result.value;
      if (id in next) {
        next[id] = count;
        nextInbox[id] = inboxCount;
      }
    }
  }
  state.unreadByAccount = next;
  state.inboxUnreadByAccount = nextInbox;
  renderAccountTree();
  renderViews();
}

function renderEngineStatus() {
  const el = $('#engine-status');
  if (!el) return;
  const s = state.settings?.ai;
  const active = s?.providers?.[s.activeProvider];
  const configured = active?.keyConfigured || s?.activeProvider === 'ollama';
  el.className = `engine-status ${configured ? 'on' : 'off'}`;
  el.innerHTML = `<span class="dot"></span><span class="engine-text">${
    configured ? esc(`${s.activeProvider === 'ollama' ? 'Ollama' : s.activeProvider} · ${active.model}`) : t('未配置模型 · 去设置')
  }</span>`;
}

const LIST_PAGE = 100;

async function loadThreads({ silent = false, more = false } = {}) {
  const seq = ++state.listSeq;
  // A fresh query (folder/account/search change) starts a new paging run.
  if (!more) state.noMoreThreads = false;
  if (!silent && !more) $('#thread-list').innerHTML = skeleton(4);
  state.loadingThreads = true;
  try {
    if (state.folder === 'drafts' && !state.query) {
      const drafts = await api('/drafts');
      if (seq !== state.listSeq) return;
      state.localDrafts = drafts || [];
      state.scheduled = await api('/mail/scheduled');
      if (seq !== state.listSeq) return;
    }
    // The 未读 / 重要 favorites are virtual views: they filter unread or
    // starred mail across every normal folder. Sending an empty `folder`
    // (with the unread/starred flag) tells the backend to skip the
    // physical-mailbox match entirely — an exact match against a mailbox
    // that was never synced is what used to empty the list.
    const starredView = state.folder === 'starred';
    const virtualView = state.unreadOnly || starredView;
    const data = await api('/mail/threads', {
      query: {
        // The selected account's id, or undefined for the unified view —
        // the backend aggregates across every account when it is absent.
        accountId: state.accountId || undefined,
        folder: virtualView ? '' : state.folder,
        starred: starredView ? 'true' : '',
        unread: state.unreadOnly ? 'true' : '',
        // 重点 / 通知/低优 are one band of the 0/1/2 score; "全部" sends nothing
        // so the backend skips the filter entirely.
        priority: focusBand(),
        q: state.query,
        limit: LIST_PAGE,
        // Paged, never truncated: scrolling past the first page asks for the
        // next one instead of pretending the mailbox ends here.
        offset: more ? state.threads.length : 0,
      },
    });
    // Drop a stale answer: a newer query (another folder/account, or a second
    // sync event) was issued while this one was on the wire.
    if (seq !== state.listSeq) return;
    const rows = data.threads || [];
    if (more) {
      const seen = new Set(state.threads.map((t) => t.id));
      state.threads = state.threads.concat(rows.filter((t) => !seen.has(t.id)));
      state.moreLoaded += rows.length;
    } else {
      state.threads = rows;
      state.moreLoaded = rows.length;
    }
    state.total = data.total ?? state.threads.length;
    state.unread = data.unread ?? 0;
    state.listMode = data.mode || '';
    if (data.answer) {
      state.aiAnswer = data.answer;
      showAiBanner(data.answer);
    } else if (!state.query) {
      hideAiBanner();
    }
    renderList();
    renderViews();
    renderAccountTree();
  } catch (err) {
    if (seq !== state.listSeq) return;
    if (!more) {
      toast(err.message, 'error');
      $('#thread-list').innerHTML = '';
    }
  } finally {
    if (seq === state.listSeq) state.loadingThreads = false;
  }
}

/**
 * Ask the backend for older mail that the initial sync never fetched, then
 * append whatever it stored. This is what makes a 20 000-message mailbox
 * browsable instead of ending at the first window.
 */
async function backfillOlder() {
  if (state.demo || state.noMoreThreads) return false;
  const accountId = state.accountId;
  if (!accountId) return false;
  if (state.unreadOnly || state.folder === 'starred' || state.query) return false;
  try {
    const out = await api('/mail/backfill', {
      query: { accountId, folder: state.folder || 'inbox' },
      method: 'POST',
    });
    if (!out?.fetched) {
      state.noMoreThreads = true;
      return false;
    }
    return true;
  } catch {
    state.noMoreThreads = true;
    return false;
  }
}

/** Infinite scroll for the thread list. */
async function loadMoreThreads() {
  if (state.loadingThreads || state.loadingMore) return;
  state.loadingMore = true;
  try {
    // Still rows on this page? Fetch the next slice of what is already local.
    if (state.threads.length < state.total) {
      await loadThreads({ more: true, silent: true });
      return;
    }
    // Local list exhausted: pull older mail from the server, then append it.
    if (await backfillOlder()) {
      await loadThreads({ more: true, silent: true });
    }
  } finally {
    state.loadingMore = false;
  }
}

function skeleton(rows = 5) {
  return Array.from({ length: rows })
    .map(
      () => `<div class="skeleton-row">
      <div class="sk" style="width:38%"></div>
      <div class="sk" style="width:72%"></div>
      <div class="sk" style="width:54%;margin-bottom:0"></div>
    </div>`,
    )
    .join('');
}

function showAiBanner(answer) {
  const banner = $('#ai-banner');
  banner.hidden = false;
  $('#ai-answer').textContent = answer;
}

function hideAiBanner() {
  $('#ai-banner').hidden = true;
  state.aiAnswer = '';
}

/** Update only rows whose rendered content changed. Sync events are shared by
 *  every mail protocol; replacing the whole list on each event causes a visible
 *  flash and can disturb scroll position while a new message is being fetched.
 */
function patchThreadRows(list, markup) {
  const template = document.createElement('template');
  template.innerHTML = markup;
  const nextRows = [...template.content.children];
  const currentRows = [...list.children];

  // A visible skeleton or a non-thread view needs a normal one-time replacement.
  if (currentRows.some((row) => !row.matches('.thread-row[data-thread]'))) {
    list.innerHTML = markup;
    return;
  }

  const currentById = new Map(currentRows.map((row) => [row.dataset.thread, row]));
  const rowsInOrder = nextRows.map((nextRow) => {
    const previous = currentById.get(nextRow.dataset.thread);
    if (!previous) return nextRow;
    currentById.delete(nextRow.dataset.thread);
    if (previous.outerHTML === nextRow.outerHTML) return previous;
    previous.replaceWith(nextRow);
    return nextRow;
  });

  for (const staleRow of currentById.values()) staleRow.remove();
  rowsInOrder.forEach((row, index) => {
    const currentAtIndex = list.children[index] || null;
    if (currentAtIndex !== row) list.insertBefore(row, currentAtIndex);
  });
}

function renderList() {
  const list = $('#thread-list');
  const empty = $('#list-empty');

  if (state.folder === 'drafts' && !state.query) {
    const drafts = state.localDrafts || [];
    const scheduled = state.scheduled || [];
    const visibleDrafts = drafts.filter((draft) => !(draft.remoteId || draft.remoteUid)
      || !state.threads.some((thread) => thread.lastMessageId === draft.messageLocalId));
    if (!visibleDrafts.length && !state.threads.length && !scheduled.length) {
      list.innerHTML = '';
      empty.hidden = false;
      $('#empty-title').textContent = '草稿箱是空的';
      $('#empty-hint').textContent = '写到一半的邮件会自动保存在这里。';
      $('#btn-demo').hidden = true;
      $('#list-meta').textContent = '';
      return;
    }
    empty.hidden = true;
    const scheduledRows = scheduled.map((job) => {
      const statuses = { pending: '待发送', failed: '发送失败', uncertain: '结果待确认', sending: '正在发送' };
      const parsedDate = new Date(job.sendAt);
      const when = Number.isNaN(parsedDate.getTime()) ? '' : parsedDate.toLocaleString(currentLanguage(), { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' });
      const to = Array.isArray(job.to) ? job.to.map((value) => typeof value === 'string' ? value : value?.email).filter(Boolean).join(', ') : '';
      return `<div class="thread-row scheduled-row" data-scheduled="${esc(job.id)}">
        <span class="row-avatar">${icon('clock')}</span><div class="row-main"><div class="row-line1"><span class="sender">${esc(statuses[job.status] || '定时发送')}</span><span class="date">${esc(when)}</span></div>
        <span class="subject">${esc(job.subject || '（无主题）')}</span><span class="preview">${esc(to)}${job.lastError ? ` · ${esc(job.lastError)}` : ''}</span></div>
        <div class="row-side"><button class="icon-btn sm" data-cancel-scheduled="${esc(job.id)}" ${job.status === 'sending' ? 'disabled' : ''} title="${job.status === 'uncertain' ? '移除结果待确认记录' : '取消定时发送'}">${icon('close')}</button></div>
      </div>`;
    }).join('');
    list.innerHTML = visibleDrafts.map((d) => `<div class="thread-row ${state.localDraftPreview?.id === d.id ? 'active' : ''}" data-local-draft="${esc(d.id)}">
      <span class="row-avatar">${icon('draft')}</span><div class="row-main">
        <div class="row-line1"><span class="sender">${esc((d.to || '').trim() || '未填写收件人')}</span><span class="date">${esc(fmtDate(d.updatedAt))}</span></div>
        <span class="subject">${esc(d.subject || '（无主题）')}</span><span class="preview">${esc((d.body || '').slice(0, 180) || '暂无正文')}</span>
      </div><div class="row-side"><button class="icon-btn sm" data-delete-draft="${esc(d.id)}" title="删除草稿">${icon('trash')}</button></div>
    </div>`).join('') + state.threads.map((t) => `<div class="thread-row ${state.activeId === t.id ? 'active' : ''}" data-thread="${esc(t.id)}">
      <span class="row-avatar">${icon('draft')}</span><div class="row-main"><div class="row-line1"><span class="sender">${esc(t.participants?.[0]?.email || '服务器草稿')}</span></div>
      <span class="subject">${esc(t.subject || '（无主题）')}</span><span class="preview">${esc(t.snippet || '')}</span></div>
      <span class="date">${esc(fmtDate(t.lastDate))}</span></div>`).join('') + scheduledRows;
    $('#list-meta').textContent = scheduled.length
      ? t('{drafts} 封草稿 · {scheduled} 封待发送', { drafts: visibleDrafts.length + state.threads.length, scheduled: scheduled.length })
      : t('{value} 封草稿', { value: visibleDrafts.length + state.threads.length });
    return;
  }

  if (!state.threads.length) {
    list.innerHTML = '';
    empty.hidden = false;
    const titles = {
      inbox: ['收件箱是空的', '添加一个账号并同步，或者打开演示数据看看界面。'],
      starred: ['没有重要的邮件', '星标邮件和自动识别出的重点邮件都会汇总到这里。'],
      sent: ['还没有发出过邮件', '点「写邮件」开始。'],
      trash: ['回收站是空的', '删除的邮件会先到这里。'],
    };
    const [title, hint] = titles[state.folder] || ['这里还没有邮件', '换个文件夹看看。'];
    $('#empty-title').textContent = state.query ? '没有匹配的邮件' : title;
    $('#empty-hint').textContent = state.query ? '试试 from:  subject:  has:attachment 这类操作符，或点「智能检索」让模型来找。' : hint;
    $('#btn-demo').hidden = !state.demo && state.accounts.length > 0;
    $('#list-meta').textContent = '';
    syncSelectionUi();
    return;
  }

  empty.hidden = true;
  const accountsById = new Map(state.accounts.map((acc) => [acc.id, acc]));
  const showAccount = state.accountId === null && state.accounts.length > 1;
  const threadMarkup = state.threads
    .map((t) => {
      const first = t.participants?.[0] || {};
      const sender = first.name || first.email || '未知发件人';
      const others = t.participantCount > 2 ? ` +${t.participantCount - 1}` : '';
      const unread = t.unread;
      const selected = state.selected.has(t.id);
      const prio = t.priority ?? 1;
      const account = showAccount ? accountsById.get(t.accountId) : null;
      return `<div class="thread-row ${unread ? 'unread' : ''} ${selected ? 'selected' : ''} ${state.activeId === t.id ? 'active' : ''} ${prio === 2 ? 'prio-high' : prio === 0 ? 'prio-low' : ''}" data-thread="${esc(t.id)}">
        <span class="row-avatar" style="${avatarStyle(first.email || first.name)}" aria-hidden="true">${esc(initials(first.name, first.email))}</span>
        <div class="row-check">
          <label class="checkbox" data-check="${esc(t.id)}"><input type="checkbox" tabindex="-1" ${selected ? 'checked' : ''}><span></span></label>
        </div>
        <div class="row-main">
          <div class="row-line1">
            ${prio === 2 ? '<span class="prio-badge" title="重点：来自联系人或命中重要规则">!</span>' : ''}
            <span class="sender">${esc(sender)}${esc(others)}</span>
            ${account ? `<span class="row-account" title="${esc(account.email)}">${esc(account.displayName || account.email)}</span>` : ''}
            ${t.messageCount > 1 ? `<span class="thread-count">${t.messageCount}</span>` : ''}
          </div>
          <span class="subject" title="${esc(t.subject)}">${esc(t.subject)}</span>
          ${(t.snippet || t.bodyPending) ? `<span class="preview ${t.bodyPending ? 'body-pending' : ''}">${esc(t.bodyPending ? uiText('正在后台下载邮件正文…') : t.snippet)}</span>` : ''}
        </div>
        <div class="row-side">
          ${t.otp ? `<button class="row-otp" data-copy-otp="${esc(t.otp)}" title="${esc(uiText('复制验证码 {value}', { value: t.otp }))}">复制：${esc(t.otp)}</button>` : ''}
          <div class="row-slot">
            <div class="row-meta">
              ${t.hasAttachments ? `<span class="attach-badge" title="含附件">${icon('attach')}</span>` : ''}
              <span class="date">${esc(fmtDate(t.lastDate))}</span>
              <button class="star-btn ${t.starred ? 'on' : ''}" data-star="${esc(t.id)}" title="${t.starred ? '移除星标' : '加星标'}">${icon('star')}</button>
            </div>
            <div class="row-actions">
              <button class="icon-btn sm" data-act="archive" data-id="${esc(t.id)}" title="归档">${icon('archive')}</button>
              <button class="icon-btn sm" data-act="trash" data-id="${esc(t.id)}" title="删除">${icon('trash')}</button>
              <button class="icon-btn sm" data-act="${unread ? 'read' : 'unread'}" data-id="${esc(t.id)}" title="${unread ? '标为已读' : '标为未读'}">${icon(unread ? 'mail-open' : 'mail')}</button>
              <button class="icon-btn sm star-btn ${t.starred ? 'on' : ''}" data-star="${esc(t.id)}" title="${t.starred ? '移除星标' : '加星标'}">${icon('star')}</button>
            </div>
          </div>
        </div>
      </div>`;
    })
    .join('');
  patchThreadRows(list, threadMarkup);

  $('#list-meta').textContent = t('{n} 个会话', { n: state.total }) +
    (state.listMode === 'semantic' ? ` · ${t('模型检索')}` : '');
  syncSelectionUi();
}

/* ---------------------------------------------------------------- selection */

/** Row selection for the toolbar checkbox. Thread ids — the exact field the
 *  rows are rendered from (`t.id`), so select-all and row clicks always agree. */
function syncSelectionUi() {
  const rows = $$('#thread-list .thread-row');
  for (const row of rows) {
    const on = state.selected.has(row.dataset.thread);
    row.classList.toggle('selected', on);
    const box = row.querySelector('input[type="checkbox"]');
    if (box) box.checked = on;
  }
  const visible = state.threads.map((t) => t.id);
  const picked = visible.filter((id) => state.selected.has(id));
  const selectAll = $('#select-all');
  if (selectAll) {
    selectAll.checked = visible.length > 0 && picked.length === visible.length;
    selectAll.indeterminate = picked.length > 0 && picked.length < visible.length;
  }
  renderBulkBar(picked.length);
}

/** The bulk bar floats over the list while a selection exists. */
function renderBulkBar(count) {
  const bar = $('#bulk-bar');
  if (!bar) return;
  bar.hidden = count === 0;
  const label = bar.querySelector('.bulk-count');
  if (label) label.textContent = t('已选 {n} 个会话', { n: count });
  // 彻底删除 is offered only where the mail is already in 回收站.
  const purge = bar.querySelector('[data-bulk="purge"]');
  if (purge) purge.hidden = state.folder !== 'trash';
}

function clearSelection({ rerender = true } = {}) {
  state.selected.clear();
  if (rerender) syncSelectionUi();
}

async function runBulkAction(action, anchor = null) {
  const picked = state.threads.filter((t) => state.selected.has(t.id));
  if (!picked.length) return;
  let failed = 0;

  if (action === 'move') {
    // Opens the same picker the context menu uses; the selection is kept, so
    // the rows that leave the view are the ones that were chosen.
    openMovePop(anchor, picked.map((t) => t.id));
    return;
  }

  if (action === 'purge') {
    const ok = await askConfirm(`彻底删除选中的 ${picked.length} 个会话？此操作不可恢复。`, {
      title: '彻底删除',
    });
    if (!ok) return;
  }

  if (action === 'read') {
    // Every unread child of every selected thread, submitted once. Marking
    // only `lastMessageId` left the older children unread, so the thread (and
    // its sidebar badge) stayed unread after 标为已读.
    const ids = [
      ...new Set(
        picked.flatMap((t) =>
          t.unreadMessageIds?.length ? t.unreadMessageIds : t.lastMessageId ? [t.lastMessageId] : [],
        ),
      ),
    ];
    if (ids.length) {
      const updated = await markSeen(ids, true, { quiet: true });
      if (updated !== ids.length) failed += 1;
    }
  } else if (action === 'junk') {
    // 标为垃圾 is a *move* (into 垃圾邮件) plus a training sample, so it takes the
    // optimistic path: the rows leave this view at once. One request per
    // message, because the model learns per message — but they all go out at
    // the same time instead of one round-trip each.
    const threadIds = picked.map((t) => t.id);
    const messageIds = [...new Set(picked.flatMap((t) => threadMessageIds(t.id)))];
    if (!messageIds.length) return;
    await runOptimisticMove({
      threadIds,
      messageIds,
      target: 'spam',
      toastText: `已标为垃圾 ${picked.length} 个会话`,
      call: () =>
        Promise.all(
          messageIds.map((id) =>
            api('/mail/priority', { method: 'POST', body: { id, priority: 0 } }),
          ),
        ),
    });
    clearSelection({ rerender: false });
    return;
  } else if (action === 'important') {
    // Same manual verdict the context menu sends, applied thread by thread so
    // one unreachable message cannot abort the whole batch. Nothing moves, so
    // the list only needs a reload at the end.
    for (const thread of picked) {
      const id = thread.lastMessageId || thread.id;
      try {
        await api('/mail/priority', { method: 'POST', body: { id, priority: 2 } });
      } catch {
        failed += 1;
      }
    }
  } else {
    const threadIds = picked.map((t) => t.id);
    const messageIds = [...new Set(picked.flatMap((t) => threadMessageIds(t.id)))];
    if (action === 'purge') {
      await purgeThreads(threadIds, { confirmed: true });
      clearSelection({ rerender: false });
      return;
    }
    const call = () =>
      api('/mail/move', { method: 'POST', body: { ids: messageIds, folder: action } });
    // Rows vanish in one paint, then one request re-files the whole selection.
    const ok = await runOptimisticMove({
      threadIds,
      messageIds,
      target: action,
      call,
      toastText:
        action === 'purge'
          ? `已彻底删除 ${picked.length} 个会话`
          : `已${MOVE_LABELS[action] || '移动'} ${picked.length} 个会话`,
    });
    if (!ok) failed += 1;
    clearSelection({ rerender: false });
    return;
  }

  clearSelection({ rerender: false });
  state.activeId = null;
  state.thread = null;
  closeReaderPane();
  await loadThreads();
  await refreshUnreadCounts();
  if (failed) toast(t('{value} 个会话操作失败', { value: failed }), 'error', 6000);
}

let threadRequest = 0;

async function openThread(id, { silent = false } = {}) {
  if (!id) return;
  state.localDraftPreview = null;
  state.cloudDraftPreview = null;
  $('#reader-more').hidden = false;
  for (const buttonId of ['btn-archive', 'btn-trash', 'btn-move', 'btn-unread', 'btn-prio-important', 'btn-ai-panel', 'btn-translate', 'btn-reply', 'btn-forward']) {
    const button = $(`#${buttonId}`);
    if (button) button.hidden = false;
  }
  $('#quick-reply').hidden = false;
  const request = ++threadRequest;
  state.activeId = id;
  $('#mail').classList.add('reading');
  $('#reader').hidden = false;
  renderList();
  // Keyboard navigation may have carried the selection outside the viewport.
  $(`#thread-list [data-thread="${CSS.escape(id)}"]`)?.scrollIntoView({ block: 'nearest' });
  if (!silent) $('#thread-messages').innerHTML = skeleton(3);

  // The list already knows which children are unread. Apply that intent before
  // asking for the conversation body, so opening an unread row changes it in
  // this frame instead of waiting for the thread command and server round trip.
  const markReadOnOpen = state.settings?.sync?.markReadOnOpen !== false;
  const cachedRow = state.threads.find((row) => row.id === id);
  const optimisticReadIds = new Set();
  if (markReadOnOpen && (cachedRow?.unread || cachedRow?.unreadMessageIds?.length)) {
    const ids = cachedRow.unreadMessageIds?.length
      ? cachedRow.unreadMessageIds
      : cachedRow.lastMessageId ? [cachedRow.lastMessageId] : [];
    ids.forEach((messageId) => optimisticReadIds.add(messageId));
    if (ids.length) void markSeen(ids, true, { quiet: true });
  }

  try {
    const thread = await api('/mail/thread', { query: { accountId: state.accountId || undefined, id } });
    if (request !== threadRequest || state.activeId !== id) return;
    state.thread = thread;

    // The list projection can omit an older unread child in a stale cache.
    // Reconcile with the fetched thread, while keeping its reader indicators
    // optimistic and sending only any unread IDs not already submitted.
    const unreadIds = thread.messages.filter((m) => !m.flags.seen).map((m) => m.id);
    if (markReadOnOpen && unreadIds.length) {
      const additionalIds = unreadIds.filter((messageId) => !optimisticReadIds.has(messageId));
      for (const message of thread.messages) {
        if (unreadIds.includes(message.id)) message.flags.seen = true;
      }
      thread.unread = thread.messages.some((message) => !message.flags.seen);
      additionalIds.forEach((messageId) => optimisticReadIds.add(messageId));
      if (additionalIds.length) void markSeen(additionalIds, true, { quiet: true });
    }

    const remoteDraft = [...(thread.messages || [])].reverse().find((message) => message.flags?.draft)
      || ((thread.folderRole || '').toLowerCase() === 'drafts' ? thread.messages?.at(-1) : null);
    if (state.folder === 'drafts' && remoteDraft) state.cloudDraftPreview = remoteDraft;
    state.translation = null;
    state.ai = { summary: null, tasks: null, draft: null, loading: false, threadId: id, tab: state.aiTab };
    renderThread();
    renderList();
    if (request !== threadRequest || state.activeId !== id) return;
    enrichOpenThread(thread, id, request);
  } catch (err) {
    if (request !== threadRequest || state.activeId !== id) return;
    toast(err.message, 'error');
  }
}

async function refreshOpenThreadBody(id, completedIds = []) {
  const request = threadRequest;
  try {
    const thread = await api('/mail/thread', {
      query: { accountId: state.accountId || undefined, id },
    });
    if (request !== threadRequest || state.activeId !== id || state.thread?.id !== id) return;
    state.thread = thread;
    renderThread();
    renderList();
    if (completedIds.includes(thread.messages.at(-1)?.id)) {
      enrichOpenThread(thread, id, request);
    }
  } catch {
    // A later sync event retries the refresh; the persisted body remains safe.
  }
}

function enrichOpenThread(thread, id, request) {
  const newest = thread.messages.at(-1);
  if (!newest || newest.bodyPending) return;
  if (state.settings?.translation?.autoTranslate && !state.cloudDraftPreview) {
    void autoTranslateOnOpen(newest.id, id, request);
  }
  if (state.settings?.ai?.features?.autoSummary && isAiConfigured() && !state.demo &&
      !$('#ai-panel').hidden) {
    void loadSummary({ quiet: true });
  }
}

function isAiConfigured() {
  const ai = state.settings?.ai;
  if (!ai) return false;
  const cfg = ai.providers?.[ai.activeProvider];
  return Boolean(cfg && (cfg.keyConfigured || ai.activeProvider === 'ollama'));
}

function renderThread() {
  if (state.localDraftPreview) return renderLocalDraftPreview(state.localDraftPreview);
  if (state.cloudDraftPreview) return renderCloudDraftPreview(state.cloudDraftPreview);
  const t = state.thread;
  if (!t) return;
  // "不是垃圾邮件" only makes sense for a message that sits in 垃圾邮件.
  const lastMsg = t.messages[t.messages.length - 1];
  const inSpam = (lastMsg?.folderRole || '').toLowerCase() === 'spam';
  const notJunk = $('#btn-not-junk');
  if (notJunk) notJunk.hidden = !inSpam;
  // 彻底删除 likewise only for mail already in the trash.
  const inTrash = t.messages.length > 0 && t.messages.every((message) => String(message.folderRole || '').toLowerCase() === 'trash');
  const purgeBtn = $('#btn-purge');
  if (purgeBtn) purgeBtn.hidden = !inTrash;
  const count = t.messages.length;
  const messages = $('#thread-messages');
  const sameThread = messages.dataset.threadId === t.id;
  const historyOpen = sameThread && $('#thread-history')?.open;
  messages.dataset.threadId = t.id;
  $('#reader-more').open = false;
  $('#btn-translate').innerHTML = `${icon('globe')}翻译`;
  const labels = [
    ...(t.labels || []).map((l) => `<span class="tag">${esc(l)}</span>`),
    ...(state.demo ? ['<span class="tag demo">演示数据</span>'] : []),
  ];

  // Subject + count only. The sender summary that used to sit here repeated
  // the first message card's header (avatar, name, "收件人：我") verbatim, so
  // the conversation now starts straight with the cards.
  $('#thread-head').innerHTML = `
    <div class="thread-title-row">
      <h1 class="thread-title">${esc(t.subject)}</h1>
      <span class="tag count">${count} 封</span>
    </div>
    ${labels.length ? `<div class="thread-labels">${labels.join('')}</div>` : ''}`;

  // Reader tools: the code the user came for, and the way out of the list.
  const tools = [];
  if (lastMsg?.otp) {
    tools.push(`<div class="otp-card">
      <div><div class="otp-label">验证码</div><div class="otp-code">${esc(lastMsg.otp)}</div></div>
      <button data-copy-otp="${esc(lastMsg.otp)}">复制</button>
    </div>`);
  }
  const unsub = lastMsg?.unsubscribe;
  if (unsub && (unsub.url || unsub.mailto)) {
    tools.push(`<button class="unsub-btn" data-unsub="1" title="使用发件人提供的退订方式">${icon('close')}退订此邮件列表</button>`);
  }
  const toolsHost = $('#thread-tools');
  if (toolsHost) {
    toolsHost.hidden = !tools.length;
    toolsHost.innerHTML = tools.join('');
  }

  pendingQuotes.clear();
  const renderCard = (m, expanded) =>
    messageCard(m, expanded, { blockRemote: shouldBlockRemoteImages(m.from?.email) });
  const historyCount = count - 1;
  const history = historyCount > 0
    ? `<details class="thread-history" id="thread-history"${historyOpen ? ' open' : ''}>
        <summary>${icon('chevron')}<span class="history-closed">展开前 ${historyCount} 封邮件</span><span class="history-open">收起前 ${historyCount} 封邮件</span></summary>
        <div class="thread-history-cards">${t.messages.slice(0, -1).map((m) => renderCard(m, false)).join('')}</div>
      </details>`
    : '';
  messages.innerHTML = history + (lastMsg ? renderCard(lastMsg, true) : '');
  if (!sameThread) $('#reader-scroll').scrollTop = 0;

  // Privacy banner: shown when the message bodies actually contained remote
  // images that were blocked. Clicking「显示图片」restores them all;「始终信任
  // 此发件人」allow-lists the sender for future messages too.
  const blockedCount = t.messages.reduce(
    (sum, m) => sum + (shouldBlockRemoteImages(m.from?.email) ? countRemoteImages(m.html) : 0),
    0,
  );
  renderImageBanner(t, blockedCount);

  $('#quick-reply').hidden = false;
  $('#btn-speak').classList.remove('on');
  // Sandboxed frames have no intrinsic height: size them to their content
  // once the browser has parsed the srcdoc documents.
  requestAnimationFrame(() => fitEmailFrames($('#thread-messages')));
}

/** The "remote images were blocked" banner under the thread header.
 *  `blockedCount === 0` hides it (nothing was blocked, or the sender is
 *  allow-listed and images already loaded). */
function renderImageBanner(t, blockedCount) {
  const host = $('#image-banner');
  if (!host) return;
  if (!blockedCount) {
    host.hidden = true;
    host.innerHTML = '';
    return;
  }
  const sender = t.messages.find((m) => m.from?.email)?.from?.email || '';
  host.hidden = false;
  host.innerHTML = `
    <span class="ib-text">${icon('alert')} 为保护您的隐私，已阻止 ${blockedCount} 处远程图片。</span>
    <span class="ib-actions">
      <button class="mini-btn" data-img-act="show">${icon('image')}显示图片</button>
      <button class="mini-btn" data-img-act="trust" data-sender="${esc(sender)}">${icon('check')}始终信任此发件人</button>
    </span>`;
}

/* ------------------------------------------- verification codes & quotes */

/** Put a one-time code on the clipboard and say so. */
async function copyCode(code) {
  const text = String(code || '').trim();
  if (!text) return;
  try {
    await navigator.clipboard.writeText(text);
    toast(t('已复制验证码 {value}', { value: text }));
  } catch {
    // `navigator.clipboard` needs a secure context; the webview has one, but a
    // browser preview over file:// may not. Fall back to the old selection
    // trick so the button still works there.
    const scratch = document.createElement('textarea');
    scratch.value = text;
    scratch.setAttribute('readonly', '');
    scratch.style.position = 'fixed';
    scratch.style.opacity = '0';
    document.body.appendChild(scratch);
    scratch.select();
    let copied = false;
    try {
      copied = document.execCommand('copy');
    } catch {
      copied = false;
    }
    scratch.remove();
    toast(copied ? t('已复制验证码 {value}', { value: text }) : t('复制失败，请手动选择'), copied ? 'ok' : 'error');
  }
}

/** Roots that open a quoted reply in the HTML mail clients produce. */
const QUOTE_ROOT = 'blockquote,.gmail_quote,.moz-cite-prefix,.yahoo_quoted,#divRplyFwdMsg,.protonmail_quote';

/**
 * Split an HTML body into (this message, quoted history).
 *
 * Parsing rather than regex-slicing: cutting the string at `<blockquote` leaves
 * the outer `<div>`s unbalanced, and the browser then re-parents the visible
 * part. DOM surgery keeps both halves individually well formed.
 */
function splitHtmlQuote(html) {
  const src = String(html || '');
  if (!src) return null;
  let doc;
  try {
    doc = new DOMParser().parseFromString(src, 'text/html');
  } catch {
    return null;
  }
  const node = doc.body?.querySelector(QUOTE_ROOT);
  if (!node) return null;
  const quoted = node.outerHTML;
  const clone = doc.body.cloneNode(true);
  const target = clone.querySelector(QUOTE_ROOT);
  if (!target) return null;
  target.remove();
  const head = clone.innerHTML.trim();
  // A quote that is the whole body must stay visible: folding it away would
  // hide the only content the message has.
  if (!head || quoted.length < 40) return null;
  return { head, quoted };
}

/** Same split for a plain-text body. */
function splitTextQuote(text) {
  const lines = String(text || '').replace(/\r\n/g, '\n').split('\n');
  for (let i = 1; i < lines.length; i += 1) {
    const line = lines[i].trim();
    if (!line) continue;
    const next = (lines[i + 1] || '').trim().toLowerCase();
    const quote =
      line.startsWith('>') ||
      line.includes('—— 原邮件 ——') ||
      line.includes('-----原始邮件-----') ||
      ((line.toLowerCase().startsWith('on ') || line.startsWith('在 ')) && line.toLowerCase().endsWith('wrote:')) ||
      line.endsWith('写道：') ||
      line.endsWith('写道:') ||
      (/^(-{4,}|_{4,}|={4,})$/.test(line) && line.length >= 10) ||
      ((line.toLowerCase().startsWith('发件人:') || line.toLowerCase().startsWith('发件人：') || line.toLowerCase().startsWith('from:')) &&
        (next.startsWith('发送时间') || next.startsWith('时间') || next.startsWith('date:') || next.startsWith('sent:')));
    if (quote) {
      const head = lines.slice(0, i).join('\n').trim();
      const quoted = lines.slice(i).join('\n').trim();
      if (head && quoted) return { head, quoted };
      return null;
    }
  }
  return null;
}

/** Quoted halves kept out of the DOM until the user asks for them, keyed by
 *  message id (a message is rendered exactly once per thread view). */
const pendingQuotes = new Map();

function quoteToggleHtml(key) {
  return `<button class="quote-toggle" data-quote="${esc(key)}" aria-expanded="false">••• ${t('显示引用内容')}</button>
    <div class="quote-block" data-quote-body="${esc(key)}" hidden></div>`;
}

/** Expand or collapse one folded quote. The body is built the first time it is
 *  opened, so a thread of ten replies does not pay for ten hidden iframes. */
function toggleQuoteBlock(button) {
  const key = button.dataset.quote;
  const block = $$('[data-quote-body]').find((node) => node.dataset.quoteBody === key);
  const saved = pendingQuotes.get(key);
  if (!block || !saved) return;
  const open = block.hidden;
  if (open && block.dataset.filled !== '1') {
    block.innerHTML = saved.html
      ? `<iframe class="email-frame" sandbox="allow-same-origin" title="引用的历史邮件" srcdoc="${esc(emailDocument(saved.quoted, { blockRemote: saved.blockRemote }))}"></iframe>`
      : `<div class="email-text quote-text">${esc(saved.quoted)}</div>`;
    block.dataset.filled = '1';
    if (saved.html) requestAnimationFrame(() => $$('iframe.email-frame', block).forEach(fitEmailFrame));
  }
  block.hidden = !open;
  button.setAttribute('aria-expanded', String(open));
  button.textContent = open ? '••• 收起引用内容' : '••• 显示引用内容';
}

/** Leave a mailing list through the sender's own `List-Unsubscribe` route. */
async function unsubscribeCurrent() {
  const last = state.thread?.messages?.at(-1);
  const unsub = last?.unsubscribe;
  const target = unsub?.url || unsub?.mailto;
  if (!target) return;
  const who = last.from?.name || last.from?.email || '该发件人';
  const answer = await askConfirm(`确定要退订「${who}」的邮件列表吗？`, { title: '退订邮件列表' });
  if (!answer) return;
  if (unsub.url) {
    const opened = await openExternal(unsub.url);
    if (opened) {
      toast('已在浏览器打开退订页面');
    } else {
      toast(t('没能打开浏览器，退订链接：{value}', { value: unsub.url }), 'error', 9000);
    }
    return;
  }
  // A mailto unsubscribe is just a message: pre-fill it and let the user send.
  if (!openCompose({ mode: 'new' })) return;
  chipsSet('to', [unsub.mailto]);
  chipsRender('to');
  $('#compose-subject').value = 'unsubscribe';
  const editor = composeEditor();
  if (editor) editor.innerHTML = `<div>unsubscribe</div>${state.compose.signatureHtml || ''}`;
  toast('已填好退订邮件，确认后发送');
}

function messageCard(m, expanded, { blockRemote = false } = {}) {
  const fromMe = m.from?.email === currentAccount()?.email;
  const recipients = [...(m.to || []), ...(m.cc || [])];
  const accountEmail = currentAccount()?.email?.toLowerCase();
  const sentToMe = !fromMe && recipients.some((address) => address.email?.toLowerCase() === accountEmail);
  const recipientNames = (m.to || []).map((address) => address.name || address.email).filter(Boolean);
  const recipientSummary = fromMe
    ? recipientNames.join('、') || '收件人'
    : sentToMe
      ? '我'
      : recipientNames.join('、') || '我';
  const senderName = m.from?.name || m.from?.email || '未知发件人';
  const addressList = (addresses) => (addresses || []).filter(Boolean).map((address) => {
    const name = address.name?.trim();
    const email = address.email?.trim();
    if (!name) return esc(email || '未知地址');
    return `${esc(name)}${email ? ` &lt;${esc(email)}&gt;` : ''}`;
  }).join(', ') || '—';
  const detailRows = [
    ['发件人', addressList([m.from])],
    (m.replyTo || m.reply_to)?.email ? ['回复地址', addressList([m.replyTo || m.reply_to])] : '',
    ['收件人', addressList(m.to)],
    m.cc?.length ? ['抄送', addressList(m.cc)] : '',
    fromMe && m.bcc?.length ? ['密送', addressList(m.bcc)] : '',
    ['日期', esc(fmtFull(m.date))],
    ['主题', esc(m.subject || '（无主题）')],
  ].filter(Boolean).map(([label, value]) => `<div class="message-details-row"><span>${label}</span><div>${value}</div></div>`).join('');
  const snippet = String(m.text || '').replace(/\s+/g, ' ').trim().slice(0, 160);
  // Address-book badge: a known sender shows their group (click to re-file), a
  // stranger offers a one-click "save" — the two actions the reader needs.
  const person = fromMe ? null : contactFor(m.from?.email);
  const contactChip = fromMe
    ? ''
    : person
      ? `<button class="contact-tag" data-contact-email="${esc(person.email)}" title="点击修改分组">${esc(person.group)}</button>`
      : `<button class="mini-btn contact-save" data-contact-email="${esc(m.from?.email || '')}" title="存为联系人">+ 存为联系人</button>`;
  // Quoted history is folded by default: the newest reply is what the reader
  // opened, and a ten-message thread otherwise opens on a wall of old text.
  const split = m.html ? splitHtmlQuote(m.html) : splitTextQuote(m.text);
  const visible = split ? split.head : m.html || m.text;
  let body = m.bodyPending
    ? `<div class="email-text body-pending">${uiText('正在后台下载邮件正文…')}</div>`
    : m.html
      ? `<iframe class="email-frame" sandbox="allow-same-origin" title="${esc(t('邮件正文'))}" data-msg-frame="${esc(m.id)}" srcdoc="${esc(emailDocument(visible, { blockRemote }))}"></iframe>`
      : `<div class="email-text">${linkifyPlainText(visible)}</div>`;
  if (split) {
    pendingQuotes.set(m.id, { quoted: split.quoted, html: Boolean(m.html), blockRemote });
  }
  return `<article class="message-card ${expanded ? 'expanded' : ''}" data-message="${esc(m.id)}">
    <header class="message-head">
      <span class="avatar" style="${avatarStyle(m.from?.email || '')}">${esc(initials(m.from?.name, m.from?.email))}</span>
      <div class="who">
        <div class="name"><button class="sender-address-toggle" type="button" aria-expanded="false" title="显示发件人邮箱">${esc(senderName)}${fromMe ? '（我）' : ''}</button><span class="sender-address" hidden>${m.from?.email ? `&lt;${esc(m.from.email)}&gt;` : ''}</span></div>
        <div class="meta"><span>发给 ${esc(recipientSummary)}</span><button class="message-details-toggle" type="button" aria-expanded="false" aria-label="显示邮件详细信息" title="显示详细信息">${icon('chevron')}</button></div>
      </div>
      ${contactChip}
      ${expanded || !snippet ? '' : `<span class="snippet">${esc(snippet)}</span>`}
      ${m.attachments?.length ? `<span class="attach-badge">${icon('attach')}</span>` : ''}
      <span class="date" title="${esc(fmtFull(m.date))}">${esc(fmtDate(m.date))}</span>
    </header>
    <section class="message-details" hidden aria-label="邮件详细信息">${detailRows}</section>
    <div class="message-body">
      <div class="message-translation-control">
        <button class="mini-btn" data-msg-act="translate" data-id="${esc(m.id)}" data-translation-toggle="${esc(m.id)}">${icon('globe')}翻译</button>
      </div>
      <div class="message-original" data-original-for="${esc(m.id)}">${body}${split ? quoteToggleHtml(m.id) : ''}</div>
      <div class="translated-block" data-translation-for="${esc(m.id)}" hidden></div>
      ${m.attachments?.length ? `<div class="attachments">${m.attachments.map((a, i) => attachmentChip(a, m.id, i)).join('')}</div>` : ''}
      <div class="msg-ai-row">
        <button class="mini-btn" data-msg-act="speak" data-id="${esc(m.id)}">${icon('speaker')}朗读</button>
        <button class="mini-btn" data-msg-act="reply" data-id="${esc(m.id)}">${icon('reply')}回复</button>
      </div>
    </div>
  </article>`;
}

// Inline rendering is limited to types the browser can show without executing
// anything; SVG and HTML are deliberately excluded and always download.
const INLINE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/avif', 'image/bmp', 'application/pdf', 'text/plain'];

function canPreview(mime = '') {
  return INLINE_TYPES.includes(String(mime).toLowerCase());
}

function attachmentChip(a, messageId, index) {
  const label = esc(a.filename);
  const size = esc(fmtSize(a.size));
  // Under Tauri there is no HTTP file stream: the chip carries the message id
  // + index and the click handler fetches base64 through `get_attachment`.
  // The id itself already contains `::` separators (`account::mailbox::uid`),
  // so message id and index travel in two attributes instead of one joined
  // key — splitting on `::` would slice the id in half.
  const att = `data-att="${esc(messageId)}" data-att-index="${index}"`;
  if (canPreview(a.mime)) {
    const thumb =
      String(a.mime).startsWith('image/') && a.size < 8_000_000
        ? `<span class="att-glyph">${icon('attach')}</span>`
        : `<span class="att-glyph">${icon(String(a.mime) === 'application/pdf' ? 'doc' : 'attach')}</span>`;
    return `<button class="attachment previewable" ${att} data-name="${label}" data-size="${size}" data-mime="${esc(a.mime)}" title="点击预览">
      ${thumb}<span class="att-name">${label}</span><span class="size">${size}</span>
    </button>`;
  }
  return `<button class="attachment" ${att} data-name="${label}" data-size="${size}" data-mime="${esc(a.mime)}" title="${esc(t('{mime} · {size}（点击保存）', { mime: a.mime, size }))}">
    ${icon('attach')}<span class="att-name">${label}</span><span class="size">${size}</span><span class="att-dl">${icon('download')}</span>
  </button>`;
}

/* ---------------------------------------------------- attachment preview */

let lightboxUrl = '';

function closeLightbox() {
  const box = $('#lightbox');
  if (box.hidden) return;
  box.hidden = true;
  $('#lightbox-stage').innerHTML = '';
  if (lightboxUrl) {
    URL.revokeObjectURL(lightboxUrl);
    lightboxUrl = '';
  }
}

async function openAttachment(messageId, index, name, size, mime) {
  const box = $('#lightbox');
  const stage = $('#lightbox-stage');
  $('#lightbox-name').textContent = name || '附件';
  $('#lightbox-size').textContent = size || '';
  stage.innerHTML = '<div class="lightbox-loading">正在载入…</div>';
  box.hidden = false;

  // Download: native save dialog (Tauri) or a browser download (demo/browser).
  const download = $('#lightbox-download');
  download.onclick = () => saveAttachmentToDisk(messageId, index, name);
  download.removeAttribute('href');
  // The image lightbox hides this button; attachments need it back.
  download.style.display = '';

  try {
    const env = await api('/attachments', { query: { messageId, index } });
    const blob = blobFromEnvelope(env);
    if (lightboxUrl) URL.revokeObjectURL(lightboxUrl);
    lightboxUrl = URL.createObjectURL(blob);
    const previewMime = env.mime || mime || '';
    stage.innerHTML = String(previewMime).startsWith('image/')
      ? `<img src="${lightboxUrl}" alt="${esc(env.filename || name || '')}">`
      : `<iframe src="${lightboxUrl}" title="${esc(env.filename || name || '附件')}"></iframe>`;
  } catch (err) {
    stage.innerHTML = `<div class="lightbox-loading">${esc(err.message)}<br><br>
      <button class="mini-btn" id="lightbox-fallback-save">直接保存</button></div>`;
    const fallback = $('#lightbox-fallback-save');
    if (fallback) fallback.onclick = () => saveAttachmentToDisk(messageId, index, name);
  }
}

/* -------------------------------------------------------- image lightbox */

/**
 * Full-screen zoomable preview for any displayed mail image (remote images
 * that were allowed, `data:` inline art…). Reuses the attachment lightbox
 * shell — the bar shows the pixel size instead of a filename, the stage gets
 * a zoomable copy of the image. Wheel zooms around nothing fancy (centre),
 * pointer-drag pans, double-click resets, ESC / mask click close for free
 * through the shell's own handlers.
 */
function openImageLightbox(src) {
  if (!src) return;
  const box = $('#lightbox');
  const stage = $('#lightbox-stage');
  const download = $('#lightbox-download');
  $('#lightbox-name').textContent = '图片预览';
  $('#lightbox-size').textContent = '';
  download.style.display = 'none';
  download.onclick = null;
  stage.innerHTML = `<img class="lightbox-zoomable" src="${esc(src)}" alt="">`;
  box.hidden = false;

  const img = stage.querySelector('img');
  let scale = 1;
  let tx = 0;
  let ty = 0;
  const apply = () => {
    img.style.transform = `translate(${tx}px, ${ty}px) scale(${scale})`;
  };
  img.onload = () => {
    $('#lightbox-size').textContent = `${img.naturalWidth}×${img.naturalHeight}`;
  };
  stage.onwheel = (event) => {
    event.preventDefault();
    const factor = event.deltaY < 0 ? 1.15 : 1 / 1.15;
    scale = Math.min(8, Math.max(0.2, scale * factor));
    apply();
  };
  let dragging = false;
  let startX = 0;
  let startY = 0;
  let baseX = 0;
  let baseY = 0;
  img.onpointerdown = (event) => {
    dragging = true;
    startX = event.clientX;
    startY = event.clientY;
    baseX = tx;
    baseY = ty;
    img.setPointerCapture(event.pointerId);
  };
  img.onpointermove = (event) => {
    if (!dragging) return;
    tx = baseX + event.clientX - startX;
    ty = baseY + event.clientY - startY;
    apply();
  };
  img.onpointerup = () => {
    dragging = false;
  };
  img.ondblclick = () => {
    scale = 1;
    tx = 0;
    ty = 0;
    apply();
  };
}

/**
 * Save (or, in demo mode, download) a single attachment. Under Tauri this pops
 * the native save dialog and writes the file on the Rust side; otherwise it
 * falls back to a browser download of the base64 envelope.
 */
async function saveAttachmentToDisk(messageId, index, name) {
  if (isTauri) {
    try {
      const out = await api('/mail/attachment/save', { query: { messageId, index } });
      if (out?.saved) toast('已保存');
      return;
    } catch (err) {
      toast(t('保存失败：{value}', { value: err.message }), 'error', 5000);
      return;
    }
  }
  // Demo / plain browser: fetch base64 and download.
  try {
    const env = await api('/attachments', { query: { messageId, index } });
    triggerDownload(blobFromEnvelope(env), env.filename || name || 'attachment');
  } catch (err) {
    toast(t('保存失败：{value}', { value: err.message }), 'error', 5000);
  }
}

/** Open an attachment with the system default program (Tauri), else save. */
async function openAttachmentExternal(messageId, index, name, size, mime) {
  if (isTauri) {
    try {
      await api('/mail/attachment/open', { query: { messageId, index } });
    } catch (err) {
      toast(t('打开失败：{value}', { value: err.message }), 'error', 5000);
    }
    return;
  }
  // Browser/demo: just save it.
  saveAttachmentToDisk(messageId, index, name);
}

/* -------------------------------------------------- compose attachments */

const MAX_UPLOAD = 50 * 1024 * 1024;

function addComposeFiles(fileList) {
  if (!state.compose) return;
  if (!state.compose.files) state.compose.files = [];
  const incoming = [...(fileList || [])];
  if (!incoming.length) return;

  let total = state.compose.files.reduce((sum, f) => sum + f.size, 0);
  for (const file of incoming) {
    if (state.compose.files.some((f) => f.name === file.name && f.size === file.size)) continue;
    if (total + file.size > MAX_UPLOAD) {
      toast('附件总大小超过 50 MB，剩下的没有添加', 'error', 5000);
      break;
    }
    total += file.size;
    state.compose.files.push(file);
  }
  renderComposeFiles();
}

async function addDroppedComposeFiles(fileList) {
  const files = [...(fileList || [])];
  if (files.length > 1) {
    try {
      const archive = await zipFiles(files);
      addComposeFiles([archive]);
      toast(t('已将 {value} 个文件打包为 ZIP 附件', { value: files.length }));
    } catch (error) {
      toast(t('打包附件失败：{value}', { value: error.message }), 'error', 5000);
    }
    return;
  }
  if (files.length === 1 && files[0].type.startsWith('image/')) insertImageFile(files[0]);
  else addComposeFiles(files);
}

function renderComposeFiles() {
  const box = $('#compose-files');
  const files = state.compose?.files || [];
  box.hidden = files.length === 0;
  box.innerHTML = files
    .map(
      (file, index) => `<span class="compose-file">
        ${icon('attach')}
        <span class="att-name">${esc(file.name)}</span>
        <span class="size">${esc(fmtSize(file.size))}</span>
        <button class="icon-btn sm" data-drop-att="${index}" title="移除"><svg><use href="#i-close"/></svg></button>
      </span>`,
    )
    .join('');
}

const readAsBase64 = (file) =>
  new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result || '').split(',')[1] || '');
    reader.onerror = () => reject(new Error(`读取「${file.name}」失败`));
    reader.readAsDataURL(file);
  });

/* ---------------------------------------------------------------- AI panel */

function openAiPanel(tab = 'summary') {
  $('#ai-panel').hidden = false;
  $('#btn-ai-panel').classList.add('on');
  state.aiTab = tab;
  $$('.ai-tab').forEach((b) => b.classList.toggle('active', b.dataset.tab === tab));
  if (tab === 'summary') loadSummary();
  else if (tab === 'tasks') loadTasks();
  else renderDraftTab();
}

function closeAiPanel() {
  $('#ai-panel').hidden = true;
  $('#btn-ai-panel').classList.remove('on');
}

const loadingBlock = () =>
  `<div class="ai-loading"><div class="line"></div><div class="line"></div><div class="line"></div><div class="line"></div></div>`;

function aiUnavailable(reason) {
  return `<div class="ai-empty">${icon('spark')}
    <p>${esc(t(reason))}</p>
    <button class="btn-secondary" data-open-settings="models" style="margin:8px auto 0">${t('配置模型')}</button>
  </div>`;
}

async function loadSummary({ refresh = false, quiet = false } = {}) {
  if (!state.thread) return;
  if (!isAiConfigured() && !state.demo) {
    $('#ai-panel-body').innerHTML = aiUnavailable('还没有配置模型。填入自己的 OpenAI / Claude / Gemini Key，或接本地 Ollama。');
    return;
  }
  if (!quiet) $('#ai-panel-body').innerHTML = loadingBlock();
  try {
    const data = await api('/ai/summary', {
      method: 'POST',
      body: { accountId: state.thread.accountId || currentAccount()?.id, threadId: state.thread.id, refresh },
    });
    state.ai.summary = data;
    if (state.aiTab === 'summary') renderSummary(data);
  } catch (err) {
    $('#ai-panel-body').innerHTML = `<div class="ai-empty">${icon('alert')}<p>${esc(t(err.message))}</p>
      <button class="btn-secondary" data-ai-retry="summary" style="margin:8px auto 0">${t('重试')}</button></div>`;
  }
}

function renderSummary(s) {
  const deadlines = (s.deadlines || []).filter((d) => d.what);
  $('#ai-panel-body').innerHTML = `
    <div class="ai-card">
      <h4>${t('核心结论')}</h4>
      <p class="ai-tldr model-output">${esc(s.tldr)}</p>
      ${s.nextActionForUser ? `<div class="deadline" style="margin-top:10px;border-bottom:0;padding-bottom:0">
        <span class="when">${t('下一步')}</span><span class="what model-output">${esc(s.nextActionForUser)}</span></div>` : ''}
      <div class="ai-meta">
        <span>${icon('spark')} ${t('{value} 封邮件', { value: s.messageCount })}</span>
        <span>· ${esc(relativeTime(s.generatedAt))}</span>
        ${s.topics?.length ? `<span class="model-output">· ${s.topics.map((topic) => esc(topic)).join(' / ')}</span>` : ''}
      </div>
    </div>
    ${s.conclusions?.length ? `<div class="ai-card"><h4>${t('已达成的结论')}</h4><ul class="ai-list">${s.conclusions.map((c) => `<li class="model-output">${esc(c)}</li>`).join('')}</ul></div>` : ''}
    ${s.openQuestions?.length ? `<div class="ai-card"><h4>${t('未决问题')}</h4><ul class="ai-list">${s.openQuestions.map((c) => `<li class="model-output">${esc(c)}</li>`).join('')}</ul></div>` : ''}
    ${deadlines.length ? `<div class="ai-card"><h4>${t('截止时间')}</h4>${deadlines
      .map(
        (d) => `<div class="deadline"><span class="when ${d.due ? 'model-output' : ''}">${esc(d.due || t('未定'))}</span><span class="what model-output">${esc(d.what)}</span>${d.owner ? `<span class="owner model-output">${esc(d.owner)}</span>` : ''}</div>`,
      )
      .join('')}</div>` : ''}
    <div class="ai-actions">
      <button class="btn-primary" data-ai-action="tasks">${icon('tasks')}${t('转成待办')}</button>
      <button class="btn-secondary" data-ai-action="copy-summary">${icon('draft')}${t('复制摘要')}</button>
      <button class="btn-secondary" data-ai-action="refresh-summary">${icon('refresh')}${t('重新生成')}</button>
    </div>
    <div class="ai-meta"><span class="spark">${icon('spark')} ${t('由你配置的模型生成')}${state.demo ? `（${t('演示数据')}）` : ''}</span></div>`;
}

async function loadTasks({ refresh = false } = {}) {
  if (!state.thread) return;
  if (!isAiConfigured() && !state.demo) {
    $('#ai-panel-body').innerHTML = aiUnavailable('待办提取需要模型。');
    return;
  }
  $('#ai-panel-body').innerHTML = loadingBlock();
  try {
    const data = await api('/ai/tasks', {
      method: 'POST',
      body: { accountId: state.thread.accountId || currentAccount()?.id, threadId: state.thread.id, refresh },
    });
    state.ai.tasks = data;
    renderTasks(data);
  } catch (err) {
    $('#ai-panel-body').innerHTML = `<div class="ai-empty">${icon('alert')}<p>${esc(t(err.message))}</p></div>`;
  }
}

function renderTasks(data) {
  const tasks = data.tasks || [];
  if (!tasks.length) {
    $('#ai-panel-body').innerHTML = `<div class="ai-empty">${icon('check')}<p>${t('这个线程里没有待办事项。')}</p></div>`;
    return;
  }
  $('#ai-panel-body').innerHTML = `
    <div class="ai-card">
      <h4>${t('{value} 个待办', { value: tasks.length })}</h4>
      ${tasks
        .map(
          (task, i) => `<div class="task-item" data-task-index="${i}">
        <span class="box">${icon('check')}</span>
        <div style="flex:1;min-width:0">
          <div class="title model-output">${esc(task.title)}</div>
          ${task.detail ? `<div class="detail model-output">${esc(task.detail)}</div>` : ''}
          <div class="chips">
            ${task.priority && task.priority !== 'normal' ? `<span class="prio ${esc(task.priority)}">${t(task.priority === 'high' ? '高优先级' : '低优先级')}</span>` : ''}
            ${task.due ? `<span class="due-chip model-output">${esc(task.due)}</span>` : ''}
            ${task.owner ? (task.owner === 'me'
              ? `<span class="prio">${t('我')}</span>`
              : `<span class="prio model-output">${esc(task.owner)}</span>`) : ''}
            ${task.source ? `<span class="prio model-output">${esc(task.source)}</span>` : ''}
          </div>
        </div>
      </div>`,
        )
        .join('')}
    </div>
    <div class="ai-actions">
      <button class="btn-primary" data-ai-action="export-tasks">${icon('calendar')}${t('导出为 .ics / Markdown')}</button>
      <button class="btn-secondary" data-ai-action="refresh-tasks">${icon('refresh')}${t('重新提取')}</button>
    </div>
    <div class="ai-meta"><span>${t('勾选仅影响本地显示；导出后可导入 Things / Todoist / 日历。')}</span></div>`;
}

function renderDraftTab() {
  const cfg = state.settings?.ai;
  if (!isAiConfigured() && !state.demo) {
    $('#ai-panel-body').innerHTML = aiUnavailable('生成草稿需要模型。');
    return;
  }
  const draft = state.ai.draft;
  $('#ai-panel-body').innerHTML = `
    <div class="ai-card">
      <h4>${t('你想表达什么')}</h4>
      <textarea class="draft-intent" id="draft-intent" placeholder="${t('例如：同意 9 月 18 日发布，但要求把导入上限写进发布说明；DPA 的事等 Tom 回复。')}"></textarea>
      <div class="row-flex" style="margin-top:10px;gap:8px">
        <select id="draft-tone" class="select" style="flex:1;padding:8px 10px;border:1px solid var(--border);border-radius:8px;background:var(--surface)">
          <option value="professional">${t('专业')}</option>
          <option value="friendly">${t('友好')}</option>
          <option value="concise">${t('极简')}</option>
          <option value="firm">${t('明确坚定')}</option>
          <option value="apologetic">${t('致歉')}</option>
        </select>
        <select id="draft-lang" style="flex:1;padding:8px 10px;border:1px solid var(--border);border-radius:8px;background:var(--surface)">
          <option value="">${t('跟随原线程')}</option>
          <option value="English">English</option>
          <option value="简体中文">${t('简体中文')}</option>
          <option value="日本語">日本語</option>
        </select>
      </div>
      <button class="btn-primary" data-ai-action="gen-draft" style="margin-top:10px;width:100%;justify-content:center">${icon('spark')}${t('生成回复草稿')}</button>
    </div>
    ${
      draft
        ? `<div class="ai-card">
            <h4>${t('草稿预览')}</h4>
            <div style="font-size:12.5px;color:var(--muted);margin-bottom:6px">${t('邮件主题')}：<span class="model-output">${esc(draft.subject)}</span></div>
            <div class="draft-out model-output">${esc(draft.body)}</div>
            ${draft.notes ? `<div class="draft-notes model-output">${icon('alert')} ${esc(draft.notes)}</div>` : ''}
            <div class="ai-actions" style="margin-top:12px">
              <button class="btn-primary" data-ai-action="use-draft">${icon('reply')}${t('用它回复')}</button>
              <button class="btn-secondary" data-ai-action="copy-draft">${icon('draft')}${t('复制')}</button>
            </div>
          </div>`
        : ''
    }
    <div class="ai-meta"><span>${t('草稿只看这一个线程的正文；不会读取你其它邮件。')}</span></div>`;
}

/* ------------------------------------------------------------- thread actions */

/** Mark one message, or a batch (every unread child of a thread, a whole
 *  selection), read/unread in a single backend call.
 *
 *  The local model is updated first so the row repaints instantly, then the
 *  sidebar census is re-run. The backend also emits `mail:event`, which is what
 *  makes a second window converge — but the click must not have to wait for it.
 */
async function markSeen(messageIds, seen, { quiet = false } = {}) {
  const ids = [...new Set((Array.isArray(messageIds) ? messageIds : [messageIds]).filter(Boolean))];
  if (!ids.length) return 0;
  const touched = new Set(ids);

  // Apply the user's intent to both cached views before starting the command.
  // The backend persists this locally first and confirms with the provider in
  // the background, so a slow network never holds the visual state hostage.
  if (state.thread) {
    for (const message of state.thread.messages) {
      if (touched.has(message.id)) message.flags.seen = seen;
    }
    state.thread.unread = state.thread.messages.some((message) => !message.flags.seen);
  }
  for (const row of state.threads) {
    const rowIds = row.messageIds?.length ? row.messageIds : [row.lastMessageId];
    const affected = ids.filter((id) => rowIds.includes(id));
    if (!affected.length) continue;
    const unreadIds = new Set(row.unreadMessageIds || []);
    if (seen) affected.forEach((id) => unreadIds.delete(id));
    else affected.forEach((id) => unreadIds.add(id));
    row.unreadMessageIds = [...unreadIds];
    row.unreadCount = row.unreadMessageIds.length;
    row.unread = row.unreadCount > 0;
  }
  if (state.unreadOnly && seen) {
    const before = state.threads.length;
    const remaining = state.threads.filter((row) => row.unread);
    for (const row of state.threads) {
      if (!row.unread) state.selected.delete(row.id);
    }
    state.threads = remaining;
    state.total = Math.max(0, state.total - (before - remaining.length));
  }
  renderList();

  try {
    await api('/mail/flags', { method: 'POST', body: { ids, seen } });
    refreshUnreadCountsSoon(0);
    if (state.unreadOnly && !seen) await loadThreads({ silent: true });
    return ids.length;
  } catch (err) {
    if (!quiet) toast(err.message, 'error');
    // A local write failure is rare; reload the authoritative local snapshot
    // instead of leaving an optimistic state that was never committed.
    await loadThreads({ silent: true });
    if (state.activeId) openThread(state.activeId, { silent: true });
    return 0;
  }
}

async function toggleStar(threadId) {
  const row = state.threads.find((t) => t.id === threadId);
  if (!row) return;
  const next = !row.starred;
  row.starred = next;
  renderList();
  const thread = state.thread?.id === threadId ? state.thread : null;
  const target = thread?.messages[thread.messages.length - 1];
  if (!target) return;
  try {
    await api('/mail/flags', { method: 'POST', body: { id: target.id, flagged: next } });
  } catch (err) {
    toast(err.message, 'error');
  }
}

/** Toast wording per destination. */
const MOVE_LABELS = {
  trash: '已移到回收站',
  archive: '已归档',
  inbox: '已移回收件箱',
  spam: '已标为垃圾',
};

/** Every store id a thread touches: the open detail when it is loaded (that
 *  list is the most complete), otherwise the summary's `messageIds`. */
function threadMessageIds(threadId) {
  const open = state.thread?.id === threadId ? state.thread : null;
  if (open?.messages?.length) return open.messages.map((m) => m.id);
  const row = state.threads.find((t) => t.id === threadId);
  if (row?.messageIds?.length) return row.messageIds;
  return row?.lastMessageId ? [row.lastMessageId] : [];
}

/**
 * The one place a folder change reaches the UI.
 *
 * Everything the user can do to a folder — 删除, 归档, 标为垃圾, 恢复, 移动,
 * 彻底删除, single row / whole thread / bulk selection — goes through here, so
 * the behaviour is identical everywhere:
 *
 *   1. the rows leave the list *now* (no waiting for IMAP);
 *   2. the reader moves to the neighbour of the row that vanished, so the third
 *      pane keeps showing mail instead of a hole;
 *   3. the backend commits the new folder locally and queues the cloud write,
 *      which is why switching to 垃圾邮件 / 归档 right away already shows them;
 *   4. a hard failure puts the rows back and says why.
 *
 * `pendingIds` is the re-entry lock: rows are removed synchronously, but a
 * double click can still be dispatched before the browser repaints.
 */
async function runOptimisticMove({
  threadIds = [],
  messageIds = [],
  target = '',
  call,
  toastText = '',
  rollback = true,
}) {
  const ids = [...new Set(threadIds)];
  if (!ids.length || ids.some((id) => state.pendingIds.has(id))) return false;
  ids.forEach((id) => state.pendingIds.add(id));

  // Filing mail into the view it is already in (归档 inside 归档) must not take
  // the row off screen — nothing about it changed.
  const sameView = !state.unreadOnly && !state.query && Boolean(target) && state.folder === target;

  const snapshot = {
    threads: state.threads,
    selected: new Set(state.selected),
    total: state.total,
    seq: state.listSeq,
  };
  const gone = new Set(ids);
  const anchor = state.activeId && gone.has(state.activeId)
    ? state.threads.findIndex((t) => t.id === state.activeId)
    : -1;

  if (!sameView) {
    state.threads = state.threads.filter((t) => !gone.has(t.id));
    ids.forEach((id) => state.selected.delete(id));
    state.total = Math.max(0, state.total - (snapshot.threads.length - state.threads.length));
  }

  if (anchor >= 0) {
    // Land on whatever slid into the removed row's place, else the one above.
    const next = state.threads[Math.min(anchor, state.threads.length - 1)];
    if (next) {
      openThread(next.id, { silent: true });
    } else {
      state.activeId = null;
      state.thread = null;
      closeReaderPane();
    }
  }

  renderList();
  refreshUnreadCountsSoon();

  try {
    await call();
    if (toastText) toast(toastText);
    return true;
  } catch (err) {
    // Only undo if the list has not been repainted from the backend since: a
    // reload that already reflects reality must not be overwritten by our
    // stale snapshot.
    if (rollback && state.listSeq === snapshot.seq) {
      state.threads = snapshot.threads;
      state.selected = snapshot.selected;
      state.total = snapshot.total;
      renderList();
    }
    toast(err.message, 'error');
    return false;
  } finally {
    ids.forEach((id) => state.pendingIds.delete(id));
  }
}

/** Re-file one thread (its message row, or every child when the reader is open). */
async function moveThread(threadId, folder, { message } = {}) {
  const messageIds = threadMessageIds(threadId);
  if (!messageIds.length) return false;
  return runOptimisticMove({
    threadIds: [threadId],
    messageIds,
    target: folder,
    toastText: message || MOVE_LABELS[folder] || '已移动',
    call: () => api('/mail/move', { method: 'POST', body: { ids: messageIds, folder } }),
  });
}

/** The folder role a thread currently sits in, from whichever list is loaded. */
function threadFolderRole(threadId) {
  if (state.thread?.id === threadId) {
    return String(state.thread.messages.at(-1)?.folderRole || '').toLowerCase();
  }
  return String(state.threads.find((t) => t.id === threadId)?.folderRole || '').toLowerCase();
}

/** 彻底删除: gone from the local store and from the server.
 *
 *  Only mail that is already in 回收站 can be purged. That guard is what keeps
 *  Shift+Delete (or a stale context menu) from skipping the trash entirely. */
async function purgeThreads(threadIds, { confirmed = false } = {}) {
  const eligible = threadIds.filter((id) => {
    const open = state.thread?.id === id ? state.thread : null;
    const row = state.threads.find((thread) => thread.id === id);
    const ids = open?.messages?.length ? open.messages.map((message) => message.id) : row?.messageIds || [];
    const trashIds = open?.messages?.length
      ? open.messages.filter((message) => String(message.folderRole || '').toLowerCase() === 'trash').map((message) => message.id)
      : row?.trashMessageIds || [];
    return ids.length > 0 && trashIds.length === ids.length;
  });
  if (!eligible.length) {
    toast('会话中包含不在回收站的邮件；请先将整封会话移入回收站', 'error');
    return false;
  }
  if (eligible.length !== threadIds.length) toast('已跳过包含非回收站邮件的会话', 'error');
  if (!confirmed) {
    const ok = await askConfirm(`彻底删除 ${eligible.length} 个会话？此操作不可恢复。`, { title: '彻底删除' });
    if (!ok) return false;
  }
  const messageIds = eligible.flatMap((id) => threadMessageIds(id));
  if (!messageIds.length) return false;
  return runOptimisticMove({
    threadIds: eligible,
    messageIds,
    target: 'purged',
    toastText: messageIds.length > 1 ? `已彻底删除 ${messageIds.length} 封邮件` : '已彻底删除',
    call: () => api('/mail/delete', { method: 'POST', body: { ids: messageIds, permanent: true } }),
  });
}

/* -------------------------------------------------- 移动到… folder picker */

/** Folders every account has, always offered by 「移动到…」 whatever LIST said.
 *  重要 is absent on purpose: it is a flag, not a folder, and 标为重要 has its
 *  own row in the context menu. */
const MOVE_FIXED = [
  { folder: 'inbox', label: '收件箱', icon: 'inbox' },
  { folder: 'archive', label: '归档', icon: 'archive' },
  { folder: 'spam', label: '垃圾邮件', icon: 'spam' },
  { folder: 'trash', label: '已删除', icon: 'trash' },
];

/** Which account a thread belongs to, from whichever list is loaded. */
function threadAccountId(threadId) {
  if (state.thread?.id === threadId && state.thread.accountId) return state.thread.accountId;
  return state.threads.find((t) => t.id === threadId)?.accountId || state.accountId || '';
}

/** Display name of a destination: the fixed label, else the folder's own. */
function moveLabel(folder, accountId = '') {
  const fixed = MOVE_FIXED.find((f) => f.folder === folder);
  if (fixed) return fixed.label;
  return (state.serverFolders[accountId] || []).find((f) => f.name === folder)?.name || folder;
}

/** Where the picker opens: below a button, or at a right-click point. */
function anchorPoint(anchor) {
  if (!anchor) return { x: 0, y: 0 };
  if (typeof anchor.x === 'number') return { x: anchor.x, y: anchor.y };
  const rect = anchor.getBoundingClientRect();
  return { x: rect.left, y: rect.bottom + 4 };
}

function closeMovePop() {
  const pop = $('#move-pop');
  if (pop) pop.hidden = true;
  state.moveIds = [];
}

/**
 * Open 「移动到…」 for these threads.
 *
 * `anchor` is the button that was clicked, or an `{x, y}` point (the context
 * menu hands over its own click position, so the picker opens where the menu
 * was instead of in the corner).
 */
function openMovePop(anchor, threadIds) {
  const ids = [...new Set(threadIds)].filter(Boolean);
  if (!ids.length) return;
  state.moveIds = ids;
  state.movePoint = anchorPoint(anchor);
  renderMovePop();
  // A mailbox whose folder list the account tree has not needed yet is fetched
  // on demand; the pop repaints when it lands, so 自建文件夹 appears without a
  // second right-click.
  for (const accountId of new Set(ids.map(threadAccountId))) {
    if (!accountId || state.serverFolders[accountId]) continue;
    fetchServerFolders(accountId).then(() => {
      if (!$('#move-pop')?.hidden) renderMovePop();
    });
  }
}

function renderMovePop() {
  const pop = $('#move-pop');
  const ids = state.moveIds;
  if (!pop || !ids.length) return;

  // Group by account. A custom folder belongs to one mailbox only, so a
  // selection that spans accounts has to be offered each mailbox's own folders
  // — handing account A's folder name to account B's message would be a write
  // the server rejects.
  const groups = [];
  for (const id of ids) {
    const accountId = threadAccountId(id);
    let group = groups.find((g) => g.accountId === accountId);
    if (!group) groups.push((group = { accountId, ids: [] }));
    group.ids.push(id);
  }
  const multiAccount = groups.length > 1;

  const summary = (accountId) => {
    if (!accountId) return '统一收件箱';
    const acc = state.accounts.find((a) => a.id === accountId);
    return acc?.displayName || acc?.email || accountId;
  };

  pop.innerHTML = groups
    .map((group) => {
      // Where these threads sit right now: offering a folder every one of them
      // is already in would be a row that cannot do anything.
      const here = new Set(group.ids.map((id) => threadFolderRole(id)));
      const custom = (state.serverFolders[group.accountId] || [])
        .filter((f) => f.role === 'custom')
        .map((f) => f.name)
        .filter((name, at, all) => Boolean(name) && all.indexOf(name) === at)
        .filter((name) => !here.has(name.toLowerCase()));

      const row = (folder, label, iconName) =>
        `<button data-move-to="${esc(folder)}" data-move-scope="${esc(group.accountId)}">${icon(iconName)}<span>${esc(label)}</span></button>`;

      const fixed = MOVE_FIXED.filter((f) => !here.has(f.folder))
        .map((f) => row(f.folder, f.label, f.icon))
        .join('');
      const extras = custom.map((name) => row(name, name, 'doc')).join('');
      if (!fixed && !extras) {
        return `<div class="move-empty">${
          multiAccount ? `${esc(summary(group.accountId))}：` : ''
        }没有其他可移动的文件夹</div>`;
      }
      return [
        multiAccount ? `<div class="move-cap">${esc(summary(group.accountId))}</div>` : '',
        fixed,
        extras ? `<div class="move-cap">自建文件夹</div>${extras}` : '',
      ].join('');
    })
    .join('');

  pop.hidden = false;
  const width = pop.offsetWidth || 200;
  const height = pop.offsetHeight || 220;
  pop.style.left = `${Math.max(8, Math.min(state.movePoint.x, window.innerWidth - width - 8))}px`;
  pop.style.top = `${Math.max(8, Math.min(state.movePoint.y, window.innerHeight - height - 8))}px`;
}

/** 移动到文件夹: the rows leave this view now, the new folder is committed to
 *  the local store, and the cloud write is queued — see `move_queue`. */
async function runMoveTo(threadIds, folder, accountId = '') {
  const ids = accountId
    ? threadIds.filter((id) => threadAccountId(id) === accountId)
    : threadIds;
  const messageIds = [...new Set(ids.flatMap((id) => threadMessageIds(id)))];
  if (!messageIds.length) return false;
  const name = moveLabel(folder, accountId);
  return runOptimisticMove({
    threadIds: ids,
    messageIds,
    target: folder,
    toastText: ids.length > 1 ? `已移动 ${ids.length} 个会话到「${name}」` : `已移动到「${name}」`,
    call: () => api('/mail/move', { method: 'POST', body: { ids: messageIds, folder } }),
  });
}

async function exportEml() {
  const last = state.thread?.messages.at(-1);
  if (!last) return;
  if (isTauri) {
    try {
      const out = await api('/mail/raw/save', { query: { messageId: last.id } });
      if (out?.saved) toast('已导出 .eml 文件');
      return;
    } catch (err) {
      toast(t('导出失败：{value}', { value: err.message }), 'error', 6000);
      return;
    }
  }
  // Demo / browser: fetch base64 and download.
  try {
    const env = await api('/mail/raw', { query: { messageId: last.id } });
    triggerDownload(blobFromEnvelope(env), env.filename || 'mail.eml');
  } catch (err) {
    toast(t('导出失败：{value}', { value: err.message }), 'error', 6000);
  }
}

async function translateText(text, target, provider) {
  return api('/translate', { method: 'POST', body: { text, target, provider } });
}

function linkifyPlainText(text) {
  return String(text).split(/(https?:\/\/[^\s<>"']+)/gi).map((part) => {
    if (!/^https?:\/\//i.test(part)) return esc(part);
    const trailing = part.match(/[),.!?;:]+$/)?.[0] || '';
    const url = trailing ? part.slice(0, -trailing.length) : part;
    return `<a href="${esc(url)}" target="_blank" rel="noopener noreferrer">${esc(url)}</a>${esc(trailing)}`;
  }).join('');
}

function collectEmailTextNodes(doc) {
  const nodes = [];
  const walker = doc.createTreeWalker(doc.body, NodeFilter.SHOW_TEXT);
  const skippedParent = /^(SCRIPT|STYLE|NOSCRIPT|SVG|HEAD|TITLE)$/;
  const numericOnly = /^[\d\s.,%+()-]+$/;
  const emailOnly = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;
  let node;
  while ((node = walker.nextNode())) {
    const parent = node.parentElement;
    const original = node.nodeValue || '';
    const text = original.trim();
    if (!parent || !text || skippedParent.test(parent.tagName) || parent.closest('[hidden],[aria-hidden="true"]')) continue;
    if (numericOnly.test(text) || emailOnly.test(text)) continue;
    const style = doc.defaultView.getComputedStyle(parent);
    if (style.display === 'none' || style.visibility === 'hidden') continue;
    const leading = original.match(/^\s*/)?.[0] || '';
    const trailing = original.match(/\s*$/)?.[0] || '';
    node._origText = original;
    nodes.push({ node, original: text, leading, trailing });
  }
  return nodes;
}

function setEmailTranslationMode(frame, translated) {
  const nodes = frame._translationNodes || [];
  for (const item of nodes) {
    if (!item.node.isConnected) continue;
    item.node.nodeValue = `${item.leading}${translated ? item.translated : item.original}${item.trailing}`;
  }
  frame._translationMode = translated ? 'translated' : 'original';
  fitEmailFrame(frame);
}

async function translateHtmlMessage(frame, block, target, provider) {
  if (!frame._translationNodes) {
    const doc = frame.contentDocument;
    if (!doc?.body) throw new Error('邮件正文尚未加载完成，请稍后重试');
    const nodes = collectEmailTextNodes(doc);
    if (!nodes.length) throw new Error('邮件中没有可翻译的文本');
    block.hidden = false;
    block.innerHTML = `<div class="label">${icon('globe')}正在批量翻译邮件…</div>`;
    const result = await api('/translate', {
      method: 'POST',
      body: { texts: nodes.map((item) => item.original), target, provider },
    });
    if (!Array.isArray(result.texts) || result.texts.length !== nodes.length) {
      throw new Error('翻译服务返回的文本数量与邮件内容不一致');
    }
    nodes.forEach((item, index) => {
      item.translated = String(result.texts[index] ?? item.original);
      item.node._transText = item.translated;
    });
    frame._translationNodes = nodes;
    frame._translationProvider = result.fallbackFrom
      ? t('{value} · 首选服务不可用，已自动回退', { value: result.providerLabel || t('翻译') })
      : result.providerLabel || '翻译';
    frame._translationMode = 'original';
  }

  const showTranslation = frame._translationMode !== 'translated';
  setEmailTranslationMode(frame, showTranslation);
  block.hidden = false;
  block.innerHTML = `<div class="label">${icon('globe')}<span>${esc(frame._translationProvider)}</span> · <span>${t(showTranslation ? '已翻译' : '原文')}</span></div>`;
  return showTranslation ? '显示原文' : '显示译文';
}

async function translateMessage(messageId) {
  const block = $(`[data-translation-for="${CSS.escape(messageId)}"]`);
  const original = $(`[data-original-for="${CSS.escape(messageId)}"]`);
  const toggle = $(`[data-translation-toggle="${CSS.escape(messageId)}"]`);
  if (!block || !original || !toggle || toggle.disabled) return false;
  const toolbar = state.thread?.messages.at(-1)?.id === messageId ? $('#btn-translate') : null;
  const setLabel = (label) => {
    const html = `${icon('globe')}${label}`;
    toggle.innerHTML = html;
    if (toolbar && toggle.isConnected) toolbar.innerHTML = html;
  };
  const frame = $(`[data-msg-frame="${CSS.escape(messageId)}"]`);
  const target = state.settings?.translation?.targetLang || 'zh-CN';
  const provider = state.settings?.translation?.provider || 'edge-free';
  if (frame) {
    toggle.disabled = true;
    if (!frame._translationNodes) setLabel('翻译中…');
    try {
      setLabel(await translateHtmlMessage(frame, block, target, provider));
      return true;
    } catch (err) {
      block.hidden = false;
      block.innerHTML = `<div class="label">${icon('alert')}${esc(err.message)}</div>`;
      setLabel('翻译');
      return false;
    } finally {
      toggle.disabled = false;
    }
  }
  if (block.dataset.translated === 'true') {
    block.hidden = !block.hidden;
    original.hidden = !block.hidden;
    setLabel(block.hidden ? '显示译文' : '显示原文');
    return true;
  }
  const message = state.thread?.messages.find((m) => m.id === messageId);
  if (!message) return false;
  block.hidden = false;
  toggle.disabled = true;
  setLabel('翻译中…');
  block.innerHTML = `<div class="label">${icon('globe')}正在翻译…</div>`;
  try {
    const data = await translateText(
      message.text,
      target,
      provider,
    );
    const fallback = data.fallbackFrom
      ? ` · 首选 ${esc(translatorLabel(data.fallbackFrom))} 不可用，已自动切换`
      : '';
    const translatedHtml = linkifyPlainText(data.text);
    block.innerHTML = `<div class="label">${icon('globe')}${esc(data.providerLabel || '翻译')}${
      data.detected ? ` · 检测到 ${esc(data.detected)}` : ''
    }${fallback}${data.demo ? ' · 演示' : ''}</div><div class="body">${translatedHtml}</div>`;
    block.dataset.translated = 'true';
    original.hidden = true;
    setLabel('显示原文');
    return true;
  } catch (err) {
    block.innerHTML = `<div class="label">${icon('alert')}${esc(err.message)}</div>`;
    setLabel('翻译');
    return false;
  } finally {
    toggle.disabled = false;
  }
}

async function autoTranslateOnOpen(messageId, threadId, request) {
  const frame = $(`[data-msg-frame="${CSS.escape(messageId)}"]`);
  if (frame && !frame.contentDocument?.body) {
    await new Promise((resolve) => {
      let settled = false;
      const finish = () => {
        if (settled) return;
        settled = true;
        resolve();
      };
      frame.addEventListener('load', finish, { once: true });
      setTimeout(finish, 3000);
    });
  }
  if (request !== threadRequest || state.activeId !== threadId) return;
  await translateMessage(messageId);
}

/* -------------------------------------------------------------------- voice */

let voice = {
  speaking: false,
  recognition: null,
  target: null,
  utterance: null,
  speechKey: null,
  speechButton: null,
  speechToken: 0,
};
let voicesCache = [];

function initVoice() {
  const load = () => {
    voicesCache = window.speechSynthesis ? window.speechSynthesis.getVoices() : [];
  };
  load();
  if (window.speechSynthesis) window.speechSynthesis.onvoiceschanged = load;
}

function pickVoice(lang) {
  if (!voicesCache.length) return null;
  const exact = voicesCache.find((v) => v.lang.toLowerCase() === lang.toLowerCase());
  if (exact) return exact;
  const base = lang.split('-')[0].toLowerCase();
  return voicesCache.find((v) => v.lang.toLowerCase().startsWith(base)) || null;
}

function speak(text, lang, key = 'default', button = null) {
  if (!window.speechSynthesis) {
    toast('当前浏览器不支持语音朗读', 'error');
    return;
  }
  const spoken = String(text || '').slice(0, 6000);
  if (!spoken.trim()) return;
  if (voice.speaking && voice.speechKey === key) {
    stopSpeaking();
    return;
  }
  if (voice.speaking) stopSpeaking();

  const utter = new SpeechSynthesisUtterance(spoken);
  const token = ++voice.speechToken;
  const language = lang || state.settings?.voice?.language || 'zh-CN';
  utter.lang = language;
  utter.rate = state.settings?.voice?.rate || 1;
  utter.pitch = state.settings?.voice?.pitch || 1;
  const v = pickVoice(language);
  if (v) utter.voice = v;
  const finish = () => {
    if (voice.speechToken !== token) return;
    voice.speaking = false;
    voice.utterance = null;
    voice.speechKey = null;
    voice.speechButton?.classList.remove('on');
    voice.speechButton = null;
    $('#btn-speak')?.classList.remove('on');
  };
  utter.onend = finish;
  utter.onerror = finish;
  voice.speaking = true;
  voice.utterance = utter;
  voice.speechKey = key;
  voice.speechButton = button;
  button?.classList.add('on');
  if (button?.id === 'btn-speak') button.classList.add('on');
  window.speechSynthesis.speak(utter);
}

function stopSpeaking() {
  voice.speechToken += 1;
  window.speechSynthesis?.cancel();
  voice.speaking = false;
  voice.utterance = null;
  voice.speechKey = null;
  voice.speechButton?.classList.remove('on');
  voice.speechButton = null;
  $('#btn-speak')?.classList.remove('on');
}

function startDictation(target) {
  const Recognition = window.SpeechRecognition || window.webkitSpeechRecognition;
  if (!Recognition) {
    toast('当前浏览器不支持语音输入（推荐 Chrome / Edge）', 'error');
    return;
  }
  if (voice.recognition) {
    voice.recognition.stop();
    voice.recognition = null;
  }
  const recognition = new Recognition();
  recognition.lang = state.settings?.voice?.dictationLanguage || 'zh-CN';
  recognition.continuous = true;
  recognition.interimResults = true;
  voice.target = target;

  const bar = $('#voice-bar');
  const text = $('#voice-text');
  bar.hidden = false;
  text.textContent = `正在聆听（${recognition.lang}）…`;

  recognition.onresult = (event) => {
    let finalText = '';
    for (let i = event.resultIndex; i < event.results.length; i += 1) {
      if (event.results[i].isFinal) finalText += event.results[i][0].transcript;
    }
    if (finalText) {
      const clean = finalText.trim();
      if (voice.target?.isContentEditable) {
        // The compose body is contenteditable now: insert at the caret instead
        // of appending to a `.value` that does not exist.
        voice.target.focus();
        document.execCommand('insertText', false, `${clean} `);
      } else if (voice.target) {
        voice.target.value = `${voice.target.value}${voice.target.value ? ' ' : ''}${clean}`;
      }
      text.textContent = `已输入：${clean.slice(0, 40)}`;
    }
  };
  recognition.onerror = (event) => {
    text.textContent = `语音识别出错：${event.error}`;
    setTimeout(() => (bar.hidden = true), 1800);
  };
  recognition.onend = () => {
    bar.hidden = true;
    voice.recognition = null;
  };
  recognition.start();
  voice.recognition = recognition;
}

/* ------------------------------------------------------------------ compose */

/*
 * Gmail-shaped composer: one DOM tree, three layouts (centred modal, docked
 * side window, minimised title bar). The body is a `contenteditable` region
 * using `document.execCommand` — deprecated on paper, but it is the only rich
 * text primitive that ships with every WebView2 and needs no bundler, and the
 * command set it exposes (bold, lists, indent, blockquote, insertHTML) is
 * exactly the toolbar the user asked for.
 *
 * Sending always produces *two* bodies: the HTML the editor holds, and its
 * `innerText` as the plain-text alternative, so a client without HTML support
 * still reads something sensible.
 */

const EMOJI_SET = [
  '😀', '😄', '😊', '🙂', '😉', '😍', '🤝', '👍',
  '🙏', '👏', '💪', '🎉', '✨', '🔥', '💡', '✅',
  '❌', '⚠️', '📌', '📎', '📅', '⏰', '📈', '📉',
  '💬', '📣', '🔔', '🚀', '🎯', '☕', '🌏', '❤️',
];

const AI_COMPOSE_ACTIONS = [
  { id: 'polish', label: '润色这段文字', instruction: '润色这封邮件：保持原意与语言，让表达更清晰、得体，删掉冗余。' },
  { id: 'shorten', label: '精简一些', instruction: '把邮件改得更简洁：去掉客套与重复，保留全部关键信息。' },
  { id: 'formal', label: '换成正式语气', instruction: '把邮件改写成正式、专业的商务语气。' },
  { id: 'friendly', label: '换成亲切语气', instruction: '把邮件改写得亲切、自然、有温度。' },
  { id: 'en', label: '翻译成英文', instruction: 'Translate the email into natural business English, keeping the structure.' },
  { id: 'zh', label: '翻译成中文', instruction: '把邮件翻译成简体中文，保持原有结构。' },
  { id: 'continue', label: '续写下一段', instruction: '续写这封邮件：补出一段自然、具体的内容，不要重复已有文字。' },
];

const FONT_STACKS = {
  sans: '-apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Microsoft YaHei",sans-serif',
  serif: 'Georgia,"Times New Roman","Songti SC","SimSun",serif',
  mono: '"Cascadia Code",Consolas,"SF Mono",monospace',
  yahei: '"Microsoft YaHei","PingFang SC","Noto Sans SC",sans-serif',
};

/** Last caret position inside the editor, so toolbar clicks keep it. */
let composeRange = null;

const composeEditor = () => $('#compose-body');

function saveComposeRange() {
  const editor = composeEditor();
  const sel = window.getSelection();
  if (!editor || !sel || sel.rangeCount === 0) return;
  const range = sel.getRangeAt(0);
  if (!editor.contains(range.commonAncestorContainer)) return;
  composeRange = range.cloneRange();
}

function restoreComposeRange() {
  const editor = composeEditor();
  if (!editor) return;
  if (composeRange && editor.contains(composeRange.commonAncestorContainer)) {
    const sel = window.getSelection();
    sel.removeAllRanges();
    sel.addRange(composeRange);
  }
}

/** Run `fn` with the caret back in the editor, then remember where it landed. */
function withComposeEditor(fn) {
  const editor = composeEditor();
  if (!editor) return;
  editor.focus();
  restoreComposeRange();
  fn(editor);
  saveComposeRange();
  updateFormatState();
}

/* Rewrapping `<font>` into `<span>` moves text nodes, and any move collapses a
 * live Range (the spec resets boundaries inside a removed node). So commands
 * that touch the DOM remember the selection as *character offsets* from the
 * start of the editor and rebuild it afterwards — text content is unchanged by
 * rewrapping, which makes the offsets stable. */

function selectionOffsets(editor) {
  const sel = window.getSelection();
  if (!sel || sel.rangeCount === 0) return null;
  const range = sel.getRangeAt(0);
  if (!editor.contains(range.commonAncestorContainer)) return null;
  const measure = (node, offset) => {
    const probe = document.createRange();
    probe.selectNodeContents(editor);
    probe.setEnd(node, offset);
    return probe.toString().length;
  };
  return { start: measure(range.startContainer, range.startOffset), end: measure(range.endContainer, range.endOffset) };
}

function applyOffsets(editor, saved) {
  if (!saved) return;
  const walker = document.createTreeWalker(editor, NodeFilter.SHOW_TEXT);
  let acc = 0;
  let node;
  let start = null;
  let end = null;
  while ((node = walker.nextNode())) {
    const len = node.nodeValue.length;
    if (!start && saved.start <= acc + len) start = { node, offset: saved.start - acc };
    if (!end && saved.end <= acc + len) end = { node, offset: saved.end - acc };
    acc += len;
  }
  if (!start || !end) return;
  const range = document.createRange();
  range.setStart(start.node, Math.min(start.offset, start.node.nodeValue.length));
  range.setEnd(end.node, Math.min(end.offset, end.node.nodeValue.length));
  const sel = window.getSelection();
  sel.removeAllRanges();
  sel.addRange(range);
  composeRange = range.cloneRange();
}

/** Rewrite a legacy `<font>` element as a `<span style>`, keeping the child
 *  nodes (their identity is what the offset restore relies on). */
function restyleFont(node, style) {
  const span = document.createElement('span');
  span.setAttribute('style', style);
  while (node.firstChild) span.appendChild(node.firstChild);
  node.replaceWith(span);
}

function applyFontFamily(key) {
  const stack = FONT_STACKS[key];
  if (!stack) return;
  withComposeEditor((editor) => {
    const saved = selectionOffsets(editor);
    document.execCommand('fontName', false, stack);
    // `fontName` emits `<font face>`, which many clients ignore; rewrite it to
    // an inline style that every renderer honours.
    editor.querySelectorAll('font[face]').forEach((node) => {
      restyleFont(node, `font-family:${node.getAttribute('face')}`);
    });
    applyOffsets(editor, saved);
  });
}

function applyFontSize(px) {
  if (!px) return;
  withComposeEditor((editor) => {
    const saved = selectionOffsets(editor);
    // `execCommand('fontSize')` only speaks the legacy 1–7 scale (it emits
    // `<font size>`, which is also ignored by modern clients). Emit the largest
    // size, then swap every resulting element for a span with real pixels.
    document.execCommand('fontSize', false, '7');
    editor.querySelectorAll('font[size="7"]').forEach((node) => {
      restyleFont(node, `font-size:${px}px`);
    });
    applyOffsets(editor, saved);
  });
}

function defaultSignature(account = currentAccount()) {
  const configured = state.settings?.compose?.signature || '';
  if (configured.trim()) return configured;
  return account?.signature || '';
}

/** Plain-text signature → HTML. Escaped line by line, so a pasted `<script>`
 *  can never become markup in an outgoing message. */
function signatureHtml(text) {
  const lines = String(text || '').replace(/\r\n/g, '\n').split('\n');
  const body = lines.map((line) => (line.trim() ? `<div>${esc(line)}</div>` : '<div><br></div>')).join('');
  // The `-- ` line is the convention every mail client understands as "the
  // signature starts here"; quoting code then drops it in one piece.
  return `<div class="mm-sign"><div class="mm-sig-sep">-- </div>${body}</div>`;
}

function buildQuote(last) {
  if (!last) return '';
  const from = last.from?.name ? `${last.from.name} <${last.from.email}>` : last.from?.email || '';
  return `<div class="mm-quote"><div class="mm-quote-head">—— ${esc(t('原始邮件'))} ——<br>${esc(t('发件人'))}：${esc(from)}<br>${esc(t('时间'))}：${esc(fmtFull(last.date))}<br>${esc(t('邮件主题'))}：${esc(last.subject || '')}</div><div class="mm-quote-body">${esc(last.text || '')}</div></div>`;
}

function composeTitleFor(mode) {
  if (mode === 'forward') return '转发';
  if (mode === 'reply-all') return '回复全部';
  if (mode === 'reply') return '回复';
  return t('新邮件');
}

/**
 * Make server-provided draft markup safe to edit in the application DOM.
 * Incoming mail is isolated in a sandboxed iframe; a draft editor is not, so
 * active elements, remote resources, app-targeting classes and layout CSS are
 * removed before markup reaches contenteditable.
 */
function sanitizeComposeHtml(html) {
  const doc = new DOMParser().parseFromString(String(html || ''), 'text/html');
  doc.querySelectorAll('script,style,link,meta,base,iframe,frame,object,embed,applet,form,input,button,textarea,select,option,video,audio,source,track').forEach((node) => node.remove());
  const allowedStyle = new Set(['color', 'background-color', 'font-family', 'font-size', 'font-style', 'font-weight', 'text-align', 'text-decoration', 'vertical-align', 'white-space', 'border', 'border-color', 'border-width', 'border-style', 'margin', 'margin-left', 'margin-right', 'padding', 'padding-left', 'padding-right', 'width', 'height']);
  const allowedClasses = new Set(['mm-quote', 'mm-sign', 'mm-quote-head', 'mm-quote-body', 'mm-sig-sep']);
  doc.querySelectorAll('*').forEach((node) => {
    for (const attr of [...node.attributes]) {
      const name = attr.name.toLowerCase();
      if (DANGEROUS_ATTR.test(name) || name === 'id' || name === 'srcset' || name.startsWith('data-')) {
        node.removeAttribute(attr.name);
      } else if (name === 'class') {
        const safe = attr.value.split(/\s+/).filter((value) => allowedClasses.has(value));
        if (safe.length) node.setAttribute('class', safe.join(' ')); else node.removeAttribute('class');
      } else if (name === 'style') {
        const declarations = sanitizeCss(attr.value, { stripRemoteUrls: true }).split(';').map((part) => part.trim());
        const safe = declarations.filter((part) => {
          const colon = part.indexOf(':');
          if (colon < 1) return false;
          const property = part.slice(0, colon).trim().toLowerCase();
          const value = part.slice(colon + 1).trim();
          return allowedStyle.has(property) && value && !/url\s*\(|expression|javascript:/i.test(value);
        });
        if (safe.length) node.setAttribute('style', safe.join('; ')); else node.removeAttribute('style');
      } else if (name === 'href') {
        if (node.tagName !== 'A' || !/^(https?:|mailto:|tel:)/i.test(attr.value.trim())) node.removeAttribute('href');
      } else if (name === 'src') {
        if (node.tagName !== 'IMG' || !/^(cid:|data:image\/(?:png|jpeg|gif|webp);base64,)/i.test(attr.value.trim())) node.removeAttribute('src');
      } else if (!['alt', 'title', 'width', 'height', 'colspan', 'rowspan', 'align', 'valign', 'bgcolor', 'dir', 'lang'].includes(name)) {
        node.removeAttribute(attr.name);
      }
    }
  });
  return doc.body.innerHTML;
}

function placeCaretAtStart() {
  const editor = composeEditor();
  if (!editor) return;
  editor.focus();
  const first = editor.firstElementChild;
  const range = document.createRange();
  if (first) {
    range.selectNodeContents(first);
    range.collapse(true);
  } else {
    range.selectNodeContents(editor);
    range.collapse(true);
  }
  const sel = window.getSelection();
  sel.removeAllRanges();
  sel.addRange(range);
  saveComposeRange();
}

/** Keep the chrome (expand icon, Aa state, minimised class) in sync. */
function syncComposeChrome() {
  const layer = $('#compose');
  const side = layer.dataset.mode === 'side';
  const minimized = Boolean(state.compose?.minimized);
  layer.classList.toggle('is-minimized', minimized);
  $('#compose-card').setAttribute('aria-modal', String(!side && !minimized));
  const use = $('#compose-expand-icon use');
  if (use) use.setAttribute('href', side ? '#i-expand' : '#i-collapse');
  const btn = $('#btn-compose-expand');
  if (btn) btn.title = side ? '放大写信窗口' : '还原为悬浮窗口';
  const minimize = $('#btn-compose-min');
  minimize.title = minimized ? '展开写信窗口' : '最小化';
  minimize.setAttribute('aria-expanded', String(!minimized));
  minimize.querySelector('use').setAttribute('href', minimized ? '#i-expand' : '#i-minus');
  const toggle = $('#btn-format-toggle');
  const bar = $('#compose-format');
  if (toggle && bar) toggle.setAttribute('aria-pressed', bar.hidden ? 'false' : 'true');
}

/* ------------------------------------------------- multi-recipient inputs */

/** Committed recipient pills per compose field. The text still sitting in the
 *  <input> is collected on demand too, so a half-typed address is never lost. */
const chipState = { to: [], cc: [], bcc: [] };

const EMAIL_RE = /^[^\s@,;<>]+@[^\s@,;<>]+\.[^\s@,;<>]+$/;

function chipFieldEl(field) {
  return document.querySelector(`.chip-field[data-chips="${field}"]`);
}
function chipListEl(field) {
  return document.querySelector(`.chip-field[data-chips="${field}"] .chip-list`);
}

/** The address inside a pill value, which may be `Name <mail@host>`. */
function chipAddress(value) {
  const raw = String(value || '').trim();
  const open = raw.lastIndexOf('<');
  return open >= 0 && raw.endsWith('>') ? raw.slice(open + 1, -1).trim() : raw;
}

/** What the pill shows: the person's name when there is one, else the address.
 *  Same as Gmail — the full `Name <mail>` stays in the tooltip. */
function chipLabel(value) {
  const raw = String(value || '').trim();
  const open = raw.lastIndexOf('<');
  if (open > 0 && raw.endsWith('>')) {
    const name = raw.slice(0, open).trim().replace(/^"|"$/g, '');
    if (name) return name;
  }
  return raw;
}

function chipsRender(field) {
  const list = chipListEl(field);
  if (!list) return;
  list.innerHTML = chipState[field]
    .map(
      (value, index) => `<span class="chip ${EMAIL_RE.test(chipAddress(value)) ? '' : 'invalid'}" title="${esc(value)}">
        <span class="chip-name">${esc(chipLabel(value))}</span>
        <button type="button" class="chip-remove" data-chip-remove="${index}" aria-label="${esc(t('移除 {value}', { value }))}">×</button>
      </span>`,
    )
    .join('');
}

/**
 * Split one header line into addresses.
 *
 * Separators inside `<>` or a quoted display name do not count (`"Doe, John"
 * <j@x.com>` is one recipient), and plain whitespace only separates when every
 * piece looks like a bare address — otherwise "Priya Raman" would become two
 * pills the moment the composer folded it. Iteration is per code point, so the
 * full-width `，` / `；` a Chinese IME produces are handled the same way.
 */
function splitRecipients(raw) {
  const text = String(raw || '');
  const parts = [];
  let buf = '';
  let depth = 0;
  let quoted = false;
  for (const ch of text) {
    if (ch === '"') quoted = !quoted;
    else if (!quoted && ch === '<') depth += 1;
    else if (!quoted && ch === '>' && depth > 0) depth -= 1;
    if (!quoted && depth === 0 && (ch === ',' || ch === ';' || ch === '，' || ch === '；')) {
      if (buf.trim()) parts.push(buf.trim());
      buf = '';
      continue;
    }
    buf += ch;
  }
  if (buf.trim()) parts.push(buf.trim());
  return parts.flatMap((part) => {
    if (part.includes('<') || part.includes('"')) return [part];
    const pieces = part.split(/\s+/).filter(Boolean);
    return pieces.length > 1 && pieces.every((p) => p.includes('@')) ? pieces : [part];
  });
}

function chipsAdd(field, raw) {
  for (const part of splitRecipients(raw)) {
    if (!chipState[field].some((value) => value.toLowerCase() === part.toLowerCase())) {
      chipState[field].push(part);
    }
  }
  chipsRender(field);
}

/** Turn whatever is typed into a pill and empty the caret for the next one. */
function chipsCommit(field) {
  const input = $(`#compose-${field}`);
  if (!input) return;
  const value = input.value.trim();
  if (!value) return;
  chipsAdd(field, value);
  input.value = '';
}

function chipsSet(field, values) {
  chipState[field] = [];
  const input = $(`#compose-${field}`);
  if (input) input.value = '';
  chipsAdd(field, (values || []).join(', '));
}

/** Committed pills + the address still being typed, without changing the UI. */
function recipientList(field) {
  const input = $(`#compose-${field}`);
  const values = [...chipState[field]];
  for (const value of splitRecipients(input?.value || '')) {
    if (!values.some((existing) => existing.toLowerCase() === value.toLowerCase())) values.push(value);
  }
  return values;
}

function chipsReset() {
  for (const field of ['to', 'cc', 'bcc']) chipsSet(field, []);
}

/**
 * Sender picker: every connected account, defaulting to the mailbox the user
 * is looking at (or, for a reply, the account that received the message).
 */
function renderComposeFrom(preferredId) {
  const select = $('#compose-from');
  if (!select || !state.compose) return;
  const accounts = state.accounts || [];
  if (!accounts.length) {
    select.innerHTML = '<option value="">未添加账号</option>';
    select.disabled = true;
    state.compose.accountId = null;
    return;
  }
  select.disabled = false;
  // Each account contributes its primary address plus one entry per alias.
  // The value carries both, so the change handler can tell them apart without
  // a second lookup table that could drift from the option list.
  select.innerHTML = accounts
    .map((acc) => {
      const label =
        acc.displayName && acc.displayName !== acc.email
          ? `${acc.displayName} <${acc.email}>`
          : acc.email;
      const primary = `<option value="${esc(acc.id)}">${esc(label)}</option>`;
      const extra = (acc.aliases || [])
        .map((alias) => `<option value="${esc(acc.id)}#${esc(alias)}">${esc(alias)}（别名）</option>`)
        .join('');
      return primary + extra;
    })
    .join('');
  const chosen =
    accounts.find((acc) => acc.id === preferredId) ||
    accounts.find((acc) => acc.id === state.accountId) ||
    accounts[0];
  const alias = state.compose?.fromAlias || '';
  const valid = (chosen.aliases || []).includes(alias);
  select.value = valid ? `${chosen.id}#${alias}` : chosen.id;
  state.compose.accountId = chosen.id;
  state.compose.fromAlias = valid ? alias : '';
}

function composeAccount() {
  const id = state.compose?.accountId;
  return (
    (id && (state.accounts || []).find((acc) => acc.id === id)) ||
    currentAccount() ||
    (state.accounts || [])[0] ||
    null
  );
}

function bindChipField(field) {
  const input = $(`#compose-${field}`);
  const wrap = chipFieldEl(field);
  if (!input || !wrap || input.dataset.chipsBound) return;
  input.dataset.chipsBound = '1';
  input.addEventListener('keydown', (event) => {
    // IME uses Enter to confirm the current composition. That key must not
    // accept an autocomplete row or commit the unfinished text as a recipient.
    // keyCode 229 covers WebView/IME combinations that report isComposing late.
    if (event.isComposing || event.key === 'Process' || event.keyCode === 229) return;
    // A visible suggestion list owns Up/Down/Enter/Tab/Escape; without this the
    // Enter below would commit the half-typed address instead of the pick.
    if (acKeydown(field, event)) return;
    if (event.key === 'Enter' || event.key === ',' || event.key === ';' || event.key === '，' || event.key === '；') {
      // Enter must lock the address, not submit/close anything.
      event.preventDefault();
      chipsCommit(field);
      return;
    }
    if (event.key === 'Tab') {
      if (input.value.trim()) {
        event.preventDefault();
        chipsCommit(field);
      }
      return;
    }
    if (event.key === 'Backspace' && !input.value && chipState[field].length) {
      event.preventDefault();
      chipState[field].pop();
      chipsRender(field);
    }
  });
  // Leaving the field closes the suggestion list as well as committing the
  // half-typed address; a click on a suggestion never gets here because its
  // `mousedown` is cancelled above.
  input.addEventListener('blur', () => {
    acHide(field);
    chipsCommit(field);
  });
  input.addEventListener('paste', (event) => {
    const text = event.clipboardData?.getData('text') || '';
    if (!/[,;，；\s]/.test(text.trim())) return;
    event.preventDefault();
    chipsAdd(field, text);
  });
  wrap.addEventListener('click', (event) => {
    const remove = event.target.closest('[data-chip-remove]');
    if (remove) {
      chipState[field].splice(Number(remove.dataset.chipRemove), 1);
      chipsRender(field);
      return;
    }
    // Clicking the empty area of the pill row focuses the text box.
    if (event.target === wrap || event.target.classList.contains('chip-list')) {
      input.focus();
    }
  });

  // Address-book suggestions. `mousedown` is cancelled so the click does not
  // blur the input (blur would commit the half-typed text first).
  wrap.addEventListener('mousedown', (event) => {
    if (event.target.closest('.ac-item')) event.preventDefault();
  });
  wrap.addEventListener('click', (event) => {
    const item = event.target.closest('.ac-item');
    if (!item) return;
    event.preventDefault();
    acPick(field, Number(item.dataset.acIndex));
  });
  input.addEventListener('input', () => acUpdate(field));
}

function openCompose({ mode = 'new', thread = null, message = null, restoring = false } = {}) {
  const layer = $('#compose');
  const editor = composeEditor();

  if (!layer.hidden && !restoring) {
    // Gmail-style compose switching: preserve the current message as its own
    // draft, then open the requested reply/new message in the same composer.
    clearTimeout(composeDraftTimer);
    persistComposeDraft().catch((err) => toast(t('草稿自动保存失败：{value}', { value: err.message }), 'error', 6000));
    layer.hidden = true;
  }
  layer.hidden = false;
  layer.dataset.mode = 'side';
  closeComposePops();
  $('#compose-format').hidden = !formatBarPreferred();
  $('#compose-ai-hint').hidden = true;

  const composeIdentity = mode === 'new' ? currentAccount() : accountFor(thread?.accountId) || currentAccount();
  const last = message || thread?.messages?.[thread.messages.length - 1];
  const quoteHtml = mode === 'new' ? '' : buildQuote(last);
  const sig = defaultSignature(composeIdentity);
  const recipients = mode === 'new' || mode === 'forward' ? { to: [], cc: [] } : replyRecipients(last, mode === 'reply-all', composeIdentity);

  state.compose = {
    mode,
    thread,
    replyMessage: mode === 'new' ? null : last,
    files: [],
    minimized: false,
    quoteHtml,
    signatureHtml: sig.trim() ? signatureHtml(sig) : '',
    aiCandidate: '',
    // Reply/forward goes out from the mailbox that received the mail; a new
    // message from the account currently being browsed.
    accountId: mode === 'new' ? state.accountId : thread?.accountId || state.accountId,
    draftId: null,
  };

  $('#compose-title').textContent = composeTitleFor(mode);
  chipsReset();
  chipsSet(
    'to',
    recipients.to,
  );
  const subject = last?.subject || '';
  $('#compose-subject').value =
    mode === 'new' ? '' : mode === 'forward' ? (subject.startsWith('Fwd:') ? subject : `Fwd: ${subject}`) : subject.startsWith('Re:') ? subject : `Re: ${subject}`;
  chipsSet('cc', recipients.cc);
  chipsSet('bcc', []);
  $('#compose-cc-row').hidden = !chipState.cc.length;
  $('#compose-bcc-row').hidden = true;
  $('#btn-compose-cc').textContent = $('#compose-cc-row').hidden ? '抄送 / 密送' : '收起抄送';

  // Starting a new message always opens a clean composer. Saved drafts remain
  // available in the Drafts folder and are restored only when selected there.
  editor.innerHTML = `<div><br></div>${state.compose.signatureHtml}${quoteHtml}`;

  editor.dataset.empty = composeIsEmpty(editor) ? 'true' : 'false';
  renderComposeFrom(state.compose.accountId);
  setComposeStatus('', 'idle');
  $('#btn-compose-discard').disabled = !composeHasAnyContent(editor);
  renderComposeFiles();
  syncComposeChrome();
  if (mode === 'forward' && last?.attachments?.length) {
    const composeRef = state.compose;
    const button = $('#btn-send');
    button.disabled = true;
    setComposeStatus('正在载入原邮件附件…', 'saving');
    composeRef.forwardAttachmentPromise = fetchMessageFiles(last).then((files) => {
      if (state.compose !== composeRef) return;
      composeRef.files = files;
      renderComposeFiles();
      setComposeStatus('', 'idle');
    }).catch((error) => {
      if (state.compose === composeRef) {
        composeRef.forwardAttachmentError = error;
        setComposeStatus('原邮件附件载入失败', 'error', error.message);
        toast(t('转发附件载入失败：{value}', { value: error.message }), 'error', 6000);
      }
    }).finally(() => {
      if (state.compose === composeRef) button.disabled = false;
    });
  }
  setTimeout(placeCaretAtStart, 60);
  return true;
}

async function fetchMessageFiles(message) {
  const attachments = message?.attachments || [];
  return Promise.all(attachments.map(async (attachment, index) => {
    const data = await api('/attachments', { query: { messageId: message.id, index } });
    const binary = atob(data.data || '');
    const bytes = Uint8Array.from(binary, (char) => char.charCodeAt(0));
    return new File([bytes], data.filename || attachment.filename || 'attachment', {
      type: data.mime || attachment.mime || 'application/octet-stream',
    });
  }));
}

/** Closing keeps the text around: an accidental close should not lose a draft. */
function closeCompose() {
  clearTimeout(composeDraftTimer);
  clearTimeout(cloudDraftSaveTimer);
  const composeRef = state.compose;
  const editor = composeEditor();
  const to = recipientList('to');
  const cc = recipientList('cc');
  const bcc = recipientList('bcc');
  const subject = $('#compose-subject')?.value || '';
  const hasDraftContent = editor && (
    to.length || cc.length || bcc.length || subject.trim() || !composeIsEmpty(editor) || state.compose?.files?.length
  );
  const saveOnClose = hasDraftContent
    ? persistComposeDraft().then(async (saved) => {
      if (saved && composeRef?.cloudDraft) {
        clearTimeout(cloudDraftSaveTimer);
        await saveRemoteDraft(composeRef, saved);
      }
      if (saved && state.folder === 'drafts') {
        const latest = (state.localDrafts || []).find((item) => item.id === saved.id) || saved;
        openLocalDraft(latest.id);
      }
      if (saved) toast('已保存到草稿箱', 'ok', 2600);
      return saved;
    }).catch((err) => {
      toast(t('草稿自动保存失败：{value}', { value: err.message }), 'error', 6000);
    })
    : Promise.resolve(null);
  $('#compose').hidden = true;
  closeComposePops();
  state.compose = { mode: 'new', thread: null, minimized: false, files: [] };
  renderComposeFiles();
  return saveOnClose;
}

/** Close after a successful send/discard: nothing left to restore. */
function resetCompose() {
  clearTimeout(composeDraftTimer);
  clearTimeout(cloudDraftSaveTimer);
  if (state.compose?.draftId) deleteLocalDraft(state.compose.draftId, { deleteRemote: false }).catch(() => {});
  $('#compose').hidden = true;
  closeComposePops();
  $('#btn-compose-discard').disabled = true;
  setComposeStatus('', 'idle');
  chipsReset();
  state.compose = { mode: 'new', thread: null, minimized: false, files: [] };
  renderComposeFiles();
}

let composeDraftTimer = 0;
let composeDraftSaving = Promise.resolve();

function setComposeStatus(message, status = 'idle', detail = '') {
  const el = $('#compose-status');
  if (!el) return;
  el.textContent = message;
  el.dataset.state = status;
  el.title = detail || message;
}

function currentComposeDraft() {
  const editor = composeEditor();
  const c = state.compose || {};
  const last = c.replyMessage || c.thread?.messages?.at(-1);
  const account = accountFor(c.accountId) || currentAccount();
  return {
    id: c.draftId || '', accountId: c.accountId || account?.id || '',
    to: recipientList('to').join(', '), cc: recipientList('cc').join(', '), bcc: recipientList('bcc').join(', '),
    subject: $('#compose-subject')?.value || '', body: composePlainText(editor), html: editor?.innerHTML || '', attachments: [],
    mode: c.mode || 'new', threadId: c.thread?.id || null, replyMessageId: last?.messageId || null,
    inReplyTo: last?.messageId || c.cloudDraft?.inReplyTo || null,
    references: last?.references || c.cloudDraft?.references || [], accountAlias: c.fromAlias || '',
    remoteId: c.cloudDraft?.remoteId || '', remoteChangeKey: c.cloudDraft?.changeKey || '',
    remoteMailbox: c.cloudDraft?.mailbox || '', remoteUid: c.cloudDraft?.uid || 0,
    remoteMessageId: c.cloudDraft?.messageId || '', messageLocalId: c.cloudDraft?.messageLocalId || c.messageLocalId || '',
  };
}

let cloudDraftSaveTimer = 0;
let cloudDraftSaving = Promise.resolve();

function queueCloudDraftSave(composeRef, draft) {
  if (!composeRef?.cloudDraft) return;
  clearTimeout(cloudDraftSaveTimer);
  cloudDraftSaveTimer = setTimeout(() => {
    void saveRemoteDraft(composeRef, draft).catch((error) => {
      if (state.compose === composeRef && !$('#compose').hidden) setComposeStatus('云端同步失败，已保存在本机', 'error', error.message);
    });
  }, 2400);
}

function saveRemoteDraft(composeRef, localDraft) {
  if (!composeRef?.cloudDraft) return Promise.resolve(null);
  const revision = composeRef.draftRevision || 0;
  const draft = currentComposeDraftFor(composeRef, localDraft);
  cloudDraftSaving = cloudDraftSaving.catch(() => {}).then(async () => {
    const ref = { ...composeRef.cloudDraft };
    const attachments = await Promise.all((composeRef.files || []).map(async (file) => ({
      filename: file.name, mime: file.type || 'application/octet-stream', data: await readAsBase64(file),
    })));
    const result = await api('/mail/draft/remote', { method: 'POST', body: {
      accountId: draft.accountId, remoteId: ref.remoteId, changeKey: ref.changeKey,
      mailbox: ref.mailbox, uid: ref.uid, messageId: ref.messageId,
      messageLocalId: ref.messageLocalId, to: draft.to ? draft.to.split(/[;,]/).map((s) => s.trim()).filter(Boolean) : [],
      cc: draft.cc ? draft.cc.split(/[;,]/).map((s) => s.trim()).filter(Boolean) : [],
      bcc: draft.bcc ? draft.bcc.split(/[;,]/).map((s) => s.trim()).filter(Boolean) : [],
      from: composeRef.fromAlias || null, subject: draft.subject, body: draft.body, html: draft.html, attachments,
      inReplyTo: draft.inReplyTo || null, references: draft.references || [],
    } });
    composeRef.cloudDraft = { ...ref, remoteId: result.remoteId || '', changeKey: result.changeKey || '', mailbox: result.mailbox || ref.mailbox,
      uid: Number(result.uid || 0), messageId: result.messageId || ref.messageId, messageLocalId: result.localMessageId || ref.messageLocalId };
    if (ref.messageLocalId) state.threads = state.threads.filter((thread) => !(thread.messageIds || []).includes(ref.messageLocalId));
    const saved = { ...localDraft, remoteId: composeRef.cloudDraft.remoteId, remoteChangeKey: composeRef.cloudDraft.changeKey,
      remoteMailbox: composeRef.cloudDraft.mailbox, remoteUid: composeRef.cloudDraft.uid,
      remoteMessageId: composeRef.cloudDraft.messageId, messageLocalId: composeRef.cloudDraft.messageLocalId };
    const persisted = await api('/mail/draft', { method: 'POST', body: saved });
    state.localDrafts = [persisted, ...(state.localDrafts || []).filter((item) => item.id !== persisted.id)];
    if (state.localDraftPreview?.id === persisted.id) state.localDraftPreview = persisted;
    if (state.compose === composeRef && (composeRef.draftRevision || 0) === revision && !$('#compose').hidden) setComposeStatus('已同步到云端', 'saved');
    if (state.folder === 'drafts') renderList();
    return result;
  });
  return cloudDraftSaving;
}

function currentComposeDraftFor(composeRef, fallback) {
  if (state.compose !== composeRef || $('#compose').hidden) return fallback;
  return currentComposeDraft();
}

function persistComposeDraft() {
  if ($('#compose')?.hidden || !state.compose) return Promise.resolve(null);
  const draft = currentComposeDraft();
  const composeRef = state.compose;
  const files = [...(composeRef.files || [])];
  const revision = composeRef.draftRevision || 0;
  if (!draft.id) draft.id = `draft_${crypto.randomUUID?.() || `${Date.now()}_${Math.random().toString(16).slice(2)}`}`;
  composeRef.draftId = draft.id;
  state.composeFileCache[draft.id] = files;
  if (!draft.to && !draft.cc && !draft.bcc && !draft.subject.trim() && !draft.body.trim() && !composeRef.files?.length) {
    if (state.compose === composeRef && !$('#compose').hidden) setComposeStatus('', 'idle');
    return Promise.resolve(null);
  }
  if (state.compose === composeRef && !$('#compose').hidden) setComposeStatus('正在保存草稿…', 'saving');
  composeDraftSaving = composeDraftSaving.catch(() => {}).then(async () => {
    let saved;
    try {
      draft.attachments = await Promise.all(files.map(async (file) => ({
        filename: file.name, mime: file.type || 'application/octet-stream', data: await readAsBase64(file),
      })));
      saved = await api('/mail/draft', { method: 'POST', body: draft });
    } catch (error) {
      if (state.compose === composeRef && (composeRef.draftRevision || 0) === revision && !$('#compose').hidden) {
        setComposeStatus('草稿保存失败', 'error', error.message);
      }
      throw error;
    }
    if (state.compose === composeRef) state.compose.draftId = saved.id;
    state.localDrafts = [saved, ...(state.localDrafts || []).filter((d) => d.id !== saved.id)];
    if (state.localDraftPreview?.id === saved.id) state.localDraftPreview = saved;
    if (state.compose === composeRef && (composeRef.draftRevision || 0) === revision && !$('#compose').hidden) {
      setComposeStatus('已保存到草稿箱', 'saved');
    }
    if (state.folder === 'drafts') renderList();
    queueCloudDraftSave(composeRef, saved);
    return saved;
  });
  return composeDraftSaving;
}

function queueComposeDraftSave() {
  clearTimeout(composeDraftTimer);
  state.compose.draftRevision = (state.compose.draftRevision || 0) + 1;
  setComposeStatus('有未保存的更改', 'dirty');
  composeDraftTimer = setTimeout(() => persistComposeDraft().catch(() => {}), 700);
}

async function deleteLocalDraft(id, { deleteRemote = true } = {}) {
  const draft = (state.localDrafts || []).find((item) => item.id === id);
  if (deleteRemote && (draft?.remoteId || draft?.remoteUid)) {
    await api('/mail/draft/remote/delete', { method: 'POST', body: { accountId: draft.accountId,
      remoteId: draft.remoteId || '', changeKey: draft.remoteChangeKey || '', mailbox: draft.remoteMailbox || '', uid: Number(draft.remoteUid || 0), messageId: draft.remoteMessageId || '' } });
  }
  await api('/mail/draft/delete', { method: 'POST', body: { id } });
  delete state.composeFileCache[id];
  state.localDrafts = (state.localDrafts || []).filter((d) => d.id !== id);
  if (state.localDraftPreview?.id === id) {
    state.localDraftPreview = null;
    state.activeId = null;
    $('#thread-head').innerHTML = '';
    $('#thread-messages').innerHTML = '';
    closeReaderPane();
  }
  if (state.folder === 'drafts') renderList();
}

function openLocalDraft(id) {
  const draft = state.localDrafts.find((item) => item.id === id);
  if (!draft) return;
  threadRequest++;
  state.activeId = `local:${id}`;
  state.thread = null;
  state.cloudDraftPreview = null;
  state.localDraftPreview = draft;
  $('#mail').classList.add('reading');
  $('#reader').hidden = false;
  $('#thread-head').innerHTML = `<div class="thread-title-row"><h1 class="thread-title">${esc(draft.subject || '（无主题）')}</h1><span class="tag count">本地草稿</span><button class="btn-secondary" data-edit-local-draft="${esc(draft.id)}">${icon('edit')}编辑草稿</button></div>`;
  $('#thread-tools').hidden = true;
  $('#image-banner').hidden = true;
  $('#reader-more').hidden = true;
  for (const id of ['btn-archive', 'btn-trash', 'btn-move', 'btn-purge', 'btn-unread', 'btn-not-junk', 'btn-prio-important', 'btn-ai-panel', 'btn-translate', 'btn-reply', 'btn-forward']) {
    const button = $(`#${id}`);
    if (button) button.hidden = true;
  }
  const quickReply = $('#quick-reply');
  if (quickReply) quickReply.hidden = true;
  const addresses = (value) => String(value || '').split(/[;,]/).map((email) => email.trim()).filter(Boolean).map((email) => ({ email }));
  const account = state.accounts.find((item) => item.id === draft.accountId) || currentAccount();
  const message = {
    id: `local-draft:${draft.id}`,
    from: { name: account?.displayName || account?.email || '我', email: account?.email || '' },
    to: addresses(draft.to), cc: addresses(draft.cc), bcc: addresses(draft.bcc),
    subject: draft.subject || '', text: draft.body || '', html: draft.html || '',
    date: draft.updatedAt || new Date().toISOString(), flags: { seen: true }, attachments: [],
  };
  $('#thread-messages').dataset.threadId = message.id;
  $('#thread-messages').innerHTML = messageCard(message, true);
  if (draft.attachments?.length) {
    const files = draft.attachments.map((attachment) => {
      const size = Math.floor((attachment.data || '').length * 3 / 4);
      return `<span class="attachment" title="${esc(attachment.mime || 'application/octet-stream')}">${icon('attach')}<span class="att-name">${esc(attachment.filename)}</span><span class="size">${esc(fmtSize(size))}</span></span>`;
    }).join('');
    $('#thread-messages').insertAdjacentHTML('beforeend', `<div class="attachments">${files}</div>`);
  }
  $('.msg-ai-row', $('#thread-messages'))?.remove();
  fitEmailFrames($('#reader'));
  $('#reader-scroll').scrollTop = 0;
  renderList();
}

function renderLocalDraftPreview(draft) {
  // The preview is rendered on selection, not through the regular mail-thread
  // path; calling this again keeps the non-mail actions hidden after repaint.
  openLocalDraft(draft.id);
}

function renderCloudDraftPreview(message) {
  const thread = state.thread;
  if (!thread || !message) return;
  $('#thread-head').innerHTML = `<div class="thread-title-row"><h1 class="thread-title">${esc(message.subject || '（无主题）')}</h1><span class="tag count">云端草稿</span><button class="btn-secondary" data-edit-cloud-draft>${icon('edit')}继续编辑</button><button class="btn-secondary" data-delete-cloud-draft>${icon('trash')}删除</button></div>`;
  $('#thread-tools').hidden = true;
  $('#image-banner').hidden = true;
  $('#reader-more').hidden = true;
  for (const id of ['btn-archive', 'btn-trash', 'btn-move', 'btn-purge', 'btn-unread', 'btn-not-junk', 'btn-prio-important', 'btn-ai-panel', 'btn-translate', 'btn-reply', 'btn-forward']) {
    const button = $(`#${id}`); if (button) button.hidden = true;
  }
  if ($('#quick-reply')) $('#quick-reply').hidden = true;
  const box = $('#thread-messages');
  box.dataset.threadId = thread.id;
  box.innerHTML = messageCard(message, true);
  $('.msg-ai-row', box)?.remove();
  $('.message-translation-control', box)?.remove();
  fitEmailFrames($('#reader'));
}

async function editCloudDraft() {
  const message = state.cloudDraftPreview;
  const thread = state.thread;
  if (!message || !thread || !openCompose({ mode: 'new' })) return;
  const parent = [...thread.messages].reverse().find((item) => item.id !== message.id);
  const remoteDraft = {
    remoteId: message.remoteId || '', changeKey: message.changeKey || '',
    mailbox: message.mailbox || 'Drafts', uid: Number(message.uid || 0),
    messageId: message.messageId || '', messageLocalId: message.id,
    inReplyTo: message.inReplyTo || '', references: message.references || [],
  };
  state.compose.mode = message.inReplyTo ? 'reply' : 'new';
  state.compose.thread = { id: thread.id, accountId: thread.accountId, messages: parent ? [parent] : [] };
  state.compose.replyMessage = message.inReplyTo ? (parent || message) : null;
  state.compose.cloudDraft = remoteDraft;
  state.compose.accountId = thread.accountId;
  state.compose.draftId = `draft_${crypto.randomUUID?.() || Date.now()}`;
  state.compose.messageLocalId = message.id;
  chipsSet('to', (message.to || []).map((a) => a.email).filter(Boolean));
  chipsSet('cc', (message.cc || []).map((a) => a.email).filter(Boolean));
  chipsSet('bcc', (message.bcc || []).map((a) => a.email).filter(Boolean));
  $('#compose-subject').value = message.subject || '';
  composeEditor().innerHTML = sanitizeComposeHtml(message.html || `<div>${esc(message.text || '')}</div>`);
  state.compose.fromAlias = message.from?.email || '';
  renderComposeFrom(thread.accountId);
  const files = await fetchMessageFiles(message);
  if (state.compose?.cloudDraft === remoteDraft) state.compose.files = files;
  renderComposeFiles();
  composeEditor().dataset.empty = composeIsEmpty(composeEditor()) ? 'true' : 'false';
  $('#compose-cc-row').hidden = !recipientList('cc').length;
  $('#compose-bcc-row').hidden = !recipientList('bcc').length;
  $('#compose-title').textContent = '编辑草稿';
  syncComposeChrome();
}

async function deleteCloudDraft() {
  const message = state.cloudDraftPreview;
  if (!message || !state.thread) return;
  const ok = await askConfirm('删除这封云端草稿？', { title: '删除草稿', kind: 'warning' });
  if (!ok) return;
  await api('/mail/draft/remote/delete', { method: 'POST', body: { accountId: state.thread.accountId,
    remoteId: message.remoteId || '', changeKey: message.changeKey || '', mailbox: message.mailbox || '', uid: Number(message.uid || 0), messageId: message.messageId || '' } });
  const linked = (state.localDrafts || []).filter((draft) => draft.messageLocalId === message.id);
  for (const draft of linked) await deleteLocalDraft(draft.id, { deleteRemote: false });
  state.cloudDraftPreview = null;
  state.thread = null;
  state.activeId = null;
  closeReaderPane();
  await loadThreads();
  toast('已删除云端草稿', 'ok');
}

function editLocalDraft(id) {
  const d = state.localDrafts.find((item) => item.id === id);
  if (!d) return;
  if (!openCompose({ mode: 'new' })) return;
  chipsSet('to', (d.to || '').split(/[;,]/).map((s) => s.trim()).filter(Boolean));
  chipsSet('cc', (d.cc || '').split(/[;,]/).map((s) => s.trim()).filter(Boolean));
  chipsSet('bcc', (d.bcc || '').split(/[;,]/).map((s) => s.trim()).filter(Boolean));
  $('#compose-subject').value = d.subject || '';
  composeEditor().innerHTML = sanitizeComposeHtml(d.html || `<div>${esc(d.body || '')}</div>`);
  state.compose.draftId = d.id;
  state.compose.files = state.composeFileCache[d.id] || (d.attachments || []).map((attachment) => {
    const binary = atob(attachment.data || '');
    const bytes = Uint8Array.from(binary, (char) => char.charCodeAt(0));
    return new File([bytes], attachment.filename || 'attachment', { type: attachment.mime || 'application/octet-stream' });
  });
  state.compose.accountId = d.accountId || state.compose.accountId;
  state.compose.fromAlias = d.accountAlias || '';
  state.compose.cloudDraft = d.remoteId || d.remoteUid ? {
    remoteId: d.remoteId || '', changeKey: d.remoteChangeKey || '', mailbox: d.remoteMailbox || '',
    uid: Number(d.remoteUid || 0), messageId: d.remoteMessageId || '', messageLocalId: d.messageLocalId || '',
  } : null;
  if (d.mode && d.mode !== 'new') {
    state.compose.mode = d.mode;
    state.compose.replyMessage = d.replyMessageId ? { messageId: d.replyMessageId, references: d.references || [] } : null;
    state.compose.thread = d.threadId ? { id: d.threadId, accountId: d.accountId } : null;
    $('#compose-title').textContent = composeTitleFor(d.mode);
  }
  renderComposeFrom(state.compose.accountId);
  renderComposeFiles();
  composeEditor().dataset.empty = composeIsEmpty(composeEditor()) ? 'true' : 'false';
  $('#compose-cc-row').hidden = !recipientList('cc').length;
  $('#compose-bcc-row').hidden = !recipientList('bcc').length;
  syncComposeChrome();
}

/** True when the editor holds anything at all (a quote or signature counts). */
function composeHasAnyContent(editor) {
  return Boolean(editor.textContent.trim() || editor.querySelector('img'));
}

function composeIsEmpty(editor) {
  const clone = editor.cloneNode(true);
  clone.querySelectorAll('.mm-quote, .mm-sign').forEach((node) => node.remove());
  return !clone.textContent.trim() && !clone.querySelector('img');
}

function composePlainText(editor = composeEditor()) {
  return String(editor?.innerText || '').replace(/\u00a0/g, ' ').trim();
}

function composeHtml(editor = composeEditor()) {
  const html = String(editor?.innerHTML || '').trim();
  if (!html) return '';
  // A wrapper with the editor's own typography: some clients (and Outlook in
  // particular) otherwise fall back to Times New Roman 12pt.
  return `<div style="font-family:-apple-system,BlinkMacSystemFont,'Segoe UI','PingFang SC','Microsoft YaHei',sans-serif;font-size:15px;line-height:1.7;color:#202124">${html}</div>`;
}

function composePayload(account, { to, cc, bcc, attachments }) {
  const editor = composeEditor();
  const last = state.compose?.replyMessage || state.compose?.thread?.messages?.[state.compose.thread.messages.length - 1];
  return {
    accountId: account.id,
    // Send as the alias when one is picked; the backend drops it unless the
    // address is really on this account's list.
    from: state.compose?.fromAlias || null,
    to,
    cc,
    bcc,
    subject: $('#compose-subject').value,
    body: composePlainText(editor),
    html: composeHtml(editor),
    inReplyTo: last?.messageId || state.compose?.cloudDraft?.inReplyTo || null,
    references: last?.references?.length ? [...last.references, last.messageId].filter(Boolean)
      : last?.messageId ? [last.messageId] : [...(state.compose?.cloudDraft?.references || [])],
    attachments,
  };
}

async function uploadComposeFiles() {
  const files = state.compose?.files || [];
  return Promise.all(
    files.map(async (file) => ({
      filename: file.name,
      mime: file.type || 'application/octet-stream',
      data: await readAsBase64(file),
    })),
  );
}

/** Everything the composer holds, so a cancelled send can put it all back. */
function composeSnapshot() {
  const editor = composeEditor();
  return {
    mode: state.compose?.mode || 'new',
    thread: state.compose?.thread || null,
    message: state.compose?.replyMessage || null,
    accountId: state.compose?.accountId || null,
    fromAlias: state.compose?.fromAlias || '',
    to: recipientList('to'),
    cc: recipientList('cc'),
    bcc: recipientList('bcc'),
    subject: $('#compose-subject')?.value || '',
    html: editor ? editor.innerHTML : '',
    files: [...(state.compose?.files || [])],
    quoteHtml: state.compose?.quoteHtml || '',
    signatureHtml: state.compose?.signatureHtml || '',
    cloudDraft: state.compose?.cloudDraft ? { ...state.compose.cloudDraft } : null,
    draftId: state.compose?.draftId || null,
    messageLocalId: state.compose?.messageLocalId || '',
  };
}

function restoreCompose(snap) {
  openCompose({ mode: snap.mode, thread: snap.thread, message: snap.message, restoring: true });
  chipsSet('to', snap.to);
  chipsSet('cc', snap.cc);
  chipsSet('bcc', snap.bcc);
  $('#compose-cc-row').hidden = !snap.cc.length;
  $('#compose-bcc-row').hidden = !snap.bcc.length;
  $('#btn-compose-cc').textContent = $('#compose-cc-row').hidden ? '抄送 / 密送' : '收起抄送';
  $('#compose-subject').value = snap.subject;
  const editor = composeEditor();
  if (editor) editor.innerHTML = snap.html;
  state.compose.files = snap.files;
  state.compose.quoteHtml = snap.quoteHtml;
  state.compose.signatureHtml = snap.signatureHtml;
  state.compose.cloudDraft = snap.cloudDraft || null;
  state.compose.draftId = snap.draftId || null;
  state.compose.messageLocalId = snap.messageLocalId || '';
  state.compose.accountId = snap.accountId;
  state.compose.fromAlias = snap.fromAlias;
  renderComposeFrom(snap.accountId);
  renderComposeFiles();
}

/** Does the text promise an attachment it does not have? */
const ATTACHMENT_WORDS = ['附件', '附上', '请查收', '见附件', 'attachment', 'attached', 'enclosed'];

function mentionsAttachment(text) {
  const lower = String(text || '').toLowerCase();
  return ATTACHMENT_WORDS.some((word) => lower.includes(word));
}

/** Two-button confirmation inside the composer. Resolves to 'send', 'later' or
 *  null (dismissed) — `window.confirm` cannot offer "去添加附件". */
function composeConfirm(text) {
  const host = $('#compose-confirm');
  if (!host) return Promise.resolve(null);
  $('#cc-text').textContent = text;
  host.hidden = false;
  return new Promise((resolve) => {
    const done = (answer) => {
      host.hidden = true;
      $('#cc-ok').removeEventListener('click', onOk);
      $('#cc-alt').removeEventListener('click', onAlt);
      host.removeEventListener('click', onBackdrop);
      document.removeEventListener('keydown', onKey);
      resolve(answer);
    };
    const onOk = () => done('send');
    const onAlt = () => done('later');
    const onBackdrop = (event) => {
      if (event.target === host) done(null);
    };
    const onKey = (event) => {
      if (event.key === 'Escape') done(null);
    };
    $('#cc-ok').addEventListener('click', onOk);
    $('#cc-alt').addEventListener('click', onAlt);
    host.addEventListener('click', onBackdrop);
    document.addEventListener('keydown', onKey);
  });
}

/* ---------------------------------------------------------- undo send ---- */

const UNDO_SECONDS = 5;
/** Each send owns its own undo deadline; a later send never replaces an earlier one. */
const undoPending = new Map();
let undoSequence = 0;

function updateUndoToast() {
  const host = $('#undo-toast');
  const pending = [...undoPending.values()].sort((a, b) => b.id - a.id)[0];
  if (!host || !pending) {
    if (host) host.hidden = true;
    return;
  }
  host.hidden = false;
  $('#undo-label').textContent = undoPending.size > 1
    ? t('{value} 封邮件正在等待发送；撤销最新一封', { value: undoPending.size })
    : '邮件正在发送…';
  const bar = $('#undo-bar');
  const remaining = Math.max(0, (pending.deadline - Date.now()) / (UNDO_SECONDS * 1000));
  bar.style.transition = 'none';
  bar.style.transform = `scaleX(${remaining})`;
  void bar.offsetWidth;
  bar.style.transition = `transform ${Math.max(0, pending.deadline - Date.now())}ms linear`;
  bar.style.transform = 'scaleX(0)';
}

function startUndoSend(snap, payload) {
  const host = $('#undo-toast');
  if (!host || !$('#undo-bar')) {
    // No toast host: send immediately rather than swallow the mail.
    api('/mail/send', { method: 'POST', body: payload })
      .then(() => toast('已发送'))
      .catch((err) => toast(err.message, 'error', 6000));
    return;
  }
  const id = ++undoSequence;
  const timer = setTimeout(() => {
    void deliverUndoSend(id);
  }, UNDO_SECONDS * 1000);
  undoPending.set(id, { id, timer, deadline: Date.now() + UNDO_SECONDS * 1000, snap, payload });
  updateUndoToast();
}

async function deliverUndoSend(id) {
  const pending = undoPending.get(id);
  if (!pending) return;
  undoPending.delete(id);
  clearTimeout(pending.timer);
  updateUndoToast();
  try {
    await api('/mail/send', { method: 'POST', body: pending.payload });
    if (pending.snap.cloudDraft) {
      await api('/mail/draft/remote/delete', { method: 'POST', body: { accountId: pending.snap.accountId,
        remoteId: pending.snap.cloudDraft.remoteId, changeKey: pending.snap.cloudDraft.changeKey,
        mailbox: pending.snap.cloudDraft.mailbox, uid: pending.snap.cloudDraft.uid, messageId: pending.snap.cloudDraft.messageId } }).catch((err) => toast(t('已发送，但云端旧草稿未清理：{value}', { value: err.message }), 'error', 6000));
    }
    toast('已发送');
    if (state.activeId) openThread(state.activeId, { silent: true });
  } catch (err) {
    toast(err.message, 'error', 6000);
    // The mail never left: hand the text back instead of losing it.
    restoreCompose(pending.snap);
    setComposeStatus('发送失败', 'error');
  }
}

async function cancelUndoSend() {
  const pending = [...undoPending.values()].sort((a, b) => b.id - a.id)[0];
  if (!pending) return;
  undoPending.delete(pending.id);
  clearTimeout(pending.timer);
  updateUndoToast();
  // If another message is being composed, preserve it as a local draft before
  // restoring the cancelled send into the editor.
  if (!$('#compose').hidden && state.compose && !composeIsEmpty(composeEditor())) {
    await persistComposeDraft().catch(() => {});
  }
  restoreCompose(pending.snap);
  toast('已撤销，邮件回到编辑中');
}

async function sendMail() {
  let composeRef = state.compose;
  if (composeRef?.forwardAttachmentPromise) {
    try { await composeRef.forwardAttachmentPromise; }
    catch (error) { composeRef.forwardAttachmentError ||= error; }
    if (state.compose !== composeRef) return;
  }
  composeRef = state.compose;
  if (composeRef?.forwardAttachmentError) {
    const answer = await composeConfirm('原邮件附件载入失败。仍然发送且不包含这些原附件吗？选择“去添加附件”可返回编辑并手动补充。');
    if (state.compose !== composeRef || answer !== 'send') {
      if (answer === 'later' && state.compose === composeRef) $('#btn-compose-attach').focus();
      return;
    }
    // The user explicitly chose to continue without the originals. Keep any
    // attachments they added manually and let the normal send flow proceed.
    delete composeRef.forwardAttachmentError;
  }
  const account = composeAccount();
  if (!account) {
    toast('请先添加一个账号', 'error');
    return;
  }
  const editor = composeEditor();
  const to = recipientList('to');
  const cc = recipientList('cc');
  const bcc = recipientList('bcc');
  if (!to.length) {
    toast('请填写收件人', 'error');
    $('#compose-to').focus();
    return;
  }
  if (composeIsEmpty(editor)) {
    toast('正文是空的', 'error');
    editor.focus();
    return;
  }

  // "见附件" with nothing attached is the single most common mail mistake.
  const files = state.compose.files || [];
  if (!files.length) {
    // Strip the quote and the signature first: a forwarded mail almost always
    // contains the word 附件 in the history, and that is not this message.
    const clone = editor.cloneNode(true);
    clone.querySelectorAll('.mm-quote, .mm-sign').forEach((node) => node.remove());
    if (mentionsAttachment(clone.textContent || '')) {
      const answer = await composeConfirm('正文中似乎提到了附件，但尚未添加文件，确定直接发送吗？');
      if (answer === null || answer === 'later') {
        if (answer === 'later') $('#btn-compose-attach').focus();
        return;
      }
    }
  }

  const btn = $('#btn-send');
  btn.disabled = true;
  try {
    setComposeStatus(files.length ? t('正在处理 {value} 个附件…', { value: files.length }) : '正在发送…', 'saving');
    const attachments = await uploadComposeFiles();
    clearTimeout(cloudDraftSaveTimer);
    await cloudDraftSaving.catch(() => {});
    const snap = composeSnapshot();
    const payload = composePayload(account, { to, cc, bcc, attachments });
    setComposeStatus('', 'idle');
    resetCompose();
    // The network call waits out the undo window; the composer is already
    // closed, which is what makes "send" feel instant.
    startUndoSend(snap, payload);
  } catch (err) {
    toast(err.message, 'error', 6000);
    setComposeStatus('发送失败', 'error');
  } finally {
    btn.disabled = false;
  }
}

async function saveComposeDraft() {
  const account = composeAccount();
  if (!account) {
    toast('请先添加一个账号', 'error');
    return;
  }
  closeComposePops();
  try {
    setComposeStatus('正在保存草稿…', 'saving');
    const saved = await persistComposeDraft();
    if (!saved) { toast('草稿内容为空'); return; }
    clearTimeout(cloudDraftSaveTimer);
    if (state.compose?.cloudDraft) await saveRemoteDraft(state.compose, saved);
    toast('已存为草稿');
    // Manual save keeps the item in the draft box when the editor closes.
    state.compose.draftId = null;
    resetCompose();
    if (state.folder === 'drafts') openLocalDraft(saved.id);
  } catch (err) {
    toast(err.message, 'error', 5000);
    setComposeStatus('草稿保存失败', 'error', err.message);
  }
}

function localDatetimeValue(date) {
  const pad = (n) => String(n).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

async function scheduleCompose() {
  const account = composeAccount();
  if (!account) {
    toast('请先添加一个账号', 'error');
    return;
  }
  const value = $('#compose-send-at').value;
  const when = value ? new Date(value) : null;
  if (!when || Number.isNaN(when.getTime())) {
    toast('请选择发送时间', 'error');
    return;
  }
  if (when.getTime() < Date.now() + 30_000) {
    toast('发送时间要晚于当前时间 30 秒以上', 'error');
    return;
  }
  const to = recipientList('to');
  if (!to.length) {
    toast('请填写收件人', 'error');
    return;
  }
  if (composeIsEmpty(composeEditor())) {
    toast('正文是空的', 'error');
    return;
  }
  closeComposePops();
  try {
    setComposeStatus('正在排期…', 'saving');
    const attachments = await uploadComposeFiles();
    await api('/mail/schedule', {
      method: 'POST',
      body: {
        ...composePayload(account, {
          to,
          cc: recipientList('cc'),
          bcc: recipientList('bcc'),
          attachments,
        }),
        sendAt: when.toISOString(),
      },
    });
    toast(t('已排期：{value} 发送', { value: when.toLocaleString(currentLanguage(), { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' }) }));
    resetCompose();
    if (state.folder === 'drafts') loadThreads({ silent: true });
  } catch (err) {
    toast(err.message, 'error', 6000);
    setComposeStatus('排期失败', 'error', err.message);
  }
}

async function discardCompose() {
  const editor = composeEditor();
  const hasContent = editor && !composeIsEmpty(editor);
  if (hasContent) {
    const ok = await askConfirm('放弃这封还没发送的邮件？正文与附件都会被丢弃。', {
      title: '放弃草稿',
      kind: 'warning',
    });
    if (!ok) return;
  }
  clearTimeout(cloudDraftSaveTimer);
  if (state.compose?.cloudDraft) {
    await cloudDraftSaving.catch(() => {});
    const ref = state.compose.cloudDraft;
    await api('/mail/draft/remote/delete', { method: 'POST', body: { accountId: state.compose.accountId,
      remoteId: ref.remoteId, changeKey: ref.changeKey, mailbox: ref.mailbox, uid: ref.uid, messageId: ref.messageId } });
  }
  resetCompose();
  toast('已放弃这封邮件', 'ok', 2400);
}

/* ---------------------------------------------------- formatting toolbar */

function formatBarPreferred() {
  const stored = localStorage.getItem('mailmuse.formatBar');
  if (stored === '0' || stored === '1') return stored === '1';
  return state.settings?.compose?.formatBar !== false;
}

function toggleFormatBar() {
  const bar = $('#compose-format');
  bar.hidden = !bar.hidden;
  localStorage.setItem('mailmuse.formatBar', bar.hidden ? '0' : '1');
  syncComposeChrome();
  if (!bar.hidden) saveComposeRange();
}

function applyFormat(action) {
  withComposeEditor(() => {
    switch (action) {
      case 'quote': {
        const current = String(document.queryCommandValue('formatBlock') || '').toLowerCase();
        document.execCommand('formatBlock', false, current === 'blockquote' ? 'div' : 'blockquote');
        break;
      }
      case 'clear':
        document.execCommand('removeFormat');
        document.execCommand('formatBlock', false, 'div');
        break;
      case 'strike':
        document.execCommand('strikeThrough');
        break;
      default:
        document.execCommand(action, false, null);
    }
  });
}

function applyColor(kind, value) {
  if (!value) return;
  withComposeEditor(() => {
    document.execCommand(kind === 'hilite' ? 'hiliteColor' : 'foreColor', false, value);
  });
}

function updateFormatState() {
  const editor = composeEditor();
  if (!editor) return;
  let active = [];
  try {
    active = ['bold', 'italic', 'underline', 'strikeThrough', 'insertUnorderedList', 'insertOrderedList'].filter((cmd) => document.queryCommandState(cmd));
  } catch {
    active = [];
  }
  $$('.fmt-btn[data-fmt]', $('#compose-format')).forEach((btn) => {
    const cmd = btn.dataset.fmt;
    const on = active.includes(cmd) || (cmd === 'strike' && active.includes('strikeThrough'));
    btn.classList.toggle('on', on);
  });
}

/* ------------------------------------------------------------- popovers */

const COMPOSE_POPS = ['#send-menu', '#schedule-pop', '#link-pop', '#emoji-pop', '#sign-pop', '#ai-pop'];

function closeComposePops(except = null) {
  COMPOSE_POPS.forEach((selector) => {
    const node = $(selector);
    if (node && node !== except) node.hidden = true;
  });
}

function toggleComposePop(selector) {
  const node = $(selector);
  const open = node.hidden;
  closeComposePops(node);
  node.hidden = !open;
  if (!open) return;
  if (selector === '#emoji-pop') renderEmojiPop();
  if (selector === '#sign-pop') renderSignPop();
  if (selector === '#ai-pop') renderAiPop();
  if (selector === '#schedule-pop') {
    $('#compose-send-at').value = localDatetimeValue(new Date(Date.now() + 60 * 60 * 1000));
  }
  if (selector === '#link-pop') {
    const sel = window.getSelection();
    const selected = sel && !sel.isCollapsed ? String(sel) : '';
    $('#link-url').value = /^https?:\/\//i.test(selected) ? selected : '';
    if (!selected) saveComposeRange();
    setTimeout(() => $('#link-url').focus(), 30);
  }
}

function renderEmojiPop() {
  $('#emoji-pop').innerHTML = EMOJI_SET.map((emoji) => `<button type="button" data-emoji="${emoji}">${emoji}</button>`).join('');
}

function insertEmoji(emoji) {
  withComposeEditor(() => document.execCommand('insertText', false, emoji));
  closeComposePops();
}

function renderSignPop() {
  const configured = state.settings?.compose?.signature || '';
  const accountSig = currentAccount()?.signature || '';
  const items = [];
  if (configured.trim()) items.push({ label: '默认签名', html: signatureHtml(configured) });
  if (accountSig.trim() && accountSig.trim() !== configured.trim()) {
    items.push({ label: t('账号签名（{value}）', { value: currentAccount()?.email || '' }), html: signatureHtml(accountSig) });
  }
  items.push({ label: '移除正文里的签名', html: '' });
  const pop = $('#sign-pop');
  pop._items = items;
  pop.innerHTML = items.map((item, index) => `<button type="button" data-sign="${index}">${esc(item.label)}</button>`).join('');
}

function insertSignature(html) {
  const editor = composeEditor();
  if (!editor) return;
  editor.querySelectorAll('.mm-sign').forEach((node) => node.remove());
  if (!html) {
    toast('已移除签名', 'ok', 2000);
    return;
  }
  const template = document.createElement('template');
  template.innerHTML = html;
  editor.appendChild(template.content.firstElementChild);
  state.compose.signatureHtml = html;
  editor.dataset.empty = composeIsEmpty(editor) ? 'true' : 'false';
}

function renderAiPop() {
  const pop = $('#ai-pop');
  pop.innerHTML =
    '<div class="ai-pop-title">AI 辅助（用你配置的模型）</div>' +
    AI_COMPOSE_ACTIONS.map((action) => `<button type="button" data-ai-action="${action.id}">${esc(action.label)}</button>`).join('');
}

function normalizeUrl(raw) {
  const value = String(raw || '').trim();
  if (!value) return '';
  if (/^(https?:|mailto:|tel:)/i.test(value)) return value;
  if (/^[\w.+-]+@[\w.-]+\.\w+$/.test(value)) return `mailto:${value}`;
  return `https://${value}`;
}

function insertLink() {
  const url = normalizeUrl($('#link-url').value);
  if (!url) {
    toast('请填写链接地址', 'error');
    return;
  }
  withComposeEditor((editor) => {
    const sel = window.getSelection();
    if (!sel || sel.isCollapsed) {
      document.execCommand('insertHTML', false, `<a href="${esc(url)}">${esc(url)}</a>`);
    } else {
      document.execCommand('createLink', false, url);
    }
    editor.querySelectorAll('a[href]').forEach((link) => {
      link.setAttribute('target', '_blank');
      link.setAttribute('rel', 'noopener noreferrer');
    });
  });
  closeComposePops();
}

const readAsDataUrl = (file) =>
  new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result || ''));
    reader.onerror = () => reject(new Error(`读取「${file.name}」失败`));
    reader.readAsDataURL(file);
  });

async function insertImageFile(file) {
  if (!file) return;
  if (file.size > 4 * 1024 * 1024) {
    toast('内嵌图片请控制在 4 MB 以内，大图建议用附件', 'error', 5000);
    return;
  }
  try {
    const dataUrl = await readAsDataUrl(file);
    withComposeEditor(() => {
      document.execCommand(
        'insertHTML',
        false,
        `<img src="${dataUrl}" alt="${esc(file.name)}" style="max-width:100%;height:auto">`,
      );
    });
  } catch (err) {
    toast(err.message, 'error', 5000);
  }
}

async function composeAi(actionId) {
  const action = AI_COMPOSE_ACTIONS.find((item) => item.id === actionId);
  if (!action) return;
  closeComposePops();
  const hint = $('#compose-ai-hint');
  hint.hidden = false;
  hint.textContent = `${action.label}…`;
  try {
    const out = await api('/ai/compose', {
      method: 'POST',
      body: { instruction: action.instruction, subject: $('#compose-subject').value, body: composePlainText() },
    });
    state.compose.aiCandidate = out.body || '';
    hint.innerHTML = `<div class="ai-hint-head">${esc(action.label)} · 建议</div><div class="ai-hint-body">${esc(out.body || '')}</div>
      <div class="pop-actions" style="margin-top:8px">
        <button type="button" class="btn-ghost" data-ai-adopt="0">放弃</button>
        <button type="button" class="btn-primary" data-ai-adopt="1">采用</button>
      </div>`;
  } catch (err) {
    hint.textContent = err.message;
  }
}

function adoptAiText() {
  const text = String(state.compose?.aiCandidate || '');
  if (!text.trim()) return;
  const editor = composeEditor();
  const paragraphs = text
    .replace(/\r\n/g, '\n')
    .split(/\n{2,}/)
    .map((block) => `<div>${esc(block).replace(/\n/g, '<br>')}</div>`)
    .join('');
  editor.innerHTML = paragraphs + (state.compose.signatureHtml || '') + (state.compose.quoteHtml || '');
  editor.dataset.empty = 'false';
  $('#compose-ai-hint').hidden = true;
  toast('已采用模型给的版本', 'ok', 2400);
}

/* ----------------------------------------------------------- compose events */

function bindComposeEvents() {
  const layer = $('#compose');
  const card = $('#compose-card');
  const editor = composeEditor();
  $('#compose-subject').addEventListener('input', queueComposeDraftSave);
  editor.addEventListener('input', queueComposeDraftSave);
  for (const field of ['to', 'cc', 'bcc']) {
    $(`#compose-${field}`).addEventListener('input', queueComposeDraftSave);
    $(`#compose-${field}`).addEventListener('blur', queueComposeDraftSave);
  }

  $('#btn-compose-close').addEventListener('click', closeCompose);
  $('#btn-compose-min').addEventListener('click', () => {
    state.compose.minimized = !state.compose?.minimized;
    syncComposeChrome();
    if (state.compose.minimized) closeComposePops();
  });
  $('#btn-compose-expand').addEventListener('click', () => {
    const side = layer.dataset.mode === 'side';
    layer.dataset.mode = side ? 'modal' : 'side';
    state.compose.minimized = false;
    syncComposeChrome();
  });

  $('#btn-send').addEventListener('click', sendMail);
  // Undo send: the only control on the queue toast.
  $('#undo-cancel').addEventListener('click', cancelUndoSend);
  $('#btn-send-menu').addEventListener('click', () => toggleComposePop('#send-menu'));
  $('#btn-compose-discard').addEventListener('click', discardCompose);
  $('#btn-format-toggle').addEventListener('click', toggleFormatBar);

  $('#btn-compose-cc').addEventListener('click', () => {
    const rows = [$('#compose-cc-row'), $('#compose-bcc-row')];
    const opening = rows[0].hidden;
    rows.forEach((row) => {
      row.hidden = !opening;
    });
    $('#btn-compose-cc').textContent = opening ? '收起抄送' : '抄送 / 密送';
    if (opening) $('#compose-cc').focus();
  });

  // Multi-recipient pills: Enter/Tab/comma/semicolon commit, Backspace on an
  // empty box removes the last one, and a pasted list splits into pills.
  for (const field of ['to', 'cc', 'bcc']) bindChipField(field);

  // Clicking the empty space around a field (or anywhere else) dismisses the
  // suggestion list; the field itself is excluded so a click into it is a
  // no-op rather than a close-then-reopen.
  document.addEventListener('mousedown', (event) => {
    if (!acState.field) return;
    const wrap = chipFieldEl(acState.field);
    if (wrap && !wrap.contains(event.target)) acHide(acState.field);
  });

  // The sender picker is rebuilt on every compose open; keep the selection.
  $('#compose-from').addEventListener('change', (event) => {
    if (!state.compose) return;
    // `accountId#alias` for an alias entry, plain `accountId` for the primary.
    const [id, alias] = String(event.target.value || '').split('#');
    state.compose.accountId = id || null;
    state.compose.fromAlias = alias || '';
  });

  // Formatting. `mousedown` is cancelled on the format buttons so the editor
  // never loses its caret; selects keep normal behaviour and the saved range is
  // restored before the command runs.
  const bar = $('#compose-format');
  bar.addEventListener('mousedown', (event) => {
    if (event.target.closest('[data-fmt]')) event.preventDefault();
  });
  bar.addEventListener('click', (event) => {
    const button = event.target.closest('[data-fmt]');
    if (button) applyFormat(button.dataset.fmt);
  });
  $('#fmt-font').addEventListener('change', (event) => applyFontFamily(event.target.value));
  $('#fmt-size').addEventListener('change', (event) => applyFontSize(Number(event.target.value)));
  $('#fmt-color').addEventListener('input', (event) => applyColor('fore', event.target.value));
  $('#fmt-highlight').addEventListener('input', (event) => applyColor('hilite', event.target.value));

  // Tools
  $('#btn-compose-attach').addEventListener('click', () => $('#compose-file').click());
  $('#btn-compose-image').addEventListener('click', () => $('#compose-image').click());
  $('#compose-file').addEventListener('change', (event) => {
    addComposeFiles(event.target.files);
    event.target.value = '';
  });
  $('#compose-image').addEventListener('change', (event) => {
    insertImageFile(event.target.files?.[0]);
    event.target.value = '';
  });
  $('#btn-compose-link').addEventListener('click', () => toggleComposePop('#link-pop'));
  $('#btn-compose-emoji').addEventListener('click', () => toggleComposePop('#emoji-pop'));
  $('#btn-compose-sign').addEventListener('click', () => toggleComposePop('#sign-pop'));
  $('#btn-compose-ai').addEventListener('click', () => toggleComposePop('#ai-pop'));
  $('#btn-compose-mic').addEventListener('click', () => startDictation(editor));

  $('#link-pop').addEventListener('click', (event) => {
    const action = event.target.closest('[data-link-action]')?.dataset.linkAction;
    if (!action) return;
    if (action === 'cancel') closeComposePops();
    else insertLink();
  });
  $('#link-url').addEventListener('keydown', (event) => {
    if (event.key === 'Enter') {
      event.preventDefault();
      insertLink();
    }
  });
  $('#emoji-pop').addEventListener('click', (event) => {
    const button = event.target.closest('[data-emoji]');
    if (button) insertEmoji(button.dataset.emoji);
  });
  $('#sign-pop').addEventListener('click', (event) => {
    const button = event.target.closest('[data-sign]');
    if (!button) return;
    const item = ($('#sign-pop')._items || [])[Number(button.dataset.sign)];
    insertSignature(item ? item.html : '');
    closeComposePops();
  });
  $('#ai-pop').addEventListener('click', (event) => {
    const button = event.target.closest('[data-ai-action]');
    if (button) composeAi(button.dataset.aiAction);
  });
  $('#compose-ai-hint').addEventListener('click', (event) => {
    if (event.target.closest('[data-ai-adopt="1"]')) adoptAiText();
    else if (event.target.closest('[data-ai-adopt="0"]')) $('#compose-ai-hint').hidden = true;
  });

  $('#send-menu').addEventListener('click', (event) => {
    const mode = event.target.closest('[data-send-mode]')?.dataset.sendMode;
    if (!mode) return;
    if (mode === 'draft') {
      saveComposeDraft();
    } else if (mode === 'schedule') {
      closeComposePops($('#schedule-pop'));
      $('#schedule-pop').hidden = false;
      $('#compose-send-at').value = localDatetimeValue(new Date(Date.now() + 60 * 60 * 1000));
    }
  });
  $('#schedule-pop').addEventListener('click', (event) => {
    const mode = event.target.closest('[data-send-mode]')?.dataset.sendMode;
    if (mode === 'schedule-cancel') closeComposePops();
    else if (mode === 'schedule-ok') scheduleCompose();
  });

  // Editor state: placeholder, discard guard, caret memory.
  editor.addEventListener('input', () => {
    editor.dataset.empty = composeIsEmpty(editor) ? 'true' : 'false';
    $('#btn-compose-discard').disabled = !composeHasAnyContent(editor);
  });
  editor.addEventListener('keyup', saveComposeRange);
  editor.addEventListener('mouseup', saveComposeRange);
  editor.addEventListener('paste', () => setTimeout(saveComposeRange, 0));
  editor.addEventListener('keydown', (event) => {
    if ((event.metaKey || event.ctrlKey) && event.key === 'Enter') {
      event.preventDefault();
      sendMail();
    }
  });

  // Drop onto the composer: a lone image goes inline, everything else becomes
  // an attachment chip.
  card.addEventListener('dragover', (event) => {
    event.preventDefault();
    card.classList.add('dropping');
  });
  card.addEventListener('dragleave', (event) => {
    if (event.target === card) card.classList.remove('dropping');
  });
  card.addEventListener('drop', (event) => {
    event.preventDefault();
    card.classList.remove('dropping');
    addDroppedComposeFiles(event.dataTransfer?.files || []);
  });

  $('#compose-files').addEventListener('click', (event) => {
    const remove = event.target.closest('[data-drop-att]');
    if (!remove) return;
    state.compose.files.splice(Number(remove.dataset.dropAtt), 1);
    renderComposeFiles();
  });

  // A click anywhere else dismisses the popovers.
  document.addEventListener('click', (event) => {
    if ($('#compose').hidden) return;
    if (event.target.closest('.pop') || event.target.closest('.tool-wrap') || event.target.closest('.send-split')) return;
    closeComposePops();
  });
}

/* ----------------------------------------------------------------- settings */

function openSettings(tab = 'accounts') {
  state.settingsTab = tab;
  $('#settings-modal').hidden = false;
  renderSettings(tab);
}

function closeSettings() {
  editingShortcut = '';
  $('#settings-modal').hidden = true;
}

function renderSettings(tab) {
  if (tab !== 'shortcuts') editingShortcut = '';
  state.settingsTab = tab;
  $$('.settings-tab').forEach((b) => b.classList.toggle('active', b.dataset.tab === tab));
  const body = $('#settings-body');
  if (tab === 'general') return renderGeneralSettings(body);
  if (tab === 'security') return renderSecuritySettings(body);
  if (tab === 'network') return renderNetworkSettings(body);
  if (tab === 'accounts') return renderAccountSettings(body);
  if (tab === 'notifications') return renderNotificationSettings(body);
  if (tab === 'models') return renderModelSettings(body);
  if (tab === 'translation') return renderTranslationSettings(body);
  if (tab === 'voice') return renderVoiceSettings(body);
  if (tab === 'compose') return renderComposeSettings(body);
  if (tab === 'appearance') return renderAppearanceSettings(body);
  if (tab === 'language') return renderLanguageSettings(body);
  if (tab === 'shortcuts') return renderShortcutSettings(body);
  return renderAbout(body);
}

function renderNotificationSettings(body) {
  body.innerHTML = `
    <h3>${t('通知')}</h3>
    <label class="switch">
      <input type="checkbox" id="notification-new-mail-sound" ${state.settings?.sync?.newMailSound !== false ? 'checked' : ''}>
      <span class="track"></span>
      <span><span class="label">${t('新邮件提示音')}</span><span class="desc">${t('关闭声音后，仍会显示桌面通知。')}</span></span>
    </label>`;
}

function renderGeneralSettings(body) {
  body.innerHTML = `
    <h3>${t('常规')}</h3>
    <label class="switch">
      <input type="checkbox" id="startup-enabled" ${state.settings?.startWithSystem ? 'checked' : ''}>
      <span class="track"></span>
      <span><span class="label">${t('开机自启')}</span><span class="desc">${t('登录 Windows 后自动启动 MailMuse，默认关闭。')}</span></span>
    </label>`;
}

function renderSecuritySettings(body) {
  const level = state.vault?.level || 'convenient';
  body.innerHTML = `
    <h3>安全与加密</h3>
    <p class="sub" style="margin-top:0">本地邮件、账号令牌、草稿、设置和附件都以加密格式保存。安全等级决定数据密钥如何保管与何时解锁。</p>
    <label class="field" style="display:grid;gap:7px;max-width:420px">
      <span>安全等级</span>
      <select id="security-level">
        <option value="convenient" ${level === 'convenient' ? 'selected' : ''}>便捷 · 系统凭据库自动解锁</option>
        <option value="portable" ${level === 'portable' ? 'selected' : ''}>便携 · 主密码，可迁移数据目录</option>
        <option value="strict" ${level === 'strict' ? 'selected' : ''}>严格 · 主密码与 5 分钟空闲锁定</option>
      </select>
    </label>
    <p class="help" id="security-level-help">${level === 'strict'
      ? '主密码保护数据密钥；5 分钟没有鼠标或键盘操作后锁定，并暂停后续后台收信。'
      : level === 'portable'
        ? '主密码保护数据密钥；启动时需要输入密码。将加密数据目录复制到其他设备后，可用同一主密码解锁。'
        : '操作系统凭据库保护数据密钥，启动后自动解锁并支持后台收信。密钥与当前操作系统用户账户关联。'}</p>
    <div id="security-password-fields" ${level === 'convenient' ? 'hidden' : ''} style="gap:10px;max-width:420px;margin-top:14px">
      <label class="field" style="display:grid;gap:7px">新主密码<input id="security-password" type="password" autocomplete="new-password" minlength="12" maxlength="1024" placeholder="至少 12 个字符"></label>
      <label class="field" style="display:grid;gap:7px">确认新主密码<input id="security-confirm" type="password" autocomplete="new-password" minlength="12" maxlength="1024"></label>
    </div>
    <p class="vault-warning" id="security-warning" style="max-width:520px">忘记便携/严格模式的主密码后，MailMuse 无法重置或恢复数据。请安全保存主密码和数据目录备份。</p>
    <div class="row-flex" style="gap:8px;margin-top:14px">
      <button class="btn-secondary" data-acc-action="save-security">保存安全等级</button>
      <button class="btn-secondary" data-acc-action="lock-vault">立即锁定</button>
    </div>`;
  $('#security-level')?.addEventListener('change', () => {
    const selected = $('#security-level').value;
    $('#security-password-fields').hidden = selected === 'convenient';
    const help = $('#security-level-help');
    if (help) help.textContent = selected === 'strict'
      ? '主密码保护数据密钥；5 分钟没有鼠标或键盘操作后锁定，并暂停后续后台收信。'
      : selected === 'portable'
        ? '主密码保护数据密钥；启动时需要输入密码。将加密数据目录复制到其他设备后，可用同一主密码解锁。'
        : '操作系统凭据库保护数据密钥，启动后自动解锁并支持后台收信。密钥与当前操作系统用户账户关联。';
  });
}

function renderNetworkSettings(body) {
  const net = state.settings?.network || { mode: 'system', protocol: 'http', host: '', port: 0, username: '', password: '' };
  const proxyPasswordConfigured = Boolean(net.password?.configured);
  const proxyPasswordHint = net.password?.hint || '';
  body.innerHTML = `
    <h4>${t('网络代理')}</h4>
    <p class="sub" style="margin-top:0">应用发出的全部连接（OAuth 换令牌、IMAP/POP3/SMTP 收发、AI、翻译）共用这里的代理。<strong>浏览器能打开授权页但应用一直失败</strong>，多半是代理没有跟上。保存立即生效，无需重启。</p>
    <div class="row-flex" style="gap:8px;margin:4px 0 8px">
      <select id="network-mode" style="max-width:180px">
        <option value="system" ${net.mode === 'system' ? 'selected' : ''}>跟随系统代理</option>
        <option value="direct" ${net.mode === 'direct' ? 'selected' : ''}>直连（不走代理）</option>
        <option value="custom" ${net.mode === 'custom' ? 'selected' : ''}>自定义代理</option>
      </select>
      <button class="btn-secondary" data-acc-action="save-network">${icon('check')}保存网络设置</button>
    </div>
    <div id="network-custom" ${net.mode === 'custom' ? '' : 'hidden'} style="margin:8px 0 16px">
      <div class="row-flex" style="gap:8px;margin:4px 0">
        <select id="network-protocol" style="max-width:120px">
          <option value="http" ${net.protocol === 'http' ? 'selected' : ''}>http</option>
          <option value="socks5h" ${net.protocol === 'socks5h' ? 'selected' : ''}>socks5h</option>
        </select>
        <input id="network-host" placeholder="代理主机，如 127.0.0.1" autocomplete="off" spellcheck="false" value="${esc(net.host)}">
        <input id="network-port" placeholder="端口" type="number" min="1" max="65535" style="max-width:100px" value="${net.port ? esc(String(net.port)) : ''}">
      </div>
      <div class="row-flex" style="gap:8px;margin:4px 0">
        <input id="network-user" placeholder="账号（可选）" autocomplete="off" spellcheck="false" value="${esc(net.username)}">
        <input id="network-pass" type="password" placeholder="${proxyPasswordConfigured ? t('已配置（{value}），留空保持', { value: proxyPasswordHint }) : t('密码（可选）')}" autocomplete="new-password" value="">
      </div>
      <label class="check-line"><input id="network-clear-pass" type="checkbox"> 清除已保存的代理密码</label>
      <div class="help">socks5h 表示由代理服务器远程解析域名（推荐）；http 模式通过 CONNECT 建立隧道。收发邮件走同一代理隧道，TLS 证书始终按原始域名校验。</div>
    </div>
  `;
}

function renderAccountSettings(body) {
  // OAuth 回调：桌面版在发起授权时才绑定一个随机空闲的本地回环端口，启动时
  // 并不存在一个「固定回调地址」可以展示，所以绝不渲染后端给的占位串
  // （形如 `http://localhost:/callback`，端口为空），只给用户明确的说明文案。
  // 凭据现在有内置兜底（Thunderbird 的公开桌面客户端），所以下面两个按钮
  // 永远可点：留空就是走内置通道，填了才走用户自己的注册。
  const oauthCfg = state.settings?.oauth || {};
  const oauthProviders = state.oauth?.providers || {};
  const channelOf = (key) => {
    const source = oauthProviders[key]?.source || 'builtin';
    return source === 'settings' ? '自定义 Client ID' : source === 'env' ? '环境变量 Client ID' : '内置通道';
  };
  const googleSecretSaved = Boolean(oauthCfg.googleClientSecret?.configured);
  const msSecretSaved = Boolean(oauthCfg.microsoftClientSecret?.configured);
  // MAPI 探测改为用户意图驱动（点测试/添加时才探测），启动时不再自动弹窗。
  // 这里只做「已可用 / 不可用 / 未检测」三态展示，选项始终可选，让用户能主动触发探测。
  const mapiReady = Boolean(state.capabilities?.mapi);
  const mapiChip = mapiReady
    ? { cls: '', text: 'MAPI（本机 Outlook）', warn: false }
    : state.capabilities?.mapiChecked
      ? { cls: 'off', text: 'MAPI（未检测到 Outlook）', warn: true }
      : { cls: '', text: 'MAPI（未检测，点「测试连接」探测）', warn: false };
  body.innerHTML = `
    <h3>${t('账号与协议')}</h3>
    <p class="sub">密码与令牌只保存在本机的 data/settings.json（权限 0600），不经过任何中转服务器。</p>

    <h4>${t('已连接')}</h4>
    ${state.accounts
      .map(
        (a) => `<div class="account-card">
        <span class="avatar" style="${avatarStyle(a.email)}">${esc(initials(a.displayName, a.email))}</span>
        <div class="info">
          <div class="name">${esc(a.displayName || a.email)}</div>
          <div class="meta">${esc(a.providerName)} · ${esc(a.email)} · ${esc(relativeTime(a.lastSyncAt) || '尚未同步')}</div>
          <div class="protocol-grid">${(a.capabilities || [])
            .map((c) => `<span class="protocol">${esc(c.toUpperCase())}</span>`)
            .join('')}</div>
        </div>
        <span class="status-pill ${esc(a.status)}">${a.status === 'ok' ? '正常' : esc(a.statusMessage || a.status)}</span>
        <button class="icon-btn sm" data-acc-action="sync" data-id="${esc(a.id)}" title="同步">${icon('refresh')}</button>
        <button class="icon-btn sm" data-acc-action="test" data-id="${esc(a.id)}" title="测试连接">${icon('bolt')}</button>
        <button class="icon-btn sm" data-acc-action="delete" data-id="${esc(a.id)}" title="移除">${icon('trash')}</button>
      </div>`,
      )
      .join('') || '<div class="notice">还没有账号。下面可以用 OAuth 或 IMAP 授权码登录。</div>'}

    <h4>${t('OAuth 一键登录')}</h4>
    <p class="sub" style="margin-top:0">已内置可用的公开客户端通道（Thunderbird 的桌面端 Client ID），<strong>装好就能直接点下面的按钮登录</strong>，不需要先创建 Google Cloud 项目或 Azure 应用。想把邮件授权记在自己的应用名下时，再填下方的 Client ID 覆盖内置通道；凭据只存在本机 data/settings.json。</p>
    <div class="grid-2">
      <div class="field">
        <label>Google Client ID（高级）</label>
        <input id="oauth-google-id" placeholder="留空则默认使用内置通道（推荐）" autocomplete="off" spellcheck="false" value="${esc(oauthCfg.googleClientId || '')}">
      </div>
      <div class="field">
        <label>Google Client Secret（可选）</label>
        <input id="oauth-google-secret" type="password" autocomplete="off"
          placeholder="${googleSecretSaved ? '已保存，留空则不修改' : '内置通道自动带上；自定义 Web 客户端才需要'}">
      </div>
    </div>
    <div class="grid-2">
      <div class="field">
        <label>Microsoft Client ID（高级）</label>
        <input id="oauth-ms-id" placeholder="留空则默认使用内置通道（推荐）" autocomplete="off" spellcheck="false" value="${esc(oauthCfg.microsoftClientId || '')}">
      </div>
      <div class="field">
        <label>Microsoft Client Secret（可选）</label>
        <input id="oauth-ms-secret" type="password" autocomplete="off"
          placeholder="${msSecretSaved ? '已保存，留空则不修改' : '公共客户端走纯 PKCE，无需填写'}">
      </div>
    </div>
    <div class="field" style="max-width:520px;margin-bottom:14px">
      <label for="oauth-state-mode">${t('OAuth state 校验模式')}</label>
      <select id="oauth-state-mode">
        <option value="standard" ${oauthCfg.strictStateValidation !== true ? 'selected' : ''}>${t('普通模式（推荐）')}</option>
        <option value="strict" ${oauthCfg.strictStateValidation === true ? 'selected' : ''}>${t('严格模式')}</option>
      </select>
      <div class="help">${t('普通模式允许自动或手动回调的 state 缺失或被改写；授权码仍须通过 PKCE 和身份令牌 nonce 验证。严格模式要求 state 完全匹配。')}</div>
    </div>
    <div class="row-flex" style="gap:8px;margin:4px 0 16px">
      <button class="btn-secondary" data-acc-action="save-oauth">${icon('check')}${t('保存 OAuth 设置')}</button>
      <span class="sub" style="margin:0">Google：${channelOf('google')} · Microsoft：${channelOf('microsoft')}</span>
    </div>
    <div class="oauth-row">
      <button class="oauth-btn" data-oauth="google">
        <span class="logo" style="background:#ea4335">G</span>
        <span>使用 Google 登录<span class="small">Gmail / Workspace · ${channelOf('google')}</span></span>
      </button>
      <button class="oauth-btn" data-oauth="microsoft">
        <span class="logo" style="background:#0f6cbd">M</span>
        <span>使用 Microsoft 登录<span class="small">Outlook / Microsoft 365 · ${channelOf('microsoft')}</span></span>
      </button>
    </div>
    <details class="oauth-manual">
      <summary>浏览器卡住未自动返回？手动粘贴回调链接</summary>
      <div class="field">
        <label for="oauth-manual-url">浏览器地址栏里那条 <code>http://localhost:…</code> 链接</label>
        <div class="row-flex" style="gap:8px;margin:0">
          <input id="oauth-manual-url" placeholder="http://localhost:52341/callback?state=…&code=…" autocomplete="off" spellcheck="false">
          <button class="btn-secondary" data-acc-action="oauth-manual">${icon('check')}完成登录</button>
        </div>
        <div class="help">${t('先点上面的登录按钮，等浏览器地址栏变成 localhost 链接后，把整条地址复制到这里。')} ${t('回调必须来自当前 3 分钟内的登录。普通模式允许 state 缺失或被改写，但 PKCE 与身份令牌 nonce 仍会验证；严格模式要求 state 完全匹配。过期后请重新登录。')}</div>
      </div>
    </details>
    <div class="field" style="margin-top:12px">
      ${isTauri
        ? `<label>OAuth 回调</label>
          <div class="help"><code>http://localhost:&lt;随机空闲端口&gt;/callback</code>（授权时自动监听）：点击登录后应用临时绑定一个本地回环端口接收回调，结束或 3 分钟超时后立即释放，无需手工配置。
          自己注册应用时，重定向 URI 只需登记 <code>http://localhost</code>——回环地址的端口允许变化（RFC 8252）。
          授权页面由应用直接调用系统默认浏览器打开；若没有自动弹出，检查默认浏览器是否拦截了跳转。</div>`
        : `<label>OAuth 回调</label>
          <div class="help">当前是浏览器演示模式，没有本地后端，OAuth 登录不可用；请通过桌面应用（Tauri）使用，届时回调为 <code>http://localhost:&lt;随机空闲端口&gt;/callback</code>（授权时自动监听）。</div>`}
    </div>

    <h4>${t('IMAP / POP3 / EWS 登录')}</h4>
    <div class="grid-2">
      <div class="field">
        <label>${t('服务商')}</label>
        <select id="acc-provider">${state.providers
          .map((p) => `<option value="${esc(p.id)}">${esc(p.name)}</option>`)
          .join('')}</select>
      </div>
      <div class="field">
        <label>${t('邮箱地址')}</label>
        <div class="input-with-btn">
          <input id="acc-email" placeholder="you@your-domain.com" autocomplete="username" spellcheck="false">
          <button class="mini-btn solid" data-acc-action="discover" title="autoconfig / SRV / Exchange">${t('自动检测')}</button>
        </div>
        <div class="help">填入任意自有域名邮箱，离开输入框就会自动探测服务器与端口。</div>
      </div>
    </div>
    <div class="discover-box" id="acc-discover" hidden></div>
    <div class="field">
      <label>${t('密码 / 授权码')}</label>
      <input id="acc-password" type="password" placeholder="163 / QQ 请用客户端授权码" autocomplete="current-password">
      <div class="help" id="acc-password-scope"></div>
      <div class="help" id="acc-hint"></div>
    </div>
    <div class="grid-3">
      <div class="field" data-account-protocols="imap"><label>IMAP · ${t('服务器')}</label><input id="acc-imap-host" placeholder="imap.example.com"></div>
      <div class="field" data-account-protocols="imap"><label>${t('端口')}</label><input id="acc-imap-port" placeholder="993" value="993"></div>
      <div class="field"><label>${t('收信协议')}</label>
        <select id="acc-transport">
          <option value="imap">IMAP</option>
          <option value="pop3">POP3</option>
          <option value="ews">EWS（Exchange）</option>
          <option value="mapi">${mapiReady ? 'MAPI（本机 Outlook）' : esc(mapiChip.text)}</option>
        </select>
      </div>
    </div>
    <div class="grid-3" data-account-protocols="pop3">
      <div class="field"><label>POP3 · ${t('服务器')}</label><input id="acc-pop3-host" placeholder="pop.example.com"></div>
      <div class="field"><label>${t('端口')}</label><input id="acc-pop3-port" placeholder="995" value="995"></div>
      <div class="field"><label>POP3 · ${t('加密')}</label>
        <select id="acc-pop3-secure">
          <option value="tls">SSL / TLS（995）</option>
          <option value="starttls">STARTTLS（110）</option>
          <option value="plain">不加密</option>
        </select>
      </div>
    </div>
    <div class="grid-3" data-account-protocols="imap pop3">
      <div class="field"><label>SMTP · ${t('服务器')}</label><input id="acc-smtp-host" placeholder="smtp.example.com"></div>
      <div class="field"><label>${t('端口')}</label><input id="acc-smtp-port" placeholder="465" value="465"></div>
      <div class="field"><label>SMTP · ${t('加密')}</label>
        <select id="acc-smtp-secure">
          <option value="tls">SSL / TLS（465）</option>
          <option value="starttls">STARTTLS（587）</option>
          <option value="plain">不加密（仅内网中继）</option>
        </select>
      </div>
    </div>
    <div class="field" data-account-protocols="ews"><label>${t('EWS 地址')}</label><input id="acc-ews" placeholder="https://mail.corp.com/EWS/Exchange.asmx"></div>
    <div class="field" data-account-protocols="ews">
      <label for="acc-ews-username">${t('EWS 登录用户名（可选）')}</label>
      <input id="acc-ews-username" placeholder="${esc(t('留空使用邮箱地址'))}" autocomplete="username" spellcheck="false">
    </div>
    <button class="btn-primary" data-acc-action="create">${icon('plus')}${t('添加账号')}</button>

    <h4>${t('收信与同步')}</h4>
    <label class="switch"><input type="checkbox" id="sync-idle" ${state.settings?.sync?.idle !== false ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">实时收信（IMAP IDLE / EWS 流式推送）</span><span class="desc">IMAP 常驻一条 IDLE、Exchange 常驻一条 StreamingSubscription，新邮件到达立即刷新；服务器不支持时自动退回轮询</span></span></label>
    <label class="switch"><input type="checkbox" id="sync-mark-read" ${state.settings?.sync?.markReadOnOpen !== false ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">打开会话时标记已读</span><span class="desc">只影响最后一封未读</span></span></label>
    <div class="grid-2">
      <div class="field"><label>首次同步拉取封数</label><input id="sync-limit" type="number" min="20" max="1000" value="${Number(state.settings?.sync?.initialLimit) || 120}"></div>
      <div class="field" style="display:flex;align-items:flex-end"><button class="btn-secondary" data-acc-action="save-sync">保存同步设置</button></div>
    </div>

    <h4>${t('协议支持情况')}</h4>
    <div class="protocol-grid">
      <span class="protocol">IMAP4rev1 + IDLE</span>
      <span class="protocol">SMTP (TLS / STARTTLS / 明文)</span>
      <span class="protocol">POP3 (TLS)</span>
      <span class="protocol">OAuth2 + PKCE</span>
      <span class="protocol">EWS (SOAP + 流式推送)</span>
      <span class="protocol ${mapiChip.cls}">${mapiChip.text}</span>
    </div>
    <div class="notice ${mapiChip.warn ? 'warn' : ''}" style="margin-top:12px">${icon('alert')}
      <span>${esc(state.capabilities?.mapiNote || '')}</span>
    </div>`;

  const providerSelect = $('#acc-provider');
  let manualServers = false;
  const applyPreset = () => {
    const p = state.providers.find((x) => x.id === providerSelect.value);
    if (!p) return;
    fillAccountServers(p);
    $('#acc-hint').textContent = p.hint || '';
    if (p.capabilities?.includes('ews') && !p.capabilities?.includes('imap')) $('#acc-transport').value = 'ews';
    else $('#acc-transport').value = 'imap';
    updateAccountProtocolFields();
  };
  providerSelect?.addEventListener('change', () => {
    resetDiscovery();
    manualServers = providerSelect.value !== 'custom';
    applyPreset();
  });
  resetDiscovery();
  applyPreset();

  for (const field of ['imap-host', 'imap-port', 'pop3-host', 'pop3-port', 'pop3-secure', 'smtp-host', 'smtp-port', 'smtp-secure', 'ews']) {
    $(`#acc-${field}`).addEventListener('input', () => {
      manualServers = true;
      if (state.discovering) resetDiscovery();
    });
  }
  $('#acc-transport').addEventListener('change', (event) => {
    if (state.discovery?.protocols?.length) selectDiscoveredProtocol(event.target.value);
    else updateAccountProtocolFields();
  });

  const emailInput = $('#acc-email');
  emailInput.addEventListener('input', () => {
    const email = emailInput.value.trim();
    if ((state.discovering && state.discovering !== email) ||
        (state.discoveryEmail && state.discoveryEmail !== email)) {
      if (state.discoveryEmail && !manualServers) {
        fillAccountServers({});
        $('#acc-hint').textContent = '';
      }
      resetDiscovery();
      $('#acc-ews-username').value = '';
    }
  });
  emailInput?.addEventListener('blur', () => {
    const email = emailInput.value.trim();
    const domain = email.split('@').at(-1)?.toLowerCase();
    if (manualServers || !domain?.includes('.') || state.discoveryEmail === email) return;
    if (providerSelect.value === 'gmail' && ['gmail.com', 'googlemail.com'].includes(domain)) return;
    runDiscover({ auto: true });
  });
}

/* -------------------------------------------------- server auto-discovery */

const PROTOCOL_LABELS = { imap: 'IMAP', pop3: 'POP3', ews: 'EWS（Exchange）' };
const SOURCE_LABELS = {
  autoconfig: 'Mozilla Autoconfig',
  srv: 'DNS SRV',
  exchange: 'Exchange Autodiscover',
  guess: '主机名探测',
  none: '未识别',
};

const protocolLabel = (key) => PROTOCOL_LABELS[key] || key.toUpperCase();
const sourceLabel = (key) => SOURCE_LABELS[key] || key || '未知';

function levelRow(level) {
  return `<div class="discover-level ${level.ok ? 'ok' : ''}">
    <span class="lv">L${level.level}</span>
    <span class="lv-title">${esc(level.title)}</span>
    <span class="lv-detail">${esc(level.detail)}</span>
  </div>`;
}

function resetDiscovery() {
  state.discoverSeq += 1;
  state.discovering = '';
  state.discovery = null;
  state.discoveryEmail = '';
  state.discoveryPick = '';
  $('#acc-discover').hidden = true;
}

async function runDiscover({ auto = false } = {}) {
  const emailInput = $('#acc-email');
  const email = emailInput?.value.trim() || '';
  if (!/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(email)) {
    if (!auto) toast('先填一个完整的邮箱地址，例如 you@your-domain.com', 'error');
    return;
  }
  // A probe run now takes up to a few seconds, so overlapping runs are easy to
  // trigger (blur fires one, then the button). Probing the same address twice
  // in parallel would double the SYN burst we work hard to avoid, so the second
  // request is dropped; a run for a *different* address supersedes the first and
  // only the latest result is allowed to paint.
  if (state.discovering === email) return;
  const seq = ++state.discoverSeq;
  state.discovering = email;
  if (auto && $('#acc-provider').value === 'gmail') {
    $('#acc-provider').value = 'custom';
    fillAccountServers({});
    $('#acc-hint').textContent = '';
  }

  const box = $('#acc-discover');
  const isCurrent = () => state.discoverSeq === seq && $('#acc-email') === emailInput &&
    emailInput.value.trim() === email && !$('#settings-modal')?.hidden;
  box.hidden = false;
  box.innerHTML = `<div class="discover-loading"><span class="spinner"></span>正在探测 autoconfig → DNS SRV → Exchange → 常见主机名…（通常 1–3 秒）</div>`;
  try {
    const result = await api(`/discover?email=${encodeURIComponent(email)}`);
    if (!isCurrent()) return;
    const protocols = result.protocols || [];
    const pick = protocols.includes('imap') ? 'imap' : protocols[0];
    state.discovery = result;
    state.discoveryEmail = email;
    state.discoveryPick = pick || '';
    if (pick || result.smtp) {
      $('#acc-provider').value = 'custom';
      fillAccountServers(result);
      if (pick) $('#acc-transport').value = pick;
      updateAccountProtocolFields();
      $('#acc-hint').textContent = pick
        ? '已填入探测到的服务器。请选择收信协议并填写密码 / 授权码。'
        : '已填入 SMTP 服务器，请手动设置收信服务器。';
    }
    renderDiscovery(result);
    if (protocols.length) {
      toast(t('已识别 {value}，请确认收信协议', { value: protocols.map(protocolLabel).join(' / ') }), 'ok', 4200);
    } else {
      toast('没有自动识别到服务器，请手动填写', 'error', 6000);
    }
  } catch (err) {
    if (!isCurrent()) return;
    box.innerHTML = `<div class="discover-head error">${icon('alert')} ${esc(err.message)}</div>`;
  } finally {
    if (state.discoverSeq === seq) state.discovering = '';
  }
}

function renderDiscovery(result) {
  const box = $('#acc-discover');
  const protocols = result.protocols || [];
  const levels = (result.levels || []).map(levelRow).join('');
  box.hidden = false;

  if (!protocols.length) {
    box.innerHTML = `
      <div class="discover-head error">${icon('alert')} 没有自动识别到收信服务器</div>
      <div class="discover-summary">${result.smtp ? discoverySummary(result) : esc(result.note || '请手动填写服务器地址，或确认域名已发布 autoconfig / SRV 记录。')}</div>
      <details class="discover-details"><summary>探测过程</summary>${levels}</details>`;
    return;
  }

  const pick = state.discoveryPick;
  box.innerHTML = `
    <div class="discover-head">${icon('bolt')} 已自动识别
      <span class="discover-meta">来源 ${esc(sourceLabel(result.source))} · ${Number(result.elapsedMs) || 0} ms</span>
    </div>
    <div class="proto-tabs">
      ${protocols.map((key) => `<button type="button" class="proto-tab ${key === pick ? 'active' : ''}" data-proto="${esc(key)}">${esc(protocolLabel(key))}</button>`).join('')}
    </div>
    <div class="discover-summary">${discoverySummary(result, pick)}</div>
    <details class="discover-details"><summary>探测过程（4 级）</summary>${levels}</details>`;
}

function discoverySummary(result, pick) {
  const rows = [];
  const server = result[pick];
  if (server) {
    if (pick === 'ews') rows.push(`EWS：${server.url}`);
    else rows.push(`${protocolLabel(pick)}：${server.host}:${server.port} · ${socketLabel(server)}`);
  }
  if (result.smtp && (!pick || pick === 'imap' || pick === 'pop3')) {
    rows.push(`SMTP：${result.smtp.host}:${result.smtp.port} · ${socketLabel(result.smtp)}`);
  }
  if (result.username) rows.push(t('用户名：{value}', { value: result.username }));
  return rows.map((line) => `<div>${esc(line)}</div>`).join('');
}

function updateAccountProtocolFields() {
  const transport = $('#acc-transport').value;
  const scope = transport === 'ews' || transport === 'mapi' ? transport : 'standard';
  const password = $('#acc-password');
  if (password.dataset.scope && password.dataset.scope !== scope) password.value = '';
  password.dataset.scope = scope;
  password.disabled = transport === 'mapi';
  $('#acc-password-scope').textContent = {
    standard: t('请填写 IMAP / POP3 / SMTP 的密码或授权码。'),
    ews: t('请填写 EWS（Exchange）的密码。'),
    mapi: '',
  }[scope];
  document.querySelectorAll('[data-account-protocols]').forEach((field) => {
    field.hidden = !field.dataset.accountProtocols.split(' ').includes(transport);
  });
}

function socketLabel(server) {
  if (server.plain) return '不加密';
  return server.secure ? 'SSL / TLS' : 'STARTTLS';
}

function fillAccountServers(config) {
  for (const key of ['imap', 'pop3', 'smtp']) {
    const server = config[key];
    $(`#acc-${key}-host`).value = server?.host || '';
    $(`#acc-${key}-port`).value = server?.host ? server.port || '' : '';
    if (key !== 'imap') {
      $(`#acc-${key}-secure`).value = server?.plain ? 'plain' : server?.secure === false ? 'starttls' : 'tls';
    }
  }
  $('#acc-ews').value = config.ews?.url || '';
}

function selectDiscoveredProtocol(pick) {
  if (!state.discovery) return;
  const box = $('#acc-discover');
  const summary = box.querySelector('.discover-summary');
  if (!state.discovery.protocols?.length || !summary) return;
  state.discoveryPick = pick;
  $('#acc-transport').value = pick;
  updateAccountProtocolFields();
  box.querySelectorAll('[data-proto]').forEach((btn) => btn.classList.toggle('active', btn.dataset.proto === pick));
  summary.innerHTML = discoverySummary(state.discovery, pick);
}

function renderModelSettings(body) {
  const ai = state.settings.ai;
  const active = ai.providers[ai.activeProvider] || {};
  const meta = state.aiProviders.find((p) => p.id === ai.activeProvider) || {};
  const consentEndpoint = modelConsentEndpoint(active.baseUrl, meta.defaultBaseUrl);
  const hasConsent = ai.mailContentConsentProvider === ai.activeProvider
    && ai.mailContentConsentEndpoint === consentEndpoint;
  body.innerHTML = `
    <h3>${t('AI 模型（BYOK）')}</h3>
    <p class="sub">邮件正文会由本机直接发送到你选择的模型服务。Ollama 可在本机运行；云服务适用其自身的隐私政策。</p>

    <h4>${t('选择提供方')}</h4>
    <div id="model-list">
      ${state.aiProviders
        .map(
          (p) => `<div class="model-card ${p.id === ai.activeProvider ? 'active' : ''}" data-model-provider="${esc(p.id)}">
        <div class="head"><strong>${esc(p.label)}</strong>
          <span class="badge-key ${ai.providers[p.id]?.keyConfigured || !p.needsKey ? 'ok' : ''}">${
            !p.needsKey ? '免密钥' : ai.providers[p.id]?.keyConfigured ? `已保存 ${esc(ai.providers[p.id].keyHint || '')}` : '未配置 Key'
          }</span>
        </div>
        <div class="note">${esc(p.note)}</div>
      </div>`,
        )
        .join('')}
    </div>

    <h4>${esc(meta.label || ai.activeProvider)} 配置</h4>
    <div class="field">
      <label>API Key ${meta.needsKey ? '' : '（本地模型不需要）'}</label>
      <input id="model-key" type="password" placeholder="${active.keyConfigured ? '已保存，留空则不修改' : 'sk-…'}" autocomplete="off">
      <div class="help">仅保存在本机。界面永远不会把已保存的 Key 回传。</div>
    </div>
    <div class="grid-2">
      <div class="field">
        <label>Base URL</label>
        <input id="model-base" value="${esc(active.baseUrl || '')}" placeholder="${esc(meta.defaultBaseUrl || '')}">
      </div>
      <div class="field">
        <label>模型</label>
        <input id="model-name" value="${esc(active.model || '')}" list="model-suggestions">
        <datalist id="model-suggestions">${(meta.suggestedModels || []).map((m) => `<option value="${esc(m)}">`).join('')}</datalist>
        <div id="model-discovered" class="help" aria-live="polite">拉取列表后，可在这里选择服务端实际提供的模型。</div>
      </div>
    </div>
    <div class="row-flex" style="gap:8px;margin-bottom:16px">
      <button class="btn-secondary" data-model-action="fetch">${icon('refresh')}拉取模型列表</button>
      <button class="btn-secondary" data-model-action="test">${icon('bolt')}测试连通性</button>
      <span class="sub" id="model-test-result" style="margin:0"></span>
    </div>

    <div class="notice" style="margin:12px 0">
      ${icon('alert')}<span>邮件正文、发件人/收件人和主题会从本机直接发送到所选服务商的 API（${esc(consentEndpoint || '未配置地址')}）。服务商会如何处理数据取决于其隐私政策；请先核对服务商的数据保留与训练政策。</span>
    </div>
    <label class="switch"><input type="checkbox" id="ai-content-consent" ${hasConsent ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">允许此服务商处理邮件内容</span><span class="desc">仅适用于当前服务商与 Base URL；更换服务商或地址后需要重新确认。关闭后 AI 邮件功能和语义检索不会发送邮件内容。</span></span></label>

    <h4>功能开关</h4>
    <label class="switch"><input type="checkbox" id="feat-auto-summary" ${ai.features.autoSummary ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">打开线程时自动摘要</span><span class="desc">每个线程一次调用，结果缓存 15 分钟</span></span></label>
    <label class="switch"><input type="checkbox" id="feat-tasks" ${ai.features.extractTasks ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">自动提取待办</span><span class="desc">从「未决问题」和明确的 ask 里生成清单</span></span></label>
    <label class="switch"><input type="checkbox" id="feat-drafting" ${ai.features.drafting ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">回复草稿</span><span class="desc">结合线程上下文生成，可指定语气</span></span></label>
    <label class="switch"><input type="checkbox" id="feat-search" ${ai.features.semanticSearch ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">语义检索兜底</span><span class="desc">本地关键词无结果时，用模型在候选邮件里找</span></span></label>
    <label class="switch"><input type="checkbox" id="feat-redact" ${ai.features.redactPii ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">发送前脱敏邮箱和电话号码（推荐）</span><span class="desc">默认开启；属于尽力识别，无法保证移除所有个人信息。</span></span></label>

    <div class="grid-2" style="margin-top:12px">
      <div class="field"><label>温度（0 = 稳定，1 = 发散）</label><input id="model-temp" type="number" min="0" max="1" step="0.05" value="${ai.temperature}"></div>
      <div class="field"><label>单线程最多读取邮件数</label><input id="model-maxmsgs" type="number" min="4" max="80" value="${ai.features.maxThreadMessages}"></div>
    </div>
    <div class="row-flex" style="gap:8px;margin-top:16px">
      <button class="btn-primary" data-model-action="save">${icon('check')}保存模型设置</button>
      <button class="btn-secondary" data-model-action="clear">清除此服务商配置</button>
    </div>`;
}

function renderTranslationSettings(body) {
  const tr = state.settings.translation;
  const consentEndpoint = translationConsentEndpoint(tr.provider);
  const hasConsent = tr.mailContentConsentProvider === tr.provider
    && tr.mailContentConsentEndpoint === consentEndpoint;
  body.innerHTML = `
    <h3>${t('翻译')}</h3>
    <p class="sub">默认目标语言 ${esc(tr.targetLang)}。翻译只发送当前这封邮件，不发送整个线程。</p>
    <div class="grid-2">
      <div class="field"><label>${t('目标语言')}</label>
        <select id="tr-target">${[
          ['zh-CN', '简体中文'],
          ['zh-TW', '繁體中文'],
          ['en', 'English'],
          ['ja', '日本語'],
          ['ko', '한국어'],
          ['de', 'Deutsch'],
          ['fr', 'Français'],
          ['es', 'Español'],
        ]
          .map(([v, l]) => `<option value="${v}" ${tr.targetLang === v ? 'selected' : ''}>${l}</option>`)
          .join('')}</select>
      </div>
      <div class="field"><label>服务</label>
        <select id="tr-provider">${state.translators
          .map((t) => `<option value="${esc(t.id)}" ${tr.provider === t.id ? 'selected' : ''}>${esc(t.label)}</option>`)
          .join('')}</select>
      </div>
    </div>
    <div id="tr-keys">
      <h4>密钥</h4>
      <div class="field"><label>Google Cloud Translation Key</label>
        <input id="tr-key-google" type="password" placeholder="${tr.keys.google?.configured ? '已保存，留空不修改' : 'AIza…'}">
      </div>
      <div class="grid-2">
        <div class="field"><label>Microsoft Translator Key</label>
          <input id="tr-key-ms" type="password" placeholder="${tr.keys.microsoft?.configured ? '已保存，留空不修改' : 'Azure Key'}"></div>
        <div class="field"><label>Azure 区域</label><input id="tr-region" value="${esc(tr.keys.microsoftRegion || '')}" placeholder="eastasia"></div>
      </div>
      <div class="field"><label>DeepL Key</label>
        <input id="tr-key-deepl" type="password" placeholder="${tr.keys.deepl?.configured ? '已保存，留空不修改' : 'xxxx:fx'}">
      </div>
      <div class="field"><label>LibreTranslate 地址</label>
        <input id="tr-libre" value="${esc(tr.keys.libretranslateUrl || '')}" placeholder="http://localhost:5000">
      </div>
    </div>
    <label class="switch"><input type="checkbox" id="tr-auto" ${tr.autoTranslate ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">打开外语邮件时自动翻译</span><span class="desc">会增加调用次数</span></span></label>
    <div class="notice" style="margin-top:14px">${icon('alert')}
      <span>翻译会将邮件正文发送到所选服务（${esc(consentEndpoint || '未配置地址')}）。在线翻译服务由第三方运营；请先核对其隐私政策与数据保留规则。</span>
    </div>
    <label class="switch"><input type="checkbox" id="tr-content-consent" ${hasConsent ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">允许此翻译服务处理邮件内容</span><span class="desc">仅适用于当前服务与地址；更换服务或自建服务地址后需要重新确认。关闭后翻译请求会被阻止。</span></span></label>
    <div class="row-flex" style="margin-top:12px;gap:8px">
      <button class="btn-primary" data-tr-action="save">${icon('check')}保存</button>
      <button class="btn-secondary" data-tr-action="test">${icon('globe')}试翻一句</button>
      <span class="sub" id="tr-test" style="margin:0"></span>
    </div>
    <div class="notice" style="margin-top:18px">${icon('alert')}
      <span>Microsoft Edge 在线翻译无需 API Key 或下载本地语言模型。在线服务可能调整接口或限制请求。</span>
    </div>`;
}

function translationConsentEndpoint(provider, libreUrl) {
  const normalized = (value) => String(value || '').trim().replace(/\/+$/, '');
  if (provider === 'edge-free') return 'https://edge.microsoft.com';
  if (provider === 'google-free') return 'https://translate.googleapis.com';
  if (provider === 'google') return 'https://translation.googleapis.com';
  if (provider === 'microsoft') return 'https://api.cognitive.microsofttranslator.com';
  if (provider === 'deepl') return 'https://api.deepl.com';
  if (provider === 'libretranslate') return normalized(libreUrl || state.settings.translation.keys.libretranslateUrl || 'http://localhost:5000');
  if (provider === 'llm') {
    const model = state.settings.ai.activeProvider;
    const config = state.settings.ai.providers[model] || {};
    const meta = state.aiProviders.find((item) => item.id === model) || {};
    return `${model}|${modelConsentEndpoint(config.baseUrl, meta.defaultBaseUrl)}`;
  }
  return '';
}

function renderVoiceSettings(body) {
  const v = state.settings.voice;
  const langs = [
    ['zh-CN', '中文（普通话）'],
    ['zh-TW', '中文（台灣）'],
    ['en-US', 'English (US)'],
    ['en-GB', 'English (UK)'],
    ['ja-JP', '日本語'],
    ['ko-KR', '한국어'],
    ['de-DE', 'Deutsch'],
    ['fr-FR', 'Français'],
    ['es-ES', 'Español'],
    ['pt-BR', 'Português (BR)'],
    ['ru-RU', 'Русский'],
    ['ar-SA', 'العربية'],
    ['hi-IN', 'हिन्दी'],
  ];
  body.innerHTML = `
    <h3>${t('语音')}</h3>
    <p class="sub">朗读与听写都使用系统自带的语音引擎（Web Speech API），不经过任何服务器。</p>
    <div class="grid-2">
      <div class="field"><label>${t('朗读语言')}</label>
        <select id="voice-lang">${langs.map(([v2, l]) => `<option value="${v2}" ${v.language === v2 ? 'selected' : ''}>${l}</option>`).join('')}</select>
      </div>
      <div class="field"><label>${t('听写语言')}</label>
        <select id="voice-dict">${langs.map(([v2, l]) => `<option value="${v2}" ${v.dictationLanguage === v2 ? 'selected' : ''}>${l}</option>`).join('')}</select>
      </div>
    </div>
    <div class="grid-2">
      <div class="field"><label>语速 ${v.rate}×</label><input id="voice-rate" type="range" min="0.6" max="1.8" step="0.1" value="${v.rate}"></div>
      <div class="field"><label>音调 ${v.pitch}</label><input id="voice-pitch" type="range" min="0.6" max="1.6" step="0.1" value="${v.pitch}"></div>
    </div>
    <label class="switch"><input type="checkbox" id="voice-auto" ${v.autoSpeak ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">打开会话时自动朗读最新一封</span><span class="desc">适合边做事边听邮件</span></span></label>
    <div class="row-flex" style="gap:8px;margin-top:12px">
      <button class="btn-primary" data-voice-action="save">${icon('check')}保存</button>
      <button class="btn-secondary" data-voice-action="try">${icon('speaker')}试听</button>
      <button class="btn-secondary" data-voice-action="dictate">${icon('mic')}测试听写</button>
    </div>
    <div class="notice" style="margin-top:18px">${icon('alert')}
      <span>听写需要 Chrome / Edge；Firefox 与 Safari 支持不完整。</span>
    </div>`;
}

function renderComposeSettings(body) {
  const cfg = state.settings?.compose || {};
  body.innerHTML = `
    <h3>${t('写信')}</h3>
    <p class="sub">这里的签名会以纯文本存进本机 settings.json，插入正文时逐行转成 HTML——粘进来的标签不会变成脚本。</p>

    <h4>${t('默认签名')}</h4>
    <div class="field">
      <label>签名档（纯文本，支持多行）</label>
      <textarea id="compose-signature" rows="5" placeholder="例：\n张三 / 产品部\nMailMuse · https://example.com">${esc(cfg.signature || '')}</textarea>
      <div class="help">写邮件时自动加在正文下方；工具栏的「签名」按钮可以随时换成账号签名或移除。</div>
    </div>
    <div class="row-flex" style="gap:8px;margin:4px 0 18px">
      <button class="btn-primary" data-compose-action="save-signature">${icon('check')}保存签名</button>
      <button class="btn-secondary" data-compose-action="insert-signature-now">插入到当前邮件</button>
    </div>

    <h4>账号独立签名与发信别名</h4>
    <p class="sub" style="margin-top:0">按账号单独保存，写新邮件时自动插到正文末尾（引用历史之前），并可在写信窗口的「发件人」里切换。留空则沿用上方全局默认签名。别名必须是该邮箱服务商允许你使用的发信地址，否则服务器会拒信。</p>
    ${state.accounts.length
      ? `<div class="sign-grid">
          ${state.accounts
            .map(
              (a) => `<div class="sign-row" data-sign-account="${esc(a.id)}">
                <div class="sign-head">${esc(a.email)}</div>
                <textarea class="sign-area" rows="3" placeholder="留空则沿用上方全局默认签名，例如：&#10;张伟 · 产品部&#10;668666.xyz">${esc(a.signature || '')}</textarea>
                <input class="sign-alias" placeholder="发信别名，逗号分隔：support@668666.xyz, admin@668666.xyz" value="${esc((a.aliases || []).join(', '))}">
                <button class="mini-btn solid" data-sign-save="${esc(a.id)}">保存</button>
              </div>`,
            )
            .join('')}
        </div>`
      : '<div class="notice">添加邮箱账号后可在此单独配置签名与别名。</div>'}

    <h4>${t('编辑器')}</h4>
    <label class="switch"><input type="checkbox" id="compose-format-bar" ${cfg.formatBar !== false ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">默认展开富文本格式工具栏</span><span class="desc">也可以用写信窗口底部的 Aa 按钮随时开关，开关状态会记住</span></span></label>
    <div class="notice" style="margin-top:14px">${icon('spark')}
      <span>「定时发送」把邮件排进本机队列（data/scheduled.jsonl），到点由后台发送，关掉窗口、重启应用都不会丢；失败会在界面上提示。</span>
    </div>`;
}

function renderAppearanceSettings(body) {
  const a = state.settings.appearance;
  const choice = a.theme || DEFAULT_THEME;
  body.innerHTML = `
    <h3>${t('外观')}</h3>
    <p class="sub">三栏布局：左侧文件夹、中间列表、右侧阅读窗格（宽屏下默认开启，列表工具栏右侧的按钮可随时切回单栏）。主面板保持干净的中性底色，只有侧边栏带一点主题色调。</p>
    <h4>${t('主题')}</h4>
    <div class="theme-grid" id="theme-grid">
      ${THEMES.map(
        (t) => `<button class="theme-option ${t.id === choice ? 'active' : ''}" data-theme-set="${t.id}" aria-checked="${t.id === choice}">
          <span class="theme-swatch" style="--sw-bg:linear-gradient(135deg,${t.bg} 55%,${t.rail});--sw-accent:${t.accent}"></span>
          <span class="label"><b>${esc(themeLabel(t))}</b><i>${esc(themeNote(t))}</i></span>
        </button>`,
      ).join('')}
    </div>
    <h4>密度</h4>
    <div class="grid-2">
      <div class="field"><label>${t('列表密度')}</label>
        <select id="set-density">
          <option value="comfortable" ${a.density === 'comfortable' ? 'selected' : ''}>舒适</option>
          <option value="compact" ${a.density === 'compact' ? 'selected' : ''}>紧凑</option>
        </select>
      </div>
      <div class="field"><label>${t('阅读窗格')}</label>
        <select id="set-pane">
          <option value="right" ${a.readingPane !== 'off' ? 'selected' : ''}>三栏：列表与正文并排</option>
          <option value="off" ${a.readingPane === 'off' ? 'selected' : ''}>单栏：点击后进入正文</option>
        </select>
      </div>
    </div>
    <div class="field"><label>字号缩放 ${a.fontScale || 1}×</label>
      <input id="set-scale" type="range" min="0.85" max="1.3" step="0.05" value="${a.fontScale || 1}">
    </div>
    <h4>${t('隐私')}</h4>
    <div class="field"><label>邮件中的远程图片</label>
      <select id="set-remote-images">
        <option value="block" ${remoteImagesMode() === 'block' ? 'selected' : ''}>默认阻止（推荐）— 防追踪像素，需要时点击加载</option>
        <option value="allow" ${remoteImagesMode() === 'allow' ? 'selected' : ''}>自动加载 — 打开邮件即显示所有图片</option>
      </select>
      <p class="sub" style="margin:6px 0 0">阻止时，外链图片不会在打开邮件的瞬间向发件人服务器泄露 IP 和已读状态；阅读区顶部会出现「显示图片」横幅，已信任的发件人不受影响。发件人白名单保存在本机。</p>
    </div>
    <button class="btn-primary" data-appearance-action="save">${icon('check')}${t('保存')}</button>`;
}

let updateStaticLabels;
let editingShortcut = '';
let shortcutOverrides = {};
try {
  const saved = JSON.parse(localStorage.getItem('mailmuse.shortcuts') || '{}');
  shortcutOverrides = Object.fromEntries(shortcuts
    .filter(({ id }) => typeof saved?.[id] === 'string')
    .map(({ id }) => [id, saved[id]]));
} catch { /* Use the default bindings if storage is unavailable. */ }

function applyLanguage(value) {
  const language = setLanguage(value);
  document.documentElement.lang = language;
  document.title = t('MailMuse — 本地优先的智能邮箱');
  updateStaticLabels?.();
  if (runtime.tauri) {
    api('/ui/language', { method: 'PUT', body: { language } }).catch(() => {});
  }
}

function renderLanguageSettings(body) {
  body.innerHTML = `
    <h3>${t('语言')} / Language</h3>
    <div class="field"><label for="ui-language">${t('界面语言')}</label>
      <select id="ui-language">
        ${Object.entries(languages).map(([id, label]) =>
          `<option value="${id}" lang="${id}" ${id === currentLanguage() ? 'selected' : ''}>${label}</option>`
        ).join('')}
      </select>
    </div>`;
}

function renderShortcutSettings(body) {
  body.innerHTML = `
    <h3>${t('快捷键')}</h3>
    ${shortcuts.map((shortcut) => {
      const { id, label } = shortcut;
      const binding = shortcutBindings(shortcutOverrides, shortcut).filter(Boolean).join(' / ');
      return `<div class="field">
        <label>${t(label)}</label>
        <div class="row-flex" style="gap:8px">
          <button type="button" class="btn-secondary" data-shortcut-edit="${id}" aria-label="${t(label)}" aria-pressed="${editingShortcut === id}">
            <kbd>${esc(editingShortcut === id ? t('按下新快捷键') : binding || t('已禁用'))}</kbd>
          </button>
          <button type="button" class="btn-secondary" data-shortcut-disable="${id}" ${binding ? '' : 'disabled'}>${t('禁用')}</button>
        </div>
      </div>`;
    }).join('')}
    <button type="button" class="btn-secondary" data-shortcut-reset>${t('恢复默认')}</button>`;
}

function updateShortcutHints() {
  for (const [id, selector] of Object.entries({ compose: '#btn-compose', search: '#search', archive: '#btn-archive', trash: '#btn-trash', reply: '#btn-reply' })) {
    const shortcut = shortcuts.find((item) => item.id === id);
    const [key] = shortcutBindings(shortcutOverrides, shortcut);
    $(selector).title = `${t(shortcut.label)}${key ? ` (${key})` : ''}`;
    if (id === 'search') {
      const hint = $('.search-kbd');
      hint.textContent = key || '';
      hint.hidden = !key;
    }
  }
}

function saveShortcutSettings(overrides) {
  localStorage.setItem('mailmuse.shortcuts', JSON.stringify(overrides));
  shortcutOverrides = overrides;
  editingShortcut = '';
  updateShortcutHints();
  renderShortcutSettings($('#settings-body'));
}

function captureShortcut(event) {
  const id = event.target.dataset.shortcutEdit;
  if (!id || editingShortcut !== id || event.key === 'Tab') return;
  event.preventDefault();
  event.stopPropagation();
  if (event.isComposing || event.repeat) return;
  if (event.key === 'Escape') {
    editingShortcut = '';
    renderShortcutSettings($('#settings-body'));
  } else {
    if (['Shift', 'Control', 'Alt', 'Meta'].includes(event.key)) return;
    const key = shortcutKey(event);
    if (!key || reservedShortcut(key)) return toast(t('此快捷键不可用'), 'error');
    const conflict = shortcutConflict(shortcutOverrides, id, key);
    if (conflict) return toast(`${t('快捷键已被占用')} · ${t(conflict.label)}`, 'error');
    saveShortcutSettings({ ...shortcutOverrides, [id]: key });
  }
  $(`[data-shortcut-edit="${id}"]`)?.focus();
}

function renderAbout(body) {
  body.innerHTML = `
    <h3>${t('关于 MailMuse')}</h3>
    <p class="sub">本地优先的开源邮件客户端。Rust 后端 + 无构建步骤的前端，没有中转服务器，没有账号体系。</p>
    <div class="notice">${icon('bolt')}
      <span>版本 ${esc(state.version || '0.1.0')} · ${state.demo ? '演示模式（前端内置数据）' : '已连接本地 Rust 服务'}</span>
    </div>
    <h4>${t('协议与能力')}</h4>
    <div class="protocol-grid">
      <span class="protocol">IMAP4rev1</span>
      <span class="protocol">SMTP</span>
      <span class="protocol">POP3</span>
      <span class="protocol">OAuth2 + PKCE</span>
      <span class="protocol">EWS</span>
      <span class="protocol">OpenAI</span>
      <span class="protocol">Claude</span>
      <span class="protocol">Gemini</span>
      <span class="protocol">Ollama</span>
      <span class="protocol">Google 翻译</span>
      <span class="protocol">Microsoft 翻译</span>
      <span class="protocol">DeepL</span>
      <span class="protocol">LibreTranslate</span>
    </div>
    <h4>设计取舍</h4>
    <ul class="ai-list" style="font-size:13px">
      <li>邮件正文只在本地与你自己配置的模型之间流动，服务端不落盘第三方日志。</li>
      <li>AI 只读当前打开的线程；检索只发送主题与摘要等头部信息。</li>
      <li>线程归并基于 Message-ID / References，不依赖 Gmail 或 Exchange 的私有字段。</li>
    </ul>
    <p class="sub" style="margin-top:20px">MIT License · 代码结构：src/mail（协议）、src/ai（模型）、src/api.rs（路由）、web/（界面）</p>`;
}

/** Strip read-only markers (key hints) before a settings round-trip. */
function writableSettings(settings) {
  const out = structuredClone(settings || {});
  for (const key of ['google', 'microsoft', 'deepl']) {
    const value = out.translation?.keys?.[key];
    if (value && typeof value === 'object') delete out.translation.keys[key];
  }
  for (const cfg of Object.values(out.ai?.providers || {})) {
    delete cfg.keyConfigured;
    delete cfg.keyHint;
  }
  // OAuth secrets come back as {configured, hint}; an omitted secret means
  // "keep the saved one", exactly like the AI keys.
  for (const key of ['googleClientSecret', 'microsoftClientSecret']) {
    if (out.oauth?.[key] && typeof out.oauth[key] === 'object') delete out.oauth[key];
  }
  if (out.network?.password && typeof out.network.password === 'object') delete out.network.password;
  return out;
}

async function saveSettings(patch, { quiet = false } = {}) {
  const merged = structuredClone({ ...state.settings, ...patch });
  if (patch?.translation?.keys) {
    merged.translation.keys = { ...state.settings.translation.keys, ...patch.translation.keys };
  }
  if (patch?.ai?.providers) {
    merged.ai.providers = { ...state.settings.ai.providers, ...patch.ai.providers };
  }
  if (patch?.oauth) {
    merged.oauth = { ...state.settings.oauth, ...patch.oauth };
  }
  try {
    const data = await api('/settings', { method: 'PUT', body: writableSettings(merged) });
    state.settings = data;
    renderEngineStatus();
    // Theme changes fire on every palette click; a toast per click would be
    // noise, so callers that already show their own feedback opt out.
    if (!quiet) toast('设置已保存');
    return data;
  } catch (err) {
    toast(err.message, 'error', 5000);
    throw err;
  }
}

/* ---------------------------------------------------- contacts (address book) */

const contactKey = (email = '') => String(email).trim().toLowerCase();

/** Contact row for an address, or undefined for a stranger. */
const contactFor = (email) => state.contacts.byEmail.get(contactKey(email || ''));

/** Reload the address book and rebuild the O(1) lookup the UI reads from. */
async function loadContacts({ quiet = true } = {}) {
  try {
    const data = await api('/contacts', { query: { query: '', group: '' } });
    const rows = data?.contacts || [];
    state.contacts.list = rows;
    state.contacts.byEmail = new Map(rows.map((c) => [contactKey(c.email), c]));
    state.contacts.counts = data?.counts || {};
    if (Array.isArray(data?.groups) && data.groups.length) state.contacts.groups = data.groups;
    return rows;
  } catch (err) {
    if (!quiet) toast(err.message, 'error');
    return [];
  }
}

function openContacts() {
  const modal = $('#contacts-modal');
  if (!modal) return;
  modal.hidden = false;
  state.editingContact = null;
  $('#contact-form').hidden = true;
  renderContacts();
  loadContacts().then(() => renderContacts()).catch(() => {});
  setTimeout(() => $('#contacts-search')?.focus(), 60);
}

function closeContacts() {
  const modal = $('#contacts-modal');
  if (modal) modal.hidden = true;
  closeContactPopover();
}

const CONTACT_GROUP_LIST = () => {
  const base = state.contacts.groups?.length ? state.contacts.groups : ['重要VIP', '家人', '工作', '默认'];
  const extra = state.contacts.list.map((c) => c.group).filter((g) => g && !base.includes(g));
  return [...new Set([...base, ...extra])];
};

function renderContactGroups() {
  const host = $('#contacts-groups');
  if (!host) return;
  const counts = state.contacts.counts || {};
  const all = state.contacts.list.length || counts['全部'] || 0;
  const groups = ['全部', ...CONTACT_GROUP_LIST()];
  host.innerHTML = groups
    .map((group) => {
      const n = group === '全部' ? all : counts[group] || 0;
      return `<button class="group-pill ${state.contacts.group === group ? 'active' : ''}" data-contact-group="${esc(group)}">
        <span>${esc(group)}</span><em>${n || ''}</em>
      </button>`;
    })
    .join('');
}

function renderContacts() {
  const list = $('#contacts-list');
  if (!list) return;
  renderContactGroups();

  const query = state.contacts.query.trim().toLowerCase();
  const group = state.contacts.group;
  const rows = state.contacts.list.filter((c) => {
    if (group !== '全部' && c.group !== group) return false;
    if (!query) return true;
    return (
      contactKey(c.email).includes(query) ||
      String(c.displayName || '').toLowerCase().includes(query) ||
      String(c.note || '').toLowerCase().includes(query)
    );
  });

  if (!rows.length) {
    list.innerHTML = `<div class="contacts-empty">${query || group !== '全部' ? '没有匹配的联系人' : '通讯录还是空的：写一封信、从 vCard 导入，或者点「新建」。'}</div>`;
    return;
  }

  list.innerHTML = rows
    .map((c) => `<div class="contact-row" data-contact-row="${esc(c.id)}">
      <span class="c-name">${esc(c.displayName || c.email)}</span>
      <span class="c-mail">${esc(c.email)}</span>
      ${c.note ? `<span class="c-note">${esc(c.note)}</span>` : ''}
      <span class="c-side">
        <span class="c-group ${c.isVip ? 'vip' : ''}">${esc(c.group)}</span>
        <button class="icon-btn sm" data-contact-edit="${esc(c.id)}" title="编辑"><svg><use href="#i-pencil"/></svg></button>
        <button class="icon-btn sm" data-contact-delete="${esc(c.id)}" title="删除"><svg><use href="#i-trash"/></svg></button>
      </span>
    </div>`,
    )
    .join('');
}

/** Fill the group `<select>`; keeps a custom group selectable when editing. */
function renderContactGroupOptions(selected) {
  const select = $('#contact-group');
  if (!select) return;
  const groups = CONTACT_GROUP_LIST();
  if (selected && !groups.includes(selected)) groups.push(selected);
  select.innerHTML = groups.map((g) => `<option value="${esc(g)}">${esc(g)}</option>`).join('');
  if (selected) select.value = selected;
}

function openContactEditor(contact = null) {
  state.editingContact = contact;
  const form = $('#contact-form');
  form.hidden = false;
  $('#contact-email').value = contact?.email || '';
  $('#contact-email').readOnly = Boolean(contact);
  $('#contact-name').value = contact?.displayName || '';
  $('#contact-note').value = contact?.note || '';
  $('#contact-group-new').value = '';
  renderContactGroupOptions(contact?.group || '默认');
  $('#contact-name').focus();
}

async function submitContactForm(event) {
  event.preventDefault();
  const email = $('#contact-email').value.trim();
  const custom = $('#contact-group-new').value.trim();
  const group = custom || $('#contact-group').value || '默认';
  try {
    await api('/contacts', {
      method: 'POST',
      body: {
        email,
        displayName: $('#contact-name').value.trim(),
        group,
        note: $('#contact-note').value,
        isVip: group === '家人' || group === '重要VIP',
      },
    });
    toast(state.editingContact ? '联系人已更新' : '联系人已保存');
    $('#contact-form').hidden = true;
    state.editingContact = null;
    await loadContacts();
    renderContacts();
    if (state.thread) renderThread();
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function deleteContactRow(id) {
  const row = state.contacts.list.find((c) => c.id === id);
  const ok = await askConfirm(t('删除联系人「{value}」？', { value: row?.displayName || row?.email || id }), { kind: 'danger' });
  if (!ok) return;
  try {
    await api(`/contacts/${encodeURIComponent(id)}`, { method: 'DELETE' });
    await loadContacts();
    renderContacts();
    if (state.thread) renderThread();
    toast('已删除');
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function importContactsFile(file) {
  if (!file) return;
  try {
    const content = await file.text();
    const out = await api('/contacts/import', { method: 'POST', body: { content } });
    await loadContacts();
    renderContacts();
    toast(out.skipped
      ? t('导入完成：新增 {created}，更新 {updated}，跳过 {skipped}', { created: out.created, updated: out.updated, skipped: out.skipped })
      : t('导入完成：新增 {created}，更新 {updated}', { created: out.created, updated: out.updated }));
  } catch (err) {
    toast(err.message, 'error', 5200);
  }
}

async function exportContacts() {
  try {
    const out = await api('/contacts/export');
    triggerDownload(new Blob([out.content], { type: 'text/vcard;charset=utf-8' }), out.filename || 'contacts.vcf');
    toast(t('已导出 {value} 位联系人', { value: out.count }));
  } catch (err) {
    toast(err.message, 'error');
  }
}

/* ---------------------------------------------- sender popover (读信页建档) */

/** Open the "pick a group" popover anchored to `anchor`. `email` is the
 *  address being filed; `name` pre-fills a display name for a new row. */
function openContactPopover(anchor, email, name) {
  const pop = $('#contact-pop');
  if (!pop) return;
  state.contactPop = { email, name: name || '' };
  $('#contact-pop-title').textContent = contactFor(email) ? '修改分组' : t('存为联系人 · {value}', { value: email });
  const pinned = contactFor(email)?.group;
  $('#contact-pop-groups').innerHTML = CONTACT_GROUP_LIST()
    .map((g) => `<button data-contact-pick="${esc(g)}"${pinned === g ? ' class="active"' : ''}>${esc(g)}</button>`)
    .join('');
  const rect = anchor.getBoundingClientRect();
  pop.hidden = false;
  const width = pop.offsetWidth || 220;
  pop.style.left = `${Math.min(rect.left, window.innerWidth - width - 12)}px`;
  pop.style.top = `${Math.min(rect.bottom + 6, window.innerHeight - pop.offsetHeight - 12)}px`;
}

function closeContactPopover() {
  const pop = $('#contact-pop');
  if (pop) pop.hidden = true;
  state.contactPop = null;
}

async function applyContactGroup(group) {
  const target = state.contactPop;
  if (!target) return;
  try {
    await api('/contacts', {
      method: 'POST',
      body: {
        email: target.email,
        displayName: target.name,
        group,
        isVip: group === '家人' || group === '重要VIP',
      },
    });
    closeContactPopover();
    await loadContacts();
    if (state.thread) renderThread();
    toast(t('已归入「{value}」', { value: group }));
  } catch (err) {
    toast(err.message, 'error');
  }
}

/* ------------------------------------------ compose autocomplete (To/Cc/Bcc) */

/**
 * Live recipient suggestions.
 *
 * `suggest_recipients` merges three sources the webview cannot see on its own —
 * the address book, people this mailbox has written to, and people who wrote to
 * it — and returns them already ranked. Requests are debounced by 120 ms and
 * tagged with a sequence number, so a slow answer for "pr" can never overwrite
 * the newer one for "priya".
 */
const acState = { field: null, items: [], index: -1, fragment: '', timer: 0, seq: 0 };
const AC_DEBOUNCE_MS = 120;
const AC_SOURCE_LABEL = { sent: '已发送', received: '来信' };

function acBox(field) {
  const wrap = chipFieldEl(field);
  if (!wrap) return null;
  let box = wrap.querySelector('.ac-list');
  if (!box) {
    box = document.createElement('div');
    box.className = 'ac-list';
    box.hidden = true;
    wrap.appendChild(box);
  }
  return box;
}

function acHide(field) {
  clearTimeout(acState.timer);
  const box = field ? acBox(field) : null;
  if (box) box.hidden = true;
  acState.field = null;
  acState.items = [];
  acState.index = -1;
  acState.fragment = '';
  // Anything still in flight is now stale; bump the token so its answer lands
  // on the floor instead of reopening the list the user just dismissed.
  acState.seq += 1;
}

/** The piece of the field the caret is in: everything after the last comma. */
function acFragment(value) {
  const parts = String(value || '').split(/[,;，；]/);
  return (parts[parts.length - 1] || '').trim();
}

/** Local book only — used when the backend call fails, so the typing
 *  experience degrades to what it was instead of going silent. */
function acLocal(query) {
  const needle = contactKey(query);
  if (!needle) return [];
  return state.contacts.list
    .filter(
      (c) =>
        contactKey(c.email).includes(needle) ||
        String(c.displayName || '').toLowerCase().includes(needle),
    )
    .slice(0, 8)
    .map((c) => ({ email: c.email, displayName: c.displayName || '', source: 'contact', group: c.group || '' }));
}

async function acQuery(field, fragment) {
  const seq = ++acState.seq;
  let items = [];
  try {
    const out = await api('/contacts/suggest', { query: { query: fragment, limit: 8 } });
    items = Array.isArray(out?.suggestions) ? out.suggestions : [];
  } catch {
    items = acLocal(fragment);
  }
  const input = $(`#compose-${field}`);
  // Dropped if a newer keystroke, a pick or a blur happened meanwhile.
  if (seq !== acState.seq || !input) return;
  if (acFragment(input.value).toLowerCase() !== fragment.toLowerCase()) return;
  acState.field = field;
  acState.fragment = fragment;
  acState.items = items;
  acState.index = items.length ? 0 : -1;
  acRender(field, items, acState.index);
}

function acAvatarColor(email) {
  return avatarStyle(email);
}

/** Escape, then wrap the matched run in <strong>. Slicing is by JS string
 *  indices (UTF-16), which never cuts a character in half the way a byte
 *  offset would. */
function acHighlight(text, needle) {
  const raw = String(text || '');
  const at = needle ? raw.toLowerCase().indexOf(needle.toLowerCase()) : -1;
  if (at < 0) return esc(raw);
  return `${esc(raw.slice(0, at))}<strong>${esc(raw.slice(at, at + needle.length))}</strong>${esc(raw.slice(at + needle.length))}`;
}

function acRender(field, items, index) {
  const box = acBox(field);
  if (!box) return;
  box.hidden = !items.length;
  if (!items.length) return;
  box.innerHTML = items
    .map((person, i) => {
      const name = person.displayName || person.email;
      const initial = name.trim().charAt(0).toUpperCase() || '?';
      const group = person.group && person.group !== '默认' ? person.group : '';
      const tag = group || AC_SOURCE_LABEL[person.source] || '';
      return `<button type="button" class="ac-item ${i === index ? 'active' : ''}" data-ac-index="${i}">
        <span class="ac-avatar" style="background:${acAvatarColor(person.email)}">${esc(initial)}</span>
        <span class="ac-body">
          <span class="ac-line">
            <span class="ac-name">${acHighlight(name, acState.fragment)}</span>
            ${tag ? `<span class="ac-group ${group ? '' : 'is-source'}">${esc(tag)}</span>` : ''}
          </span>
          <span class="ac-mail">${esc(person.email)}</span>
        </span>
      </button>`;
    })
    .join('');
}

/** Put the picked person into the field as `Name <mail>` and leave the caret
 *  ready for the next one — the pill row is the comma. */
function acPick(field, index) {
  const person = acState.items[index];
  if (!person) return;
  const name = String(person.displayName || '').replace(/[<>,;"，；]/g, ' ').replace(/\s+/g, ' ').trim();
  chipsAdd(field, name ? `${name} <${person.email}>` : person.email);
  const input = $(`#compose-${field}`);
  if (input) {
    input.value = '';
    input.focus();
  }
  acHide(field);
}

/** Returns true when the suggestion list consumed the key. */
function acKeydown(field, event) {
  if (acState.field !== field || !acState.items.length) return false;
  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault();
    const delta = event.key === 'ArrowDown' ? 1 : -1;
    const next = (acState.index + delta + acState.items.length) % acState.items.length;
    acState.index = next;
    acRender(field, acState.items, next);
    return true;
  }
  if (event.key === 'Enter' || event.key === 'Tab') {
    // The rows on screen can predate the last keystroke (debounce window).
    // Never commit somebody the user has already typed past — fall through so
    // the normal "commit what is typed" path runs instead.
    const input = $(`#compose-${field}`);
    if (!input || acFragment(input.value).toLowerCase() !== acState.fragment.toLowerCase()) return false;
    event.preventDefault();
    acPick(field, acState.index >= 0 ? acState.index : 0);
    return true;
  }
  if (event.key === 'Escape') {
    event.preventDefault();
    acHide(field);
    return true;
  }
  return false;
}

/** Keystroke → debounce → query. One character is enough. */
function acUpdate(field) {
  const input = $(`#compose-${field}`);
  if (!input) return;
  const fragment = acFragment(input.value);
  clearTimeout(acState.timer);
  if (!fragment) {
    acHide(field);
    return;
  }
  acState.field = field;
  acState.timer = setTimeout(() => acQuery(field, fragment), AC_DEBOUNCE_MS);
}

/* ---------------------------------------------------------- priority actions */

/** Manual verdict on one conversation: trains Bayes locally and re-files it on
 *  the server when the target folder differs from where it sits now.
 *
 *  A verdict that changes the folder (标为垃圾 / 不是垃圾) goes through the same
 *  optimistic path as 删除 and 归档 — the row leaves the current view at once —
 *  while a verdict that only changes the score (标为重要) just repaints the
 *  badge, because nothing moves. */
async function setMessagePriority(messageId, level, { threadId = null, quiet = false } = {}) {
  if (!messageId) return;
  const ownerId =
    threadId ||
    state.threads.find((t) => (t.messageIds || []).includes(messageId) || t.lastMessageId === messageId)
      ?.id ||
    null;
  const owner = ownerId ? state.threads.find((t) => t.id === ownerId) : null;
  const role = String(owner?.folderRole || '').toLowerCase();
  const inJunk = role === 'spam' || role === 'junk';
  const leaves = level === 0 ? !inJunk : inJunk;

  if (!leaves || !ownerId) {
    try {
      await api('/mail/priority', { method: 'POST', body: { id: messageId, priority: level } });
      if (!quiet) toast(level === 0 ? '已标为垃圾' : level === 2 ? '已标为重要' : '已恢复普通');
      if (owner) {
        owner.priority = level;
        renderList();
      }
      if (state.thread) renderThread();
    } catch (err) {
      toast(err.message, 'error');
    }
    return;
  }

  // Every child of the conversation moves, so the thread cannot reappear from
  // an older reply that stayed in the inbox.
  const ids = threadMessageIds(ownerId);
  await runOptimisticMove({
    threadIds: [ownerId],
    messageIds: ids,
    toastText: quiet ? '' : level === 0 ? '已标为垃圾并移入垃圾邮件' : '已恢复为正常邮件并移回收件箱',
    call: () =>
      Promise.all(
        ids.map((id) => api('/mail/priority', { method: 'POST', body: { id, priority: level } })),
      ),
  });
}

function setFocus(focus) {
  state.focus = focus;
  $$('#focus-bar .focus-tab').forEach((btn) => btn.classList.toggle('active', btn.dataset.focus === focus));
  loadThreads();
}

/** The priority band the list should ask for, or `''` for "no filter".
 *
 *  The focus switch only exists inside a mailbox, so a select on 重点 left over
 *  from the inbox must not compose with the 未读 / 重要 views: `priority=2` AND
 *  `starred=true` is not what either tab means. Returns a number because the
 *  backend field is `Option<i64>` — `''` deserialises to nothing and the whole
 *  query would be rejected. */
function focusBand() {
  if (state.folder !== 'inbox' || state.unreadOnly) return '';
  return state.focus === 'high' ? 2 : state.focus === 'low' ? 0 : '';
}

/* -------------------------------------------------------------- context menu */

function closeCtxMenu() {
  const menu = $('#ctx-menu');
  if (menu) menu.hidden = true;
}

function openCtxMenu(event, thread) {
  const menu = $('#ctx-menu');
  if (!menu) return;
  state.ctxThread = thread;
  // Where the menu was opened, so 「移动到…」 can put its picker in the same
  // place once this menu closes.
  state.ctxPoint = { x: event.clientX, y: event.clientY };
  // 彻底删除 only makes sense for mail already in 回收站 — offering it on an
  // inbox row would be a one-click data loss.
  const inTrash = String(thread.folderRole || '').toLowerCase() === 'trash';
  menu.innerHTML = `
    <button data-ctx="important">${icon('star')}标为重要</button>
    <button data-ctx="junk">${icon('spam')}标为垃圾</button>
    <button data-ctx="read">${icon('check')}标为已读</button>
    <button data-ctx="archive">${icon('archive')}归档</button>
    <button data-ctx="move">${icon('move')}移动到…</button>
    <button data-ctx="trash">${icon('trash')}删除</button>
    ${inTrash ? `<button data-ctx="purge" class="danger">${icon('trash')}彻底删除</button>` : ''}`;
  menu.hidden = false;
  const width = menu.offsetWidth || 180;
  const height = menu.offsetHeight || 170;
  menu.style.left = `${Math.min(event.clientX, window.innerWidth - width - 8)}px`;
  menu.style.top = `${Math.min(event.clientY, window.innerHeight - height - 8)}px`;
}

async function runCtxAction(action) {
  const thread = state.ctxThread;
  closeCtxMenu();
  if (!thread) return;
  const messageId = thread.lastMessageId || thread.id;
  if (action === 'important') return setMessagePriority(messageId, 2, { threadId: thread.id });
  if (action === 'junk') return setMessagePriority(messageId, 0, { threadId: thread.id });
  if (action === 'read') {
    const ids = thread.unreadMessageIds?.length ? thread.unreadMessageIds : [messageId];
    await markSeen(ids, true);
    await loadThreads({ silent: true });
    refreshUnreadCountsSoon();
    return;
  }
  if (action === 'archive') return moveThread(thread.id, 'archive');
  if (action === 'trash') return moveThread(thread.id, 'trash');
  if (action === 'move') {
    // The picker opens where this menu was: the menu closes above, so without
    // the remembered point it would land in the top-left corner.
    return openMovePop(state.ctxPoint, [thread.id]);
  }
  if (action === 'purge') {
    // Permanent deletion asks first: there is no undo for this one.
    if (await askConfirm('彻底删除这个会话？此操作不可恢复。', { title: '彻底删除' })) {
      return purgeThreads([thread.id], { confirmed: true });
    }
    return undefined;
  }
  return undefined;
}

/* ------------------------------------------------------------------ events */

function bindEvents() {
  $('#btn-nav').addEventListener('click', () => {
    const app = $('#app');
    app.classList.toggle('rail-collapsed');
    localStorage.setItem('mailmuse.rail', app.classList.contains('rail-collapsed') ? 'collapsed' : 'expanded');
  });
  $('#btn-layout').addEventListener('click', togglePaneLayout);
  bindPaneResizer();

  // The topbar button opens the palette; the palette itself is delegated below
  // so a re-render never leaves a dead listener behind.
  $('#btn-theme').addEventListener('click', (event) => {
    event.stopPropagation();
    toggleThemePop();
  });
  $('#theme-pop').addEventListener('click', (event) => {
    const option = event.target.closest('[data-theme-set]');
    if (!option) return;
    applyTheme(option.dataset.themeSet, { save: true });
    toggleThemePop(false);
  });
  document.addEventListener('click', (event) => {
    if (event.target.closest('.theme-wrap')) return;
    toggleThemePop(false);
  });
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape') toggleThemePop(false);
  });

  $('#btn-settings').addEventListener('click', () => openSettings('accounts'));
  $('#btn-account').addEventListener('click', () => openSettings('accounts'));
  $('#btn-add-account').addEventListener('click', () => openSettings('accounts'));
  for (const selector of ['#btn-compose', '#btn-compose-floating']) {
    $(selector).addEventListener('click', () => openCompose({ mode: 'new' }));
  }
  $('#btn-demo').addEventListener('click', () => {
    location.search = '?demo=1';
  });

  $('#folders').addEventListener('click', (event) => {
    const btn = event.target.closest('.folder');
    if (!btn) return;
    // 联系人 is a dialog, not a mail view — the nav handler below would
    // otherwise reset the folder to the inbox behind the modal.
    if (btn.id === 'btn-contacts') return;
    const view = btn.dataset.view;
    // Favorites always clear the account filter: they aggregate every account.
    state.accountId = null;
    state.unreadOnly = false;
    state.folder = view === 'flagged' ? 'starred' : 'inbox';
    state.focus = 'all';
    $$('#focus-bar .focus-tab').forEach((tab) => tab.classList.toggle('active', tab.dataset.focus === 'all'));
    if (view === 'unread') state.unreadOnly = true;
    state.query = '';
    $('#search').value = '';
    hideAiBanner();
    clearSelection();
    renderViews();
    renderAccountTree();
    loadThreads();
  });

  // Account tree: a header click selects that account (accountId, folder =
  // inbox) and expands its folder list; clicking again on the already-active,
  // already-expanded header just collapses it. A folder row selects the exact
  // account + folder pair — this is where account isolation is enforced.
  $('#account-tree').addEventListener('click', async (event) => {
    const folderBtn = event.target.closest('.acc-folder');
    if (folderBtn) {
      // Not silent: a folder the background pipeline never touched (垃圾邮件 /
      // 已发送 / custom labels) is pulled on demand by the backend, so this
      // first click can take a second — show the skeleton instead of leaving
      // the previous folder's rows on screen.
      selectAccount(
        folderBtn.dataset.accFolder,
        folderBtn.dataset.folder || folderBtn.dataset.folderName,
        { silent: false },
      );
      return;
    }
    const head = event.target.closest('.acc-head');
    if (!head) return;
    const id = head.dataset.acc;
    const wasActiveExpanded = state.accountId === id && state.expandedAccounts.includes(id);
    selectAccount(id, 'inbox', { silent: false });
    if (wasActiveExpanded) {
      toggleExpanded(id);
      renderAccountTree();
    }
  });

  let searchTimer;
  $('#search').addEventListener('input', (event) => {
    state.query = event.target.value.trim();
    clearTimeout(searchTimer);
    searchTimer = setTimeout(() => loadThreads(), 320);
  });
  $('#search').addEventListener('keydown', (event) => {
    if (event.key === 'Enter') {
      clearTimeout(searchTimer);
      loadThreads();
    }
    if (event.key === 'Escape') {
      event.target.value = '';
      state.query = '';
      hideAiBanner();
      loadThreads();
    }
  });

  $('#btn-ai-search').addEventListener('click', runAiSearch);
  $('#btn-ai-clear').addEventListener('click', () => {
    hideAiBanner();
    state.query = '';
    $('#search').value = '';
    loadThreads();
  });

  $('#btn-refresh').addEventListener('click', syncAll);
  $('#btn-refresh-list').addEventListener('click', () => loadThreads());
  $('#btn-mark-read').addEventListener('click', async () => {
    if (!state.thread) {
      toast('先打开一个会话');
      return;
    }
    const unread = state.thread.messages.filter((m) => !m.flags.seen).map((m) => m.id);
    await markSeen(unread, true, { quiet: true });
    renderThread();
    await loadThreads({ silent: true });
    await refreshUnreadCounts();
    toast(unread.length ? `已标为已读（${unread.length} 封）` : '这个会话已经是已读');
  });

  $('#thread-list').addEventListener('click', async (event) => {
    const cancelScheduled = event.target.closest('[data-cancel-scheduled]');
    if (cancelScheduled) {
      event.stopPropagation();
      try {
        await api('/mail/scheduled/cancel', { method: 'POST', body: { id: cancelScheduled.dataset.cancelScheduled } });
        await loadThreads({ silent: true });
        toast('已取消定时发送', 'ok');
      } catch (error) {
        toast(`操作失败：${error.message}`, 'error', 6000);
      }
      return;
    }
    const removeDraft = event.target.closest('[data-delete-draft]');
    if (removeDraft) {
      event.stopPropagation();
      await deleteLocalDraft(removeDraft.dataset.deleteDraft).catch((err) => toast(err.message, 'error'));
      return;
    }
    const localDraft = event.target.closest('[data-local-draft]');
    if (localDraft) { openLocalDraft(localDraft.dataset.localDraft); return; }
    // The 验证码 chip sits inside the row; copying must not open the mail.
    const otpChip = event.target.closest('[data-copy-otp]');
    if (otpChip) {
      event.stopPropagation();
      event.preventDefault();
      await copyCode(otpChip.dataset.copyOtp);
      return;
    }
    const star = event.target.closest('[data-star]');
    if (star) {
      event.stopPropagation();
      toggleStar(star.dataset.star);
      return;
    }
    const act = event.target.closest('[data-act]');
    if (act) {
      event.stopPropagation();
      if (act.dataset.act === 'archive') moveThread(act.dataset.id, 'archive');
      if (act.dataset.act === 'trash') moveThread(act.dataset.id, 'trash');
      if (act.dataset.act === 'unread' || act.dataset.act === 'read') {
        const t = state.threads.find((x) => x.id === act.dataset.id);
        if (t?.lastMessageId) {
          // The hover button mirrors the thread's current state: an unread row
          // offers 标为已读, a read one 标为未读.
          const markUnread = act.dataset.act === 'unread';
          const ids = markUnread
            ? [t.lastMessageId]
            : (t.unreadMessageIds?.length ? t.unreadMessageIds : [t.lastMessageId]);
          markSeen(ids, !markUnread);
          toast(markUnread ? '已标为未读' : '已标为已读');
        }
      }
      return;
    }
    if (event.target.closest('[data-check]')) return;
    const row = event.target.closest('[data-thread]');
    if (row) openThread(row.dataset.thread);
  });

  $('#thread-head').addEventListener('click', (event) => {
    const edit = event.target.closest('[data-edit-local-draft]');
    if (edit) editLocalDraft(edit.dataset.editLocalDraft);
    if (event.target.closest('[data-edit-cloud-draft]')) editCloudDraft().catch((err) => toast(`打开草稿失败：${err.message}`, 'error', 6000));
    if (event.target.closest('[data-delete-cloud-draft]')) deleteCloudDraft().catch((err) => toast(`删除草稿失败：${err.message}`, 'error', 6000));
  });

  // Toolbar select-all: write the exact same ids the rows render from into the
  // selection set, then repaint every visible row checkbox in one pass.
  $('#select-all').addEventListener('change', (event) => {
    const on = event.target.checked;
    if (on) for (const t of state.threads) state.selected.add(t.id);
    else for (const t of state.threads) state.selected.delete(t.id);
    syncSelectionUi();
  });

  // Single row checkbox (change fires even when the click lands on the label).
  // Infinite scroll: near the bottom, append the next page (and backfill older
  // mail from the server once the local window runs out).
  $('#thread-list').addEventListener('scroll', () => {
    const list = $('#thread-list');
    if (list.scrollTop + list.clientHeight < list.scrollHeight - 260) return;
    loadMoreThreads();
  });

  $('#thread-list').addEventListener('change', (event) => {
    const label = event.target.closest('[data-check]');
    if (!label) return;
    const id = label.dataset.check;
    if (event.target.checked) state.selected.add(id);
    else state.selected.delete(id);
    syncSelectionUi();
  });

  // Bulk actions over the current selection.
  $('#bulk-bar').addEventListener('click', async (event) => {
    const btn = event.target.closest('[data-bulk]');
    if (!btn) return;
    if (btn.dataset.bulk === 'clear') {
      clearSelection();
      return;
    }
    await runBulkAction(btn.dataset.bulk, btn);
  });

  $('#thread-messages').addEventListener('click', (event) => {
    const card = event.target.closest('.message-card');
    const head = event.target.closest('.message-head');
    if (head && card) {
      const senderToggle = event.target.closest('.sender-address-toggle');
      if (senderToggle) {
        event.stopPropagation();
        const address = $('.sender-address', senderToggle.parentElement);
        const showAddress = address.hidden;
        address.hidden = !showAddress;
        senderToggle.setAttribute('aria-expanded', String(showAddress));
        return;
      }
      const detailsToggle = event.target.closest('.message-details-toggle');
      if (detailsToggle) {
        event.stopPropagation();
        const details = $('.message-details', card);
        const showDetails = details.hidden;
        details.hidden = !showDetails;
        detailsToggle.setAttribute('aria-expanded', String(showDetails));
        detailsToggle.setAttribute('aria-label', showDetails ? '隐藏邮件详细信息' : '显示邮件详细信息');
        return;
      }
      if (!event.target.closest('[data-msg-act]')) {
        const open = !card.classList.contains('expanded');
        card.classList.toggle('expanded', open);
        // A folded card hides its body with `display:none`, so its frames had
        // no layout when first measured; re-measure once they are visible.
        if (open) requestAnimationFrame(() => $$('iframe.email-frame', card).forEach(fitEmailFrame));
        return;
      }
    }
    const act = event.target.closest('[data-msg-act]');
    if (!act) return;
    const message = state.thread?.messages.find((m) => m.id === act.dataset.id);
    if (!message) return;
    if (act.dataset.msgAct === 'translate') translateMessage(message.id);
    if (act.dataset.msgAct === 'speak') {
      speak(message.text, detectLang(message.text), `message:${message.id}`, act);
    }
    if (act.dataset.msgAct === 'reply') openCompose({ mode: 'reply', thread: state.thread, message });
  });

  $('#btn-back').addEventListener('click', () => {
    closeReaderPane();
    $('#btn-not-junk').hidden = true;
    const purgeBtn = $('#btn-purge');
    if (purgeBtn) purgeBtn.hidden = true;
    state.activeId = null;
    state.thread = null;
    state.localDraftPreview = null;
    renderList();
  });

  $('#btn-archive').addEventListener('click', () => state.activeId && moveThread(state.activeId, 'archive'));
  $('#btn-trash').addEventListener('click', () => state.activeId && moveThread(state.activeId, 'trash'));
  // 移动到… from the reader: the picker opens under the toolbar button, and a
  // second click on it closes the picker again.
  $('#btn-move').addEventListener('click', (event) => {
    const pop = $('#move-pop');
    if (pop && !pop.hidden) {
      closeMovePop();
      return;
    }
    if (state.activeId) openMovePop(event.currentTarget, [state.activeId]);
  });
  // 彻底删除 from the reader: same two-step confirmation as the context menu.
  $('#btn-purge').addEventListener('click', async () => {
    if (!state.activeId) return;
    const ok = await askConfirm('彻底删除这个会话？此操作不可恢复。', { title: '彻底删除' });
    if (ok) purgeThreads([state.activeId], { confirmed: true });
  });
  // Put a misfiled message back in the inbox (shown only inside 垃圾邮件).
  $('#btn-not-junk').addEventListener('click', () => {
    if (state.activeId) moveThread(state.activeId, 'inbox', { message: '已移回收件箱' });
  });
  $('#btn-unread').addEventListener('click', async () => {
    const last = state.thread?.messages.at(-1);
    if (!last) return;
    await markSeen(last.id, false);
    toast('已标为未读');
    closeReaderPane();
    await loadThreads();
  });

  $('#btn-ai-panel').addEventListener('click', () => {
    const panel = $('#ai-panel');
    if (panel.hidden) openAiPanel(state.aiTab);
    else closeAiPanel();
  });
  $('#btn-ai-close').addEventListener('click', closeAiPanel);

  $$('.ai-tab').forEach((tab) =>
    tab.addEventListener('click', () => openAiPanel(tab.dataset.tab)),
  );

  $('#btn-translate').addEventListener('click', () => {
    const last = state.thread?.messages.at(-1);
    if (last) {
      const toggle = $(`[data-translation-toggle="${CSS.escape(last.id)}"]`);
      const card = toggle?.closest('.message-card');
      card?.classList.add('expanded');
      if (card) requestAnimationFrame(() => fitEmailFrames(card));
      translateMessage(last.id);
    }
  });
  const readerMore = $('#reader-more');
  readerMore.addEventListener('click', (event) => {
    if (event.target.closest('button')) readerMore.open = false;
  });
  document.addEventListener('click', (event) => {
    if (!readerMore.contains(event.target)) readerMore.open = false;
  });
  readerMore.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && readerMore.open) {
      event.stopPropagation();
      readerMore.open = false;
      readerMore.querySelector('summary').focus();
    }
  });

  $('#btn-speak').addEventListener('click', () => {
    if (voice.speaking) {
      stopSpeaking();
      return;
    }
    const text = state.thread?.messages.map((m) => `${m.from?.name || m.from?.email}：${m.text}`).join('\n\n');
    speak(text, detectLang(state.thread?.messages.at(-1)?.text || ''), `thread:${state.activeId}`, $('#btn-speak'));
  });

  $('#btn-voice-global').addEventListener('click', () => openSettings('voice'));
  $('#btn-reply').addEventListener('click', () => state.thread && openCompose({ mode: 'reply', thread: state.thread }));
  $('#btn-forward').addEventListener('click', () => state.thread && openCompose({ mode: 'forward', thread: state.thread }));
  $('#btn-export-eml').addEventListener('click', exportEml);

  $('#quick-reply').addEventListener('click', (event) => {
    const pill = event.target.closest('[data-reply]');
    if (!pill || !state.thread) return;
    openCompose({ mode: pill.dataset.reply, thread: state.thread });
  });

  $('#ai-panel-body').addEventListener('click', onAiPanelClick);

  bindComposeEvents();

  // Attachment preview: fetched as a blob so a stored file can never execute
  // inside the app's origin.
  document.addEventListener('click', (event) => {
    // External links must never navigate the app window; open them in the
    // system browser (Tauri opener) or a new tab (browser mode).
    const link = event.target.closest('a[href]');
    if (link) {
      const href = link.getAttribute('href') || '';
      if (/^(https?:|mailto:|tel:)/i.test(href)) {
        event.preventDefault();
        openExternal(href);
        return;
      }
    }
    const chip = event.target.closest('[data-att]');
    if (chip) {
      event.preventDefault();
      const mime = chip.dataset.mime || '';
      const index = Number(chip.dataset.attIndex) || 0;
      if (!canPreview(mime)) {
        // The attachment chip consistently means download/save. Previewable
        // types open in the lightbox with an explicit save action.
        saveAttachmentToDisk(chip.dataset.att, index, chip.dataset.name);
      } else {
        openAttachment(chip.dataset.att, index, chip.dataset.name, chip.dataset.size, mime);
      }
      return;
    }
    if (event.target.closest('#lightbox-close') || event.target.id === 'lightbox') closeLightbox();
  });
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && !$('#lightbox').hidden) closeLightbox();
  });

  $('#voice-stop').addEventListener('click', () => {
    voice.recognition?.stop();
    $('#voice-bar').hidden = true;
  });

  $('#settings-modal').addEventListener('click', (event) => {
    if (event.target.id === 'settings-modal') closeSettings();
    const tab = event.target.closest('.settings-tab');
    if (tab) renderSettings(tab.dataset.tab);
    const themeBtn = event.target.closest('[data-theme-set]');
    if (themeBtn) {
      // Apply + persist right away: the swatch is a live preview, and the
      // density/scale fields are saved by the tab's own button.
      applyTheme(themeBtn.dataset.themeSet, { save: true });
      renderAppearanceSettings($('#settings-body'));
    }
  });
  $('#settings-body').addEventListener('click', onSettingsClick);
  $('#settings-body').addEventListener('change', onSettingsChange);
  // 手动粘贴回调链接：回车即提交。输入框是动态渲染的，所以用事件委托。
  $('#settings-body').addEventListener('keydown', (event) => {
    captureShortcut(event);
    if (event.key === 'Enter' && event.target.id === 'oauth-manual-url') {
      event.preventDefault();
      completeManualOauth();
    }
  });

  // OAuth popup listener
  window.addEventListener('message', (event) => {
    if (event.data?.type === 'mailmuse-oauth' && event.data.ok) {
      toast('授权成功，正在刷新账号…');
      refreshBootstrap();
    }
  });

  document.addEventListener('keydown', onGlobalKey);

  /* ------------------------------------------------- contacts & priority */

  $('#btn-attachments').addEventListener('click', openHub);
  $('#btn-hub-close').addEventListener('click', closeHub);
  $('#hub-modal').addEventListener('click', (event) => {
    if (event.target.id === 'hub-modal') closeHub();
  });
  $('#hub-query').addEventListener('input', (event) => {
    const value = event.target.value;
    clearTimeout(hubTimer);
    hubTimer = setTimeout(() => loadHub(value), 220);
  });
  $('#hub-list').addEventListener('click', (event) => {
    const item = event.target.closest('[data-hub-att]');
    if (!item) return;
    openAttachment(item.dataset.hubAtt, Number(item.dataset.hubIndex) || 0, item.dataset.name, item.dataset.size, item.dataset.mime);
  });
  $('#btn-contacts').addEventListener('click', openContacts);
  $('#btn-contacts-close').addEventListener('click', closeContacts);
  // Clicking the dimmed backdrop closes, clicking inside the card does not.
  $('#contacts-modal').addEventListener('click', (event) => {
    if (event.target.id === 'contacts-modal') closeContacts();
  });
  $('#btn-contact-new').addEventListener('click', () => openContactEditor(null));
  $('#btn-contact-cancel').addEventListener('click', () => {
    $('#contact-form').hidden = true;
    state.editingContact = null;
  });
  $('#contact-form').addEventListener('submit', submitContactForm);
  $('#contact-name').addEventListener('keydown', (event) => {
    if (event.key === 'Enter') {
      event.preventDefault();
      submitContactForm(event);
    }
  });
  $('#contacts-list').addEventListener('click', (event) => {
    const edit = event.target.closest('[data-contact-edit]');
    if (edit) {
      const row = state.contacts.list.find((c) => c.id === edit.dataset.contactEdit);
      if (row) openContactEditor(row);
      return;
    }
    const del = event.target.closest('[data-contact-delete]');
    if (del) deleteContactRow(del.dataset.contactDelete);
  });
  $('#contacts-groups').addEventListener('click', (event) => {
    const btn = event.target.closest('[data-contact-group]');
    if (!btn) return;
    state.contacts.group = btn.dataset.contactGroup;
    renderContacts();
  });
  $('#contacts-search').addEventListener('input', (event) => {
    state.contacts.query = event.target.value;
    renderContacts();
  });
  $('#btn-contact-import').addEventListener('click', () => $('#contacts-file').click());
  $('#contacts-file').addEventListener('change', (event) => {
    const file = event.target.files?.[0];
    importContactsFile(file);
    event.target.value = '';
  });
  $('#btn-contact-export').addEventListener('click', exportContacts);

  // Sender popover (读信页).
  $('#contact-pop-groups').addEventListener('click', (event) => {
    const btn = event.target.closest('[data-contact-pick]');
    if (btn) applyContactGroup(btn.dataset.contactPick);
  });
  $('#contact-pop-cancel').addEventListener('click', closeContactPopover);
  // 验证码 / 退订 live in the reader header strip.
  $('#thread-tools').addEventListener('click', async (event) => {
    const copy = event.target.closest('[data-copy-otp]');
    if (copy) {
      await copyCode(copy.dataset.copyOtp);
      return;
    }
    if (event.target.closest('[data-unsub]')) await unsubscribeCurrent();
  });

  // Quoted history: injected on first open, then just toggled.
  $('#thread-messages').addEventListener('click', (event) => {
    const toggle = event.target.closest('[data-quote]');
    if (!toggle) return;
    event.preventDefault();
    event.stopPropagation();
    toggleQuoteBlock(toggle);
  });

  $('#thread-messages').addEventListener('click', (event) => {
    const chip = event.target.closest('[data-contact-email]');
    if (!chip) return;
    event.preventDefault();
    event.stopPropagation();
    const email = chip.dataset.contactEmail;
    const sender = state.thread?.messages.find(
      (m) => contactKey(m.from?.email || '') === contactKey(email),
    )?.from;
    openContactPopover(chip, email, sender?.name || '');
  });

  // Reader toolbar: the two manual verdicts, applied to the newest message in
  // the open thread (the one the toolbar's other actions also target).
  $('#btn-prio-important').addEventListener('click', () => {
    const last = state.thread?.messages.at(-1);
    if (last) setMessagePriority(last.id, 2, { threadId: state.thread.id });
  });
  $('#btn-prio-junk').addEventListener('click', () => {
    const last = state.thread?.messages.at(-1);
    if (last) setMessagePriority(last.id, 0, { threadId: state.thread.id });
  });

  // Inbox focus (全部 / 重点 / 通知低优).
  $('#focus-bar').addEventListener('click', (event) => {
    const btn = event.target.closest('[data-focus]');
    if (btn) setFocus(btn.dataset.focus);
  });

  // Right-click menu on a thread row.
  $('#thread-list').addEventListener('contextmenu', (event) => {
    const row = event.target.closest('.thread-row');
    if (!row) return;
    const thread = state.threads.find((t) => t.id === row.dataset.thread);
    if (!thread) return;
    event.preventDefault();
    openCtxMenu(event, thread);
  });
  $('#ctx-menu').addEventListener('click', (event) => {
    const btn = event.target.closest('[data-ctx]');
    if (btn) runCtxAction(btn.dataset.ctx);
  });
  // 「移动到…」: the ids are read before closing, because closing clears them.
  $('#move-pop').addEventListener('click', (event) => {
    const btn = event.target.closest('[data-move-to]');
    if (!btn) return;
    const ids = state.moveIds.slice();
    const scope = btn.dataset.moveScope || '';
    closeMovePop();
    runMoveTo(ids, btn.dataset.moveTo, scope);
  });
  document.addEventListener('mousedown', (event) => {
    if (!event.target.closest('#ctx-menu')) closeCtxMenu();
    // The toolbar button that opens the picker also has to toggle it shut
    // instead of closing and immediately reopening on the same click.
    if (!event.target.closest('#move-pop') && !event.target.closest('#btn-move') && !event.target.closest('[data-bulk="move"]')) {
      closeMovePop();
    }
    if (!event.target.closest('#contact-pop') && !event.target.closest('[data-contact-email]')) {
      closeContactPopover();
    }
  });
  window.addEventListener('resize', () => {
    closeCtxMenu();
    closeMovePop();
    closeContactPopover();
  });
}

function detectLang(text = '') {
  const zh = (text.match(/[\u4e00-\u9fa5]/g) || []).length;
  const latin = (text.match(/[a-zA-Z]/g) || []).length;
  if (zh > latin * 0.15) return 'zh-CN';
  if (/[\u3040-\u30ff]/.test(text)) return 'ja-JP';
  if (/[\uac00-\ud7af]/.test(text)) return 'ko-KR';
  return 'en-US';
}

function onGlobalKey(event) {
  if (event.defaultPrevented || event.isComposing) return;
  const tag = (event.target.tagName || '').toLowerCase();
  const typing = ['input', 'textarea', 'select'].includes(tag) || event.target.isContentEditable;

  if (event.key === 'Escape') {
    if (!$('#settings-modal').hidden) return closeSettings();
    if ($('#move-pop') && !$('#move-pop').hidden) return closeMovePop();
    if (!$('#compose').hidden) {
      // First Escape dismisses an open popover; the second closes the composer.
      const openPop = COMPOSE_POPS.map((selector) => $(selector)).find((node) => node && !node.hidden);
      if (openPop) {
        closeComposePops();
        return;
      }
      return closeCompose();
    }
    if ($('#ai-panel') && !$('#ai-panel').hidden && !typing) return closeAiPanel();
  }
  if (typing || !$('#settings-modal').hidden || !$('#compose').hidden ||
      !$('#contacts-modal').hidden || !$('#hub-modal').hidden || !$('#lightbox').hidden) return;
  if (event.target.closest('button, a, summary') && ['Enter', ' '].includes(event.key)) return;
  const key = shortcutKey(event);
  const action = shortcuts.find((shortcut) => key && shortcutBindings(shortcutOverrides, shortcut).includes(key))?.id;
  if (event.repeat && !['next', 'previous'].includes(action)) return;

  if (action === 'search') {
    event.preventDefault();
    $('#search').focus();
    return;
  }
  if (action === 'compose') {
    event.preventDefault();
    openCompose({ mode: 'new' });
    return;
  }
  if (!state.threads.length) return;
  const index = state.threads.findIndex((t) => t.id === state.activeId);
  if (action) event.preventDefault();
  if (action === 'next') {
    event.preventDefault();
    const next = state.threads[Math.min(state.threads.length - 1, index + 1)];
    if (next) openThread(next.id);
  }
  if (action === 'previous') {
    event.preventDefault();
    const prev = state.threads[Math.max(0, index - 1)];
    if (prev) openThread(prev.id);
  }
  if (action === 'open' && index >= 0) openThread(state.threads[index].id);
  if (action === 'reply' && state.thread) openCompose({ mode: 'reply', thread: state.thread });
  if (action === 'archive' && state.activeId) moveThread(state.activeId, 'archive');
  if (action === 'trash' && state.activeId) moveThread(state.activeId, 'trash');
  // Shift+Delete = 彻底删除, the convention every mail client uses. It only
  // fires for mail already in 已删除, so it can never skip the trash.
  if (key === 'Shift+Delete' && state.activeId) {
    event.preventDefault();
    purgeThreads([state.activeId]);
  }
}

/** Drop an account from every piece of UI state the moment the backend has
 *  deleted it: the settings cards, the sidebar tree, its unread badge, its
 *  cached folder list, and any open view that belonged to it. Without this the
 *  deleted row kept rendering from the stale `state.accounts` snapshot and the
 *  next click on its trash icon asked the backend for an id that no longer
 *  existed ("账号不存在"). */
function forgetAccount(id) {
  state.accounts = state.accounts.filter((a) => a.id !== id);
  delete state.unreadByAccount[id];
  delete state.inboxUnreadByAccount[id];
  delete state.serverFolders[id];
  state.expandedAccounts = state.expandedAccounts.filter((x) => x !== id);
  saveExpanded();
  if (state.accountId === id) {
    // The view the user is looking at just vanished: fall back to the unified
    // inbox instead of leaving a filtered list with no account behind it.
    state.accountId = null;
    state.folder = 'inbox';
    state.unreadOnly = false;
    state.activeId = null;
    state.thread = null;
    clearSelection({ rerender: false });
    closeReaderPane();
  }
  renderAccountTree();
  renderViews();
  if (!$('#settings-modal')?.hidden) renderSettings(state.settingsTab);
}

async function refreshBootstrap({ dropAccountId = null } = {}) {
  try {
    const data = await boot();
    // `dropAccountId` keeps a just-deleted account out of the list even if the
    // bootstrap answer was produced from a snapshot taken before the delete.
    state.accounts = (data.accounts || state.accounts).filter((a) => a.id !== dropAccountId);
    state.settings = data.settings || state.settings;
    state.vault = data.vault || state.vault;
    state.capabilities = data.capabilities || state.capabilities;
    state.oauth = data.oauth || state.oauth;
    renderAccountTree();
    renderEngineStatus();
    renderSettings(state.settingsTab);
    refreshUnreadCounts();
    await loadThreads();
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function syncAll() {
  const btn = $('#btn-refresh');
  btn.classList.add('on');
  try {
    // Concurrent: one slow server must not delay the others (the backend
    // serialises per account, and each success pushes a mail:event that
    // refreshes the list and badges on its own).
    const results = await Promise.allSettled(
      state.accounts.map(async (account) => {
        const report = await api(`/accounts/${account.id}/sync`, { method: 'POST' });
        toast(t('{account}：拉到 {fetched} 封（新增 {added}）', { account: account.email, fetched: report.fetched, added: report.newMessages }));
        return report;
      }),
    );
    const failed = results.find((r) => r.status === 'rejected');
    if (failed) toast(`${failed.reason?.message || '部分账号同步失败'}`, 'error', 6000);
    await loadThreads();
  } finally {
    btn.classList.remove('on');
  }
}

async function runAiSearch() {
  const query = $('#search').value.trim();
  if (!query) {
    toast('先输入想找什么，例如「上个月那张没付的发票」', 'error');
    return;
  }
  if (!isAiConfigured() && !state.demo) {
    toast('需要先在设置里配置模型', 'error');
    openSettings('models');
    return;
  }
  $('#thread-list').innerHTML = skeleton(3);
  try {
    const data = await api('/ai/search', { method: 'POST', body: { accountId: state.accountId || currentAccount()?.id, query, limit: 60 } });
    state.threads = data.threads || [];
    state.total = state.threads.length;
    state.listMode = 'semantic';
    renderList();
    if (data.answer) showAiBanner(`${data.answer}${data.explanation ? `（${data.explanation}）` : ''}`);
  } catch (err) {
    toast(err.message, 'error', 6000);
    await loadThreads();
  }
}

/* ------------------------------------------------------- AI panel handlers */

let aiDraftRequest = 0;

async function onAiPanelClick(event) {
  const action = event.target.closest('[data-ai-action]')?.dataset.aiAction;
  if (!action) {
    const retry = event.target.closest('[data-ai-retry]')?.dataset.aiRetry;
    if (retry === 'summary') loadSummary({ refresh: true });
    if (event.target.closest('[data-open-settings]')) openSettings('models');
    const taskItem = event.target.closest('.task-item');
    if (taskItem && event.target.closest('.box')) taskItem.classList.toggle('done');
    return;
  }

  if (action === 'tasks') {
    openAiPanel('tasks');
    loadTasks();
  }
  if (action === 'refresh-summary') loadSummary({ refresh: true });
  if (action === 'refresh-tasks') loadTasks({ refresh: true });
  if (action === 'copy-summary') {
    const s = state.ai.summary;
    const text = [
      s.tldr,
      '',
      '结论：',
      ...(s.conclusions || []).map((c) => `- ${c}`),
      '',
      '未决：',
      ...(s.openQuestions || []).map((c) => `- ${c}`),
      '',
      '截止：',
      ...(s.deadlines || []).map((d) => `- ${d.what} — ${d.due || '未定'}`),
    ].join('\n');
    await navigator.clipboard?.writeText(text);
    toast('摘要已复制');
  }
  if (action === 'export-tasks') {
    const tasks = state.ai.tasks?.tasks || [];
    const md = tasks.map((t) => `- [ ] ${t.title}${t.due ? ` (due ${t.due})` : ''}${t.owner ? ` @${t.owner}` : ''}`).join('\n');
    await navigator.clipboard?.writeText(md);
    toast('待办已复制为 Markdown 清单');
  }
  if (action === 'gen-draft') {
    const requestedThread = state.thread;
    if (!requestedThread) return;
    const requestedThreadId = requestedThread.id;
    const requestId = ++aiDraftRequest;
    const intent = $('#draft-intent')?.value || '';
    const tone = $('#draft-tone')?.value || 'professional';
    const language = $('#draft-lang')?.value || '';
    $('#ai-panel-body').insertAdjacentHTML('afterbegin', loadingBlock());
    try {
      const data = await api('/ai/draft', {
        method: 'POST',
        body: { accountId: requestedThread.accountId || currentAccount()?.id, threadId: requestedThreadId, intent, tone, language },
      });
      if (requestId !== aiDraftRequest || state.activeId !== requestedThreadId || state.thread?.id !== requestedThreadId || state.ai?.threadId !== requestedThreadId) return;
      state.ai.draft = data;
      renderDraftTab();
      if (intent) $('#draft-intent').value = intent;
    } catch (err) {
      if (requestId !== aiDraftRequest || state.activeId !== requestedThreadId || state.thread?.id !== requestedThreadId || state.ai?.threadId !== requestedThreadId) return;
      toast(err.message, 'error', 6000);
      renderDraftTab();
    }
  }
  if (action === 'use-draft') {
    const draft = state.ai.draft;
    if (!draft) return;
    if (!openCompose({ mode: 'reply', thread: state.thread })) return;
    const editor = composeEditor();
    const paragraphs = String(draft.body || '')
      .replace(/\r\n/g, '\n')
      .split(/\n{2,}/)
      .map((block) => `<div>${esc(block).replace(/\n/g, '<br>')}</div>`)
      .join('');
    editor.innerHTML = paragraphs + (state.compose.signatureHtml || '') + (state.compose.quoteHtml || '');
    editor.dataset.empty = 'false';
    $('#compose-subject').value = draft.subject;
    placeCaretAtStart();
    toast('草稿已填入编辑器，发送前请检查');
  }
  if (action === 'copy-draft') {
    await navigator.clipboard?.writeText(state.ai.draft?.body || '');
    toast('草稿已复制');
  }
}

/* ------------------------------------------------------ settings handlers */

/* ---------------------------------------------------------- attachment hub */

/** Pending search debounce for the hub. */
let hubTimer = 0;

function hubIcon(mime) {
  const type = String(mime || '').toLowerCase();
  if (type.startsWith('image/')) return 'image';
  if (type.startsWith('audio/')) return 'speaker';
  if (type.includes('pdf') || type.includes('word') || type.includes('sheet') || type.includes('excel') || type.includes('presentation')) return 'doc';
  return 'attach';
}

async function openHub() {
  const modal = $('#hub-modal');
  if (!modal) return;
  modal.hidden = false;
  const search = $('#hub-query');
  if (search) search.value = '';
  await loadHub('');
  search?.focus();
}

function closeHub() {
  const modal = $('#hub-modal');
  if (modal) modal.hidden = true;
}

async function loadHub(query) {
  const list = $('#hub-list');
  if (list) list.innerHTML = '<div class="hub-empty">正在读取附件…</div>';
  try {
    const data = await api('/attachments/all', { query: { query: query || '', limit: 300 } });
    renderHub(data);
  } catch (err) {
    if (list) list.innerHTML = `<div class="hub-empty">${esc(err.message)}</div>`;
  }
}

function renderHub(data) {
  const items = data?.attachments || [];
  const meta = $('#hub-meta');
  if (meta) {
    meta.textContent = items.length
      ? `${items.length} 个附件${data.total > items.length ? `（共 ${data.total} 个）` : ''}`
      : '';
  }
  const list = $('#hub-list');
  if (!list) return;
  if (!items.length) {
    list.innerHTML = '<div class="hub-empty">没有找到附件</div>';
    return;
  }
  list.innerHTML = items
    .map((a) => {
      const sender = a.from?.name || a.from?.email || '';
      return `<button class="hub-item" data-hub-att="${esc(a.messageId)}" data-hub-index="${a.index}"
        data-name="${esc(a.filename)}" data-size="${esc(fmtSize(a.size))}" data-mime="${esc(a.mime)}"
        title="${esc(a.subject)}">
        <span class="hub-glyph">${icon(hubIcon(a.mime))}</span>
        <span class="hub-item-main">
          <span class="hub-name">${esc(a.filename)}</span>
          <span class="hub-sub">${esc(sender)} · ${esc(fmtDate(a.date))} · ${esc(a.subject)}</span>
        </span>
        <span class="hub-size">${esc(fmtSize(a.size))}</span>
      </button>`;
    })
    .join('');
}

/** Persist the per-account signature and alias list from the settings form. */
async function saveAccountIdentity(accountId) {
  const row = document.querySelector(`[data-sign-account="${accountId}"]`);
  if (!row) return;
  const signature = row.querySelector('.sign-area')?.value ?? '';
  const aliases = (row.querySelector('.sign-alias')?.value || '')
    .split(',')
    .map((part) => part.trim())
    .filter(Boolean);
  try {
    const account = await api(`/accounts/${encodeURIComponent(accountId)}`, {
      method: 'PATCH',
      body: { signature, aliases },
    });
    const index = state.accounts.findIndex((a) => a.id === accountId);
    if (index >= 0) state.accounts[index] = account;
    toast(aliases.length ? `已保存签名与 ${aliases.length} 个别名` : '已保存签名');
  } catch (err) {
    toast(err.message, 'error', 5000);
  }
}

function onSettingsClick(event) {
  const edit = event.target.closest('[data-shortcut-edit]');
  if (edit) {
    editingShortcut = edit.dataset.shortcutEdit;
    renderShortcutSettings($('#settings-body'));
    $(`[data-shortcut-edit="${editingShortcut}"]`).focus();
    return;
  }
  const disable = event.target.closest('[data-shortcut-disable]');
  if (disable) {
    saveShortcutSettings({ ...shortcutOverrides, [disable.dataset.shortcutDisable]: '' });
    return;
  }
  if (event.target.closest('[data-shortcut-reset]')) {
    saveShortcutSettings({});
    return;
  }
  const oauthBtn = event.target.closest('[data-oauth]');
  if (oauthBtn) {
    startOauth(oauthBtn.dataset.oauth);
    return;
  }
  const protoTab = event.target.closest('[data-proto]');
  if (protoTab) {
    selectDiscoveredProtocol(protoTab.dataset.proto);
    return;
  }
  const signSave = event.target.closest('[data-sign-save]');
  if (signSave) {
    saveAccountIdentity(signSave.dataset.signSave);
    return;
  }
  const accountActionButton = event.target.closest('[data-acc-action]');
  const accAction = accountActionButton?.dataset.accAction;
  if (accAction) {
    void handleAccountAction(accAction, accountActionButton.dataset.id, accountActionButton)
      .catch((err) => toast(err?.message || String(err), 'error', 6000));
    return;
  }
  const modelProvider = event.target.closest('[data-model-provider]');
  if (modelProvider) {
    const id = modelProvider.dataset.modelProvider;
    const previous = state.settings.ai.activeProvider;
    state.settings.ai.activeProvider = id;
    renderModelSettings($('#settings-body'));
    saveSettings({ ai: { ...state.settings.ai, activeProvider: id } })
      .then((data) => {
        state.settings = data;
        renderModelSettings($('#settings-body'));
      })
      .catch(() => {
        state.settings.ai.activeProvider = previous;
        renderModelSettings($('#settings-body'));
      });
    return;
  }
  const modelAction = event.target.closest('[data-model-action]')?.dataset.modelAction;
  if (modelAction) {
    handleModelAction(modelAction);
    return;
  }
  const modelPick = event.target.closest('[data-model-pick]');
  if (modelPick) {
    const input = $('#model-name');
    const model = modelPick.dataset.modelPick;
    if (input) input.value = model;
    const status = $('#model-discovered span');
    if (status) status.textContent = `已选择「${model}」，保存设置后生效。`;
    return;
  }
  const trAction = event.target.closest('[data-tr-action]')?.dataset.trAction;
  if (trAction) {
    handleTranslationAction(trAction);
    return;
  }
  const voiceAction = event.target.closest('[data-voice-action]')?.dataset.voiceAction;
  if (voiceAction) {
    handleVoiceAction(voiceAction);
    return;
  }
  const composeAction = event.target.closest('[data-compose-action]')?.dataset.composeAction;
  if (composeAction) {
    handleComposeAction(composeAction);
  }
}

async function handleComposeAction(action) {
  const signature = $('#compose-signature')?.value ?? '';
  if (action === 'save-signature') {
    try {
      state.settings = await saveSettings({
        compose: { ...(state.settings.compose || {}), signature, formatBar: $('#compose-format-bar')?.checked !== false },
      });
      localStorage.removeItem('mailmuse.formatBar');
      renderComposeSettings($('#settings-body'));
    } catch {
      /* saveSettings already surfaced the error */
    }
    return;
  }
  if (action === 'insert-signature-now') {
    if ($('#compose').hidden) {
      toast('先打开一个写信窗口，再插入签名', 'error');
      return;
    }
    insertSignature(signature.trim() ? signatureHtml(signature) : '');
    toast('已插入签名');
  }
}

function onSettingsChange(event) {
  const id = event.target.id;
  if (id === 'startup-enabled') {
    const input = event.target;
    const enabled = input.checked;
    input.disabled = true;
    return saveSettings({ startWithSystem: enabled }, { quiet: true })
      .then(() => toast(enabled ? '已启用登录时自动启动' : '已关闭登录时自动启动'))
      .catch(() => { input.checked = state.settings?.startWithSystem === true; })
      .finally(() => { input.disabled = false; });
  }
  if (id === 'model-base') {
    const consent = $('#ai-content-consent');
    if (consent) consent.checked = false;
    return;
  }
  if (id === 'tr-provider' || id === 'tr-libre') {
    const consent = $('#tr-content-consent');
    if (consent) consent.checked = false;
    return;
  }
  if (id === 'notification-new-mail-sound') {
    const input = event.target;
    input.disabled = true;
    saveSettings({ sync: { ...state.settings.sync, newMailSound: input.checked } })
      .catch(() => { input.checked = state.settings?.sync?.newMailSound !== false; })
      .finally(() => { input.disabled = false; });
    return;
  }
  if (id === 'ui-language') {
    applyLanguage(event.target.value);
    localStorage.setItem('mailmuse.language', currentLanguage());
    updateShortcutHints();
    applyTheme(currentThemeChoice(), { persist: false, syncNative: false });
    renderAccountTree();
    renderEngineStatus();
    renderList();
    renderLanguageSettings($('#settings-body'));
    $('#ui-language')?.focus();
    return;
  }
  if (id === 'set-scale') {
    applyFontScale(Number(event.target.value));
    const label = event.target.previousElementSibling;
    if (label) label.textContent = `字号缩放 ${event.target.value}×`;
  }
  if (id === 'voice-rate' || id === 'voice-pitch') {
    const label = event.target.previousElementSibling;
    if (label) label.textContent = `${id === 'voice-rate' ? '语速' : '音调'} ${event.target.value}`;
  }
  if (id === 'tr-provider') {
    // keep the key fields visible; the note explains which one is needed
  }
  if (id === 'compose-format-bar') {
    localStorage.removeItem('mailmuse.formatBar');
    state.settings.compose = { ...(state.settings.compose || {}), formatBar: event.target.checked };
    saveSettings({ compose: state.settings.compose }).catch(() => {});
  }
  if (id === 'network-mode') {
    // 自定义代理的输入框只在「自定义」模式下出现。
    const custom = $('#network-custom');
    if (custom) custom.hidden = event.target.value !== 'custom';
  }
}

async function startOauth(provider) {
  // No client-id gate any more: the backend falls back to the built-in
  // Thunderbird client, so the button works on a fresh install. A missing id is
  // no longer a reason to refuse — the sign-in either succeeds or the provider
  // itself explains what it objected to.
  try {
    const data = await api(`/oauth/start?provider=${encodeURIComponent(provider)}`);
    if (!data?.url) throw new Error('后端没有返回授权地址');
    // The backend already calls ShellExecute and reports whether it worked;
    // only fall back to the webview opener when it did not.
    const opened = data.opened === true ? true : await openExternal(data.url);
    if (!opened) {
      toast(`无法自动打开浏览器，请手动访问：${data.url}`, 'error', 12000);
      return;
    }
    toast('已在默认浏览器打开授权页面，完成后会自动返回', 'ok', 5200);
  } catch (err) {
    toast(err.message, 'error', 8000);
  }
}

/**
 * Fallback for a browser that never follows the loopback redirect.
 *
 * The normal path is: browser → `http://localhost:<port>/callback` → the app
 * exchanges the code and emits `oauth:complete`. When that redirect is blocked
 * (firewall, extension, a proxy rewriting `localhost`), the address bar still
 * holds the whole callback — so the user pastes it and the backend trades it for
 * a token along exactly the same path, then releases the listener.
 */
async function completeManualOauth() {
  const input = $('#oauth-manual-url');
  const callbackUrl = input?.value.trim() || '';
  if (!callbackUrl) {
    toast('请先粘贴浏览器地址栏里的 http://localhost:… 链接', 'error', 7000);
    return;
  }
  try {
    const done = await api('/oauth/complete-manual', { method: 'POST', body: { callbackUrl } });
    if (input) input.value = '';
    input?.closest('details')?.removeAttribute('open');
    // 桌面版由 `oauth:complete` 事件统一提示并刷新账号，避免同一次登录弹两次；
    // 演示模式没有事件通道，这里补一条提示。
    if (runtime.demo) toast(`已连接 ${done?.email || '账号'}（演示数据）`, 'ok', 5200);
  } catch (err) {
    toast(err.message, 'error', 9000);
  }
}

function setAccountActionBusy(button, busy, title) {
  if (!button) return;
  if (busy) {
    if (!button.classList.contains('is-busy')) {
      button.dataset.previousTitle = button.title;
    }
    button.disabled = true;
    button.classList.add('is-busy');
    button.setAttribute('aria-busy', 'true');
    button.title = title;
    return;
  }
  button.disabled = false;
  button.classList.remove('is-busy');
  button.removeAttribute('aria-busy');
  button.title = button.dataset.previousTitle || button.title;
  delete button.dataset.previousTitle;
}

async function handleAccountAction(action, id, actionButton = null) {
  if (action === 'save-security') {
    const level = $('#security-level')?.value || state.vault?.level || 'convenient';
    const current = state.vault?.level || 'convenient';
    const password = $('#security-password')?.value || '';
    const confirm = $('#security-confirm')?.value || '';
    const needsPassword = level === 'portable' || level === 'strict';
    if (needsPassword && [...password].length < 12) {
      if (level !== current || password) {
        toast('新主密码至少需要 12 个字符', 'error');
        return;
      }
    }
    if (needsPassword && password && password !== confirm) {
      toast('两次输入的新主密码不一致', 'error');
      return;
    }
    if (level === current && !password) {
      toast('当前已经使用此安全等级');
      return;
    }
    try {
      state.vault = await api('/vault/change', {
        method: 'POST',
        body: { level, password: password || undefined },
      });
      $('#security-password').value = '';
      $('#security-confirm').value = '';
      toast('安全等级已更新');
      setTimeout(() => location.reload(), 450);
    } catch (err) {
      toast(err.message || String(err), 'error', 6000);
    }
    return;
  }
  if (action === 'lock-vault') {
    try {
      await api('/vault/lock', { method: 'POST' });
      location.reload();
    } catch (err) {
      toast(err.message || String(err), 'error');
    }
    return;
  }
  if (action === 'oauth-manual') {
    completeManualOauth();
    return;
  }
  if (action === 'save-network') {
    const mode = $('#network-mode')?.value || 'system';
    const network = { mode, protocol: 'http', host: '', port: 0, username: '', password: '', clearPassword: false };
    if (mode === 'custom') {
      network.protocol = $('#network-protocol')?.value || 'http';
      network.host = $('#network-host')?.value.trim() || '';
      network.port = parseInt($('#network-port')?.value, 10) || 0;
      network.username = $('#network-user')?.value.trim() || '';
      network.password = $('#network-pass')?.value || '';
      network.clearPassword = Boolean($('#network-clear-pass')?.checked);
      if (!network.host || !network.port) {
        toast('自定义代理需要填写主机和端口', 'error');
        return;
      }
    }
    try {
      await saveSettings({ network }, { quiet: true });
      renderNetworkSettings($('#settings-body'));
      const label = mode === 'direct' ? '已切换为直连'
        : mode === 'custom' ? `代理已生效：${network.protocol}://${network.host}:${network.port}`
        : '已改为自动跟随系统代理';
      toast(label, 'ok', 5200);
    } catch { /* saveSettings 已经提示过原因 */ }
    return;
  }
  if (action === 'discover') {
    runDiscover();
    return;
  }
  if (action === 'create') {
    const providerId = $('#acc-provider').value;
    const email = $('#acc-email').value.trim();
    if (!email) {
      toast('请填写邮箱地址', 'error');
      return;
    }
    const transport = $('#acc-transport').value;
    const body = { providerId, email, transport, password: $('#acc-password').value };
    if (transport === 'ews') {
      body.ewsUrl = $('#acc-ews').value;
      body.username = $('#acc-ews-username').value.trim();
    }
    if (transport === 'imap' || transport === 'pop3') {
      const smtpSecure = $('#acc-smtp-secure').value;
      Object.assign(body, {
        smtpHost: $('#acc-smtp-host').value,
        smtpPort: Number($('#acc-smtp-port').value) || undefined,
        smtpSecure: smtpSecure === 'tls',
        smtpPlain: smtpSecure === 'plain',
      });
    }
    if (transport === 'imap') {
      body.imapHost = $('#acc-imap-host').value;
      body.imapPort = Number($('#acc-imap-port').value) || undefined;
    }
    if (transport === 'pop3') {
      const pop3Secure = $('#acc-pop3-secure').value;
      Object.assign(body, {
        pop3Host: $('#acc-pop3-host').value,
        pop3Port: Number($('#acc-pop3-port').value) || undefined,
        pop3Secure: pop3Secure === 'tls',
        pop3Plain: pop3Secure === 'plain',
      });
    }
    const button = $('[data-acc-action="create"]');
    if (button.disabled) return;
    button.disabled = true;
    try {
      toast(`正在测试 ${protocolLabel(transport)} 连接…`);
      const created = await api('/accounts', { method: 'POST', body });
      toast(`已保存 ${created.email}，开始同步`);
      await refreshBootstrap();
      try {
        await api(`/accounts/${created.id}/sync`, { method: 'POST' });
        await loadThreads();
      } catch (err) {
        toast(`账号已保存，首次同步失败：${err.message}`, 'error', 8000);
      }
    } catch (err) {
      toast(err.message, 'error', 6000);
    } finally {
      button.disabled = false;
    }
    return;
  }
  if (action === 'sync') {
    if (actionButton?.disabled) return;
    const account = state.accounts.find((item) => item.id === id);
    setAccountActionBusy(actionButton, true, '正在同步…');
    toast(`正在同步 ${account?.email || '邮箱'}…`, 'ok', 6000);
    try {
      const report = await api(`/accounts/${id}/sync`, { method: 'POST' });
      toast(t('同步完成：{fetched} 封，新增 {added}', { fetched: report.fetched, added: report.newMessages }));
      await loadThreads();
      await refreshBootstrap();
    } catch (err) {
      toast(err.message, 'error', 6000);
    } finally {
      setAccountActionBusy(actionButton, false);
    }
    return;
  }
  if (action === 'test') {
    try {
      const out = await api(`/accounts/${id}/test`, { method: 'POST' });
      toast(`连接正常，${out.folders?.length || 0} 个文件夹`);
    } catch (err) {
      toast(err.message, 'error', 7000);
    }
  }
  if (action === 'save-sync') {
    try {
      const data = await saveSettings({
        sync: {
          ...state.settings.sync,
          idle: Boolean($('#sync-idle')?.checked),
          markReadOnOpen: Boolean($('#sync-mark-read')?.checked),
          initialLimit: Number($('#sync-limit').value) || 120,
        },
      });
      state.settings = data;
      toast('同步设置已保存');
      renderAccountSettings($('#settings-body'));
    } catch (err) {
      toast(err.message, 'error', 6000);
    }
    return;
  }
  if (action === 'save-oauth') {
    const googleClientId = $('#oauth-google-id')?.value.trim() || '';
    const microsoftClientId = $('#oauth-ms-id')?.value.trim() || '';
    const googleClientSecret = $('#oauth-google-secret')?.value.trim() || '';
    const microsoftClientSecret = $('#oauth-ms-secret')?.value.trim() || '';
    const strictStateValidation = $('#oauth-state-mode')?.value === 'strict';
    try {
      const data = await saveSettings({
        oauth: { googleClientId, microsoftClientId, googleClientSecret, microsoftClientSecret, strictStateValidation },
      });
      state.settings = data;
      // The backend reads the ids from settings immediately. Only the *channel
      // label* has to follow: a cleared field means "use the built-in client",
      // not "login disabled", so the buttons stay enabled either way.
      const sourceOf = (id) => (String(id || '').trim() ? 'settings' : 'builtin');
      if (state.oauth?.providers) {
        state.oauth = {
          ...state.oauth,
          providers: {
            ...state.oauth.providers,
            google: { ...state.oauth.providers.google, source: sourceOf(googleClientId) },
            microsoft: { ...state.oauth.providers.microsoft, source: sourceOf(microsoftClientId) },
          },
        };
      }
      renderAccountSettings($('#settings-body'));
      toast('OAuth 设置已保存', 'ok');
    } catch (err) {
      toast(`保存失败：${err.message}`, 'error', 6000);
    }
    return;
  }
  if (action === 'delete') {
    if (actionButton?.disabled) return;
    const account = state.accounts.find((a) => a.id === id);
    setAccountActionBusy(actionButton, true, '等待确认…');
    toast('请在确认窗口中确认是否移除此邮箱', 'ok', 6000);
    try {
      const confirmed = await askConfirm(
        `确定要移除 ${account?.email || '该账号'} 及其本地缓存数据吗？\n删除后需要重新登录才能恢复。`,
        { title: '确认移除账号', kind: 'warning' },
      );
      if (!confirmed) return;
      setAccountActionBusy(actionButton, true, '正在等待同步结束…');
      toast('正在移除邮箱；如同步正在进行，会在同步结束后继续…', 'ok', 8000);
      await api(`/accounts/${id}`, { method: 'DELETE' });
      // Repaint immediately from the local removal, then reconcile with the
      // backend — a slow bootstrap must not leave the deleted card on screen.
      forgetAccount(id);
      toast('账号已移除');
      await refreshBootstrap({ dropAccountId: id });
    } catch (err) {
      toast(err?.message || String(err), 'error', 6000);
    } finally {
      setAccountActionBusy(actionButton, false);
    }
  }
}

async function handleModelAction(action) {
  const provider = state.settings.ai.activeProvider;
  if (action === 'fetch') {
    const fetchButton = $('[data-model-action="fetch"]');
    if (fetchButton) {
      fetchButton.disabled = true;
      fetchButton.textContent = '拉取中…';
    }
    try {
      const data = await api(`/ai/models?provider=${encodeURIComponent(provider)}`);
      if (state.settings.ai.activeProvider !== provider) return;
      const models = [...new Set((data.models || []).map((m) => String(m).trim()).filter(Boolean))];
      const list = $('#model-suggestions');
      if (list) {
        list.innerHTML = models.map((m) => `<option value="${esc(m)}">`).join('');
      }
      const discovered = $('#model-discovered');
      if (discovered) {
        const current = $('#model-name')?.value.trim();
        const matched = models.some((model) => model.toLowerCase() === current?.toLowerCase());
        discovered.innerHTML = models.length
          ? `<span>${matched ? '当前模型已在服务端列表中' : current ? `当前填写的「${esc(current)}」不在服务端列表中，可保留自定义名称或选择下方模型` : '选择一个服务端模型以更新配置：'}</span><div class="row-flex" style="gap:6px;flex-wrap:wrap;margin-top:8px">${models
              .map((model) => `<button type="button" class="btn-secondary" data-model-pick="${esc(model)}">${esc(model)}</button>`)
              .join('')}</div>`
          : '没有发现可用模型，请检查服务地址和服务状态。';
      }
      toast(`拉到 ${models.length} 个模型`);
    } catch (err) {
      if (state.settings.ai.activeProvider === provider) {
        const discovered = $('#model-discovered');
        if (discovered) discovered.textContent = `拉取失败：${err.message}。下拉预设项不代表服务端实际模型。`;
        toast(err.message, 'error');
      }
    } finally {
      if (fetchButton?.isConnected) {
        fetchButton.disabled = false;
        fetchButton.innerHTML = `${icon('refresh')}拉取模型列表`;
      }
    }
    return;
  }
  if (action === 'clear') {
    const confirmed = await askConfirm(
      '这会清除当前服务商保存的 API Key 和模型名称，并将服务地址恢复为默认值。',
      { title: '清除此服务商配置', kind: 'warning' },
    );
    if (!confirmed) return;
    const meta = state.aiProviders.find((item) => item.id === provider) || {};
    const providers = structuredClone(state.settings.ai.providers);
    providers[provider] = {
      ...providers[provider],
      apiKey: '',
      clearApiKey: true,
      baseUrl: meta.defaultBaseUrl || '',
      model: '',
    };
    try {
      await saveSettings({ ai: { ...state.settings.ai, providers } });
      renderSettings('models');
      toast('已清除此服务商配置');
    } catch {
      // saveSettings already reports the failure.
    }
    return;
  }
  if (action === 'test') {
    const el = $('#model-test-result');
    el.textContent = '测试中…';
    try {
      const out = await api('/ai/test', { method: 'POST' });
      el.textContent = `✓ ${out.provider}/${out.model} · ${out.latencyMs}ms`;
    } catch (err) {
      el.textContent = `✗ ${err.message}`;
    }
    return;
  }
  if (action === 'save') {
    const key = $('#model-key').value.trim();
    const baseUrl = $('#model-base').value.trim().replace(/\/+$/, '');
    const model = $('#model-name').value.trim();
    const features = {
      autoSummary: $('#feat-auto-summary').checked,
      extractTasks: $('#feat-tasks').checked,
      drafting: $('#feat-drafting').checked,
      semanticSearch: $('#feat-search').checked,
      redactPii: $('#feat-redact').checked,
      maxThreadMessages: Number($('#model-maxmsgs').value) || 40,
    };
    const temperature = Number($('#model-temp').value);
    const providers = structuredClone(state.settings.ai.providers);
    providers[provider] = { ...providers[provider], baseUrl, model, ...(key ? { apiKey: key } : {}) };
    const allowed = $('#ai-content-consent').checked;
    await saveSettings({ ai: {
      ...state.settings.ai,
      activeProvider: provider,
      temperature,
      providers,
      features,
      mailContentConsentProvider: allowed ? provider : '',
      mailContentConsentEndpoint: allowed
        ? modelConsentEndpoint(baseUrl, state.aiProviders.find((item) => item.id === provider)?.defaultBaseUrl)
        : '',
    } });
    renderSettings('models');
  }
}

async function handleTranslationAction(action) {
  if (action === 'save') {
    const keys = {
      ...(state.settings.translation.keys || {}),
      microsoftRegion: $('#tr-region').value,
      libretranslateUrl: $('#tr-libre').value,
    };
    const googleKey = $('#tr-key-google').value.trim();
    const msKey = $('#tr-key-ms').value.trim();
    const deeplKey = $('#tr-key-deepl').value.trim();
    if (googleKey) keys.google = googleKey;
    if (msKey) keys.microsoft = msKey;
    if (deeplKey) keys.deepl = deeplKey;
    const provider = $('#tr-provider').value;
    const endpoint = translationConsentEndpoint(provider, keys.libretranslateUrl);
    const allowed = $('#tr-content-consent').checked;
    await saveSettings({
      translation: {
        provider,
        targetLang: $('#tr-target').value,
        autoTranslate: $('#tr-auto').checked,
        mailContentConsentProvider: allowed ? provider : '',
        mailContentConsentEndpoint: allowed ? endpoint : '',
        keys,
      },
    });
    renderSettings('translation');
  }
  if (action === 'test') {
    const el = $('#tr-test');
    el.textContent = '翻译中…';
    try {
      const data = await translateText(
        'The launch is on September 18. Please confirm the release notes by Friday.',
        $('#tr-target').value,
        $('#tr-provider').value,
      );
      el.textContent = `${data.fallbackFrom ? 'Edge 不可用，已回退 · ' : ''}→ ${data.text}`;
    } catch (err) {
      el.textContent = `✗ ${err.message}`;
    }
  }
}

async function handleVoiceAction(action) {
  if (action === 'try') {
    speak(
      '这是一段试听。MailMuse 会用系统语音朗读邮件，支持中英日韩等主流语言。',
      $('#voice-lang').value,
      'voice-test',
      $('#settings-body [data-voice-action="try"]'),
    );
    return;
  }
  if (action === 'dictate') {
    const el = $('#settings-body');
    el.insertAdjacentHTML('beforeend', '<textarea id="dictation-test" class="draft-intent" placeholder="点这里，然后用下方麦克风说话"></textarea>');
    startDictation($('#dictation-test'));
    return;
  }
  if (action === 'save') {
    await saveSettings({
      voice: {
        language: $('#voice-lang').value,
        dictationLanguage: $('#voice-dict').value,
        rate: Number($('#voice-rate').value),
        pitch: Number($('#voice-pitch').value),
        autoSpeak: $('#voice-auto').checked,
      },
    });
    renderSettings('voice');
  }
}

/* Appearance save is handled here because it lives in its own tab. */
document.addEventListener('click', async (event) => {
  const btn = event.target.closest('[data-appearance-action]');
  if (!btn) return;
  await saveSettings({
    appearance: {
      ...state.settings.appearance,
      density: $('#set-density').value,
      readingPane: $('#set-pane').value,
      fontScale: Number($('#set-scale').value),
    },
  });
  // Local-only privacy preference (no server round-trip needed).
  try {
    localStorage.setItem(REMOTE_IMAGES_KEY, $('#set-remote-images')?.value || 'block');
    // 阅读窗格 = the same switch as the toolbar button.
    localStorage.setItem(PANE_KEY, $('#set-pane').value === 'off' ? 'single' : 'split');
  } catch { /* ignore */ }
  applyPaneLayout();
  toast('外观已保存');
  if (state.thread) renderThread();
});

/* Remote-image privacy banner lives in the reading pane; delegated here so
   it keeps working across re-renders. */
document.addEventListener('click', (event) => {
  const btn = event.target.closest('[data-img-act]');
  if (!btn) return;
  if (btn.dataset.imgAct === 'show') {
    restoreAllBlockedImages();
    const host = $('#image-banner');
    if (host) host.hidden = true;
  } else if (btn.dataset.imgAct === 'trust') {
    setSenderAllowedRemoteImages(btn.dataset.sender);
    toast('已信任此发件人：其邮件将自动显示远程图片', 'ok', 5200);
    // Re-render with blocking off for this sender (banner disappears too).
    if (state.thread) renderThread();
  }
});

/* --------------------------------------------------------------------- go */

init().catch(async (err) => {
  console.error('MailMuse initialization failed:', err);
  try { toast(t('无法加载配置：{value}', { value: err?.message || String(err) }), 'error', 8000); } catch {}
  await revealMainWindow();
});
