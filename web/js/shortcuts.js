export const shortcuts = [
  { id: 'compose', label: '写邮件', key: 'C' },
  { id: 'search', label: '搜索', key: '/' },
  { id: 'next', label: '下一封邮件', key: 'J', alternate: 'ArrowDown' },
  { id: 'previous', label: '上一封邮件', key: 'K', alternate: 'ArrowUp' },
  { id: 'open', label: '打开邮件', key: 'Enter' },
  { id: 'reply', label: '回复', key: 'R' },
  { id: 'archive', label: '归档', key: 'E' },
  { id: 'trash', label: '删除', key: '#' },
];

export function shortcutKey(event) {
  const { key, ctrlKey, altKey, shiftKey, metaKey } = event;
  if (event.isComposing || !key) return '';
  const letter = /^[a-z]$/i.test(key);
  if (!(key.length === 1 || /^(Enter|Backspace|Delete|Arrow(Up|Down|Left|Right)|F([2-9]|10))$/.test(key))) return '';
  const keyLabel = key === ' ' ? 'Space' : letter ? key.toUpperCase() : key;
  return [
    ctrlKey && 'Ctrl',
    altKey && 'Alt',
    shiftKey && (letter || key.length > 1 || key === ' ') && 'Shift',
    metaKey && 'Meta',
    keyLabel,
  ].filter(Boolean).join('+');
}

export function shortcutBindings(overrides, shortcut) {
  if (Object.hasOwn(overrides, shortcut.id)) return [overrides[shortcut.id]];
  return shortcut.alternate ? [shortcut.key, shortcut.alternate] : [shortcut.key];
}

export function shortcutConflict(overrides, id, key) {
  return key && shortcuts.find((shortcut) =>
    shortcut.id !== id && shortcutBindings(overrides, shortcut).includes(key));
}

export function reservedShortcut(key) {
  return ['Shift+Delete', 'Ctrl+Enter', 'Meta+Enter', 'Alt+F4', 'Alt+ArrowLeft', 'Alt+ArrowRight'].includes(key);
}
