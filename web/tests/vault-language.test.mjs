import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import vm from 'node:vm';

const here = path.dirname(fileURLToPath(import.meta.url));
const app = readFileSync(path.join(here, '..', 'js', 'app.js'), 'utf8').replace(/\r\n/g, '\n');
const start = app.indexOf('function shouldChooseVaultLanguage(vault, preferredLanguage) {');
const end = app.indexOf('\n}\n\nfunction showVaultGate', start);
assert.notEqual(start, -1, 'shouldChooseVaultLanguage must exist');
assert.notEqual(end, -1, 'shouldChooseVaultLanguage boundary must exist');
const shouldChooseVaultLanguage = vm.runInNewContext(`(${app.slice(start, end + 2)})`);

test('language picker appears for a first setup without a saved preference', () => {
  assert.equal(shouldChooseVaultLanguage({ status: 'setup_required' }, null), true);
});

test('language picker stays hidden for a locked vault even without a saved preference', () => {
  assert.equal(shouldChooseVaultLanguage({ status: 'locked' }, null), false);
});

test('language picker stays hidden when first setup already has a saved preference', () => {
  assert.equal(shouldChooseVaultLanguage({ status: 'setup_required' }, 'en'), false);
});
