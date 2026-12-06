import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import vm from 'node:vm';

const here = path.dirname(fileURLToPath(import.meta.url));
const app = readFileSync(path.join(here, '..', 'js', 'app.js'), 'utf8').replace(/\r\n/g, '\n');
const start = app.indexOf('function bindChipField(field) {');
const end = app.indexOf('\n}\n\nfunction openCompose', start);
assert.notEqual(start, -1, 'bindChipField must exist');
assert.notEqual(end, -1, 'bindChipField boundary must exist');
const binderSource = app.slice(start, end + 2);
const splitStart = app.indexOf('function splitRecipients(raw) {');
const splitEnd = app.indexOf('\n}\n\nfunction chipsAdd', splitStart);
const listStart = app.indexOf('function recipientList(field) {');
const listEnd = app.indexOf('\n}\n\nfunction chipsReset', listStart);
assert.notEqual(splitStart, -1, 'splitRecipients must exist');
assert.notEqual(splitEnd, -1, 'splitRecipients boundary must exist');
assert.notEqual(listStart, -1, 'recipientList must exist');
assert.notEqual(listEnd, -1, 'recipientList boundary must exist');
const recipientReaderSource = `${app.slice(splitStart, splitEnd + 2)}\n${app.slice(listStart, listEnd + 2)}\nrecipientList`;

function bindField({ autocompleteConsumesKey = false } = {}) {
  const inputListeners = {};
  const wrapListeners = {};
  const input = {
    dataset: {},
    value: 'i',
    addEventListener: (name, handler) => { inputListeners[name] = handler; },
  };
  const wrap = { addEventListener: (name, handler) => { wrapListeners[name] = handler; } };
  const calls = { autocomplete: 0, commit: 0 };
  const binder = vm.runInNewContext(`(${binderSource})`, {
    $: () => input,
    chipFieldEl: () => wrap,
    chipState: { to: [] },
    chipsRender: () => {},
    chipsCommit: () => { calls.commit += 1; },
    chipsAdd: () => {},
    acUpdate: () => {},
    acHide: () => {},
    acPick: () => {},
    acKeydown: () => {
      calls.autocomplete += 1;
      return autocompleteConsumesKey;
    },
  });
  binder('to');
  return { input, inputListeners, calls };
}

function keyEvent(overrides = {}) {
  return {
    key: 'Enter',
    keyCode: 13,
    isComposing: false,
    prevented: false,
    preventDefault() { this.prevented = true; },
    ...overrides,
  };
}

test('IME confirmation keys do not choose suggestions or commit unfinished recipient text', () => {
  const { input, inputListeners, calls } = bindField();
  const events = [
    keyEvent({ isComposing: true }),
    keyEvent({ keyCode: 229 }),
    keyEvent({ key: 'Process' }),
  ];

  for (const event of events) inputListeners.keydown(event);

  assert.equal(input.value, 'i');
  assert.equal(calls.autocomplete, 0);
  assert.equal(calls.commit, 0);
  assert.ok(events.every((event) => !event.prevented));
});

test('a normal Enter is still offered to autocomplete before committing text', () => {
  const { inputListeners, calls } = bindField({ autocompleteConsumesKey: true });
  const event = keyEvent();

  inputListeners.keydown(event);

  assert.equal(calls.autocomplete, 1);
  assert.equal(calls.commit, 0);
  assert.equal(event.prevented, false);
});

test('a normal Enter still commits text when no suggestion consumes it', () => {
  const { inputListeners, calls } = bindField();
  const event = keyEvent();

  inputListeners.keydown(event);

  assert.equal(calls.autocomplete, 1);
  assert.equal(calls.commit, 1);
  assert.equal(event.prevented, true);
});

test('reading recipients for draft autosave leaves the active text and suggestions alone', () => {
  const input = { value: 'i' };
  const chipState = { to: [], cc: [], bcc: [] };
  const recipientList = vm.runInNewContext(recipientReaderSource, {
    $: () => input,
    chipState,
  });

  assert.deepEqual(Array.from(recipientList('to')), ['i']);
  assert.equal(input.value, 'i');
  assert.deepEqual(chipState.to, []);
});

test('recipient reads combine committed and typed addresses without duplicates', () => {
  const input = { value: 'a@example.com, b@example.com' };
  const chipState = { to: ['A@example.com'], cc: [], bcc: [] };
  const recipientList = vm.runInNewContext(recipientReaderSource, {
    $: () => input,
    chipState,
  });

  assert.deepEqual(Array.from(recipientList('to')), ['A@example.com', 'b@example.com']);
  assert.equal(input.value, 'a@example.com, b@example.com');
  assert.deepEqual(chipState.to, ['A@example.com']);
});
