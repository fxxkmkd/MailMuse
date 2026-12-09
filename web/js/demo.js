/**
 * Demo dataset.
 *
 * Mirrors the real API shapes exactly, so every screen can be exercised without
 * an account. AI answers here are pre-written examples, and the UI shows a
 * "演示数据" badge so they are never mistaken for live model output.
 */

const NOW = Date.now();
const ago = (mins) => new Date(NOW - mins * 60_000).toISOString();
const ME = { name: '林可', email: 'ke.lin@acme.io' };
const demoDrafts = [];

const ACCOUNT = {
  id: 'acc_demo',
  providerId: 'gmail',
  providerName: 'Gmail / Google Workspace',
  providerColor: '#ea4335',
  email: 'ke.lin@acme.io',
  displayName: '林可',
  auth: 'oauth2',
  username: 'ke.lin@acme.io',
  oauthProvider: 'google',
  transport: 'imap',
  capabilities: ['oauth2', 'imap', 'smtp', 'pop3'],
  signature: '',
  lastSyncAt: ago(3),
  status: 'ok',
  statusMessage: '',
  createdAt: ago(60 * 24 * 90),
  servers: { imap: 'imap.gmail.com:993', smtp: 'smtp.gmail.com:465', pop3: '', ews: '' },
  credentials: { mode: 'oauth2', passwordConfigured: false, tokenValid: true },
};

const ACCOUNT2 = {
  id: 'acc_demo2',
  providerId: 'qq',
  providerName: 'QQ 邮箱',
  providerColor: '#12b7f5',
  email: 'lily.wu@qq.com',
  displayName: 'Wu Lily',
  auth: 'password',
  username: 'lily.wu@qq.com',
  oauthProvider: '',
  transport: 'imap',
  capabilities: ['imap', 'smtp', 'pop3'],
  signature: '',
  lastSyncAt: ago(7),
  status: 'ok',
  statusMessage: '',
  createdAt: ago(60 * 24 * 30),
  servers: { imap: 'imap.qq.com:993', smtp: 'smtp.qq.com:465', pop3: '', ews: '' },
  credentials: { mode: 'password', passwordConfigured: true, tokenValid: false },
};

const PERSON = {
  priya: { name: 'Priya Raman', email: 'priya@acme.io' },
  marco: { name: 'Marco Silva', email: 'marco@acme.io' },
  dana: { name: 'Dana Whitfield', email: 'dana@acme.io' },
  tom: { name: 'Tom Berger', email: 'tom@legal-acme.com' },
  sofia: { name: 'Sofia Ruiz', email: 'sofia@acme.io' },
  me: ME,
  billing: { name: 'Northwind Billing', email: 'billing@northwind.example' },
  alerts: { name: 'Deploy Bot', email: 'deploy@acme.io' },
  talent: { name: 'Mira Chen', email: 'mira@acme.io' },
  digest: { name: 'TLDR Product', email: 'hello@tldr.example' },
  calendar: { name: 'Calendar', email: 'calendar-notification@google.com' },
};

let uid = 100;
const msg = (from, date, text, extra = {}) => {
  uid += 1;
  return {
    id: `acc_demo::INBOX::${uid}`,
    accountId: 'acc_demo',
    mailbox: 'INBOX',
    uid,
    messageId: `<demo-${uid}@acme.io>`,
    from,
    to: [{ name: ME.name, email: ME.email }],
    cc: [],
    subject: '',
    date,
    snippet: '',
    text,
    html: null,
    flags: { seen: true, flagged: false, answered: false, draft: false, forwarded: false },
    size: text.length + 900,
    attachments: [],
    labels: [],
    folderRole: 'inbox',
    ...extra,
  };
};

/* --------------------------------------------------------------- main thread */

const launchSubject = 'Q3 launch readiness — remaining blockers';
const launchMessages = [
  msg(
    PERSON.priya,
    ago(60 * 26),
    `Hi all,

Locking the Q3 launch to September 18. That is two weeks from Friday, so I need a go/no-go from each of you by September 10 EOD.

What I need to know:
1. Eng: is SSO ready for enterprise tenants?
2. Security: anything outstanding on the vendor review?
3. Legal: DPA status for the two EU pilots.

Please reply in this thread so we have one source of truth. I will send a consolidated status every Monday and Thursday.

— Priya`,
    { subject: launchSubject, flags: { seen: true, flagged: true, answered: false, draft: false, forwarded: false } },
  ),
  msg(
    PERSON.marco,
    ago(60 * 24),
    `Priya,

SSO is not ready. Two enterprise tenants still fail the SAML assertion because we are missing their IdP metadata — I asked for it on Aug 12 and again on Aug 19, no reply from either side.

If we get the metadata by Sept 4 I can have it in staging by Sept 8, production by Sept 11. That is a one-day buffer before your Sept 18 date, which is thin.

If the metadata does not arrive, my recommendation is to launch without SSO for those two tenants and onboard them manually.

Marco`,
    { subject: `Re: ${launchSubject}` },
  ),
  msg(
    PERSON.dana,
    ago(60 * 21),
    `Adding security's view.

Two things block my sign-off:
- SOC 2 evidence for the new transcription vendor is missing. They sent a pen-test summary but not the control matrix.
- We still have not confirmed data residency. If any EU customer audio is processed in us-east-1, that is a GDPR problem, not a documentation problem.

I need an answer on residency before I can approve. Please do not treat this as a paperwork item.

Dana`,
    { subject: `Re: ${launchSubject}` },
  ),
  msg(
    PERSON.priya,
    ago(60 * 20),
    `Dana — decision on residency: EU customer audio stays in eu-central-1 from day one. Non-EU goes to us-east-1. I have asked infra to confirm the routing table today and will paste the link here.

On SOC 2: I am escalating to the vendor's AE this afternoon and will ask for the control matrix with a Sept 9 deadline.

Priya`,
    { subject: `Re: ${launchSubject}` },
  ),
  msg(
    PERSON.tom,
    ago(60 * 18),
    `On the DPA: the template is approved on our side as of this morning. Two EU pilots need signatures; I sent both to their legal contacts yesterday.

One caveat — the signature page references the old sub-processor list. I need the final vendor list from Priya before the pilots can sign. Realistically that pushes signature to September 12.

Tom`,
    { subject: `Re: ${launchSubject}` },
  ),
  msg(
    PERSON.marco,
    ago(60 * 9),
    `Update: SSO works in staging as of 09:20 today. Both tenants' metadata arrived Friday.

Sofia is running the regression suite now. QA sign-off is the last gate on my side.

Marco`,
    { subject: `Re: ${launchSubject}` },
  ),
  msg(
    PERSON.sofia,
    ago(60 * 6),
    `QA status: 3 P1s found, 2 fixed and verified (session timeout, CSV encoding).

One still open: bulk import times out above roughly 10k rows. Root cause is a synchronous row-by-row insert. A proper fix is a batching rewrite, estimate 4–5 days including regression — which does not fit before Sept 18.

I can also ship with a hard 5k cap and a clear error message. Your call, but I would not ship it silently.

Sofia`,
    { subject: `Re: ${launchSubject}` },
  ),
  msg(
    PERSON.priya,
    ago(60 * 3),
    `Decision: we keep September 18.

- Bulk import ships capped at 5,000 rows. Sofia, please make the error message explicit and link to the docs page.
- The batching rewrite goes into the Q4 hardening epic.
- EU residency confirmed as eu-central-1 for EU customers.
- DPA signature target is Sept 12; if it slips we launch the two EU pilots on the existing MSA.

Remaining asks before Friday:
- Marco: release notes entry for the import cap, and confirm the Q4 ticket exists.
- Sofia: regression sign-off by Sept 16 EOD.
- Tom: confirmation that the MSA path is acceptable if the DPA slips.

Priya`,
    { subject: `Re: ${launchSubject}` },
  ),
  msg(
    PERSON.marco,
    ago(52),
    `Confirmed, with one gap: I can write the release note, but I need the customer-facing wording for the cap from you — "5,000 rows per import" is fine internally, less so in the changelog.

Q4 ticket exists: ENG-2841 (batching rewrite, 5 pts).

Send me two sentences and I will have the notes done by Sept 15.

Marco`,
    { subject: `Re: ${launchSubject}`, flags: { seen: false, flagged: false, answered: false, draft: false, forwarded: false } },
  ),
];

