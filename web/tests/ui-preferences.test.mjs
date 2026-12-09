import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { currentLanguage, languages, setLanguage, t, translateUiText } from '../js/i18n.js';
import { extraMessages } from '../js/i18n-extra.js';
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
  const networkLabels = ['网络', '網路', 'Network', 'ネットワーク', '네트워크', 'Réseau', 'Netzwerk', 'Red'];
  const autostartLabels = ['开机自启', '開機自動啟動', 'Launch at sign-in', 'ログイン時に起動', '로그인 시 시작',
    'Lancer à la connexion', 'Beim Anmelden starten', 'Iniciar al iniciar sesión'];
  const initialFetchLabels = ['首次同步拉取封数', '首次同步擷取郵件數', 'Messages to fetch on first sync', '初回同期で取得するメール数',
    '첫 동기화에서 가져올 메일 수', 'Nombre de messages à récupérer lors de la première synchronisation',
    'Nachrichtenanzahl beim ersten Abruf', 'Mensajes que se descargarán en la primera sincronización'];
  const emailCountLabels = ['8 封', '8 封', '8 messages', '8 通', '8개', '8 e-mails', '8 Nachrichten', '8 mensajes'];
  const recentLabels = ['刚刚', '剛剛', 'Just now', 'たった今', '방금', 'À l’instant', 'Gerade eben', 'Justo ahora'];
  const minutesAgoLabels = ['2 分钟前', '2 分鐘前', '2 minutes ago', '2 分前', '2분 전', 'Il y a 2 min', 'Vor 2 Min.', 'Hace 2 min'];
  for (const [index, id] of Object.keys(languages).entries()) {
    assert.equal(setLanguage(id), id);
    assert.equal(currentLanguage(), id);
    assert.equal(t('所有收件箱'), inboxLabels[index]);
    assert.equal(t('网络'), networkLabels[index]);
    assert.equal(t('开机自启'), autostartLabels[index]);
    assert.equal(t('首次同步拉取封数'), initialFetchLabels[index]);
    assert.equal(translateUiText('8 封'), emailCountLabels[index]);
    assert.equal(t('刚刚'), recentLabels[index]);
    assert.equal(t('{value} 分钟前', { value: 2 }), minutesAgoLabels[index]);
    assert.match(t('{n} 个会话', { n: 8 }), /8/);
  }
  setLanguage('__proto__');
  assert.equal(t('设置'), '设置');
  assert.equal(t('uncatalogued'), 'uncatalogued');
});

test('all additional UI translations preserve interpolation placeholders', () => {
  const placeholders = (value) => (value.match(/\{[^{}]+\}/g) || []).sort();
  for (const [source, translations] of Object.entries(extraMessages)) {
    assert.equal(translations.length, Object.keys(languages).length - 1, source);
    for (const translation of translations) {
      assert.ok(translation.trim(), source);
      assert.deepEqual(placeholders(translation), placeholders(source), source);
    }
    assert.doesNotMatch(translations[1], /\p{Script=Han}/u, source);
  }
});

test('common dynamic screens, composer actions, and error states are translated in every locale', () => {
  const visibleStrings = [
    '草稿箱是空的',
    '写到一半的邮件会自动保存在这里。',
    '没有重要的邮件',
    '还没有发出过邮件',
    '回收站是空的',
    '没有匹配的邮件',
    '复制失败，请手动选择',
    '请确认',
    '没有发现可用模型，请检查服务地址和服务状态。',
    '正在等待同步结束…',
    '请在确认窗口中确认是否移除此邮箱',
    '当前浏览器不支持语音输入（推荐 Chrome / Edge）',
    '默认阻止（推荐）— 防追踪像素，需要时点击加载',
    'MailMuse 会加密保存在本机的邮件、账号凭据、草稿和附件。请选择安全等级；旧数据会在初始化时就地迁移。',
    '新主密码至少需要 12 个字符',
    '翻译服务返回的文本数量与邮件内容不一致',
    '润色这封邮件：保持原意与语言，让表达更清晰、得体，删掉冗余。',
    '打开模型服务列表',
    '收件人',
    '发送',
    '定时发送',
    '存为草稿',
    '邮件主题',
    '未填写收件人',
    '移除星标',
    '展开前 3 封邮件',
    '高优先级',
    '邮件中没有可翻译的文本',
    '实时收信（IMAP IDLE / EWS 流式推送）',
    '已连接 tom@example.com，正在同步…',
    '删除的邮件会先到这里。',
    '添加邮箱账号后可在此单独配置签名与别名。',
    '需要先在设置里配置模型',
    '已发送，但云端旧草稿未清理：网络错误',
    '核心结论',
    '由你配置的模型生成',
    '转成待办',
    '复制摘要',
    '重新生成',
    '这个线程里没有待办事项。',
    '勾选仅影响本地显示；导出后可导入 Things / Todoist / 日历。',
    '你想表达什么',
    '草稿预览',
    '生成回复草稿',
    '用它回复',
    '导出为 .ics / Markdown',
    '显示引用内容',
    '邮件正文',
  ];

  for (const [index, id] of Object.keys(languages).entries()) {
    setLanguage(id);
    for (const source of visibleStrings) {
      const translated = translateUiText(source);
      if (index === 0) assert.equal(translated, source, `${id}: ${source}`);
      else assert.notEqual(translated, source, `${id}: ${source}`);
    }
  }
  setLanguage('zh-CN');
});

test('every literal Chinese app.js translation call has an English entry', () => {
  const source = readFileSync(new URL('../js/app.js', import.meta.url), 'utf8');
  const keys = new Set([...source.matchAll(/(?:\bt|\buiText)\(\s*'([^']+)'/g)]
    .map((match) => match[1])
    .filter((key) => /\p{Script=Han}/u.test(key)));
  setLanguage('en');
  for (const key of keys) assert.notEqual(t(key), key, key);
  setLanguage('zh-CN');
});

test('dynamic labels translate and can be switched between locales', () => {
  setLanguage('en');
  assert.equal(translateUiText('8 封'), '8 messages');
  assert.equal(t('首次同步拉取封数'), 'Messages to fetch on first sync');
  assert.equal(t('复制验证码 {value}', { value: '839201' }), 'Copy verification code 839201');
  assert.equal(translateUiText('8 emails'), '8 emails');
  const renderedImportStatus = t('导入完成：新增 {created}，更新 {updated}', { created: 3, updated: 2 });

  setLanguage('fr');
  assert.equal(translateUiText('8 messages'), '8 e-mails');
  assert.equal(translateUiText('Username: tom@example.com'), 'Nom d’utilisateur : tom@example.com');
  assert.equal(translateUiText(renderedImportStatus), 'Importation terminée : 3 ajoutés, 2 mis à jour');

  setLanguage('es');
  assert.equal(translateUiText('8 messages'), '8 mensajes');
  setLanguage('zh-CN');
  assert.equal(translateUiText('8 messages'), '8 封');
});
