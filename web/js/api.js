/**
 * API client — Tauri IPC first, demo fallback.
 *
 * Two transports share one `api(path, options)` surface so `app.js` never has
 * to care which one is active:
 *
 *   1. Tauri (desktop app): `window.__TAURI__.core.invoke(command, args)`. No
 *      HTTP, no build step, no bundler — the webview talks straight to the
 *      Rust commands registered in `generate_handler!`.
 *   2. Demo (plain browser, or `?demo=1`): the in-memory `demo.js` backend with
 *      the exact same response shapes, labelled in the UI so it is never
 *      mistaken for real data.
 *
 * There is deliberately no `import { invoke } from '@tauri-apps/api/core'` —
 * that would need a bundler. The Tauri window is configured with
 * `withGlobalTauri: true`, so the runtime is injected as `window.__TAURI__`.
 */

import { DEMO } from './demo.js';

const isTauri = Boolean(window.__TAURI__ && window.__TAURI__.core && window.__TAURI__.core.invoke);
const forceDemo = new URLSearchParams(location.search).has('demo');

export const runtime = {
  demo: forceDemo || !isTauri,
  tauri: isTauri && !forceDemo,
  base: '',
  lastError: '',
};

/**
 * Map a REST-style path + verb to a Tauri command name and its argument
 * object. Keys are camelCase everywhere, matching the Rust `rename_all =
 * "camelCase"` request structs, so `serde` deserialises them unchanged.
 *
 * Shape matters as much as the names: Tauri binds each Rust parameter by name,
 * so a command declared as `fn create_account(state, body: NewAccount)` must
 * be invoked as `invoke('create_account', { body: {...} })` — not with the
 * fields spread at the top level. The wrapper key (`body`, `params` or
 * `query`) mirrors the parameter name in `src-tauri/src/api.rs`.
 * `web/tests/to-command.test.mjs` checks both against that file.
 *
 * Exported for that test only.
 */