const launchHtml = `<div style="font-family:-apple-system,Segoe UI,sans-serif;font-size:14px;line-height:1.65">
<p>Decision: we keep <strong>September 18</strong>.</p>
<ul>
  <li>Bulk import ships capped at <strong>5,000 rows</strong>. Sofia, please make the error message explicit and link to the docs page.</li>
  <li>The batching rewrite goes into the Q4 hardening epic.</li>
  <li>EU residency confirmed as <code>eu-central-1</code> for EU customers.</li>
  <li>DPA signature target is Sept 12; if it slips we launch the two EU pilots on the existing MSA.</li>
</ul>
<table style="border-collapse:collapse;margin:12px 0">
  <tr><th style="text-align:left;padding:4px 10px;border:1px solid #ddd">Owner</th><th style="text-align:left;padding:4px 10px;border:1px solid #ddd">Ask</th><th style="text-align:left;padding:4px 10px;border:1px solid #ddd">By</th></tr>
  <tr><td style="padding:4px 10px;border:1px solid #ddd">Marco</td><td style="padding:4px 10px;border:1px solid #ddd">Release notes + Q4 ticket</td><td style="padding:4px 10px;border:1px solid #ddd">Sep 15</td></tr>
  <tr><td style="padding:4px 10px;border:1px solid #ddd">Sofia</td><td style="padding:4px 10px;border:1px solid #ddd">Regression sign-off</td><td style="padding:4px 10px;border:1px solid #ddd">Sep 16</td></tr>
  <tr><td style="padding:4px 10px;border:1px solid #ddd">Tom</td><td style="padding:4px 10px;border:1px solid #ddd">MSA fallback confirmation</td><td style="padding:4px 10px;border:1px solid #ddd">Sep 12</td></tr>
</table>
<p>— Priya</p></div>`;
launchMessages[7].html = launchHtml;

/* ------------------------------------------------------------ other threads */

const threads = [
  {
    id: 'demo-launch',
    accountId: 'acc_demo',
    subject: launchSubject,
    participants: [PERSON.priya, PERSON.marco, PERSON.dana, PERSON.tom, PERSON.sofia, ME],
    folderRole: 'inbox',
    labels: ['项目', 'Q3'],
    messages: launchMessages,
  },
  {
    id: 'demo-invoice',
    accountId: 'acc_demo',
    subject: 'Invoice NW-88213 is 12 days overdue',
    participants: [PERSON.billing, ME],
    folderRole: 'inbox',
    labels: [],
    messages: [
      msg(
        PERSON.billing,
        ago(60 * 30),
        `Hello,

Invoice NW-88213 (USD 4,280.00, issued Aug 1) is now 12 days past due. Our records show no payment and no dispute on file.

Please confirm the payment date, or reply with the PO number if this needs to be re-routed for approval.

Accounts Receivable
Northwind`,
        {
          subject: 'Invoice NW-88213 is 12 days overdue',
          attachments: [{ filename: 'NW-88213.pdf', mime: 'application/pdf', size: 184_320 }],
          flags: { seen: false, flagged: false, answered: false, draft: false, forwarded: false },
        },
      ),
    ],
  },
  {
    id: 'demo-deploy',
    accountId: 'acc_demo',
    subject: '[ALERT] api-gateway error rate above threshold (2.4%)',
    participants: [PERSON.alerts],
    folderRole: 'inbox',
    labels: ['告警'],
    messages: [
      msg(
        PERSON.alerts,
        ago(84),
        `api-gateway: error rate 2.4% over 5 minutes (threshold 1.0%).

Top route: POST /v1/import (503, 1,208 errors)
First seen: 20:14 UTC
Dashboard: https://grafana.acme.io/d/api-gateway

This alert repeats every 30 minutes while the condition holds.`,
        {
          subject: '[ALERT] api-gateway error rate above threshold (2.4%)',
          flags: { seen: false, flagged: false, answered: false, draft: false, forwarded: false },
        },
      ),
    ],
  },
  {
    id: 'demo-hiring',
    accountId: 'acc_demo',
    subject: 'Offer approval — Staff Engineer (backend)',
    participants: [PERSON.talent, ME],
    folderRole: 'inbox',
    labels: ['招聘'],
    messages: [
      msg(
        PERSON.talent,
        ago(60 * 5),
        `Hi Ke,

Candidate is through the final loop with a hire recommendation from all four interviewers. Proposed offer: 180k base + 0.15% equity, start date flexible.

I need your approval by Thursday so we can move before their competing offer expires on the 20th.

Scorecard and comp band are in the sheet.

Mira`,
        {
          subject: 'Offer approval — Staff Engineer (backend)',
          attachments: [
            { filename: 'scorecard.pdf', mime: 'application/pdf', size: 96_400 },
            { filename: 'comp-band.xlsx', mime: 'application/vnd.ms-excel', size: 24_100 },
          ],
        },
      ),
    ],
  },
  {
    id: 'demo-security',
    accountId: 'acc_demo',
    subject: '新设备登录提醒 / New sign-in from Chrome on Windows',
    participants: [{ name: 'Google', email: 'no-reply@accounts.google.com' }],
    folderRole: 'inbox',
    labels: [],
    messages: [
      msg(
        { name: 'Google', email: 'no-reply@accounts.google.com' },
        ago(60 * 12),
        `我们检测到您的账号在新设备上登录。

设备：Chrome on Windows
位置：Shanghai, China
时间：今天 09:12 (GMT+8)

如果这是您本人操作，无需采取任何措施。如果不是，请立即更改密码并检查账号活动。`,
        { subject: '新设备登录提醒 / New sign-in from Chrome on Windows' },
      ),
    ],
  },
  {
    id: 'demo-digest',
    accountId: 'acc_demo',
    subject: 'The quiet shift in developer tooling',
    participants: [PERSON.digest],
    folderRole: 'inbox',
    labels: [],
    messages: [
      msg(
        PERSON.digest,
        ago(60 * 40),
        `This week: three acquisitions nobody covered, a benchmark that changes the agent-cost conversation, and why "context engineering" replaced prompt engineering in every job post.

Read time: 6 minutes.

— TLDR Product`,
        { subject: 'The quiet shift in developer tooling' },
      ),
    ],
  },
  {
    id: 'demo-sent',
    accountId: 'acc_demo',
    subject: 'Re: Weekly sync — agenda',
    participants: [ME, PERSON.marco],
    folderRole: 'sent',
    labels: [],
    messages: [
      msg(
        ME,
        ago(60 * 7),
        `Agenda for Thursday:

1. Import cap wording (10 min)
2. Q4 hardening epic scope (15 min)
3. On-call handover (5 min)

I will keep it to 30 minutes.

Ke`,
        {
          subject: 'Re: Weekly sync — agenda',
          from: ME,
          to: [PERSON.marco],
          flags: { seen: true, flagged: false, answered: true, draft: false, forwarded: false },
          folderRole: 'sent',
          mailbox: 'Sent',
        },
      ),
    ],
  },
];

