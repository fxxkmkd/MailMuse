/**
 * MailMuse UI.
 *
 * Vanilla ES modules: no build step, no framework, so the whole client can be
 * audited alongside the Rust server. Structure:
 *   state → render*() → delegated events → api()
 */

import { api, boot, runtime } from './api.js';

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

const AVATAR_COLORS = ['#1a73e8', '#7b4dff', '#0f9d58', '#e8710a', '#c5221f', '#00838f', '#5f6368', '#a142f4'];
function colorFor(text = '') {
  let hash = 0;
  for (const ch of text) hash = (hash * 31 + ch.charCodeAt(0)) % 9973;
  return AVATAR_COLORS[hash % AVATAR_COLORS.length];
}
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
  if (sameDay) return d.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' });
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (d.toDateString() === yesterday.toDateString()) return '昨天';
  if (d.getFullYear() === now.getFullYear()) return d.toLocaleDateString('zh-CN', { month: 'numeric', day: 'numeric' });
  return d.toLocaleDateString('zh-CN', { year: 'numeric', month: 'numeric', day: 'numeric' });
}

function fmtFull(iso) {
  if (!iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleString('zh-CN', { year: 'numeric', month: 'long', day: 'numeric', hour: '2-digit', minute: '2-digit' });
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
  if (mins < 1) return '刚刚';
  if (mins < 60) return `${mins} 分钟前`;
  const hours = Math.round(mins / 60);
  if (hours < 24) return `${hours} 小时前`;
  return fmtDate(iso);
}

/* ----------------------------------------------------- email HTML rendering */

/**
 * Scrub an email's CSS. `<style>` blocks are kept (newsletters and corporate
 * signatures are built almost entirely out of them), but the handful of
 * declarations that can execute or escape the frame are neutralised.
 */
function sanitizeCss(css) {
  return String(css || '')
    .replace(/@import[^;]*;?/gi, '')
    .replace(/expression\s*\(/gi, 'none(')
    .replace(/url\(\s*['"]?\s*(javascript|vbscript|data:text\/html)[^)]*\)/gi, 'none')
    .replace(/(behavior|-moz-binding)\s*:[^;}]*;?/gi, '')
    .replace(/position\s*:\s*fixed/gi, 'position:static');
}

/** Attributes that are always removed: scripts, inline handlers, form targets. */
const DANGEROUS_ATTR = /^(on[a-z-]+|srcdoc|formaction|ping|xlink:href|http-equiv)$/i;

/**
 * Turn a message body into a self-contained, inert HTML document.
 *
 * The document is rendered inside `<iframe sandbox="allow-same-origin">`, so
 * the mail's own `<style>`/`<table width align bgcolor>` layout survives while
 * its scripts cannot run and its CSS cannot leak into the app shell. Getting
 * this wrong is what made IMAP mail look "broken" next to EWS: the old
 * `sanitize()` stripped every `<style>` element and the table attributes that
 * carry the entire layout of a newsletter.
 */
function emailDocument(html) {
  const doc = new DOMParser().parseFromString(html || '', 'text/html');

  // Anything that can execute, navigate the frame, or load remote resources
  // implicitly. `link` would pull remote stylesheets, `meta` could redirect,
  // `base` would rewrite every relative URL.
  doc
    .querySelectorAll('script,iframe,frame,frameset,object,embed,applet,link,meta,base,form,input,button,textarea,select,option')
    .forEach((node) => node.remove());

  const styleBlocks = [];
  doc.querySelectorAll('style').forEach((node) => {
    styleBlocks.push(sanitizeCss(node.textContent));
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
      // Inline `style="..."` gets the same scrub as the stylesheet.
      if (name === 'style' && /expression\s*\(|javascript:/i.test(attr.value)) {
        node.setAttribute(attr.name, sanitizeCss(attr.value));
      }
    }
    if (node.tagName === 'A') {
      node.setAttribute('target', '_blank');
      node.setAttribute('rel', 'noopener noreferrer');
    }
  });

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

  return [
    '<!doctype html><html><head><meta charset="utf-8">',
    `<style>${base}</style>`,
    styleBlocks.length ? `<style>${styleBlocks.join('\n')}</style>` : '',
    bodyBackground ? `<style>${bodyBackground}</style>` : '',
    '</head><body>',
    doc.body.innerHTML,
    '</body></html>',
  ].join('');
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

/** Route link clicks to the browser and keep the height in sync with images. */
function wireEmailFrame(frame) {
  const doc = frame.contentDocument;
  if (!doc?.body) return;
  // Clicks do not bubble out of a frame, so the document-level link handler in
  // bindEvents() never sees them: install one inside the frame. A new document
  // is created for each srcdoc load, so this never stacks up.
  doc.addEventListener('click', (event) => {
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

const plainText = (html) => {
  const doc = new DOMParser().parseFromString(html || '', 'text/html');
  return doc.body.textContent || '';
};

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

function toast(message, type = 'ok', ms = 3600) {
  const stack = $('#toasts');
  const node = document.createElement('div');
  node.className = `toast ${type === 'error' ? 'error' : ''}`;
  node.innerHTML = `${icon(type === 'error' ? 'alert' : 'check')}<span>${esc(message)}</span>`;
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
  providers: [],
  aiProviders: [],
  translators: [],
  capabilities: {},
  oauth: null,
  folder: 'inbox',
  query: '',
  aiAnswer: '',
  listMode: '',
  threads: [],
  total: 0,
  unread: 0,
  activeId: null,
  thread: null,
  aiTab: 'summary',
  ai: { summary: null, tasks: null, draft: null, loading: false, threadId: null },
  translation: null,
  compose: { mode: 'new', thread: null, minimized: false },
  settingsTab: 'accounts',
  loadingThreads: false,
  demo: false,
};

const accountFor = (id) => state.accounts.find((a) => a.id === id);
const currentAccount = () => state.accounts[0] || null;

/* --------------------------------------------------------------------- boot */

async function init() {
  applyStoredTheme();

  let bootstrapData;
  try {
    bootstrapData = await boot();
  } catch (err) {
    toast(`无法加载配置：${err.message}`, 'error', 6000);
    return;
  }

  state.demo = Boolean(runtime.demo);
  state.accounts = bootstrapData.accounts || [];
  state.settings = bootstrapData.settings;
  state.providers = bootstrapData.providers || [];
  state.aiProviders = bootstrapData.aiProviders || [];
  state.translators = bootstrapData.translators || [];
  state.capabilities = bootstrapData.capabilities || {};
  state.oauth = bootstrapData.oauth || null;
  state.version = bootstrapData.version;

  applyTheme(state.settings?.appearance?.theme || 'system');
  applyFontScale(state.settings?.appearance?.fontScale || 1);
  document.documentElement.dataset.demo = state.demo ? 'true' : 'false';

  renderAccounts();
  renderFolders();
  renderEngineStatus();
  bindEvents();
  initVoice();
  await loadThreads({ silent: true });

  if (state.demo) {
    toast('当前是演示数据：启动 Rust 后端即可连接真实邮箱', 'ok', 5200);
  }
  startEvents();

  // Deep link: ?ai=1 opens the summary tab, ?ai=tasks / ?ai=draft open that tab.
  const aiParam = new URLSearchParams(location.search).get('ai');
  // Wide screens land on the first thread anyway; a deep link forces the reading
  // pane open even on narrow screens, where the list would otherwise stay alone.
  if (state.threads.length && (window.innerWidth > 1080 || aiParam)) {
    await openThread(state.threads[0].id, { silent: true });
  }
  if (aiParam) openAiPanel(['tasks', 'draft'].includes(aiParam) ? aiParam : 'summary');
}

/* ------------------------------------------------------------------- events */

let eventSource = null;
let eventUnlisten = null;

/**
 * Real-time push. Under Tauri the backend `emit`s `mail:event` whenever an
 * IDLE-driven sync lands new mail; in demo mode there is no push at all. The
 * single guard below keeps the listener from being registered twice across
 * re-boots.
 */
function startEvents() {
  if (eventSource || eventUnlisten) return;
  if (state.demo) return;

  if (isTauri && TAU?.event?.listen) {
    TAU.event
      .listen('mail:event', (event) => {
        const payload = event?.payload;
        if (payload?.type !== 'sync' || !payload.newMessages) return;
        toast(`收到 ${payload.newMessages} 封新邮件`, 'ok', 4200);
        loadThreads({ silent: true });
        setLiveBadge(true);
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
        toast(`已连接 ${payload.email}，正在同步…`, 'ok', 5200);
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
    eventSource.addEventListener('mail', async (event) => {
      let payload = null;
      try {
        payload = JSON.parse(event.data);
      } catch {
        return;
      }
      if (payload?.type !== 'sync' || !payload.newMessages) return;
      toast(`收到 ${payload.newMessages} 封新邮件`, 'ok', 4200);
      await loadThreads({ silent: true });
    });
    eventSource.onopen = () => setLiveBadge(true);
    eventSource.onerror = () => setLiveBadge(false);
  } catch {
    eventSource = null;
    setLiveBadge(false);
  }
}

function setLiveBadge(on) {
  const el = $('#live-status');
  if (el) el.hidden = !on;
}

/* -------------------------------------------------------------------- theme */

function applyStoredTheme() {
  const stored = localStorage.getItem('mailmuse.theme');
  if (stored) applyTheme(stored, false);
}

function applyTheme(theme = 'system') {
  const resolved =
    theme === 'system'
      ? window.matchMedia('(prefers-color-scheme: dark)').matches
        ? 'dark'
        : 'light'
      : theme;
  document.documentElement.dataset.theme = resolved;
  const btn = $('#btn-theme');
  if (btn) btn.innerHTML = icon(resolved === 'dark' ? 'sun' : 'moon');
  localStorage.setItem('mailmuse.theme', theme);
}

function applyFontScale(scale) {
  document.documentElement.style.setProperty('--font-scale', scale);
}

window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
  if ((localStorage.getItem('mailmuse.theme') || 'system') === 'system') applyTheme('system');
});

/* ------------------------------------------------------------------ renders */

function renderAccounts() {
  const wrap = $('#account-list');
  if (!wrap) return;
  if (!state.accounts.length) {
    wrap.innerHTML = `<div class="account-row" style="color:var(--muted)">还没有账号</div>`;
    return;
  }
  wrap.innerHTML = state.accounts
    .map((acc) => {
      const warn = acc.status && acc.status !== 'ok' ? `<span class="warn">${icon('alert')}</span>` : '';
      return `<button class="account-row" data-account="${esc(acc.id)}" title="${esc(acc.email)}">
        <span class="account-dot" style="background:${colorFor(acc.email)}">${esc(initials(acc.displayName, acc.email))}</span>
        <span class="addr">${esc(acc.displayName || acc.email)}</span>
        ${warn}
      </button>`;
    })
    .join('');
}

function renderFolders() {
  $$('.folder').forEach((btn) => {
    const folder = btn.dataset.folder;
    btn.classList.toggle('active', folder === state.folder);
    const counter = btn.querySelector('.count');
    if (!counter) return;
    if (folder === 'inbox' && state.unread) counter.textContent = state.unread;
    else if (folder === 'inbox') counter.textContent = '';
    else counter.textContent = '';
  });
  $('#app').classList.toggle('rail-collapsed', localStorage.getItem('mailmuse.rail') === 'collapsed');
}

function renderEngineStatus() {
  const el = $('#engine-status');
  if (!el) return;
  const s = state.settings?.ai;
  const active = s?.providers?.[s.activeProvider];
  const configured = active?.keyConfigured || s?.activeProvider === 'ollama';
  el.className = `engine-status ${configured ? 'on' : 'off'}`;
  el.innerHTML = `<span class="dot"></span><span class="engine-text">${
    configured ? esc(`${s.activeProvider === 'ollama' ? 'Ollama' : s.activeProvider} · ${active.model}`) : '未配置模型 · 去设置'
  }</span>`;
}

async function loadThreads({ silent = false } = {}) {
  if (!silent) $('#thread-list').innerHTML = skeleton(4);
  state.loadingThreads = true;
  try {
    const data = await api('/mail/threads', {
      query: {
        accountId: currentAccount()?.id,
        folder: state.folder === 'starred' || state.folder === 'snoozed' ? 'inbox' : state.folder,
        starred: state.folder === 'starred' ? 'true' : '',
        q: state.query,
        limit: 60,
      },
    });
    state.threads = data.threads || [];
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
    renderFolders();
  } catch (err) {
    toast(err.message, 'error');
    $('#thread-list').innerHTML = '';
  } finally {
    state.loadingThreads = false;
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

function renderList() {
  const list = $('#thread-list');
  const empty = $('#list-empty');

  if (!state.threads.length) {
    list.innerHTML = '';
    empty.hidden = false;
    const titles = {
      inbox: ['收件箱是空的', '添加一个账号并同步，或者打开演示数据看看界面。'],
      starred: ['没有加星标的邮件', '在列表里点星号即可标记。'],
      sent: ['还没有发出过邮件', '点「写邮件」开始。'],
      trash: ['回收站是空的', '删除的邮件会先到这里。'],
    };
    const [title, hint] = titles[state.folder] || ['这里还没有邮件', '换个文件夹看看。'];
    $('#empty-title').textContent = state.query ? '没有匹配的邮件' : title;
    $('#empty-hint').textContent = state.query ? '试试 from:  subject:  has:attachment 这类操作符，或点「智能检索」让模型来找。' : hint;
    $('#btn-demo').hidden = !state.demo && state.accounts.length > 0;
    $('#list-meta').textContent = '';
    return;
  }

  empty.hidden = true;
  list.innerHTML = state.threads
    .map((t) => {
      const sender = t.participants?.[0]?.name || t.participants?.[0]?.email || '未知发件人';
      const others = t.participantCount > 2 ? ` +${t.participantCount - 1}` : '';
      const unread = t.unread;
      return `<div class="thread-row ${unread ? 'unread' : ''} ${state.activeId === t.id ? 'active' : ''}" data-thread="${esc(t.id)}">
        <div class="row-check">
          <label class="checkbox" data-check="${esc(t.id)}"><input type="checkbox" tabindex="-1"><span></span></label>
        </div>
        <div class="row-main">
          <div class="row-line1">
            <span class="sender">${esc(sender)}${esc(others)}</span>
            ${t.messageCount > 1 ? `<span class="thread-count">${t.messageCount}</span>` : ''}
          </div>
          <div class="row-line2">
            <span class="subject">${esc(t.subject)}</span>
            <span class="preview">${esc(t.snippet)}</span>
          </div>
        </div>
        <div class="row-side">
          <span class="date">${esc(fmtDate(t.lastDate))}</span>
          <span class="row-icons">
            ${t.hasAttachments ? `<span class="attach-badge" title="含附件">${icon('attach')}</span>` : ''}
            <button class="star-btn ${t.starred ? 'on' : ''}" data-star="${esc(t.id)}" title="加星标">${icon('star')}</button>
          </span>
        </div>
        <div class="row-actions">
          <button class="icon-btn sm" data-act="archive" data-id="${esc(t.id)}" title="归档">${icon('archive')}</button>
          <button class="icon-btn sm" data-act="trash" data-id="${esc(t.id)}" title="删除">${icon('trash')}</button>
          <button class="icon-btn sm" data-act="unread" data-id="${esc(t.id)}" title="标为未读">${icon('inbox')}</button>
        </div>
      </div>`;
    })
    .join('');

  $('#list-meta').textContent = `${state.total} 个会话${state.listMode === 'semantic' ? ' · 模型检索' : ''}`;
}

async function openThread(id, { silent = false } = {}) {
  if (!id) return;
  state.activeId = id;
  $('#mail').classList.add('reading');
  $('#reader').hidden = false;
  renderList();
  if (!silent) $('#thread-messages').innerHTML = skeleton(3);

  try {
    const thread = await api('/mail/thread', { query: { accountId: currentAccount()?.id, id } });
    state.thread = thread;
    state.translation = null;
    state.ai = { summary: null, tasks: null, draft: null, loading: false, threadId: id, tab: state.aiTab };
    renderThread();
    renderList();

    const last = thread.messages[thread.messages.length - 1];
    if (last && !last.flags.seen && state.settings?.sync?.markReadOnOpen !== false) {
      markSeen(last.id, true, { quiet: true });
    }
    if (state.settings?.ai?.features?.autoSummary && isAiConfigured() && !state.demo) {
      const panel = $('#ai-panel');
      if (!panel.hidden) loadSummary({ quiet: true });
    }
  } catch (err) {
    toast(err.message, 'error');
  }
}

function isAiConfigured() {
  const ai = state.settings?.ai;
  if (!ai) return false;
  const cfg = ai.providers?.[ai.activeProvider];
  return Boolean(cfg && (cfg.keyConfigured || ai.activeProvider === 'ollama'));
}

function renderThread() {
  const t = state.thread;
  if (!t) return;
  const first = t.messages[0];
  const last = t.messages[t.messages.length - 1];
  const others = [...new Set(t.messages.flatMap((m) => [m.from, ...(m.to || [])]).filter((a) => a.email !== currentAccount()?.email).map((a) => a.name || a.email))];

  $('#thread-head').innerHTML = `
    <div class="thread-title-row">
      <h1 class="thread-title">${esc(t.subject)}</h1>
    </div>
    <div class="thread-labels">
      ${(t.labels || []).map((l) => `<span class="tag">${esc(l)}</span>`).join('')}
      <span class="tag">${t.messages.length} 封</span>
      ${state.demo ? '<span class="tag" style="color:var(--star)">演示数据</span>' : ''}
    </div>
    <div class="thread-sub">
      <span class="avatar" style="background:${colorFor(t.participants?.[0]?.email || '')}">${esc(initials(t.participants?.[0]?.name, t.participants?.[0]?.email))}</span>
      <div class="thread-sub-info">
        <div class="line"><strong>${esc(others.slice(0, 3).join('、'))}</strong></div>
        <div class="line"><span class="addr">收件人：我${others.length > 3 ? ` 等 ${others.length} 人` : ''}</span></div>
      </div>
      <span class="spacer"></span>
      <span class="addr">${esc(fmtFull(last?.date))}</span>
    </div>`;

  $('#thread-messages').innerHTML = t.messages
    .map((m, index) => {
      const expanded = index === t.messages.length - 1 || t.messages.length === 1;
      return messageCard(m, expanded);
    })
    .join('');

  $('#quick-reply').hidden = false;
  $('#btn-speak').classList.remove('on');
  // Sandboxed frames have no intrinsic height: size them to their content
  // once the browser has parsed the srcdoc documents.
  requestAnimationFrame(() => fitEmailFrames($('#thread-messages')));
}

function messageCard(m, expanded) {
  const fromMe = m.from?.email === currentAccount()?.email;
  const toLine = (m.to || []).map((a) => a.name || a.email).join('、');
  const body = m.html
    ? `<iframe class="email-frame" sandbox="allow-same-origin" title="邮件正文" data-msg-frame="${esc(m.id)}" srcdoc="${esc(emailDocument(m.html))}"></iframe>`
    : `<div class="email-text">${esc(m.text)}</div>`;
  return `<article class="message-card ${expanded ? 'expanded' : ''}" data-message="${esc(m.id)}">
    <header class="message-head">
      <span class="avatar" style="background:${colorFor(m.from?.email || '')};width:34px;height:34px;font-size:12.5px">${esc(initials(m.from?.name, m.from?.email))}</span>
      <div class="who">
        <div class="name">${esc(m.from?.name || m.from?.email)}${fromMe ? '（我）' : ''}</div>
        <div class="meta">发给 ${esc(toLine || '我')} · ${esc(fmtFull(m.date))}</div>
      </div>
      ${m.attachments?.length ? `<span class="attach-badge">${icon('attach')}</span>` : ''}
      <span class="date">${esc(fmtDate(m.date))}</span>
    </header>
    <div class="message-body">
      ${body}
      ${m.attachments?.length ? `<div class="attachments">${m.attachments.map((a, i) => attachmentChip(a, m.id, i)).join('')}</div>` : ''}
      <div class="msg-ai-row">
        <button class="mini-btn" data-msg-act="translate" data-id="${esc(m.id)}">${icon('globe')}翻译</button>
        <button class="mini-btn" data-msg-act="speak" data-id="${esc(m.id)}">${icon('speaker')}朗读</button>
        <button class="mini-btn" data-msg-act="reply" data-id="${esc(m.id)}">${icon('reply')}回复</button>
      </div>
      <div class="translated-block" data-translation-for="${esc(m.id)}" hidden></div>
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
  const key = `${esc(messageId)}::${index}`;
  if (canPreview(a.mime)) {
    const thumb =
      String(a.mime).startsWith('image/') && a.size < 8_000_000
        ? `<span class="att-glyph">${icon('attach')}</span>`
        : `<span class="att-glyph">${icon(String(a.mime) === 'application/pdf' ? 'doc' : 'attach')}</span>`;
    return `<button class="attachment previewable" data-att="${key}" data-name="${label}" data-size="${size}" data-mime="${esc(a.mime)}" title="点击预览">
      ${thumb}<span class="att-name">${label}</span><span class="size">${size}</span>
    </button>`;
  }
  return `<button class="attachment" data-att="${key}" data-name="${label}" data-size="${size}" data-mime="${esc(a.mime)}" title="${esc(a.mime)} · ${size}（点击保存）">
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

async function openAttachment(key, name, size, mime) {
  const box = $('#lightbox');
  const stage = $('#lightbox-stage');
  const [messageId, indexStr] = String(key).split('::');
  const index = Number(indexStr) || 0;
  $('#lightbox-name').textContent = name || '附件';
  $('#lightbox-size').textContent = size || '';
  stage.innerHTML = '<div class="lightbox-loading">正在载入…</div>';
  box.hidden = false;

  // Download: native save dialog (Tauri) or a browser download (demo/browser).
  const download = $('#lightbox-download');
  download.onclick = () => saveAttachmentToDisk(messageId, index, name);
  download.removeAttribute('href');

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
      toast(`保存失败：${err.message}`, 'error', 5000);
      return;
    }
  }
  // Demo / plain browser: fetch base64 and download.
  try {
    const env = await api('/attachments', { query: { messageId, index } });
    triggerDownload(blobFromEnvelope(env), env.filename || name || 'attachment');
  } catch (err) {
    toast(`保存失败：${err.message}`, 'error', 5000);
  }
}

/** Open an attachment with the system default program (Tauri), else save. */
async function openAttachmentExternal(key, name, size, mime) {
  const [messageId, indexStr] = String(key).split('::');
  const index = Number(indexStr) || 0;
  if (isTauri) {
    try {
      await api('/mail/attachment/open', { query: { messageId, index } });
    } catch (err) {
      toast(`打开失败：${err.message}`, 'error', 5000);
    }
    return;
  }
  // Browser/demo: just save it.
  saveAttachmentToDisk(messageId, index, name);
}

/* -------------------------------------------------- compose attachments */

const MAX_UPLOAD = 20 * 1024 * 1024;

function addComposeFiles(fileList) {
  if (!state.compose) return;
  if (!state.compose.files) state.compose.files = [];
  const incoming = [...(fileList || [])];
  if (!incoming.length) return;

  let total = state.compose.files.reduce((sum, f) => sum + f.size, 0);
  for (const file of incoming) {
    if (state.compose.files.some((f) => f.name === file.name && f.size === file.size)) continue;
    if (total + file.size > MAX_UPLOAD) {
      toast('附件总大小超过 20 MB，剩下的没有添加', 'error', 5000);
      break;
    }
    total += file.size;
    state.compose.files.push(file);
  }
  renderComposeFiles();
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
    <p>${esc(reason)}</p>
    <button class="btn-secondary" data-open-settings="models" style="margin:8px auto 0">配置模型</button>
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
      body: { accountId: currentAccount()?.id, threadId: state.thread.id, refresh },
    });
    state.ai.summary = data;
    if (state.aiTab === 'summary') renderSummary(data);
  } catch (err) {
    $('#ai-panel-body').innerHTML = `<div class="ai-empty">${icon('alert')}<p>${esc(err.message)}</p>
      <button class="btn-secondary" data-ai-retry="summary" style="margin:8px auto 0">重试</button></div>`;
  }
}

function renderSummary(s) {
  const deadlines = (s.deadlines || []).filter((d) => d.what);
  $('#ai-panel-body').innerHTML = `
    <div class="ai-card">
      <h4>核心结论</h4>
      <p class="ai-tldr">${esc(s.tldr)}</p>
      ${s.nextActionForUser ? `<div class="deadline" style="margin-top:10px;border-bottom:0;padding-bottom:0">
        <span class="when">下一步</span><span class="what">${esc(s.nextActionForUser)}</span></div>` : ''}
      <div class="ai-meta">
        <span>${icon('spark')} ${s.messageCount} 封邮件</span>
        <span>· ${esc(relativeTime(s.generatedAt))}</span>
        ${s.topics?.length ? `<span>· ${s.topics.map((t) => esc(t)).join(' / ')}</span>` : ''}
      </div>
    </div>
    ${s.conclusions?.length ? `<div class="ai-card"><h4>已达成的结论</h4><ul class="ai-list">${s.conclusions.map((c) => `<li>${esc(c)}</li>`).join('')}</ul></div>` : ''}
    ${s.openQuestions?.length ? `<div class="ai-card"><h4>未决问题</h4><ul class="ai-list">${s.openQuestions.map((c) => `<li>${esc(c)}</li>`).join('')}</ul></div>` : ''}
    ${deadlines.length ? `<div class="ai-card"><h4>截止时间</h4>${deadlines
      .map(
        (d) => `<div class="deadline"><span class="when">${esc(d.due || '未定')}</span><span class="what">${esc(d.what)}</span>${d.owner ? `<span class="owner">${esc(d.owner)}</span>` : ''}</div>`,
      )
      .join('')}</div>` : ''}
    <div class="ai-actions">
      <button class="btn-primary" data-ai-action="tasks">${icon('tasks')}转成待办</button>
      <button class="btn-secondary" data-ai-action="copy-summary">${icon('draft')}复制摘要</button>
      <button class="btn-secondary" data-ai-action="refresh-summary">${icon('refresh')}重新生成</button>
    </div>
    <div class="ai-meta"><span class="spark">${icon('spark')} 由你配置的模型生成${state.demo ? '（演示数据）' : ''}</span></div>`;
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
      body: { accountId: currentAccount()?.id, threadId: state.thread.id, refresh },
    });
    state.ai.tasks = data;
    renderTasks(data);
  } catch (err) {
    $('#ai-panel-body').innerHTML = `<div class="ai-empty">${icon('alert')}<p>${esc(err.message)}</p></div>`;
  }
}

function renderTasks(data) {
  const tasks = data.tasks || [];
  if (!tasks.length) {
    $('#ai-panel-body').innerHTML = `<div class="ai-empty">${icon('check')}<p>这个线程里没有待办事项。</p></div>`;
    return;
  }
  $('#ai-panel-body').innerHTML = `
    <div class="ai-card">
      <h4>${tasks.length} 个待办</h4>
      ${tasks
        .map(
          (t, i) => `<div class="task-item" data-task-index="${i}">
        <span class="box">${icon('check')}</span>
        <div style="flex:1;min-width:0">
          <div class="title">${esc(t.title)}</div>
          ${t.detail ? `<div class="detail">${esc(t.detail)}</div>` : ''}
          <div class="chips">
            ${t.priority && t.priority !== 'normal' ? `<span class="prio ${esc(t.priority)}">${t.priority === 'high' ? '高优先级' : '低优先级'}</span>` : ''}
            ${t.due ? `<span class="due-chip">${esc(t.due)}</span>` : ''}
            ${t.owner ? `<span class="prio">${esc(t.owner === 'me' ? '我' : t.owner)}</span>` : ''}
            ${t.source ? `<span class="prio">${esc(t.source)}</span>` : ''}
          </div>
        </div>
      </div>`,
        )
        .join('')}
    </div>
    <div class="ai-actions">
      <button class="btn-primary" data-ai-action="export-tasks">${icon('calendar')}导出为 .ics / Markdown</button>
      <button class="btn-secondary" data-ai-action="refresh-tasks">${icon('refresh')}重新提取</button>
    </div>
    <div class="ai-meta"><span>勾选仅影响本地显示；导出后可导入 Things / Todoist / 日历。</span></div>`;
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
      <h4>你想表达什么</h4>
      <textarea class="draft-intent" id="draft-intent" placeholder="例如：同意 9 月 18 日发布，但要求把导入上限写进发布说明；DPA 的事等 Tom 回复。"></textarea>
      <div class="row-flex" style="margin-top:10px;gap:8px">
        <select id="draft-tone" class="select" style="flex:1;padding:8px 10px;border:1px solid var(--border);border-radius:8px;background:var(--surface)">
          <option value="professional">专业</option>
          <option value="friendly">友好</option>
          <option value="concise">极简</option>
          <option value="firm">明确坚定</option>
          <option value="apologetic">致歉</option>
        </select>
        <select id="draft-lang" style="flex:1;padding:8px 10px;border:1px solid var(--border);border-radius:8px;background:var(--surface)">
          <option value="">跟随原线程</option>
          <option value="English">English</option>
          <option value="简体中文">简体中文</option>
          <option value="日本語">日本語</option>
        </select>
      </div>
      <button class="btn-primary" data-ai-action="gen-draft" style="margin-top:10px;width:100%;justify-content:center">${icon('spark')}生成回复草稿</button>
    </div>
    ${
      draft
        ? `<div class="ai-card">
            <h4>草稿预览</h4>
            <div style="font-size:12.5px;color:var(--muted);margin-bottom:6px">主题：${esc(draft.subject)}</div>
            <div class="draft-out">${esc(draft.body)}</div>
            ${draft.notes ? `<div class="draft-notes">${icon('alert')} ${esc(draft.notes)}</div>` : ''}
            <div class="ai-actions" style="margin-top:12px">
              <button class="btn-primary" data-ai-action="use-draft">${icon('reply')}用它回复</button>
              <button class="btn-secondary" data-ai-action="copy-draft">${icon('draft')}复制</button>
            </div>
          </div>`
        : ''
    }
    <div class="ai-meta"><span>草稿只看这一个线程的正文；不会读取你其它邮件。</span></div>`;
}

/* ------------------------------------------------------------- thread actions */

async function markSeen(messageId, seen, { quiet = false } = {}) {
  try {
    await api('/mail/flags', { method: 'POST', body: { id: messageId, seen } });
    if (state.thread) {
      const m = state.thread.messages.find((x) => x.id === messageId);
      if (m) m.flags.seen = seen;
    }
    const row = state.threads.find((t) => t.id === state.activeId);
    if (row) {
      row.unread = state.thread?.messages.some((x) => !x.flags.seen) ?? false;
      if (row.unread) row.unreadCount = 1;
    }
    if (!quiet) renderList();
  } catch (err) {
    if (!quiet) toast(err.message, 'error');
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

async function moveThread(threadId, folder) {
  const list = state.thread?.id === threadId ? state.thread.messages : null;
  const targetId = list?.[list.length - 1]?.id || state.threads.find((t) => t.id === threadId)?.id;
  if (!targetId) return;
  try {
    await api('/mail/move', { method: 'POST', body: { id: targetId, folder } });
    toast(folder === 'trash' ? '已移到回收站' : folder === 'archive' ? '已归档' : '已移动');
    if (state.activeId === threadId) {
      state.activeId = null;
      state.thread = null;
      $('#reader').hidden = true;
      $('#mail').classList.remove('reading');
    }
    await loadThreads();
  } catch (err) {
    toast(err.message, 'error');
  }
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
      toast(`导出失败：${err.message}`, 'error', 6000);
      return;
    }
  }
  // Demo / browser: fetch base64 and download.
  try {
    const env = await api('/mail/raw', { query: { messageId: last.id } });
    triggerDownload(blobFromEnvelope(env), env.filename || 'mail.eml');
  } catch (err) {
    toast(`导出失败：${err.message}`, 'error', 6000);
  }
}

async function translateMessage(messageId) {
  const block = $(`[data-translation-for="${CSS.escape(messageId)}"]`);
  if (!block) return;
  if (!block.hidden) {
    block.hidden = true;
    return;
  }
  const message = state.thread?.messages.find((m) => m.id === messageId);
  if (!message) return;
  block.hidden = false;
  block.innerHTML = `<div class="label">${icon('globe')}正在翻译…</div>`;
  try {
    const data = await api('/translate', {
      method: 'POST',
      body: { text: message.text, target: state.settings?.translation?.targetLang || 'zh-CN', threadId: state.thread.id },
    });
    const fallback = data.fallbackFrom
      ? ` · 首选 ${esc(translatorLabel(data.fallbackFrom))} 不可达，已自动切换`
      : '';
    block.innerHTML = `<div class="label">${icon('globe')}${esc(data.providerLabel || '翻译')}${
      data.detected ? ` · 检测到 ${esc(data.detected)}` : ''
    }${fallback}${data.demo ? ' · 演示' : ''}</div><div class="body">${esc(data.text)}</div>`;
  } catch (err) {
    block.innerHTML = `<div class="label">${icon('alert')}${esc(err.message)}</div>`;
  }
}

/* -------------------------------------------------------------------- voice */

let voice = { speaking: false, recognition: null, target: null };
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

function speak(text, lang) {
  if (!window.speechSynthesis) {
    toast('当前浏览器不支持语音朗读', 'error');
    return;
  }
  window.speechSynthesis.cancel();
  const spoken = String(text || '').slice(0, 6000);
  if (!spoken.trim()) return;
  const utter = new SpeechSynthesisUtterance(spoken);
  const language = lang || state.settings?.voice?.language || 'zh-CN';
  utter.lang = language;
  utter.rate = state.settings?.voice?.rate || 1;
  utter.pitch = state.settings?.voice?.pitch || 1;
  const v = pickVoice(language);
  if (v) utter.voice = v;
  utter.onend = () => {
    voice.speaking = false;
    $('#btn-speak')?.classList.remove('on');
  };
  voice.speaking = true;
  $('#btn-speak')?.classList.add('on');
  window.speechSynthesis.speak(utter);
}

function stopSpeaking() {
  window.speechSynthesis?.cancel();
  voice.speaking = false;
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
      voice.target.value = `${voice.target.value}${voice.target.value ? ' ' : ''}${finalText.trim()}`;
      text.textContent = `已输入：${finalText.trim().slice(0, 40)}`;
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

function openCompose({ mode = 'new', thread = null } = {}) {
  const box = $('#compose');
  box.hidden = false;
  box.classList.remove('minimized');
  state.compose = { mode, thread, minimized: false, files: [] };
  renderComposeFiles();

  const me = currentAccount();
  const last = thread?.messages?.[thread.messages.length - 1];
  $('#compose-title').textContent = mode === 'new' ? '新邮件' : mode === 'forward' ? '转发' : '回复';
  $('#compose-to').value =
    mode === 'new'
      ? ''
      : mode === 'forward'
        ? ''
        : [last?.reply_to?.email || last?.from?.email, ...(mode === 'reply-all' ? (last?.to || []).map((a) => a.email).filter((e) => e && e !== me?.email) : [])]
            .filter(Boolean)
            .join(', ');
  const subject = last?.subject || '';
  $('#compose-subject').value =
    mode === 'new' ? '' : mode === 'forward' ? (subject.startsWith('Fwd:') ? subject : `Fwd: ${subject}`) : subject.startsWith('Re:') ? subject : `Re: ${subject}`;
  $('#compose-cc').value = mode === 'reply-all' ? (last?.cc || []).map((a) => a.email).join(', ') : '';

  const quoted =
    mode === 'new'
      ? ''
      : `\n\n—— 原邮件 ——\n发件人：${last?.from?.name || last?.from?.email}\n时间：${fmtFull(last?.date)}\n主题：${last?.subject}\n\n${last?.text || ''}\n`;
  $('#compose-body').value = quoted;
  $('#compose-body').dataset.quoted = quoted;
  $('#compose-ai-hint').hidden = true;
  $('#compose-status').textContent = me ? `发件人：${me.email}` : '未选择账号';
  setTimeout(() => $('#compose-body').focus(), 60);
}

function closeCompose() {
  $('#compose').hidden = true;
  if (state.compose) {
    state.compose.thread = null;
    state.compose.files = [];
  }
  renderComposeFiles();
}

async function sendMail() {
  const account = currentAccount();
  if (!account) {
    toast('请先添加一个账号', 'error');
    return;
  }
  const to = $('#compose-to').value.split(/[,;]/).map((s) => s.trim()).filter(Boolean);
  const cc = $('#compose-cc').value.split(/[,;]/).map((s) => s.trim()).filter(Boolean);
  if (!to.length) {
    toast('请填写收件人', 'error');
    $('#compose-to').focus();
    return;
  }
  const body = $('#compose-body').value.replace($('#compose-body').dataset.quoted || '', '').trim() || $('#compose-body').value.trim();
  if (!body) {
    toast('正文是空的', 'error');
    return;
  }
  const btn = $('#btn-send');
  btn.disabled = true;
  try {
    const files = state.compose.files || [];
    $('#compose-status').textContent = files.length ? `正在上传 ${files.length} 个附件…` : '正在发送…';
    const attachments = await Promise.all(
      files.map(async (file) => ({
        filename: file.name,
        mime: file.type || 'application/octet-stream',
        data: await readAsBase64(file),
      })),
    );
    $('#compose-status').textContent = '正在发送…';
    const last = state.compose.thread?.messages?.[state.compose.thread.messages.length - 1];
    await api('/mail/send', {
      method: 'POST',
      body: {
        accountId: account.id,
        to,
        cc,
        bcc: [],
        subject: $('#compose-subject').value,
        body,
        inReplyTo: last?.messageId || null,
        references: last?.references?.length ? [...last.references, last.messageId].filter(Boolean) : last?.messageId ? [last.messageId] : [],
        attachments,
      },
    });
    toast('已发送');
    closeCompose();
    if (state.activeId) openThread(state.activeId, { silent: true });
  } catch (err) {
    toast(err.message, 'error', 6000);
    $('#compose-status').textContent = '发送失败';
  } finally {
    btn.disabled = false;
  }
}

async function composeAssist() {
  const body = $('#compose-body').value;
  if (!body.trim()) {
    toast('先写一点内容，再让模型帮你润色', 'error');
    return;
  }
  const hint = $('#compose-ai-hint');
  hint.hidden = false;
  hint.textContent = '正在润色…';
  try {
    const out = await api('/ai/compose', {
      method: 'POST',
      body: { instruction: 'Improve clarity and tone; keep it concise.', subject: $('#compose-subject').value, body },
    });
    hint.textContent = out.body;
    hint.dataset.candidate = out.body;
    hint.insertAdjacentHTML('beforeend', '<div style="margin-top:8px"><button class="mini-btn" data-apply-hint="1">采用这段</button></div>');
  } catch (err) {
    hint.textContent = err.message;
  }
}

/* ----------------------------------------------------------------- settings */

function openSettings(tab = 'accounts') {
  state.settingsTab = tab;
  $('#settings-modal').hidden = false;
  renderSettings(tab);
}

function closeSettings() {
  $('#settings-modal').hidden = true;
}

function renderSettings(tab) {
  $$('.settings-tab').forEach((b) => b.classList.toggle('active', b.dataset.tab === tab));
  const body = $('#settings-body');
  if (tab === 'accounts') return renderAccountSettings(body);
  if (tab === 'models') return renderModelSettings(body);
  if (tab === 'translation') return renderTranslationSettings(body);
  if (tab === 'voice') return renderVoiceSettings(body);
  if (tab === 'appearance') return renderAppearanceSettings(body);
  return renderAbout(body);
}

function renderAccountSettings(body) {
  // OAuth 回调：桌面版在发起授权时才绑定一个随机空闲的本地回环端口，启动时
  // 并不存在一个「固定回调地址」可以展示，所以绝不渲染后端给的占位串
  // （形如 `http://127.0.0.1:/callback`，端口为空），只给用户明确的说明文案。
  // OAuth 凭据现在保存在 settings.json 里，界面上直接填即可；环境变量只作兜底，
  // 所以这两个开关要同时看「刚保存的设置」和启动时的 capability。
  const oauthCfg = state.settings?.oauth || {};
  const oauthGoogle = Boolean(String(oauthCfg.googleClientId || '').trim()) || Boolean(state.capabilities?.oauthGoogle);
  const oauthMs = Boolean(String(oauthCfg.microsoftClientId || '').trim()) || Boolean(state.capabilities?.oauthMicrosoft);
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
    <h3>账号与协议</h3>
    <p class="sub">密码与令牌只保存在本机的 data/settings.json（权限 0600），不经过任何中转服务器。</p>

    <h4>已连接</h4>
    ${state.accounts
      .map(
        (a) => `<div class="account-card">
        <span class="avatar" style="background:${colorFor(a.email)}">${esc(initials(a.displayName, a.email))}</span>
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

    <h4>OAuth 一键登录</h4>
    <p class="sub" style="margin-top:0">填入自己申请的 OAuth 客户端 ID 即可启用下方按钮，凭据保存在本机 data/settings.json，不会上传。桌面应用请把客户端类型建成「桌面应用 / 移动应用」，重定向 URI 登记 <code>http://127.0.0.1</code>（回环端口允许变化）。</p>
    <div class="grid-2">
      <div class="field">
        <label>Google Client ID</label>
        <input id="oauth-google-id" placeholder="xxxxx.apps.googleusercontent.com" autocomplete="off" spellcheck="false" value="${esc(oauthCfg.googleClientId || '')}">
      </div>
      <div class="field">
        <label>Google Client Secret（可选）</label>
        <input id="oauth-google-secret" type="password" autocomplete="off"
          placeholder="${googleSecretSaved ? '已保存，留空则不修改' : '桌面应用通常不需要'}">
      </div>
    </div>
    <div class="grid-2">
      <div class="field">
        <label>Microsoft Client ID</label>
        <input id="oauth-ms-id" placeholder="00000000-0000-0000-0000-000000000000" autocomplete="off" spellcheck="false" value="${esc(oauthCfg.microsoftClientId || '')}">
      </div>
      <div class="field">
        <label>Microsoft Client Secret（可选）</label>
        <input id="oauth-ms-secret" type="password" autocomplete="off"
          placeholder="${msSecretSaved ? '已保存，留空则不修改' : '公共客户端可不填'}">
      </div>
    </div>
    <div class="row-flex" style="gap:8px;margin:4px 0 16px">
      <button class="btn-secondary" data-acc-action="save-oauth">${icon('check')}保存 OAuth 凭据</button>
      <span class="sub" style="margin:0">${oauthGoogle ? '✓ Google 已配置' : 'Google 未配置'} · ${oauthMs ? '✓ Microsoft 已配置' : 'Microsoft 未配置'}</span>
    </div>
    <div class="oauth-row">
      <button class="oauth-btn" data-oauth="google" ${oauthGoogle ? '' : 'disabled'}>
        <span class="logo" style="background:#ea4335">G</span>
        <span>使用 Google 登录<span class="small">${oauthGoogle ? 'Gmail / Workspace，OAuth2 + PKCE' : '请先填写上方 Google Client ID'}</span></span>
      </button>
      <button class="oauth-btn" data-oauth="microsoft" ${oauthMs ? '' : 'disabled'}>
        <span class="logo" style="background:#0f6cbd">M</span>
        <span>使用 Microsoft 登录<span class="small">${oauthMs ? 'Outlook / Microsoft 365' : '请先填写上方 Microsoft Client ID'}</span></span>
      </button>
    </div>
    <div class="field" style="margin-top:12px">
      ${isTauri
        ? `<label>OAuth 回调</label>
          <div class="help"><code>http://127.0.0.1:&lt;随机空闲端口&gt;/callback</code>（授权时自动监听）：点击上方登录按钮后，应用会临时绑定一个本地回环空闲端口接收回调，完成后立即释放，无需手工配置。
          授权页面会由应用直接调用系统默认浏览器打开；若没有自动弹出，可复制上面登记的回调说明自行排查默认浏览器设置。</div>`
        : `<label>OAuth 回调</label>
          <div class="help">当前是浏览器演示模式，没有本地后端，OAuth 登录不可用；请通过桌面应用（Tauri）使用，届时回调为 <code>http://127.0.0.1:&lt;随机空闲端口&gt;/callback</code>（授权时自动监听）。</div>`}
    </div>

    <h4>IMAP / POP3 登录</h4>
    <div class="grid-2">
      <div class="field">
        <label>服务商</label>
        <select id="acc-provider">${state.providers
          .map((p) => `<option value="${esc(p.id)}">${esc(p.name)}</option>`)
          .join('')}</select>
      </div>
      <div class="field">
        <label>邮箱地址</label>
        <input id="acc-email" placeholder="you@example.com" autocomplete="username">
      </div>
    </div>
    <div class="field">
      <label>密码 / 授权码</label>
      <input id="acc-password" type="password" placeholder="163 / QQ 请用客户端授权码" autocomplete="current-password">
      <div class="help" id="acc-hint"></div>
    </div>
    <div class="grid-3">
      <div class="field"><label>IMAP 服务器</label><input id="acc-imap-host" placeholder="imap.example.com"></div>
      <div class="field"><label>端口</label><input id="acc-imap-port" placeholder="993" value="993"></div>
      <div class="field"><label>传输方式</label>
        <select id="acc-transport">
          <option value="imap">IMAP</option>
          <option value="pop3">POP3</option>
          <option value="ews">EWS（Exchange）</option>
          <option value="mapi">${mapiReady ? 'MAPI（本机 Outlook）' : esc(mapiChip.text)}</option>
        </select>
      </div>
    </div>
    <div class="grid-2">
      <div class="field"><label>SMTP 服务器</label><input id="acc-smtp-host" placeholder="smtp.example.com"></div>
      <div class="field"><label>端口</label><input id="acc-smtp-port" placeholder="465" value="465"></div>
    </div>
    <label class="switch"><input type="checkbox" id="acc-smtp-plain"><span class="track"></span>
      <span><span class="label">SMTP 不加密</span><span class="desc">仅用于本机或内网中继（如 MailHog / 内网 Postfix）；公网邮箱不要勾选</span></span></label>
    <div class="field"><label>EWS 地址（Exchange 专用）</label><input id="acc-ews" placeholder="https://mail.corp.com/EWS/Exchange.asmx"></div>
    <button class="btn-primary" data-acc-action="create">${icon('plus')}添加账号</button>

    <h4>收信与同步</h4>
    <label class="switch"><input type="checkbox" id="sync-idle" ${state.settings?.sync?.idle !== false ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">实时收信（IMAP IDLE）</span><span class="desc">保持一条长连接，新邮件到达立即刷新；服务器不支持时自动退回手动同步</span></span></label>
    <label class="switch"><input type="checkbox" id="sync-mark-read" ${state.settings?.sync?.markReadOnOpen !== false ? 'checked' : ''}><span class="track"></span>
      <span><span class="label">打开会话时标记已读</span><span class="desc">只影响最后一封未读</span></span></label>
    <div class="grid-2">
      <div class="field"><label>首次同步拉取封数</label><input id="sync-limit" type="number" min="20" max="1000" value="${Number(state.settings?.sync?.initialLimit) || 120}"></div>
      <div class="field" style="display:flex;align-items:flex-end"><button class="btn-secondary" data-acc-action="save-sync">保存同步设置</button></div>
    </div>

    <h4>协议支持情况</h4>
    <div class="protocol-grid">
      <span class="protocol">IMAP4rev1 + IDLE</span>
      <span class="protocol">SMTP (TLS / STARTTLS / 明文)</span>
      <span class="protocol">POP3 (TLS)</span>
      <span class="protocol">OAuth2 + PKCE</span>
      <span class="protocol">EWS (SOAP)</span>
      <span class="protocol ${mapiChip.cls}">${mapiChip.text}</span>
      <span class="protocol off">MAPI/HTTP</span>
    </div>
    <div class="notice ${mapiChip.warn ? 'warn' : ''}" style="margin-top:12px">${icon('alert')}
      <span>${esc(state.capabilities?.mapiNote || '')}</span>
    </div>`;

  const providerSelect = $('#acc-provider');
  const applyPreset = () => {
    const p = state.providers.find((x) => x.id === providerSelect.value);
    if (!p) return;
    $('#acc-imap-host').value = p.imap?.host || '';
    $('#acc-imap-port').value = p.imap?.port || '';
    $('#acc-smtp-host').value = p.smtp?.host || '';
    $('#acc-smtp-port').value = p.smtp?.port || '';
    $('#acc-hint').textContent = p.hint || '';
    if (p.capabilities?.includes('ews') && !p.capabilities?.includes('imap')) $('#acc-transport').value = 'ews';
    else $('#acc-transport').value = 'imap';
  };
  providerSelect?.addEventListener('change', applyPreset);
  applyPreset();
}

function renderModelSettings(body) {
  const ai = state.settings.ai;
  const active = ai.providers[ai.activeProvider] || {};
  const meta = state.aiProviders.find((p) => p.id === ai.activeProvider) || {};
  body.innerHTML = `
    <h3>AI 模型（BYOK）</h3>
    <p class="sub">邮件只发送到你选择的服务商。填入自己的 Key，或接本地 Ollama，避免正文经过任何第三方中转。</p>

    <h4>选择提供方</h4>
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
      </div>
    </div>
    <div class="row-flex" style="gap:8px;margin-bottom:16px">
      <button class="btn-secondary" data-model-action="fetch">${icon('refresh')}拉取模型列表</button>
      <button class="btn-secondary" data-model-action="test">${icon('bolt')}测试连通性</button>
      <span class="sub" id="model-test-result" style="margin:0"></span>
    </div>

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
      <span><span class="label">发送前脱敏邮箱/电话</span><span class="desc">会降低摘要质量，谨慎开启</span></span></label>

    <div class="grid-2" style="margin-top:12px">
      <div class="field"><label>温度（0 = 稳定，1 = 发散）</label><input id="model-temp" type="number" min="0" max="1" step="0.05" value="${ai.temperature}"></div>
      <div class="field"><label>单线程最多读取邮件数</label><input id="model-maxmsgs" type="number" min="4" max="80" value="${ai.features.maxThreadMessages}"></div>
    </div>
    <button class="btn-primary" data-model-action="save">${icon('check')}保存模型设置</button>`;
}

function renderTranslationSettings(body) {
  const tr = state.settings.translation;
  body.innerHTML = `
    <h3>翻译</h3>
    <p class="sub">默认目标语言 ${esc(tr.targetLang)}。翻译只发送当前这封邮件，不发送整个线程。</p>
    <div class="grid-2">
      <div class="field"><label>目标语言</label>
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
    <div class="row-flex" style="margin-top:12px;gap:8px">
      <button class="btn-primary" data-tr-action="save">${icon('check')}保存</button>
      <button class="btn-secondary" data-tr-action="test">${icon('globe')}试翻一句</button>
      <span class="sub" id="tr-test" style="margin:0"></span>
    </div>
    <div class="notice" style="margin-top:18px">${icon('alert')}
      <span>「Google 翻译（免密钥）」走公开端点，适合读信；对稳定性有要求时请配置官方 Key 或自建 LibreTranslate。</span>
    </div>`;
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
    <h3>语音</h3>
    <p class="sub">朗读与听写都使用系统自带的语音引擎（Web Speech API），不经过任何服务器。</p>
    <div class="grid-2">
      <div class="field"><label>朗读语言</label>
        <select id="voice-lang">${langs.map(([v2, l]) => `<option value="${v2}" ${v.language === v2 ? 'selected' : ''}>${l}</option>`).join('')}</select>
      </div>
      <div class="field"><label>听写语言</label>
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

function renderAppearanceSettings(body) {
  const a = state.settings.appearance;
  const themes = [
    ['system', '跟随系统'],
    ['light', '浅色'],
    ['dark', '深色'],
  ];
  body.innerHTML = `
    <h3>外观</h3>
    <p class="sub">布局与 Gmail 一致：左侧文件夹、中间列表、右侧阅读窗格。</p>
    <h4>主题</h4>
    <div class="oauth-row">
      ${themes
        .map(
          ([v, l]) => `<button class="oauth-btn" data-theme-set="${v}" style="${a.theme === v ? 'border-color:var(--accent)' : ''}">
          <span class="logo" style="background:${v === 'dark' ? '#202124' : v === 'light' ? '#f1f3f4;color:#1f1f1f' : 'linear-gradient(135deg,#f1f3f4 50%,#202124 50%)'}">${v === 'dark' ? '🌙' : v === 'light' ? '☀️' : '◐'}</span>
          <span>${l}</span></button>`,
        )
        .join('')}
    </div>
    <h4>密度</h4>
    <div class="grid-2">
      <div class="field"><label>列表密度</label>
        <select id="set-density">
          <option value="comfortable" ${a.density === 'comfortable' ? 'selected' : ''}>舒适</option>
          <option value="compact" ${a.density === 'compact' ? 'selected' : ''}>紧凑</option>
        </select>
      </div>
      <div class="field"><label>阅读窗格</label>
        <select id="set-pane">
          <option value="right" ${a.readingPane === 'right' ? 'selected' : ''}>右侧</option>
          <option value="bottom" ${a.readingPane === 'bottom' ? 'selected' : ''}>下方（窄屏）</option>
          <option value="off" ${a.readingPane === 'off' ? 'selected' : ''}>关闭</option>
        </select>
      </div>
    </div>
    <div class="field"><label>字号缩放 ${a.fontScale || 1}×</label>
      <input id="set-scale" type="range" min="0.85" max="1.3" step="0.05" value="${a.fontScale || 1}">
    </div>
    <button class="btn-primary" data-appearance-action="save">${icon('check')}保存</button>`;
}

function renderAbout(body) {
  body.innerHTML = `
    <h3>关于 MailMuse</h3>
    <p class="sub">本地优先的开源邮件客户端。Rust 后端 + 无构建步骤的前端，没有中转服务器，没有账号体系。</p>
    <div class="notice">${icon('bolt')}
      <span>版本 ${esc(state.version || '0.1.0')} · ${state.demo ? '演示模式（前端内置数据）' : '已连接本地 Rust 服务'}</span>
    </div>
    <h4>协议与能力</h4>
    <div class="protocol-grid">
      <span class="protocol">IMAP4rev1</span>
      <span class="protocol">SMTP</span>
      <span class="protocol">POP3</span>
      <span class="protocol">OAuth2 + PKCE</span>
      <span class="protocol">EWS</span>
      <span class="protocol off">MAPI/HTTP</span>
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
      <li>MAPI/HTTP 是二进制 RPC 协议，本项目不做，Exchange 走 EWS。</li>
    </ul>
    <h4>快捷键</h4>
    <div class="grid-2" style="font-size:13px;line-height:2">
      <div><kbd>c</kbd> 写邮件 · <kbd>/</kbd> 搜索</div>
      <div><kbd>j</kbd>/<kbd>k</kbd> 上下切换 · <kbd>Enter</kbd> 打开</div>
      <div><kbd>r</kbd> 回复 · <kbd>e</kbd> 归档</div>
      <div><kbd>#</kbd> 删除 · <kbd>Esc</kbd> 关闭</div>
    </div>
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
  return out;
}

async function saveSettings(patch) {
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
    toast('设置已保存');
    return data;
  } catch (err) {
    toast(err.message, 'error', 5000);
    throw err;
  }
}

/* ------------------------------------------------------------------ events */

function bindEvents() {
  $('#btn-nav').addEventListener('click', () => {
    const app = $('#app');
    app.classList.toggle('rail-collapsed');
    localStorage.setItem('mailmuse.rail', app.classList.contains('rail-collapsed') ? 'collapsed' : 'expanded');
  });

  $('#btn-theme').addEventListener('click', () => {
    const current = document.documentElement.dataset.theme;
    const next = current === 'dark' ? 'light' : 'dark';
    applyTheme(next);
    state.settings.appearance.theme = next;
    saveSettings({}).catch(() => {});
  });

  $('#btn-settings').addEventListener('click', () => openSettings('accounts'));
  $('#btn-account').addEventListener('click', () => openSettings('accounts'));
  $('#btn-add-account').addEventListener('click', () => openSettings('accounts'));
  $('#btn-compose').addEventListener('click', () => openCompose({ mode: 'new' }));
  $('#btn-demo').addEventListener('click', () => {
    location.search = '?demo=1';
  });

  $('#folders').addEventListener('click', (event) => {
    const btn = event.target.closest('.folder');
    if (!btn) return;
    state.folder = btn.dataset.folder;
    state.query = '';
    $('#search').value = '';
    hideAiBanner();
    renderFolders();
    loadThreads();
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
    const unread = state.thread.messages.filter((m) => !m.flags.seen);
    for (const message of unread) await markSeen(message.id, true, { quiet: true });
    renderThread();
    await loadThreads({ silent: true });
    toast(unread.length ? `已标为已读（${unread.length} 封）` : '这个会话已经是已读');
  });

  $('#thread-list').addEventListener('click', async (event) => {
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
      if (act.dataset.act === 'unread') {
        const t = state.threads.find((x) => x.id === act.dataset.id);
        if (t) toast('会话已标为未读（下次同步生效）');
      }
      return;
    }
    if (event.target.closest('[data-check]')) return;
    const row = event.target.closest('[data-thread]');
    if (row) openThread(row.dataset.thread);
  });

  $('#thread-messages').addEventListener('click', (event) => {
    const card = event.target.closest('.message-card');
    const head = event.target.closest('.message-head');
    if (head && card) {
      if (!event.target.closest('[data-msg-act]')) {
        card.classList.toggle('expanded');
        return;
      }
    }
    const act = event.target.closest('[data-msg-act]');
    if (!act) return;
    const message = state.thread?.messages.find((m) => m.id === act.dataset.id);
    if (!message) return;
    if (act.dataset.msgAct === 'translate') translateMessage(message.id);
    if (act.dataset.msgAct === 'speak') speak(message.text, detectLang(message.text));
    if (act.dataset.msgAct === 'reply') openCompose({ mode: 'reply', thread: state.thread });
  });

  $('#btn-back').addEventListener('click', () => {
    $('#mail').classList.remove('reading');
    $('#reader').hidden = true;
    state.activeId = null;
    state.thread = null;
    renderList();
  });

  $('#btn-archive').addEventListener('click', () => state.activeId && moveThread(state.activeId, 'archive'));
  $('#btn-trash').addEventListener('click', () => state.activeId && moveThread(state.activeId, 'trash'));
  $('#btn-unread').addEventListener('click', () => {
    const last = state.thread?.messages.at(-1);
    if (last) {
      markSeen(last.id, false);
      toast('已标为未读');
      $('#reader').hidden = true;
      $('#mail').classList.remove('reading');
      loadThreads();
    }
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
    if (last) translateMessage(last.id);
  });

  $('#btn-speak').addEventListener('click', () => {
    if (voice.speaking) {
      stopSpeaking();
      return;
    }
    const text = state.thread?.messages.map((m) => `${m.from?.name || m.from?.email}：${m.text}`).join('\n\n');
    speak(text, detectLang(state.thread?.messages.at(-1)?.text || ''));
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

  $('#btn-compose-close').addEventListener('click', closeCompose);
  $('#btn-compose-min').addEventListener('click', () => $('#compose').classList.toggle('minimized'));
  $('#btn-send').addEventListener('click', sendMail);
  $('#btn-compose-ai').addEventListener('click', composeAssist);
  $('#btn-compose-mic').addEventListener('click', () => startDictation($('#compose-body')));

  // Attachments: picker + drag & drop onto the compose window.
  $('#btn-compose-attach').addEventListener('click', () => $('#compose-file').click());
  $('#compose-file').addEventListener('change', (event) => {
    addComposeFiles(event.target.files);
    event.target.value = '';
  });
  const compose = $('#compose');
  compose.addEventListener('dragover', (event) => {
    if (!state.compose) return;
    event.preventDefault();
    compose.classList.add('dropping');
  });
  compose.addEventListener('dragleave', (event) => {
    if (event.target === compose) compose.classList.remove('dropping');
  });
  compose.addEventListener('drop', (event) => {
    if (!state.compose) return;
    event.preventDefault();
    compose.classList.remove('dropping');
    addComposeFiles(event.dataTransfer?.files);
  });
  $('#compose-files').addEventListener('click', (event) => {
    const remove = event.target.closest('[data-drop-att]');
    if (!remove) return;
    state.compose.files.splice(Number(remove.dataset.dropAtt), 1);
    renderComposeFiles();
  });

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
      if (!canPreview(mime)) {
        // Open with the system default program (Tauri) or save (browser).
        openAttachmentExternal(chip.dataset.att, chip.dataset.name, chip.dataset.size, mime);
      } else {
        openAttachment(chip.dataset.att, chip.dataset.name, chip.dataset.size, mime);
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
  $('#compose-body').addEventListener('keydown', (event) => {
    if ((event.metaKey || event.ctrlKey) && event.key === 'Enter') sendMail();
  });
  $('#compose-ai-hint').addEventListener('click', (event) => {
    if (event.target.closest('[data-apply-hint]')) {
      const hint = $('#compose-ai-hint');
      $('#compose-body').value = hint.dataset.candidate || '';
      hint.hidden = true;
      toast('已采用润色后的正文');
    }
  });

  $('#settings-modal').addEventListener('click', (event) => {
    if (event.target.id === 'settings-modal') closeSettings();
    const tab = event.target.closest('.settings-tab');
    if (tab) renderSettings(tab.dataset.tab);
    const themeBtn = event.target.closest('[data-theme-set]');
    if (themeBtn) {
      const theme = themeBtn.dataset.themeSet;
      applyTheme(theme);
      state.settings.appearance.theme = theme;
      renderAppearanceSettings($('#settings-body'));
    }
  });
  $('#settings-body').addEventListener('click', onSettingsClick);
  $('#settings-body').addEventListener('change', onSettingsChange);

  // OAuth popup listener
  window.addEventListener('message', (event) => {
    if (event.data?.type === 'mailmuse-oauth' && event.data.ok) {
      toast('授权成功，正在刷新账号…');
      refreshBootstrap();
    }
  });

  document.addEventListener('keydown', onGlobalKey);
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
  const tag = (event.target.tagName || '').toLowerCase();
  const typing = tag === 'input' || tag === 'textarea' || event.target.isContentEditable;

  if (event.key === 'Escape') {
    if (!$('#settings-modal').hidden) return closeSettings();
    if (!$('#compose').hidden && !typing) return closeCompose();
    if ($('#ai-panel') && !$('#ai-panel').hidden && !typing) return closeAiPanel();
  }
  if (typing) return;

  if (event.key === '/') {
    event.preventDefault();
    $('#search').focus();
    return;
  }
  if (event.key === 'c') {
    event.preventDefault();
    openCompose({ mode: 'new' });
    return;
  }
  if (!state.threads.length) return;
  const index = state.threads.findIndex((t) => t.id === state.activeId);
  if (event.key === 'j' || event.key === 'ArrowDown') {
    event.preventDefault();
    const next = state.threads[Math.min(state.threads.length - 1, index + 1)];
    if (next) openThread(next.id);
  }
  if (event.key === 'k' || event.key === 'ArrowUp') {
    event.preventDefault();
    const prev = state.threads[Math.max(0, index - 1)];
    if (prev) openThread(prev.id);
  }
  if (event.key === 'Enter' && index >= 0) openThread(state.threads[index].id);
  if (event.key === 'r' && state.thread) openCompose({ mode: 'reply', thread: state.thread });
  if (event.key === 'e' && state.activeId) moveThread(state.activeId, 'archive');
  if (event.key === '#' && state.activeId) moveThread(state.activeId, 'trash');
}

async function refreshBootstrap() {
  try {
    const data = await boot();
    state.accounts = data.accounts || state.accounts;
    state.settings = data.settings || state.settings;
    state.capabilities = data.capabilities || state.capabilities;
    state.oauth = data.oauth || state.oauth;
    renderAccounts();
    renderEngineStatus();
    renderSettings(state.settingsTab);
    await loadThreads();
  } catch (err) {
    toast(err.message, 'error');
  }
}

async function syncAll() {
  const btn = $('#btn-refresh');
  btn.classList.add('on');
  try {
    for (const account of state.accounts) {
      try {
        const report = await api(`/accounts/${account.id}/sync`, { method: 'POST' });
        toast(`${account.email}：拉到 ${report.fetched} 封（新增 ${report.newMessages}）`);
      } catch (err) {
        toast(`${account.email}：${err.message}`, 'error', 6000);
      }
    }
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
    const data = await api('/ai/search', { method: 'POST', body: { accountId: currentAccount()?.id, query, limit: 60 } });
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
    const intent = $('#draft-intent')?.value || '';
    const tone = $('#draft-tone')?.value || 'professional';
    const language = $('#draft-lang')?.value || '';
    $('#ai-panel-body').insertAdjacentHTML('afterbegin', loadingBlock());
    try {
      const data = await api('/ai/draft', {
        method: 'POST',
        body: { accountId: currentAccount()?.id, threadId: state.thread.id, intent, tone, language },
      });
      state.ai.draft = data;
      renderDraftTab();
      if (intent) $('#draft-intent').value = intent;
    } catch (err) {
      toast(err.message, 'error', 6000);
      renderDraftTab();
    }
  }
  if (action === 'use-draft') {
    const draft = state.ai.draft;
    if (!draft) return;
    openCompose({ mode: 'reply', thread: state.thread });
    $('#compose-body').value = draft.body;
    $('#compose-subject').value = draft.subject;
    toast('草稿已填入编辑器，发送前请检查');
  }
  if (action === 'copy-draft') {
    await navigator.clipboard?.writeText(state.ai.draft?.body || '');
    toast('草稿已复制');
  }
}

/* ------------------------------------------------------ settings handlers */

function onSettingsClick(event) {
  const oauthBtn = event.target.closest('[data-oauth]');
  if (oauthBtn) {
    startOauth(oauthBtn.dataset.oauth);
    return;
  }
  const accAction = event.target.closest('[data-acc-action]')?.dataset.accAction;
  if (accAction) {
    handleAccountAction(accAction, event.target.closest('[data-id]')?.dataset.id);
    return;
  }
  const modelProvider = event.target.closest('[data-model-provider]');
  if (modelProvider) {
    const id = modelProvider.dataset.modelProvider;
    saveSettings({ ai: { ...state.settings.ai, activeProvider: id } })
      .then((data) => {
        state.settings = data;
        renderModelSettings($('#settings-body'));
      })
      .catch(() => {});
    return;
  }
  const modelAction = event.target.closest('[data-model-action]')?.dataset.modelAction;
  if (modelAction) {
    handleModelAction(modelAction);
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
  }
}

function onSettingsChange(event) {
  const id = event.target.id;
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
}

async function startOauth(provider) {
  const label = provider === 'google' ? 'Google' : 'Microsoft';
  const idField = provider === 'google' ? '#oauth-google-id' : '#oauth-ms-id';
  const savedId = provider === 'google' ? state.settings?.oauth?.googleClientId : state.settings?.oauth?.microsoftClientId;
  const enabled = provider === 'google' ? state.capabilities?.oauthGoogle : state.capabilities?.oauthMicrosoft;
  if (!String(savedId || '').trim() && !enabled) {
    // Explicit feedback beats a button that looks clickable and does nothing.
    toast(`请先填写并保存 ${label} Client ID`, 'error', 6000);
    const field = $(idField);
    if (field) {
      openSettings('accounts');
      field.focus();
    }
    return;
  }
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

async function handleAccountAction(action, id) {
  if (action === 'create') {
    const providerId = $('#acc-provider').value;
    const email = $('#acc-email').value.trim();
    if (!email) {
      toast('请填写邮箱地址', 'error');
      return;
    }
    try {
      const created = await api('/accounts', {
        method: 'POST',
        body: {
          providerId,
          email,
          password: $('#acc-password').value,
          imapHost: $('#acc-imap-host').value,
          imapPort: Number($('#acc-imap-port').value) || undefined,
          smtpHost: $('#acc-smtp-host').value,
          smtpPort: Number($('#acc-smtp-port').value) || undefined,
          smtpPlain: Boolean($('#acc-smtp-plain')?.checked),
          ewsUrl: $('#acc-ews').value,
          transport: $('#acc-transport').value,
        },
      });
      toast(`已添加 ${created.email}，正在测试连接…`);
      await refreshBootstrap();
      try {
        await api(`/accounts/${created.id}/test`, { method: 'POST' });
        toast('连接成功，开始同步');
        await api(`/accounts/${created.id}/sync`, { method: 'POST' });
        await loadThreads();
      } catch (err) {
        toast(`连接失败：${err.message}`, 'error', 8000);
      }
    } catch (err) {
      toast(err.message, 'error', 6000);
    }
    return;
  }
  if (action === 'sync') {
    try {
      const report = await api(`/accounts/${id}/sync`, { method: 'POST' });
      toast(`同步完成：${report.fetched} 封，新增 ${report.newMessages}`);
      await loadThreads();
      await refreshBootstrap();
    } catch (err) {
      toast(err.message, 'error', 6000);
    }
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
    try {
      const data = await saveSettings({
        oauth: { googleClientId, microsoftClientId, googleClientSecret, microsoftClientSecret },
      });
      state.settings = data;
      // The backend reads the ids from settings immediately, so the capability
      // flags (and therefore the login buttons) can be updated in place.
      state.capabilities = {
        ...state.capabilities,
        oauthGoogle: Boolean(String(data.oauth?.googleClientId || '').trim()),
        oauthMicrosoft: Boolean(String(data.oauth?.microsoftClientId || '').trim()),
      };
      renderAccountSettings($('#settings-body'));
      toast(
        googleClientId || microsoftClientId
          ? 'OAuth 凭据已保存，现在可以点击下方按钮登录'
          : '已清空 OAuth 凭据',
        'ok',
      );
    } catch (err) {
      toast(`保存失败：${err.message}`, 'error', 6000);
    }
    return;
  }
  if (action === 'delete') {
    const account = state.accounts.find((a) => a.id === id);
    const confirmed = await askConfirm(
      `确定要移除 ${account?.email || '该账号'} 及其本地缓存数据吗？\n删除后需要重新登录才能恢复。`,
      { title: '确认移除账号', kind: 'warning' },
    );
    // No await on the dialog = the Promise is truthy = the account was gone
    // before the user could answer. This guard is the whole point of `askConfirm`.
    if (!confirmed) return;
    try {
      await api(`/accounts/${id}`, { method: 'DELETE' });
      toast('账号已移除');
      await refreshBootstrap();
      if (!$('#settings-modal')?.hidden) renderAccountSettings($('#settings-body'));
    } catch (err) {
      toast(err.message, 'error');
    }
  }
}

async function handleModelAction(action) {
  const provider = state.settings.ai.activeProvider;
  if (action === 'fetch') {
    try {
      const data = await api(`/ai/models?provider=${encodeURIComponent(provider)}`);
      const list = $('#model-suggestions');
      if (list && data.models) {
        list.innerHTML = data.models.map((m) => `<option value="${esc(m)}">`).join('');
      }
      toast(`拉到 ${data.models?.length || 0} 个模型`);
    } catch (err) {
      toast(err.message, 'error');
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
    const baseUrl = $('#model-base').value.trim();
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
    await saveSettings({ ai: { ...state.settings.ai, activeProvider: provider, temperature, providers, features } });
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
    await saveSettings({
      translation: {
        provider: $('#tr-provider').value,
        targetLang: $('#tr-target').value,
        autoTranslate: $('#tr-auto').checked,
        keys,
      },
    });
    renderSettings('translation');
  }
  if (action === 'test') {
    const el = $('#tr-test');
    el.textContent = '翻译中…';
    try {
      const data = await api('/translate', {
        method: 'POST',
        body: { text: 'The launch is on September 18. Please confirm the release notes by Friday.', target: $('#tr-target').value },
      });
      el.textContent = `→ ${data.text}`;
    } catch (err) {
      el.textContent = `✗ ${err.message}`;
    }
  }
}

async function handleVoiceAction(action) {
  if (action === 'try') {
    speak('这是一段试听。MailMuse 会用系统语音朗读邮件，支持中英日韩等主流语言。', $('#voice-lang').value);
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
  toast('外观已保存');
});

/* --------------------------------------------------------------------- go */

init();