export function toCommand(path, { method = 'GET', body, query } = {}) {
  const [route, search] = path.split('?');
  const p = route.replace(/^\/+|\/+$/g, '');
  // Callers may pass filters either in the URL (`/oauth/start?provider=x`)
  // or as `options.query`; the explicit object wins on conflict.
  const q = { ...Object.fromEntries(new URLSearchParams(search)), ...(query || {}) };

  const table = {
    // bootstrap / meta
    bootstrap: ['bootstrap', {}],
    health: ['health', {}],
    stats: ['stats', {}],

    // Native window chrome: the OS draws the title bar, so the theme has to be
    // pushed to the window as well as to the CSS tokens.
    'ui/theme': ['set_window_theme', { theme: body?.theme ?? q.theme }],
    'ui/language': ['set_ui_language', { language: body?.language ?? q.language }],
    'files/read-dropped': ['read_dropped_files', { paths: body?.paths ?? [] }],

    // Local vault setup and unlock. Master passwords are sent only over Tauri
    // IPC to the local Rust process and are never persisted in the webview.
    'vault/setup': ['vault_setup', { level: body?.level, password: body?.password || null }],
    'vault/unlock': ['vault_unlock', { password: body?.password || null }],
    'vault/change': ['vault_change_level', { level: body?.level, password: body?.password || null }],
    'vault/lock': ['vault_lock', {}],
    'vault/touch': ['vault_touch', {}],

    // oauth
    'oauth/start': ['oauth_start', { body: { provider: q.provider, loginHint: q.loginHint } }],
    // Fallback for a browser that never follows the redirect: the user pastes
    // the `http://localhost:…` URL from the address bar. The parameter is
    // `callbackUrl` because the Rust side declares `callback_url`.
    'oauth/complete-manual': [
      'oauth_complete_manual',
      { callbackUrl: body?.callbackUrl ?? q.callbackUrl },
    ],

    // accounts (GET /accounts → list_accounts, POST → create_account)
    accounts: [
      method === 'POST' ? 'create_account' : 'list_accounts',
      method === 'POST' ? { body: body || {} } : {},
    ],
    // Auto-discovery for self-hosted domains (autoconfig → SRV → EWS → guesses)
    discover: ['discover_mail_config', { email: q.email }],

    // mail
    'mail/threads': [
      'list_threads',
      {
        params: {
          accountId: q.accountId,
          folder: q.folder,
          q: q.q,
          limit: q.limit,
          offset: q.offset,
          unread: q.unread === 'true' ? true : q.unread === 'false' ? false : undefined,
          starred: q.starred === 'true' ? true : q.starred === 'false' ? false : undefined,
          // 0 低优 / 1 普通 / 2 重点. The focus bar sends a number, callers that
          // put filters in the URL send a string; both mean the same band, and
          // an empty value must stay absent so "全部" skips the filter.
          priority:
            q.priority === undefined || q.priority === '' ? undefined : Number(q.priority),
        },
      },
    ],
    'mail/thread': ['get_thread', { params: { accountId: q.accountId, id: q.id } }],
    // Pull older mail into the local store when the list is scrolled past the
    // window the last sync fetched.
    'mail/backfill': [
      'backfill_folder',
      { params: { accountId: q.accountId ?? body?.accountId, folder: q.folder ?? body?.folder } },
    ],
    'mail/flags': ['set_flags', { body: body || {} }],
    // Folder moves take a *batch*: a thread action sends every child id, so a
    // conversation cannot leave half its replies in the old folder. The backend
    // commits the new folder locally and pushes the server write in the
    // background, so `await api(...)` returning means "done" for the UI.
    'mail/move': ['move_messages', { body: body || {} }],
    // 删除 (permanent=false → 回收站) and 彻底删除 (permanent=true). Both take
    // the same batch shape as `mail/move`; the body rides through untouched so
    // the call sites and the Rust structs cannot drift apart.
    'mail/delete': ['delete_messages', { body: body || {} }],
    // Manual priority feedback (标为垃圾 / 标为重要): trains the model locally
    // and pushes the message to and from the junk folder on the server.
    'mail/priority': ['update_message_priority', { body: body || {} }],
    'mail/send': ['send_mail', { body: body || {} }],
    'mail/schedule': ['schedule_mail', { body: body || {} }],

    // contacts — one route, two verbs. Filters ride flat (not wrapped) because
    // the Rust command takes them as separate parameters.
    contacts: [
      method === 'POST' ? 'upsert_contact' : 'list_contacts',
      method === 'POST'
        ? { body: body || {} }
        : { query: q.query ?? '', group: q.group ?? '' },
    ],
    'contacts/lookup': ['get_contact_by_email', { email: q.email }],
    // Compose autocomplete: contacts, people you wrote to, people who wrote to
    // you — merged and ranked by the backend, so the dropdown never has to
    // sort or de-duplicate on the main thread.
    'contacts/suggest': [
      'suggest_recipients',
      { query: q.query ?? '', limit: q.limit ? Number(q.limit) : undefined },
    ],
    'contacts/export': ['export_contacts_vcf', {}],
    'contacts/import': ['import_contacts_vcf', { content: body?.content ?? '' }],

    // attachments — the hub lists every file the store knows about; the plain
    // route fetches one by message id + index.
    'attachments/all': [
      'list_all_attachments',
      { query: q.query ?? '', limit: q.limit ? Number(q.limit) : undefined },
    ],
    attachments: [
      'get_attachment',
      { query: { messageId: q.messageId, index: q.index, inline: q.inline } },
    ],
    'mail/raw': ['download_raw', { messageId: q.messageId }],
    'mail/attachment/save': ['save_attachment', { messageId: q.messageId, index: q.index }],
    'mail/attachment/open': ['open_attachment', { messageId: q.messageId, index: q.index }],
    'mail/raw/save': ['save_raw', { messageId: q.messageId }],

    // drafts
    drafts: ['list_drafts', {}],
    'mail/scheduled': ['list_scheduled', {}],
    'mail/scheduled/cancel': ['cancel_scheduled', { body: body || {} }],
    'mail/draft': ['save_draft', { body: body || {} }],
    'mail/draft/delete': ['delete_draft', { body: body || {} }],
    'mail/draft/remote': ['save_remote_draft', { body: body || {} }],
    'mail/draft/remote/delete': ['delete_remote_draft', { body: body || {} }],

    // settings
    settings: [method === 'PUT' ? 'put_settings' : 'get_settings', method === 'PUT' ? { body: body || {} } : {}],

    // ai
    'ai/summary': ['ai_summary', { body: body || {} }],
    'ai/tasks': ['ai_tasks', { body: body || {} }],
    'ai/draft': ['ai_draft', { body: body || {} }],
    'ai/search': ['ai_search', { body: body || {} }],
    'ai/compose': ['ai_compose', { body: body || {} }],
    'ai/test': ['ai_test', {}],
    'ai/models': ['ai_models', { query: { provider: q.provider } }],

    // translation
    translate: ['translate_text', { body: body || {} }],
  };

  // Dynamic single-segment routes like `accounts/:id/sync`.
  const seg = p.split('/');
  if (seg[0] === 'accounts' && seg.length === 3) {
    const id = seg[1];
    const verb = seg[2];
    if (verb === 'sync') return ['sync_account_cmd', { id }];
    if (verb === 'test') return ['test_account', { id }];
    if (verb === 'folders') return ['folders', { id }];
  }
  if (seg[0] === 'accounts' && seg.length === 2 && method === 'DELETE') {
    return ['delete_account', { id: seg[1] }];
  }
  // `PATCH /accounts/:id` edits displayName / signature / password.
  if (seg[0] === 'accounts' && seg.length === 2 && method === 'PATCH') {
    return ['patch_account', { id: seg[1], body: body || {} }];
  }
  // `DELETE /contacts/:id` — the numeric AUTOINCREMENT-style id.
  if (seg[0] === 'contacts' && seg.length === 2 && method === 'DELETE') {
    return ['delete_contact', { id: seg[1] }];
  }

  if (table[p]) return table[p];
  throw new Error(`未知的接口：${path}`);
}