/* --------------------------------------------------------- derived helpers */

const threadSummary = (t) => {
  const last = t.messages[t.messages.length - 1];
  const unreadCount = t.messages.filter((m) => !m.flags.seen).length;
  return {
    id: t.id,
    accountId: t.accountId,
    subject: t.subject,
    snippet: (last.text || '').replace(/\s+/g, ' ').slice(0, 180),
    participants: t.participants.slice(0, 4),
    participantCount: t.participants.length,
    lastDate: last.date,
    firstDate: t.messages[0].date,
    messageCount: t.messages.length,
    lastMessageId: last.id,
    // Every child's id: a thread action (归档 / 删除 / 移动到…) re-files the
    // whole conversation, exactly like the Rust summary does.
    messageIds: t.messages.map((m) => m.id),
    unread: unreadCount > 0,
    unreadCount,
    unreadMessageIds: t.messages.filter((m) => !m.flags.seen).map((m) => m.id),
    starred: t.messages.some((m) => m.flags.flagged),
    hasAttachments: t.messages.some((m) => m.attachments.length),
    labels: t.labels,
    folderRole: t.folderRole,
    isLastFromMe: last.from.email === ME.email,
    priority: threadPriority(t),
  };
};

/** Highest child priority, `1` when a message predates the field — the same
 *  "loudest child" rule the Rust `Thread::priority()` uses. */
const threadPriority = (t) =>
  t.messages.reduce((max, m) => Math.max(max, m.priority ?? 1), 0);

/** Roles the「重要」view ignores: mail the user already filed away. */
const IGNORED_ROLES = new Set(['spam', 'junk', 'trash', 'drafts', 'draft', 'sent', 'outbox']);

/** 重要 = starred OR auto-promoted, counted per message so a starred message in
 *  the trash cannot drag its thread in. Mirrors `counts_as_important`. */
const threadIsImportant = (t) =>
  t.messages.some(
    (m) =>
      !IGNORED_ROLES.has(m.folderRole || 'inbox') && (m.flags.flagged || (m.priority ?? 1) >= 2),
  );

const threadDetail = (t) => ({
  id: t.id,
  accountId: t.accountId,
  subject: t.subject,
  participants: t.participants,
  messages: t.messages.map((m) => ({ ...m, snippet: m.text.slice(0, 160) })),
  labels: t.labels,
  folderRole: t.folderRole,
  unread: t.messages.some((m) => !m.flags.seen),
  starred: t.messages.some((m) => m.flags.flagged),
});

/* --------------------------------------------------------------- AI answers */

const SUMMARY = {
  tldr:
    '发布日期定在 9 月 18 日不变；批量导入以 5000 行为上限发布，SSO 已在预发环境跑通，等 QA 签字。剩余风险是 DPA 签署可能拖到 9 月 12 日，届时两个 EU 试点改用现有 MSA。',
  language: 'en',
  conclusions: [
    '发布日保持 9 月 18 日，不再延期。',
    '批量导入以 5000 行硬上限发布，错误提示必须明确并链接到文档页；批处理重写放进 Q4 hardening（ENG-2841）。',
    'EU 客户音频自上线起固定在 eu-central-1 处理，非 EU 走 us-east-1。',
    'SSO 两个企业租户的 IdP 元数据已到，预发环境 09:20 验证通过。',
  ],
  openQuestions: [
    '发布说明里对「5000 行上限」的对外措辞还没定 —— Marco 需要 Priya 给两句客户可读的表述。',
    '若 DPA 在 9 月 12 日前签不下来，改用现有 MSA 是否被法务正式确认（Tom 未回复）。',
    '供应商 SOC 2 控制矩阵仍未提供，Dana 的安全签核处于待定状态。',
  ],
  deadlines: [
    { what: 'DPA 签署完成（两个 EU 试点）', due: '2026-09-12', owner: 'Tom Berger', confidence: 'medium' },
    { what: '发布说明与 Q4 工单（ENG-2841）确认', due: '2026-09-15', owner: 'Marco Silva', confidence: 'high' },
    { what: '回归测试签字', due: '2026-09-16', owner: 'Sofia Ruiz', confidence: 'high' },
    { what: '供应商 SOC 2 控制矩阵', due: '2026-09-09', owner: 'Priya Raman', confidence: 'low' },
  ],
  nextActionForUser: '给 Marco 两句客户可读的导入上限说明，今天发出。',
  sentiment: 'tense',
  topics: ['发布就绪', 'SSO', '合规', 'QA'],
  messageCount: 9,
  generatedAt: new Date(NOW - 30_000).toISOString(),
};

const TASKS = {
  tasks: [
    {
      id: 't0',
      title: '写给客户的导入上限说明（两句）',
      detail: 'Marco 需要可对外发布的措辞，内部表述「5000 rows per import」不适合放进 changelog。',
      due: '2026-09-15',
      owner: 'me',
      priority: 'high',
      source: '#9',
      done: false,
    },
    {
      id: 't1',
      title: '确认 MSA 兜底方案可接受',
      detail: '若 DPA 9 月 12 日前未签，两个 EU 试点改用现有 MSA 发布，需要 Tom 正式确认。',
      due: '2026-09-12',
      owner: 'Tom Berger',
      priority: 'high',
      source: '#8',
      done: false,
    },
    {
      id: 't2',
      title: '催供应商 SOC 2 控制矩阵',
      detail: 'Dana 的安全签核依赖该文件，Priya 已升级给供应商 AE，承诺 9 月 9 日给到。',
      due: '2026-09-09',
      owner: 'Priya Raman',
      priority: 'normal',
      source: '#4',
      done: false,
    },
    {
      id: 't3',
      title: '完成回归测试签字',
      detail: 'Sofia 负责；除批量导入上限外，P1 已全部修复并验证。',
      due: '2026-09-16',
      owner: 'Sofia Ruiz',
      priority: 'normal',
      source: '#7',
      done: false,
    },
    {
      id: 't4',
      title: '确认 Q4 工单 ENG-2841 已建',
      detail: '批处理重写，5 点，进入 Q4 hardening epic。',
      due: null,
      owner: 'Marco Silva',
      priority: 'low',
      source: '#9',
      done: false,
    },
  ],
  generatedAt: new Date(NOW - 20_000).toISOString(),
};

