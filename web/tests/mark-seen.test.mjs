import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import vm from 'node:vm';

const here = path.dirname(fileURLToPath(import.meta.url));
const app = readFileSync(path.join(here, '..', 'js', 'app.js'), 'utf8').replace(/\r\n/g, '\n');
const start = app.indexOf('async function markSeen(');
const end = app.indexOf('\nasync function toggleStar(', start);
assert.notEqual(start, -1, 'markSeen implementation must exist');
assert.notEqual(end, -1, 'markSeen boundary must exist');

function createHarness({ unreadOnly = false } = {}) {
  let resolveApi;
  const apiResult = new Promise((resolve) => { resolveApi = resolve; });
  const row = {
    id: 'thread-1',
    lastMessageId: 'm2',
    messageIds: ['m1', 'm2'],
    unreadMessageIds: ['m1', 'm2'],
    unreadCount: 2,
    unread: true,
  };
  const state = {
    thread: null,
    threads: [row],
    unreadOnly,
    selected: new Set(['thread-1']),
    total: 1,
    activeId: null,
  };
  let painted = 0;
  const context = {
    state,
    api: () => apiResult,
    renderList: () => { painted += 1; },
    refreshUnreadCountsSoon() {},
    loadThreads: async () => {},
    openThread() {},
    toast() {},
  };
  const markSeen = vm.runInNewContext(`${app.slice(start, end)}\nmarkSeen;`, context);
  return { markSeen, state, row, resolveApi, painted: () => painted };
}

test('read state repaints before the backend request completes', async () => {
  const { markSeen, row, resolveApi, painted } = createHarness();
  const operation = markSeen(['m1', 'm2'], true);

  assert.equal(row.unread, false);
  assert.equal(row.unreadCount, 0);
  assert.deepEqual([...row.unreadMessageIds], []);
  assert.equal(painted(), 1);

  resolveApi({ ok: true });
  assert.equal(await operation, 2);
});

test('marking read removes the row immediately from the unread view', async () => {
  const { markSeen, state, resolveApi } = createHarness({ unreadOnly: true });
  const operation = markSeen(['m1', 'm2'], true);

  assert.equal(state.threads.length, 0);
  assert.equal(state.total, 0);
  assert.equal(state.selected.has('thread-1'), false);

  resolveApi({ ok: true });
  assert.equal(await operation, 2);
});


test('opening an unread thread marks its row read before thread and provider requests finish', async () => {
  let resolveThread;
  let resolveFlags;
  const threadResult = new Promise((resolve) => { resolveThread = resolve; });
  const flagsResult = new Promise((resolve) => { resolveFlags = resolve; });
  const row = {
    id: 'thread-1',
    lastMessageId: 'm2',
    messageIds: ['m1', 'm2'],
    unreadMessageIds: ['m1', 'm2'],
    unreadCount: 2,
    unread: true,
  };
  const state = {
    thread: null,
    threads: [row],
    unreadOnly: false,
    selected: new Set(),
    total: 1,
    activeId: null,
    settings: { sync: { markReadOnOpen: true } },
    folder: 'inbox',
    accountId: 'account-1',
    aiTab: 'summary',
  };
  const calls = [];
  const el = () => ({
    hidden: false,
    classList: { add() {} },
    scrollIntoView() {},
    set innerHTML(value) { this._innerHTML = value; },
  });
  const context = {
    state,
    api: (path) => {
      calls.push(path);
      if (path === '/mail/flags') return flagsResult;
      if (path === '/mail/thread') return threadResult;
      throw new Error(`Unexpected API call: ${path}`);
    },
    $: el,
    CSS: { escape: (value) => value },
    skeleton: () => '',
    renderList() {},
    renderThread() {},
    refreshUnreadCountsSoon() {},
    loadThreads: async () => {},
    openThread() {},
    enrichOpenThread() {},
    toast() {},
  };
  const openThreadStart = app.indexOf('let threadRequest = 0;');
  const openThreadEnd = app.indexOf('\nasync function refreshOpenThreadBody', openThreadStart);
  assert.notEqual(openThreadStart, -1, 'openThread implementation must exist');
  assert.notEqual(openThreadEnd, -1, 'openThread boundary must exist');
  const helpers = `${app.slice(start, end)}\n${app.slice(openThreadStart, openThreadEnd)}\n({ markSeen, openThread });`;
  const { openThread } = vm.runInNewContext(helpers, context);

  const opening = openThread('thread-1');
  assert.equal(row.unread, false);
  assert.equal(row.unreadCount, 0);
  assert.deepEqual(calls, ['/mail/flags', '/mail/thread']);

  resolveThread({
    id: 'thread-1',
    folderRole: 'inbox',
    messages: [
      { id: 'm1', flags: { seen: false, draft: false } },
      { id: 'm2', flags: { seen: false, draft: false } },
    ],
  });
  await opening;
  assert.equal(state.thread.messages.every((message) => message.flags.seen), true);
  resolveFlags({ ok: true });
});
