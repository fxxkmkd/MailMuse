import assert from 'node:assert/strict';
import test from 'node:test';
import { currentLanguage, languages, setLanguage, t } from '../js/i18n.js';
import { reservedShortcut, shortcutBindings, shortcutConflict, shortcutKey, shortcuts } from '../js/shortcuts.js';

test('custom shortcuts distinguish modifiers and preserve symbol bindings', () => {
  assert.equal(shortcutKey({ key: 'c' }), 'C');
  assert.equal(shortcutKey({ key: 'c', ctrlKey: true }), 'Ctrl+C');
  assert.equal(shortcutKey({ key: 'C', shiftKey: true }), 'Shift+C');
  assert.equal(shortcutKey({ key: '#', shiftKey: true }), '#');
  assert.equal(shortcutKey({ key: ' ', ctrlKey: true }), 'Ctrl+Space');
  assert.equal(shortcutKey({ key: 'c', isComposing: true }), '');
  assert.equal(shortcutKey({ key: 'Control', ctrlKey: true }), '');
  assert.ok(reservedShortcut(shortcutKey({ key: 'Delete', shiftKey: true })));
});

test('conflicts include the default arrow aliases and exclude disabled actions', () => {
  const next = shortcuts.find(({ id }) => id === 'next');
  assert.deepEqual(shortcutBindings({}, next), ['J', 'ArrowDown']);
  assert.equal(shortcutConflict({}, 'compose', 'ArrowDown')?.id, 'next');
  assert.equal(shortcutConflict({ next: '' }, 'compose', 'ArrowDown'), undefined);
  assert.deepEqual(shortcutBindings({ next: 'Ctrl+J' }, next), ['Ctrl+J']);
  assert.equal(shortcutConflict({ next: 'Ctrl+J' }, 'next', 'Ctrl+J'), undefined);
});

test('each available language translates primary navigation and settings', () => {
  const inboxLabels = ['所有收件箱', '所有收件匣', 'All inboxes', 'すべての受信トレイ', '모든 받은편지함',
    'Toutes les boîtes de réception', 'Alle Posteingänge', 'Todas las bandejas de entrada'];
  for (const [index, id] of Object.keys(languages).entries()) {
    assert.equal(setLanguage(id), id);
    assert.equal(currentLanguage(), id);
    assert.equal(t('所有收件箱'), inboxLabels[index]);
    assert.match(t('{n} 个会话', { n: 8 }), /8/);
  }
  setLanguage('__proto__');
  assert.equal(t('设置'), '设置');
  assert.equal(t('uncatalogued'), 'uncatalogued');
});