const DRAFT = {
  subject: `Re: ${launchSubject}`,
  body: `Marco,

Here is the customer-facing wording for the import cap:

"Bulk import supports up to 5,000 rows per file in this release. Larger files will be rejected with a clear message; batched imports are planned for the Q4 hardening release."

Use that verbatim in the changelog, and link the docs page from the error message.

On the Q4 ticket — ENG-2841 looks right, thanks for creating it.

Ke`,
  notes: 'DPA 的兜底结论还没写进去，等 Tom 确认后再补一句。',
  tone: 'professional',
  generatedAt: new Date(NOW - 12_000).toISOString(),
};

const TRANSLATION = {
  'demo-launch':
    '决定：发布时间保持 9 月 18 日。\n\n- 批量导入以 5,000 行为上限发布。Sofia，请把错误提示写清楚，并链接到文档页。\n- 批处理重写放进 Q4 hardening epic。\n- EU 客户的数据驻留确认为 eu-central-1。\n- DPA 签署目标 9 月 12 日；如果延期，两个 EU 试点按现有 MSA 发布。\n\n周五前的剩余事项：\n- Marco：导入上限的发布说明条目，并确认 Q4 工单已建。\n- Sofia：9 月 16 日下班前给出回归签字。\n- Tom：确认 DPA 延期时走 MSA 是否可接受。\n\nPriya',
};

/* ------------------------------------------------------------------- state */

// A second account owns the last two inbox threads (and their message ids),
// so the sidebar tree and the account switch can be exercised in demo mode.
const SECOND_ACCOUNT_IDS = new Set(threads.slice(-2).map((t) => t.id));
const demoThreads = threads.map((t, index) => {
  const second = SECOND_ACCOUNT_IDS.has(t.id);
  // Deterministic levels so the 重点 badge and the focus bar have something to
  // filter here: every fifth conversation is 重点, every fifth is 低优.
  const level = index % 5 === 0 ? 2 : index % 5 === 3 ? 0 : 1;
  return {
    ...t,
    accountId: second ? 'acc_demo2' : t.accountId,
    messages: t.messages.map((m, i) => ({
      ...m,
      priority: m.priority ?? level,
      // One starred conversation that is *not* 重点, so the「重要」view visibly
      // proves the union instead of looking like a copy of the focus band.
      flags:
        index % 5 === 2 && i === t.messages.length - 1
          ? { ...m.flags, flagged: true }
          : m.flags,
      subject: t.subject,
      id: second ? `acc_demo2::INBOX::${t.id.slice(-6)}::${i}` : m.id,
      accountId: second ? 'acc_demo2' : m.accountId,
      to: second ? [{ name: ACCOUNT2.displayName, email: ACCOUNT2.email }] : m.to,
    })),
  };
});
const settings = {
  appearance: { theme: 'system', density: 'comfortable', readingPane: 'right', accent: '#0b57d0', fontScale: 1 },
  ai: {
    activeProvider: 'openai',
    temperature: 0.3,
    providers: {
      openai: { baseUrl: 'https://api.openai.com/v1', model: 'gpt-4o-mini', keyConfigured: false, keyHint: null },
      anthropic: { baseUrl: 'https://api.anthropic.com', model: 'claude-3-5-sonnet-latest', keyConfigured: false, keyHint: null },
      gemini: { baseUrl: 'https://generativelanguage.googleapis.com/v1beta', model: 'gemini-2.0-flash', keyConfigured: false, keyHint: null },
      ollama: { baseUrl: 'http://127.0.0.1:11434', model: 'llama3.1', keyConfigured: false, keyHint: null },
      compatible: { baseUrl: 'https://api.deepseek.com/v1', model: 'deepseek-chat', keyConfigured: false, keyHint: null },
    },
    features: {
      autoSummary: true,
      extractTasks: true,
      drafting: true,
      semanticSearch: true,
      redactPii: false,
      maxThreadMessages: 40,
      autoSyncMinutes: 5,
    },
  },
  translation: {
    provider: 'edge-free',
    targetLang: 'zh-CN',
    autoTranslate: false,
    keys: { google: { configured: false, hint: null }, microsoft: { configured: false, hint: null }, microsoftRegion: '', deepl: { configured: false, hint: null }, libretranslateUrl: 'http://localhost:5000' },
  },
  voice: { language: 'zh-CN', rate: 1, pitch: 1, autoSpeak: false, dictationLanguage: 'zh-CN' },
  sync: { initialLimit: 120, markReadOnOpen: true, fetchHtml: true, newMailSound: true },
  compose: { signature: '', formatBar: true },
  // Same shape as the Rust `public_view` network block (mode/protocol/host/
  // port/username/password). Demo mode never dials a proxy but the settings
  // form must round-trip the block without errors.
  network: { mode: 'system', protocol: 'http', host: '', port: 0, username: '', password: '' },
  // Same shape as the Rust `public_view`: the client id is returned verbatim so
  // the settings form can show it, the secret is only reported as configured.
  oauth: {
    googleClientId: '',
    microsoftClientId: '',
    googleClientSecret: { configured: false, hint: null },
    microsoftClientSecret: { configured: false, hint: null },
    strictStateValidation: false,
  },
};

const AI_PROVIDERS = [
  { id: 'openai', label: 'OpenAI', needsKey: true, defaultBaseUrl: 'https://api.openai.com/v1', suggestedModels: ['gpt-4o-mini', 'gpt-4o'], note: '官方 API。邮件正文会发送到 OpenAI。' },
  { id: 'anthropic', label: 'Anthropic Claude', needsKey: true, defaultBaseUrl: 'https://api.anthropic.com', suggestedModels: ['claude-3-5-sonnet-latest'], note: '长上下文，适合几十封往来的线程。' },
  { id: 'gemini', label: 'Google Gemini', needsKey: true, defaultBaseUrl: 'https://generativelanguage.googleapis.com/v1beta', suggestedModels: ['gemini-2.0-flash'], note: 'Flash 系列便宜量大。' },
  { id: 'ollama', label: 'Ollama（本地）', needsKey: false, defaultBaseUrl: 'http://127.0.0.1:11434', suggestedModels: ['llama3.1', 'qwen2.5'], note: '完全本地，邮件不出机器。' },
  { id: 'compatible', label: 'OpenAI 兼容端点', needsKey: true, defaultBaseUrl: 'https://api.deepseek.com/v1', suggestedModels: ['deepseek-chat'], note: 'DeepSeek / 通义 / vLLM / LM Studio 等。' },
];

