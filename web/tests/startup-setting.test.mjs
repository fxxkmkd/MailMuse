import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import vm from 'node:vm';

const here = path.dirname(fileURLToPath(import.meta.url));
const app = readFileSync(path.join(here, '..', 'js', 'app.js'), 'utf8').replace(/\r\n/g, '\n');
const start = app.indexOf('function onSettingsChange(event) {');
const end = app.indexOf('\n}\n\nasync function startOauth', start);
assert.notEqual(start, -1, 'onSettingsChange must exist');
assert.notEqual(end, -1, 'onSettingsChange boundary must exist');
const handlerSource = app.slice(start, end + 2);

function createHandler({ settings, saveSettings }) {
  const messages = [];
  const handler = vm.runInNewContext(`(${handlerSource})`, {
    state: { settings },
    saveSettings,
    toast: (message) => messages.push(message),
  });
  return { handler, messages };
}

test('launch-at-sign-in changes persist and survive settings rerender', async () => {
  const calls = [];
  const settings = { startWithSystem: false };
  const { handler, messages } = createHandler({
    settings,
    saveSettings: async (patch, options) => {
      calls.push({ patch: JSON.parse(JSON.stringify(patch)), options: JSON.parse(JSON.stringify(options)) });
      Object.assign(settings, patch);
      return settings;
    },
  });
  const input = { id: 'startup-enabled', checked: true, disabled: false };

  await handler({ target: input });

  assert.deepEqual(calls, [{ patch: { startWithSystem: true }, options: { quiet: true } }]);
  assert.equal(settings.startWithSystem, true);
  assert.equal(input.disabled, false);
  assert.equal(messages.at(-1), '已启用登录时自动启动');
});

test('launch-at-sign-in reverts the checkbox if saving fails', async () => {
  const { handler } = createHandler({
    settings: { startWithSystem: false },
    saveSettings: async () => { throw new Error('registry write failed'); },
  });
  const input = { id: 'startup-enabled', checked: true, disabled: false };

  await handler({ target: input });

  assert.equal(input.checked, false);
  assert.equal(input.disabled, false);
});
