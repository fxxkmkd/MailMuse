// Sample frontend calls shared by the two contract tests:
//
//   - `to-command.test.mjs`  checks the wrapper keys against the Rust signatures
//   - `dump-wire.mjs`        feeds the same payloads to Rust, which deserialises
//                            them into the real request structs (`api.rs`)
//
// Every request body here is complete and valid, mirroring what `app.js`
// sends, so that a Rust-side failure means a real mismatch rather than a
// half-filled sample. Keep this list in sync with new `api()` call sites.

export const ACCOUNT = 'acc_1';

export const calls = [
  ['/bootstrap'],
  ['/health'],
  ['/stats'],
  ['/vault/setup', { method: 'POST', body: { level: 'portable', password: 'correct horse battery staple' } }],
  ['/vault/unlock', { method: 'POST', body: { password: 'correct horse battery staple' } }],
  ['/vault/change', { method: 'POST', body: { level: 'strict', password: 'correct horse battery staple' } }],
  ['/vault/lock', { method: 'POST' }],
  ['/vault/touch'],
  ['/files/read-dropped', { method: 'POST', body: { paths: ['C:\\Users\\TOM\\Downloads\\one.txt'] } }],
  ['/drafts'],
  ['/mail/scheduled'],
  ['/mail/scheduled/cancel', { method: 'POST', body: { id: 'sch_test' } }],
  ['/mail/draft', { method: 'POST', body: { id: 'draft_test', accountId: 'acc_1', body: 'text', html: '<div>text</div>', mode: 'new', references: [] } }],
  ['/mail/draft/delete', { method: 'POST', body: { id: 'draft_test' } }],
  ['/mail/draft/remote', { method: 'POST', body: { accountId: ACCOUNT, remoteId: '', changeKey: '', mailbox: 'Drafts', uid: 0, messageId: 'draft@test', messageLocalId: 'local-1', to: ['ada@example.com'], cc: [], bcc: [], from: null, inReplyTo: null, references: [], subject: 'Draft', body: 'text', html: '<div>text</div>', attachments: [] } }],
  ['/mail/draft/remote/delete', { method: 'POST', body: { accountId: ACCOUNT, remoteId: 'ews-id', changeKey: 'key', mailbox: 'Drafts', uid: 0, messageId: 'draft@test' } }],

  // Native title bar follows the CSS theme (light palettes → light chrome).
  ['/ui/theme', { method: 'PUT', body: { theme: 'dark' } }],
  ['/ui/language', { method: 'PUT', body: { language: 'en' } }],

  ['/accounts'],
  [
    '/accounts',
    {
      method: 'POST',
      body: {
        providerId: 'gmail',
        email: 'ada@example.com',
        password: 'secret',
        imapHost: 'imap.gmail.com',
        imapPort: 993,
        smtpHost: 'smtp.gmail.com',
        smtpPort: 465,
        smtpSecure: true,
        smtpPlain: false,
        pop3Host: 'pop.gmail.com',
        pop3Port: 995,
        pop3Secure: true,
        pop3Plain: false,
      },
    },
  ],
  ['/accounts/acc_1', { method: 'PATCH', body: { displayName: 'Work' } }],
  ['/accounts/acc_1', { method: 'DELETE' }],
  ['/accounts/acc_1/sync', { method: 'POST' }],
  ['/accounts/acc_1/test', { method: 'POST' }],
  ['/accounts/acc_1/folders'],

  // Auto-discovery for a self-hosted domain.
  ['/discover?email=ada%40example.com'],

  // `app.js` passes `provider` in the URL for these two, not in `query`.
  ['/oauth/start?provider=google'],
  // Fallback path: the user pastes the callback URL the browser is showing.
  [
    '/oauth/complete-manual',
    {
      method: 'POST',
      body: {
        callbackUrl: 'http://localhost:52341/callback?state=AbC123&iss=https%3A%2F%2Faccounts.google.com&code=4%2F0Ab_c-1',
      },
    },
  ],
  ['/ai/models?provider=openai'],

  [
    '/mail/threads',
    {
      query: {
        accountId: ACCOUNT,
        folder: 'inbox',
        q: 'launch',
        limit: 60,
        offset: 0,
        starred: 'true',
      },
    },
  ],
  ['/mail/thread', { query: { accountId: ACCOUNT, id: 't_1' } }],
  // Scrolled past the synced window: pull one older page for this folder.
  ['/mail/backfill', { method: 'POST', query: { accountId: ACCOUNT, folder: 'inbox' } }],
  // Single message (compat) and the batch form used when a whole thread is
  // opened: every unread child travels in one call.
  ['/mail/flags', { method: 'POST', body: { id: 'm_1', seen: true, flagged: false } }],
  ['/mail/flags', { method: 'POST', body: { ids: ['m_1', 'm_2'], seen: true } }],
  // The batch form the UI actually sends: a thread action re-files every child,
  // and a custom folder name is passed through verbatim.
  ['/mail/move', { method: 'POST', body: { ids: ['m_1', 'm_2'], folder: 'trash' } }],
  ['/mail/move', { method: 'POST', body: { ids: ['m_1'], folder: '项目' } }],
  // 删除 → 回收站 (permanent false) and 彻底删除 (permanent true).
  ['/mail/delete', { method: 'POST', body: { ids: ['m_1'], permanent: false } }],
  ['/mail/delete', { method: 'POST', body: { ids: ['m_1', 'm_2'], permanent: true } }],
  [
    '/mail/send',
    {
      method: 'POST',
      body: { accountId: ACCOUNT, to: ['ada@example.com'], cc: [], bcc: [], subject: 'Hi', body: 'Hello' },
    },
  ],

  [
    '/mail/schedule',
    {
      method: 'POST',
      body: {
        accountId: ACCOUNT,
        to: ['ada@example.com'],
        cc: [],
        bcc: [],
        subject: 'Later',
        body: 'Hello later',
        html: '<div>Hello later</div>',
        inReplyTo: null,
        references: [],
        attachments: [],
        sendAt: '2026-12-01T09:00:00.000Z',
      },
    },
  ],

  ['/attachments', { query: { messageId: 'm_1', index: 0 } }],
  ['/mail/raw', { query: { messageId: 'm_1' } }],
  ['/mail/attachment/save', { query: { messageId: 'm_1', index: 0 } }],
  ['/mail/attachment/open', { query: { messageId: 'm_1', index: 0 } }],
  ['/mail/raw/save', { query: { messageId: 'm_1' } }],

  ['/drafts'],
  [
    '/mail/draft',
    {
      method: 'POST',
      body: {
        id: '',
        accountId: ACCOUNT,
        to: 'ada@example.com',
        cc: '',
        bcc: '',
        subject: 'Hi',
        body: 'Hello',
        updatedAt: '2026-11-29T00:00:00Z',
      },
    },
  ],

  // `app.js` PUTs back the camelCase object GET /settings returned, with the
  // edited fields replaced. Rust checks both the wrapper and every key: a key
  // the backend ignores would make a setting look saved while doing nothing.
  ['/settings'],
  [
    '/settings',
    {
      method: 'PUT',
      body: {
        appearance: { theme: 'dark', density: 'compact', readingPane: 'right', accent: 'blue', fontScale: 1 },
        ai: { activeProvider: 'openai', temperature: 0.4, providers: {}, features: { autoSummary: true, extractTasks: true } },
        translation: { provider: 'google', targetLang: 'zh-CN', autoTranslate: false, keys: { google: 'k' } },
        voice: { language: 'zh-CN', rate: 1, pitch: 1, autoSpeak: false, dictationLanguage: 'zh-CN' },
        sync: { initialLimit: 500, markReadOnOpen: true, fetchHtml: true, idle: true },
        // OAuth client ids are entered in the settings UI and stored here, so
        // the backend must accept every one of these keys (env vars are only a
        // fallback now).
        oauth: {
          googleClientId: '1234-abcd.apps.googleusercontent.com',
          googleClientSecret: 'gsecret',
          microsoftClientId: '00000000-0000-0000-0000-000000000000',
          microsoftClientSecret: 'msecret',
        },
        // Default signature + format-bar preference edited on the 写信 page.
        compose: { signature: '— Ada', formatBar: true },
        // Network proxy: mode (system/direct/custom) + structured endpoint.
        // Every key must survive the round-trip — a dropped key is how the
        // first proxy UI looked saved while never applying.
        network: {
          mode: 'custom',
          protocol: 'socks5h',
          host: '127.0.0.1',
          port: 7891,
          username: 'proxy-user',
          password: 'proxy-pass',
        },
      },
    },
  ],

  [
    '/ai/summary',
    { method: 'POST', body: { accountId: ACCOUNT, threadId: 't_1', refresh: false } },
  ],
  ['/ai/tasks', { method: 'POST', body: { accountId: ACCOUNT, threadId: 't_1', refresh: true } }],
  [
    '/ai/draft',
    {
      method: 'POST',
      body: { accountId: ACCOUNT, threadId: 't_1', intent: 'reply', tone: 'warm', language: 'zh' },
    },
  ],
  ['/ai/search', { method: 'POST', body: { accountId: ACCOUNT, query: 'launch', limit: 60 } }],
  ['/ai/compose', { method: 'POST', body: { instruction: 'shorten', subject: 'Hi', body: 'Hello' } }],
  ['/ai/test', { method: 'POST' }],

  ['/translate', { method: 'POST', body: { text: 'Hello', target: 'zh-CN' } }],

  // ------------------------------------------------ contacts & priority
  ['/contacts', { query: { query: '', group: '' } }],
  [
    '/contacts',
    {
      method: 'POST',
      body: { email: 'ada@example.com', displayName: 'Ada Lovelace', group: '工作', note: '', isVip: false },
    },
  ],
  ['/contacts/lookup', { query: { email: 'ada@example.com' } }],
  ['/contacts/suggest', { query: { query: 'ada', limit: 8 } }],
  ['/contacts/export'],
  [
    '/contacts/import',
    { method: 'POST', body: { content: 'BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ada\r\nEMAIL:ada@example.com\r\nEND:VCARD\r\n' } },
  ],
  ['/contacts/7', { method: 'DELETE' }],
  ['/mail/priority', { method: 'POST', body: { id: 'acc_1::INBOX::42', priority: 2 } }],

  // ------------------------------------------------ attachment hub
  ['/attachments/all', { query: { query: 'report', limit: 100 } }],

];