const TRANSLATORS = [
  { id: 'edge-free', label: 'Microsoft Edge 翻译（在线免费）', needsKey: '', note: '调用 Edge 在线翻译服务，无需 API Key 或下载本地模型。' },
  { id: 'google-free', label: 'Google 翻译（免密钥）', needsKey: '', note: '无需 API Key，高频可能限流。' },
  { id: 'google', label: 'Google Cloud Translation v2', needsKey: 'google', note: '官方接口，按字符计费。' },
  { id: 'microsoft', label: 'Microsoft Translator (Azure)', needsKey: 'microsoft', note: '需要 Key 与区域。' },
  { id: 'deepl', label: 'DeepL', needsKey: 'deepl', note: '欧洲语系质量最好。' },
  { id: 'libretranslate', label: 'LibreTranslate（自建）', needsKey: '', note: '完全离线。' },
  { id: 'llm', label: '当前 AI 模型', needsKey: '', note: '复用你配置的模型。' },
];

const findThread = (id) => demoThreads.find((t) => t.id === id) || demoThreads[0];

/* ------------------------------------------------------------------ routes */

/** Local parts that mark machine mail — mirrors `MACHINE_LOCALS` in
 *  `src-tauri/src/contacts.rs`. */
const DEMO_MACHINE_LOCALS = [
  'noreply', 'no-reply', 'no_reply', 'donotreply', 'do-not-reply',
  'notification', 'notifications', 'notify', 'bounce', 'bounces',
  'mailer-daemon', 'postmaster', 'automated', 'auto-reply', 'autoreply',
  'calendar-notification', 'deploy', 'webhook', 'alerts', 'digest', 'newsletter',
];

const isDemoMachineAddress = (email) => {
  const local = String(email || '').split('@')[0].toLowerCase();
  return DEMO_MACHINE_LOCALS.some((m) => local.startsWith(m));
};

/** Demo address book, seeded from the demo threads so the reader shows real
 *  badges instead of every sender being a stranger. */
const demoContacts = [];
let demoSeedIndex = 0;
for (const thread of demoThreads) {
  for (const mail of thread.messages) {
    const email = String(mail.from?.email || '').toLowerCase();
    if (!email || demoContacts.some((c) => c.email === email)) continue;
    demoSeedIndex += 1;
    // Nobody saves deployment bots to their address book, and every fifth
    // human is deliberately left out: they are only correspondents, which is
    // what makes the compose dropdown show "来信" next to real contacts.
    if (isDemoMachineAddress(email)) continue;
    if (demoSeedIndex % 5 === 0) continue;
    const vip = demoContacts.length % 4 === 0;
    demoContacts.push({
      id: String(demoContacts.length + 1),
      email,
      displayName: mail.from?.name || '',
      group: vip ? '重要VIP' : '默认',
      note: '',
      isVip: vip,
      interactionCount: 3 + (demoContacts.length % 5),
      updatedAt: Date.now() - demoContacts.length * 86400000,
    });
  }
}

/** Same three sources and the same ranking as `contacts::suggest` in Rust. */
function demoSuggest(raw, limit) {
  const parts = String(raw || '').split(/[,;，；]/);
  const needle = (parts[parts.length - 1] || '').trim().toLowerCase();
  if (!needle) return [];
  const table = new Map();
  const add = (email, name, group, source, band, weight, vip) => {
    const key = String(email || '').trim().toLowerCase();
    if (!key.includes('@')) return;
    const label = String(name || '').trim();
    if (!key.includes(needle) && !label.toLowerCase().includes(needle)) return;
    const row = table.get(key);
    if (!row) {
      table.set(key, { email: key, displayName: label, group, source, band, weight, vip });
      return;
    }
    if (band < row.band) Object.assign(row, { band, source, weight, vip, group });
    else if (band === row.band) {
      row.weight += weight;
      row.vip = row.vip || vip;
      if (!row.group) row.group = group;
    }
    if (!row.displayName && label) row.displayName = label;
  };

  for (const c of demoContacts) {
    add(c.email, c.displayName, c.group, 'contact', 0, c.interactionCount, c.isVip);
  }
  for (const thread of demoThreads) {
    for (const mail of thread.messages) {
      if (mail.folderRole === 'sent') {
        for (const person of [...(mail.to || []), ...(mail.cc || [])]) {
          add(person.email, person.name, '', 'sent', 1, 1, false);
        }
        continue;
      }
      const email = String(mail.from?.email || '').toLowerCase();
      const local = email.split('@')[0] || '';
      const machine = isDemoMachineAddress(email);
      if (machine && !(needle.length > 1 && local.startsWith(needle))) continue;
      add(email, mail.from?.name, '', 'received', 2, 1, false);
    }
  }

  return [...table.values()]
    .sort((a, b) => a.band - b.band || Number(b.vip) - Number(a.vip) || b.weight - a.weight || a.email.localeCompare(b.email))
    .slice(0, Math.min(Math.max(limit, 1), 50))
    .map(({ email, displayName, source, group }) => ({ email, displayName, source, group }));
}