async function invokeCommand(command, args) {
  const core = window.__TAURI__.core;
  try {
    return await core.invoke(command, args);
  } catch (err) {
    // Tauri rejects with a string (the ApiError message) or an object. Either
    // way, surface a normal Error carrying a `.status` where available so the
    // rest of `app.js` (`err.message`, `err.status`) keeps working unchanged.
    if (typeof err === 'string') {
      const error = new Error(err);
      error.status = 500;
      throw error;
    }
    if (err && typeof err === 'object') {
      const message = err.message || err.error || String(err);
      const error = new Error(message);
      error.status = err.status || err.code || 500;
      throw error;
    }
    throw err;
  }
}

async function live(path, options) {
  const [command, args] = toCommand(path, options);
  return invokeCommand(command, args);
}

export async function api(path, options = {}) {
  if (runtime.demo) return demoHandler(path, options);
  try {
    return await live(path, options);
  } catch (err) {
    // A transport-level failure (webview not ready) is the only reason to fall
    // back to demo; genuine domain errors must propagate.
    if (err && err.transport) {
      runtime.demo = true;
      runtime.lastError = err.message;
      document.documentElement.dataset.demo = 'true';
      return demoHandler(path, options);
    }
    throw err;
  }
}

export async function boot() {
  if (forceDemo) {
    document.documentElement.dataset.demo = 'true';
    runtime.demo = true;
    return demoHandler('/bootstrap');
  }
  if (!isTauri) {
    runtime.demo = true;
    document.documentElement.dataset.demo = 'true';
    return demoHandler('/bootstrap');
  }
  try {
    const data = await invokeCommand('bootstrap', {});
    runtime.demo = false;
    return data;
  } catch (err) {
    runtime.demo = true;
    runtime.lastError = err.message;
    document.documentElement.dataset.demo = 'true';
    return demoHandler('/bootstrap');
  }
}

/* ------------------------------------------------------------- demo router */

async function demoHandler(path, { method = 'GET', body, query } = {}) {
  await new Promise((r) => setTimeout(r, 220 + Math.random() * 320));
  const [route, search] = path.split('?');
  const key = route.replace(/^\//, '');
  // Filters may ride in the URL (`/ai/models?provider=x`) or in `query`;
  // the explicit object wins on conflict — same rule as `toCommand`.
  const merged = { ...Object.fromEntries(new URLSearchParams(search || '')), ...(query || {}) };
  const entries = DEMO.routes();
  let handler = entries[key];
  if (!handler) {
    // Support ":id" style routes such as accounts/:id/test
    for (const [pattern, fn] of Object.entries(entries)) {
      if (!pattern.includes(':')) continue;
      const regex = new RegExp(`^${pattern.replace(/:[^/]+/g, '[^/]+')}$`);
      if (regex.test(key)) {
        handler = fn;
        break;
      }
    }
  }
  if (!handler) throw new Error(`演示模式不支持 ${path}`);
  return handler({ method, body, query: merged });
}