export const DEMO = {
  isDemo: true,

  routes() {
    return {
      bootstrap: () => ({
        version: '0.1.0-demo',
        accounts: [ACCOUNT, ACCOUNT2],
        settings,
        providers: [
          { id: 'gmail', name: 'Gmail / Google Workspace', auth: 'oauth2', oauth: 'google', color: '#ea4335', capabilities: ['oauth2', 'imap', 'smtp', 'pop3'], hint: '需要 Google Cloud 的 OAuth 客户端。', imap: { host: 'imap.gmail.com', port: 993 }, smtp: { host: 'smtp.gmail.com', port: 465 } },
          { id: 'microsoft', name: 'Outlook / Microsoft 365', auth: 'oauth2', oauth: 'microsoft', color: '#0f6cbd', capabilities: ['oauth2', 'imap', 'smtp', 'ews'], hint: '需 Azure AD 应用。', imap: { host: 'outlook.office365.com', port: 993 }, smtp: { host: 'smtp.office365.com', port: 587 } },
          { id: 'qq', name: 'QQ 邮箱', auth: 'password', color: '#12b7f5', capabilities: ['imap', 'smtp', 'pop3'], hint: '使用授权码。', imap: { host: 'imap.qq.com', port: 993 }, smtp: { host: 'smtp.qq.com', port: 465 } },
          { id: '163', name: '网易 163 邮箱', auth: 'password', color: '#d92b2b', capabilities: ['imap', 'smtp', 'pop3'], hint: '授权码 + ID 命令。', imap: { host: 'imap.163.com', port: 993 }, smtp: { host: 'smtp.163.com', port: 465 } },
          { id: 'exchange', name: 'Exchange Server (EWS)', auth: 'password', color: '#0f6cbd', capabilities: ['ews'], hint: 'SOAP + Basic 认证。', imap: { host: '', port: 0 }, smtp: { host: '', port: 0 } },
          { id: 'custom', name: '自定义 IMAP / POP3 / SMTP', auth: 'password', color: '#5f6368', capabilities: ['imap', 'smtp', 'pop3', 'ews'], hint: '手动填写服务器。', imap: { host: '', port: 993 }, smtp: { host: '', port: 465 } },
        ],
        aiProviders: AI_PROVIDERS,
        translators: TRANSLATORS,
        oauth: {
          redirectUri: 'Google: http://localhost:<随机空闲端口>/callback ｜ Microsoft: http://localhost:<随机空闲端口>',
          providers: {
            google: { configured: true, builtin: true, source: 'builtin', envVar: 'GOOGLE_CLIENT_ID' },
            microsoft: { configured: true, builtin: true, source: 'builtin', envVar: 'MICROSOFT_CLIENT_ID' },
          },
        },
        capabilities: { imap: true, pop3: true, smtp: true, ews: true, mapi: false, oauthGoogle: true, oauthMicrosoft: true, ai: true, translation: true, voice: true, mapiNote: '本机 Outlook 收发功能仅在 Windows 桌面应用中可用。' },
        redirectUri: 'Google: http://localhost:<随机空闲端口>/callback ｜ Microsoft: http://localhost:<随机空闲端口>',
        demo: true,
      }),

      'mail/threads': ({ query }) => {
        let list = demoThreads.slice();
        if (query?.accountId) list = list.filter((t) => t.accountId === query.accountId);
        // `folder` may be empty for the virtual views (未读 / 重要): `??` keeps
        // that empty string meaningful instead of falling back to inbox.
        const folder = query?.folder ?? 'inbox';
        if (folder === 'starred') list = list.filter(threadIsImportant);
        else if (folder && folder !== 'all') list = list.filter((t) => t.folderRole === folder);
        if (query?.starred === 'true') list = list.filter(threadIsImportant);
        if (query?.unread === 'true') {
          // Same rule as the Rust `counts_as_unread`: junk / trash / drafts /
          // sent never contribute, so 未读 does not list mail the user filed
          // away.
          list = list.filter((t) =>
            t.messages.some(
              (m) => !IGNORED_ROLES.has(m.folderRole || 'inbox') && !m.flags.seen,
            ),
          );
        }
        // 0 低优 / 2 重点; absent means "全部". Thread level is the loudest child,
        // so a conversation with one important reply lands in 重点.
        if (query?.priority !== undefined && query.priority !== '') {
          const band = Number(query.priority);
          list = list.filter((t) => threadPriority(t) === band);
        }
        const q = (query?.q || '').trim().toLowerCase();
        let mode = 'folder';
        if (q) {
          const free = q.replace(/\b(from|subject|has|is|after|before|label|in|larger):(\S+|"[^"]+")/g, '').trim();
          const tokens = free ? free.split(/\s+/).filter(Boolean) : [];
          const fromMatch = q.match(/from:(\S+)/);
          list = list.filter((t) =>
            t.messages.some((m) => {
              const blob = `${t.subject} ${m.text} ${m.from.name} ${m.from.email}`.toLowerCase();
              const okTokens = tokens.every((tok) => blob.includes(tok));
              const okFrom = !fromMatch || blob.includes(fromMatch[1]);
              const okUnread = !q.includes('is:unread') || !m.flags.seen;
              const okAttach = !q.includes('has:attachment') || m.attachments.length > 0;
              return okTokens && okFrom && okUnread && okAttach;
            }),
          );
          mode = 'local';
        }
        const summaries = list.map(threadSummary).sort((a, b) => b.lastDate.localeCompare(a.lastDate));
        return {
          threads: summaries,
          total: summaries.length,
          // Same rule as the Rust `counts_as_unread`: junk/trash/drafts/sent
          // never contribute, everything else (inbox, archive, labels) does.
          unread: demoThreads.filter(
            (t) =>
              !/^(spam|junk|trash|drafts?|sent|outbox)$/i.test(t.folderRole || '') &&
              (!query?.accountId || t.accountId === query.accountId) &&
              t.messages.some((m) => !m.flags.seen),
          ).length,
          mode,
          answer: '',
          elapsedMs: 34,
        };
      },

      'mail/thread': ({ query }) => ({ ...threadDetail(findThread(query?.id)), ai: { autoSummary: true } }),

      // The demo backend has every message in memory: paging older mail is a
      // no-op, but the route must exist so the scroll handler does not throw.
      'mail/backfill': () => ({ fetched: 0, hasMore: false }),

      'mail/flags': ({ body }) => {
        const ids = new Set(body.ids?.length ? body.ids : [body.id]);
        let last = null;
        for (const t of demoThreads) {
          for (const m of t.messages) {
            if (!ids.has(m.id)) continue;
            if (body.seen !== undefined) m.flags.seen = body.seen;
            if (body.flagged !== undefined) m.flags.flagged = body.flagged;
            last = { ...m };
          }
        }
        if (!last) throw new Error('找不到该邮件');
        return last;
      },

      'mail/move': ({ body }) => {
        const role = body.folder;
        // The real backend takes a batch (`ids`); accept the single `id` form
        // too so an older caller still works.
        const ids = new Set(body.ids?.length ? body.ids : body.id ? [body.id] : []);
        if (!ids.size) return { ok: true, updated: 0 };
        let updated = 0;
        // Re-file in place, the way the local store does: the list filter in
        // `mail/threads` is what makes the rows leave the view they were in, so
        // 归档 / 垃圾邮件 / a custom folder all still hold the mail afterwards.
        for (const t of demoThreads) {
          const moving = t.messages.filter((m) => ids.has(m.id));
          if (!moving.length) continue;
          for (const m of moving) m.folderRole = role;
          t.folderRole = role;
          updated += moving.length;
        }
        return { ok: true, updated, folder: role, movedTo: role };
      },

      'mail/delete': ({ body }) => {
        const ids = new Set(body.ids?.length ? body.ids : body.id ? [body.id] : []);
        for (const t of [...demoThreads]) {
          t.messages = t.messages.filter((m) => !ids.has(m.id));
          if (!t.messages.length) {
            const at = demoThreads.indexOf(t);
            if (at >= 0) demoThreads.splice(at, 1);
          }
        }
        return { ok: true, purged: ids.size, permanent: Boolean(body.permanent) };
      },

      // Manual priority feedback. Mirrors the backend: the verdict sticks for
      // the month's worth of demo mail and 标为垃圾 removes it from the list.
      'mail/priority': ({ body }) => {
        let hit = null;
        for (const t of demoThreads) {
          const m = t.messages.find((msg) => msg.id === body.id);
          if (!m) continue;
          m.priority = body.priority;
          m.prioritySource = 'manual';
          hit = t;
          if (body.priority === 0) {
            t.messages.splice(t.messages.indexOf(m), 1);
            if (!t.messages.length) demoThreads.splice(demoThreads.indexOf(t), 1);
          }
          break;
        }
        if (!hit) throw new Error('找不到该邮件');
        return { ok: true, priority: body.priority, prioritySource: 'manual', movedTo: body.priority === 0 ? 'spam' : '' };
      },

      // ---------------------------------------------------------- contacts
      contacts: ({ method, body, query }) => {
        if (method === 'POST') {
          const email = String(body?.email || '').trim().toLowerCase();
          if (!email.includes('@')) throw new Error('请填写有效的邮箱地址');
          const existing = demoContacts.find((c) => c.email === email);
          const group = body?.group || '默认';
          if (existing) {
            Object.assign(existing, {
              displayName: body?.displayName || existing.displayName,
              group,
              note: body?.note ?? existing.note,
              isVip: Boolean(body?.isVip),
              updatedAt: Date.now(),
            });
            return { ok: true, contact: existing };
          }
          const row = {
            id: String(demoContacts.length + 1),
            email,
            displayName: body?.displayName || '',
            group,
            note: body?.note || '',
            isVip: Boolean(body?.isVip),
            interactionCount: 0,
            updatedAt: Date.now(),
          };
          demoContacts.push(row);
          return { ok: true, contact: row };
        }
        const needle = String(query?.query || '').trim().toLowerCase();
        const group = query?.group || '全部';
        const rows = demoContacts.filter(
          (c) =>
            (group === '全部' || c.group === group) &&
            (!needle || c.email.includes(needle) || c.displayName.toLowerCase().includes(needle) || c.note.toLowerCase().includes(needle)),
        );
        const counts = { 全部: demoContacts.length };
        for (const c of demoContacts) counts[c.group] = (counts[c.group] || 0) + 1;
        return {
          contacts: [...rows].sort((a, b) => Number(b.isVip) - Number(a.isVip) || b.interactionCount - a.interactionCount),
          total: rows.length,
          counts,
          groups: ['重要VIP', '家人', '工作', '默认'],
        };
      },
      'contacts/lookup': ({ query }) => ({
        contact: demoContacts.find((c) => c.email === String(query?.email || '').toLowerCase()) || null,
      }),
      'contacts/suggest': ({ query }) => ({
        suggestions: demoSuggest(query?.query, Number(query?.limit) || 8),
      }),
      'contacts/export': () => ({
        filename: 'MailMuse-contacts-demo.vcf',
        count: demoContacts.length,
        content: demoContacts
          .map((c) => `BEGIN:VCARD\r\nVERSION:3.0\r\nFN:${c.displayName || c.email}\r\nEMAIL;TYPE=INTERNET:${c.email}\r\nCATEGORIES:${c.group}\r\nEND:VCARD\r\n`)
          .join(''),
      }),
      'contacts/import': () => ({ ok: true, created: 1, updated: 0, skipped: 0 }),
      'contacts/:id': ({ method }) => (method === 'DELETE' ? { ok: true, removed: true } : { ok: true }),

      'mail/send': () => ({ ok: true, server: '250 2.0.0 Ok: queued as DEMO' }),

      'ai/summary': ({ body }) => ({ ...SUMMARY, messageCount: findThread(body.threadId).messages.length }),
      'ai/tasks': () => TASKS,
      'ai/draft': ({ body }) => ({ ...DRAFT, tone: body?.tone || 'professional' }),
      'ai/search': ({ body }) => {
        const q = (body?.query || '').toLowerCase();
        const hits = demoThreads.filter((t) => {
          const blob = `${t.subject} ${t.messages.map((m) => m.text).join(' ')}`.toLowerCase();
          if (/发票|invoice|付款|overdue/.test(q)) return /invoice|overdue/i.test(blob);
          if (/发布|launch|q3|延期/.test(q)) return t.id === 'demo-launch';
          if (/招聘|offer|候选人/.test(q)) return t.id === 'demo-hiring';
          return blob.includes(q);
        });
        return {
          threads: hits.map(threadSummary),
          answer: hits.length
            ? `找到 ${hits.length} 个相关会话，最相关的是「${hits[0].subject}」。`
            : '没有找到匹配的邮件，试试换一种说法（例如「上个月那张没付的发票」）。',
          explanation: '按主题、发件人与正文语义匹配',
          localMatches: hits.length,
        };
      },
      'ai/compose': ({ body }) => ({
        subject: body?.subject || '',
        body: `${body?.body || ''}\n\n（演示模式：润色结果由本地模拟生成，启动后端后由你配置的模型处理。）`,
      }),
      'ai/test': () => ({ ok: true, provider: 'demo', model: 'demo-model', latencyMs: 42, reply: 'pong' }),
      'ai/models': ({ query }) => ({
        provider: query?.provider || 'openai',
        models: AI_PROVIDERS.find((p) => p.id === (query?.provider || 'openai'))?.suggestedModels || [],
      }),

      translate: ({ body }) => {
        if (Array.isArray(body?.texts)) {
          return {
            texts: body.texts.map((text) => `〔演示译文〕${text}`),
            providerLabel: 'Microsoft Edge 翻译（演示）',
            demo: true,
          };
        }
        const id = body?.threadId || 'demo-launch';
        const text = TRANSLATION[id] || '演示模式：启动 Rust 后端并配置翻译服务后，这里会显示真实译文。';
        return { text, provider: 'edge-free', providerLabel: 'Microsoft Edge 翻译（演示）', target: body?.target || 'zh-CN', detected: 'en', skipped: false, demo: true };
      },

      settings: ({ method, body }) => {
        if (method === 'PUT' && body) {
          Object.assign(settings.appearance, body.appearance || {});
          if (body.ai) {
            settings.ai.activeProvider = body.ai.activeProvider || settings.ai.activeProvider;
            if (body.ai.features) Object.assign(settings.ai.features, body.ai.features);
            for (const [name, cfg] of Object.entries(body.ai.providers || {})) {
              if (!settings.ai.providers[name]) settings.ai.providers[name] = {};
              Object.assign(settings.ai.providers[name], { baseUrl: cfg.baseUrl, model: cfg.model });
              if (cfg.apiKey) {
                settings.ai.providers[name].keyConfigured = true;
                settings.ai.providers[name].keyHint = `${cfg.apiKey.slice(0, 4)}…${cfg.apiKey.slice(-4)}`;
              }
            }
          }
          if (body.translation) {
            settings.translation.provider = body.translation.provider || settings.translation.provider;
            settings.translation.targetLang = body.translation.targetLang || settings.translation.targetLang;
            settings.translation.autoTranslate = !!body.translation.autoTranslate;
            for (const key of ['google', 'microsoft', 'deepl']) {
              if (body.translation.keys?.[key]) {
                settings.translation.keys[key] = { configured: true, hint: '••••' };
              }
            }
            if (body.translation.keys?.microsoftRegion) settings.translation.keys.microsoftRegion = body.translation.keys.microsoftRegion;
            if (body.translation.keys?.libretranslateUrl) settings.translation.keys.libretranslateUrl = body.translation.keys.libretranslateUrl;
          }
          if (body.voice) Object.assign(settings.voice, body.voice);
          if (body.sync) Object.assign(settings.sync, body.sync);
          if (body.compose) Object.assign(settings.compose, body.compose);
          if (body.oauth) {
            settings.oauth = {
              ...settings.oauth,
              googleClientId: body.oauth.googleClientId || '',
              microsoftClientId: body.oauth.microsoftClientId || '',
              googleClientSecret: body.oauth.googleClientSecret
                ? { configured: true, hint: '••••' }
                : settings.oauth.googleClientSecret,
              microsoftClientSecret: body.oauth.microsoftClientSecret
                ? { configured: true, hint: '••••' }
                : settings.oauth.microsoftClientSecret,
              strictStateValidation: body.oauth.strictStateValidation === true,
            };
          }
          if (body.network) settings.network = { ...settings.network, ...body.network };
          return settings;
        }
        return settings;
      },

      'accounts': ({ method, body }) =>
        method === 'POST'
          ? { ...ACCOUNT, id: `acc_${Date.now()}`, email: body?.email || ACCOUNT.email, providerId: body?.providerId || 'custom', status: 'ok' }
          : [{ ...ACCOUNT }],

      // Shaped like `mail::autodiscover::discover`: two receipt protocols plus
      // SMTP, so the protocol tabs and the auto-fill can be exercised without a
      // network round-trip.
      discover: ({ query }) => {
        const email = query?.email || 'you@example.com';
        const domain = String(email).split('@')[1] || 'example.com';
        return {
          email,
          domain,
          source: 'autoconfig',
          protocols: ['imap', 'pop3'],
          imap: { protocol: 'imap', host: `imap.${domain}`, port: 993, socket: 'ssl', secure: true, starttls: false, plain: false, username: email, source: 'autoconfig' },
          pop3: { protocol: 'pop3', host: `pop.${domain}`, port: 995, socket: 'ssl', secure: true, starttls: false, plain: false, username: email, source: 'srv' },
          smtp: { protocol: 'smtp', host: `smtp.${domain}`, port: 587, socket: 'starttls', secure: false, starttls: true, plain: false, username: email, source: 'autoconfig' },
          ews: null,
          username: email,
          levels: [
            { level: 1, title: 'Mozilla Autoconfig / ISPDB', ok: true, detail: `https://autoconfig.${domain}/mail/config-v1.1.xml（演示数据）` },
            { level: 2, title: 'DNS SRV（_imaps / _pop3s / _submissions / _autodiscover）', ok: true, detail: `_pop3s._tcp.${domain} → 995（演示数据）` },
            { level: 3, title: 'Exchange Autodiscover（EWS）', ok: false, detail: '演示模式不做真实网络探测' },
            { level: 4, title: '常见主机名 + 端口 Banner 探测', ok: false, detail: '前几级已找到收信服务器，跳过' },
          ],
          elapsedMs: 640,
          note: '演示数据：真实探测由 Rust 后端的自动发现模块完成',
        };
      },

      'mail/schedule': ({ body }) => ({ scheduled: true, id: `sch_${Date.now()}`, sendAt: body?.sendAt || new Date().toISOString() }),
      // Demo mode has no loopback listener, so this only exercises the UI path
      // (button → toast). `opened: true` keeps the frontend from trying to hand
      // the URL to the webview opener.
      'oauth/start': ({ body }) => ({
        url: `https://accounts.${body?.provider === 'microsoft' ? 'microsoftonline.com' : 'google.com'}/o/oauth2/v2/auth?demo=1&client_id=builtin`,
        opened: true,
        redirectUri:
          body?.provider === 'microsoft'
            ? 'http://localhost:<随机空闲端口>'
            : 'http://localhost:<随机空闲端口>/callback',
      }),
      // Demo mode has no loopback listener either, so the manual-paste fallback
      // only proves the UI path (input → toast). The real command validates the
      // pasted URL against the live sign-in.
      'oauth/complete-manual': ({ body }) => {
        if (!body?.callbackUrl) throw new Error('请粘贴浏览器地址栏里的回调链接');
        return { ok: true, email: ME.email };
      },
      'accounts/:id': ({ method, body }) => {
        if (method === 'PATCH') return { ...ACCOUNT, displayName: body?.displayName || ACCOUNT.displayName };
        if (method === 'DELETE') return { ok: true };
        return { ...ACCOUNT };
      },
      'accounts/:id/test': () => ({ ok: true, transport: 'imap', folders: ['INBOX', 'Sent', 'Drafts', 'Trash'] }),
      'accounts/:id/sync': () => ({ accountId: 'acc_demo', mailbox: 'INBOX', transport: 'imap', fetched: 42, total: 42, newMessages: 0 }),
      'accounts/:id/folders': () => [
        { name: 'INBOX', role: 'inbox' },
        { name: '[Gmail]/Sent Mail', role: 'sent' },
        { name: '[Gmail]/Drafts', role: 'drafts' },
        { name: '[Gmail]/Trash', role: 'trash' },
        { name: '[Gmail]/Spam', role: 'spam' },
        // Custom folders, so 「移动到…」 has something beyond the fixed roles to
        // demonstrate in the demo build.
        { name: '项目', role: 'custom' },
        { name: '发票', role: 'custom' },
      ],

      // Demo placeholder for an attachment payload: a tiny valid text body so
      // the preview lightbox still renders something in demo mode.
      'attachments': () => ({
        filename: 'demo-attachment.txt',
        mime: 'text/plain',
        size: 42,
        data: btoa(unescape(encodeURIComponent('MailMuse 演示附件内容。\n这是一段占位文本，演示模式下没有真实附件。'))),
      }),
      // Attachment hub: the files the demo threads carry, newest first.
      'attachments/all': ({ query }) => {
        const needle = String(query?.query || '').toLowerCase();
        const rows = [];
        for (const thread of demoThreads) {
          for (const mail of thread.messages) {
            for (let index = 0; index < mail.attachments.length; index += 1) {
              const att = mail.attachments[index];
              if (att.contentId) continue;
              if (needle && !att.filename.toLowerCase().includes(needle)) continue;
              rows.push({
                messageId: mail.id,
                index,
                filename: att.filename,
                size: att.size,
                mime: att.mime,
                subject: thread.subject,
                from: mail.from,
                date: mail.date,
                accountId: mail.accountId,
                folderRole: mail.folderRole,
              });
            }
          }
        }
        rows.sort((a, b) => String(b.date).localeCompare(String(a.date)));
        return { attachments: rows.slice(0, Number(query?.limit) || 200), total: rows.length };
      },
      drafts: () => [...demoDrafts].sort((a, b) => String(b.updatedAt).localeCompare(String(a.updatedAt))),
      'mail/draft': ({ body }) => {
        const row = { ...body, id: body?.id || `draft_${Date.now()}`, updatedAt: new Date().toISOString() };
        const index = demoDrafts.findIndex((d) => d.id === row.id);
        if (index >= 0) demoDrafts.splice(index, 1);
        demoDrafts.unshift(row);
        return row;
      },
      'mail/draft/delete': ({ body }) => {
        const index = demoDrafts.findIndex((d) => d.id === body?.id);
        if (index < 0) return { ok: true, deleted: false };
        demoDrafts.splice(index, 1);
        return { ok: true, deleted: true };
      },
      stats: () => ({ accounts: [{ email: ACCOUNT.email, messages: 11, status: 'ok' }], byFolder: { inbox: 10, sent: 1 }, totalMessages: 11 }),
      health: () => ({ ok: true, version: '0.1.0-demo', demo: true }),
    };
  },
};
