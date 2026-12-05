export const languages = {
  'zh-CN': '简体中文',
  'zh-TW': '繁體中文',
  en: 'English',
  ja: '日本語',
  ko: '한국어',
  fr: 'Français',
  de: 'Deutsch',
  es: 'Español',
};

// The first column is the source key. The rest follow the order in languages.
const messages = {
  '设置': ['設定', 'Settings', '設定', '설정', 'Paramètres', 'Einstellungen', 'Configuración'],
  '账号与协议': ['帳號與通訊協定', 'Accounts & protocols', 'アカウントとプロトコル', '계정 및 프로토콜', 'Comptes et protocoles', 'Konten und Protokolle', 'Cuentas y protocolos'],
  '常规': ['一般', 'General', '一般', '일반', 'Général', 'Allgemein', 'General'],
  '网络': ['網路', 'Network', 'ネットワーク', '네트워크', 'Réseau', 'Netzwerk', 'Red'],
  '开机自启': ['開機自動啟動', 'Launch at sign-in', 'ログイン時に起動', '로그인 시 시작', 'Lancer à la connexion', 'Beim Anmelden starten', 'Iniciar al iniciar sesión'],
  '登录 Windows 后自动启动 MailMuse，默认关闭。': ['登入 Windows 後自動啟動 MailMuse，預設關閉。', 'Start MailMuse when you sign in to Windows. Off by default.', 'Windows へのサインイン時に MailMuse を起動します。既定ではオフです。', 'Windows 로그인 시 MailMuse를 시작합니다. 기본값은 꺼짐입니다.', 'Démarrer MailMuse à l’ouverture de session Windows. Désactivé par défaut.', 'MailMuse bei der Windows-Anmeldung starten. Standardmäßig deaktiviert.', 'Iniciar MailMuse al iniciar sesión en Windows. Desactivado de forma predeterminada.'],
  '翻译': ['翻譯', 'Translate', '翻訳', '번역', 'Traduire', 'Übersetzen', 'Traducir'],
  '语音': ['語音', 'Voice', '音声', '음성', 'Voix', 'Spracheingabe', 'Voz'],
  '写信': ['撰寫', 'Compose', 'メール作成', '메일 작성', 'Rédaction', 'Verfassen', 'Redacción'],
  '外观': ['外觀', 'Appearance', '外観', '모양', 'Apparence', 'Darstellung', 'Apariencia'],
  '关于': ['關於', 'About', 'このアプリについて', '정보', 'À propos', 'Über', 'Acerca de'],
  '关于 MailMuse': ['關於 MailMuse', 'About MailMuse', 'MailMuse について', 'MailMuse 정보', 'À propos de MailMuse', 'Über MailMuse', 'Acerca de MailMuse'],
  '服务商': ['服務商', 'Provider', 'プロバイダー', '서비스 제공업체', 'Fournisseur', 'Anbieter', 'Proveedor'],
  '邮箱地址': ['電子郵件地址', 'Email address', 'メールアドレス', '이메일 주소', 'Adresse e-mail', 'E-Mail-Adresse', 'Dirección de correo'],
  '自动检测': ['自動偵測', 'Detect automatically', '自動検出', '자동 감지', 'Détection automatique', 'Automatisch erkennen', 'Detectar automáticamente'],
  '密码 / 授权码': ['密碼 / 授權碼', 'Password / app password', 'パスワード / アプリパスワード', '비밀번호 / 앱 비밀번호', 'Mot de passe / mot de passe d’application', 'Passwort / App-Passwort', 'Contraseña / contraseña de aplicación'],
  '端口': ['連接埠', 'Port', 'ポート', '포트', 'Port', 'Port', 'Puerto'],
  '收信协议': ['收信通訊協定', 'Incoming protocol', '受信プロトコル', '수신 프로토콜', 'Protocole de réception', 'Empfangsprotokoll', 'Protocolo de recepción'],
  '服务器': ['伺服器', 'Server', 'サーバー', '서버', 'Serveur', 'Server', 'Servidor'],
  '加密': ['加密', 'Encryption', '暗号化', '암호화', 'Chiffrement', 'Verschlüsselung', 'Cifrado'],
  'EWS 地址': ['EWS 位址', 'EWS URL', 'EWS URL', 'EWS 주소', 'URL EWS', 'EWS-URL', 'URL de EWS'],
  '收信与同步': ['收信與同步', 'Receiving & sync', '受信と同期', '수신 및 동기화', 'Réception et synchronisation', 'Empfang und Synchronisierung', 'Recepción y sincronización'],
  '通知': ['通知', 'Notifications', '通知', '알림', 'Notifications', 'Benachrichtigungen', 'Notificaciones'],
  '新邮件提示音': ['新郵件提示音', 'New mail sound', '新着メールの通知音', '새 메일 알림음', 'Son de nouveau message', 'Ton für neue E-Mails', 'Sonido de correo nuevo'],
  '关闭声音后，仍会显示桌面通知。': ['關閉聲音後，仍會顯示桌面通知。', 'Desktop notifications still appear when sound is off.', '通知音をオフにしてもデスクトップ通知は表示されます。', '소리를 꺼도 데스크톱 알림은 표시됩니다.', 'Les notifications de bureau restent affichées lorsque le son est coupé.', 'Desktopbenachrichtigungen werden auch ohne Ton angezeigt.', 'Las notificaciones de escritorio seguirán apareciendo con el sonido desactivado.'],
  '协议支持情况': ['通訊協定支援', 'Supported protocols', '対応プロトコル', '지원 프로토콜', 'Protocoles pris en charge', 'Unterstützte Protokolle', 'Protocolos compatibles'],
  '协议与能力': ['通訊協定與功能', 'Protocols & capabilities', 'プロトコルと機能', '프로토콜 및 기능', 'Protocoles et fonctionnalités', 'Protokolle und Funktionen', 'Protocolos y funciones'],
  '已连接': ['已連線', 'Connected accounts', '接続済みアカウント', '연결된 계정', 'Comptes connectés', 'Verbundene Konten', 'Cuentas conectadas'],
  'OAuth 一键登录': ['OAuth 快速登入', 'Sign in with OAuth', 'OAuth でログイン', 'OAuth로 로그인', 'Se connecter avec OAuth', 'Mit OAuth anmelden', 'Iniciar sesión con OAuth'],
  '网络代理': ['網路代理', 'Network proxy', 'ネットワークプロキシ', '네트워크 프록시', 'Proxy réseau', 'Netzwerkproxy', 'Proxy de red'],
  'IMAP / POP3 / EWS 登录': ['IMAP / POP3 / EWS 登入', 'IMAP / POP3 / EWS sign-in', 'IMAP / POP3 / EWS ログイン', 'IMAP / POP3 / EWS 로그인', 'Connexion IMAP / POP3 / EWS', 'IMAP- / POP3- / EWS-Anmeldung', 'Inicio de sesión IMAP / POP3 / EWS'],
  'AI 模型（BYOK）': ['AI 模型（自備金鑰）', 'AI models (BYOK)', 'AI モデル (BYOK)', 'AI 모델 (BYOK)', 'Modèles IA (BYOK)', 'KI-Modelle (BYOK)', 'Modelos de IA (BYOK)'],
  '选择提供方': ['選擇供應商', 'Choose a provider', 'プロバイダーを選択', '제공업체 선택', 'Choisir un fournisseur', 'Anbieter auswählen', 'Elegir proveedor'],
  '目标语言': ['目標語言', 'Target language', '翻訳先の言語', '대상 언어', 'Langue cible', 'Zielsprache', 'Idioma de destino'],
  '朗读语言': ['朗讀語言', 'Read-aloud language', '読み上げ言語', '읽어주기 언어', 'Langue de lecture', 'Vorlesesprache', 'Idioma de lectura'],
  '听写语言': ['聽寫語言', 'Dictation language', '音声入力言語', '받아쓰기 언어', 'Langue de dictée', 'Diktiersprache', 'Idioma de dictado'],
  '默认签名': ['預設簽名', 'Default signature', '既定の署名', '기본 서명', 'Signature par défaut', 'Standardsignatur', 'Firma predeterminada'],
  '编辑器': ['編輯器', 'Editor', 'エディター', '편집기', 'Éditeur', 'Editor', 'Editor'],
  '隐私': ['隱私', 'Privacy', 'プライバシー', '개인정보 보호', 'Confidentialité', 'Datenschutz', 'Privacidad'],
  '列表密度': ['清單密度', 'List density', '一覧の表示密度', '목록 밀도', 'Densité de la liste', 'Listendichte', 'Densidad de la lista'],
  '阅读窗格': ['閱讀窗格', 'Reading pane', '閲覧ウィンドウ', '읽기 창', 'Volet de lecture', 'Lesebereich', 'Panel de lectura'],
  '语言': ['語言', 'Language', '言語', '언어', 'Langue', 'Sprache', 'Idioma'],
  '界面语言': ['介面語言', 'Interface language', '表示言語', '인터페이스 언어', 'Langue de l’interface', 'Oberflächensprache', 'Idioma de la interfaz'],
  '保存': ['儲存', 'Save', '保存', '저장', 'Enregistrer', 'Speichern', 'Guardar'],
  '跟随系统': ['跟隨系統', 'System', 'システム設定に従う', '시스템 설정 사용', 'Système', 'System', 'Sistema'],
  '主题': ['主題', 'Theme', 'テーマ', '테마', 'Thème', 'Design', 'Tema'],
  '主题会自动保存': ['主題會自動儲存', 'Theme changes are saved automatically', 'テーマは自動保存されます', '테마가 자동으로 저장됩니다', 'Le thème est enregistré automatiquement', 'Das Design wird automatisch gespeichert', 'El tema se guarda automáticamente'],
  '冷灰': ['冷灰', 'Cool gray', 'クールグレー', '쿨 그레이', 'Gris froid', 'Kühles Grau', 'Gris frío'],
  '经典深色': ['經典深色', 'Classic dark', 'クラシックダーク', '클래식 다크', 'Sombre classique', 'Klassisch dunkel', 'Oscuro clásico'],
  '暖纸': ['暖紙', 'Warm paper', 'ウォームペーパー', '웜 페이퍼', 'Papier chaud', 'Warmes Papier', 'Papel cálido'],
  '薄荷': ['薄荷', 'Mint', 'ミント', '민트', 'Menthe', 'Minze', 'Menta'],
  '天空': ['天空', 'Sky', '空色', '하늘색', 'Ciel', 'Himmelblau', 'Cielo'],
  '香芋': ['香芋', 'Lavender', 'ラベンダー', '라벤더', 'Lavande', 'Lavendel', 'Lavanda'],
  '午夜蓝': ['午夜藍', 'Midnight blue', 'ミッドナイトブルー', '미드나이트 블루', 'Bleu nuit', 'Mitternachtsblau', 'Azul medianoche'],
  '浅色': ['淺色', 'Light', 'ライト', '밝게', 'Clair', 'Hell', 'Claro'],
  '深色': ['深色', 'Dark', 'ダーク', '어둡게', 'Sombre', 'Dunkel', 'Oscuro'],
  '写邮件': ['撰寫郵件', 'New email', '新規メール', '새 메일', 'Nouveau message', 'Neue E-Mail', 'Nuevo correo'],
  '新邮件': ['新郵件', 'New email', '新規メール', '새 메일', 'Nouveau message', 'Neue E-Mail', 'Nuevo correo'],
  '摘要': ['摘要', 'Summary', '要約', '요약', 'Résumé', 'Zusammenfassung', 'Resumen'],
  '待办': ['待辦', 'Tasks', 'タスク', '할 일', 'Tâches', 'Aufgaben', 'Tareas'],
  '下载': ['下載', 'Download', 'ダウンロード', '다운로드', 'Télécharger', 'Herunterladen', 'Descargar'],
  '朗读': ['朗讀', 'Read aloud', '読み上げ', '소리 내어 읽기', 'Lire à voix haute', 'Vorlesen', 'Leer en voz alta'],
  '返回列表': ['返回清單', 'Back to list', '一覧に戻る', '목록으로 돌아가기', 'Retour à la liste', 'Zurück zur Liste', 'Volver a la lista'],
  '全部标为已读': ['全部標示為已讀', 'Mark all as read', 'すべて既読にする', '모두 읽음으로 표시', 'Tout marquer comme lu', 'Alle als gelesen markieren', 'Marcar todo como leído'],
  '未配置模型 · 去设置': ['尚未設定模型 · 前往設定', 'No model configured · Settings', 'モデル未設定 · 設定', '모델 미설정 · 설정', 'Aucun modèle configuré · Paramètres', 'Kein Modell eingerichtet · Einstellungen', 'Ningún modelo configurado · Configuración'],
  '实时推送已连接': ['即時推播已連線', 'Live sync connected', 'リアルタイム同期に接続済み', '실시간 동기화 연결됨', 'Synchronisation en direct connectée', 'Live-Synchronisierung verbunden', 'Sincronización en directo conectada'],
  '模型检索': ['模型檢索', 'AI search', 'AI 検索', 'AI 검색', 'Recherche IA', 'KI-Suche', 'Búsqueda con IA'],
  '{n} 个会话': ['{n} 個對話', 'Conversations: {n}', '会話 {n} 件', '대화 {n}개', 'Conversations : {n}', 'Unterhaltungen: {n}', 'Conversaciones: {n}'],
  '已选 {n} 个会话': ['已選取 {n} 個對話', 'Selected: {n}', '{n} 件選択中', '{n}개 선택됨', 'Sélection : {n}', 'Ausgewählt: {n}', 'Selección: {n}'],
  '搜索': ['搜尋', 'Search', '検索', '검색', 'Rechercher', 'Suchen', 'Buscar'],
  '搜索邮件（支持 from:  subject:  has:attachment  is:unread）': ['搜尋郵件（支援 from:  subject:  has:attachment  is:unread）', 'Search mail (from:, subject:, has:attachment, is:unread)', 'メールを検索 (from:, subject:, has:attachment, is:unread)', '메일 검색 (from:, subject:, has:attachment, is:unread)', 'Rechercher (from:, subject:, has:attachment, is:unread)', 'E-Mails suchen (from:, subject:, has:attachment, is:unread)', 'Buscar correo (from:, subject:, has:attachment, is:unread)'],
  '所有收件箱': ['所有收件匣', 'All inboxes', 'すべての受信トレイ', '모든 받은편지함', 'Toutes les boîtes de réception', 'Alle Posteingänge', 'Todas las bandejas de entrada'],
  '收件箱': ['收件匣', 'Inbox', '受信トレイ', '받은편지함', 'Boîte de réception', 'Posteingang', 'Bandeja de entrada'],
  '未读': ['未讀', 'Unread', '未読', '읽지 않음', 'Non lus', 'Ungelesen', 'No leídos'],
  '重要': ['重要', 'Important', '重要', '중요', 'Important', 'Wichtig', 'Importante'],
  '联系人': ['聯絡人', 'Contacts', '連絡先', '연락처', 'Contacts', 'Kontakte', 'Contactos'],
  '附件': ['附件', 'Attachments', '添付ファイル', '첨부 파일', 'Pièces jointes', 'Anhänge', 'Adjuntos'],
  '账号': ['帳號', 'Accounts', 'アカウント', '계정', 'Comptes', 'Konten', 'Cuentas'],
  '添加账号': ['新增帳號', 'Add account', 'アカウントを追加', '계정 추가', 'Ajouter un compte', 'Konto hinzufügen', 'Añadir cuenta'],
  '还没有账号': ['尚無帳號', 'No accounts yet', 'アカウントがありません', '계정이 없습니다', 'Aucun compte', 'Keine Konten', 'Aún no hay cuentas'],
  '已发送': ['寄件備份', 'Sent', '送信済み', '보낸편지함', 'Envoyés', 'Gesendet', 'Enviados'],
  '草稿': ['草稿', 'Drafts', '下書き', '임시보관함', 'Brouillons', 'Entwürfe', 'Borradores'],
  '垃圾邮件': ['垃圾郵件', 'Junk', '迷惑メール', '스팸', 'Indésirables', 'Junk', 'Correo no deseado'],
  '已删除': ['已刪除', 'Trash', 'ゴミ箱', '휴지통', 'Corbeille', 'Papierkorb', 'Papelera'],
  '归档': ['封存', 'Archive', 'アーカイブ', '보관', 'Archiver', 'Archivieren', 'Archivar'],
  '删除': ['刪除', 'Delete', '削除', '삭제', 'Supprimer', 'Löschen', 'Eliminar'],
  '刷新': ['重新整理', 'Refresh', '更新', '새로 고침', 'Actualiser', 'Aktualisieren', 'Actualizar'],
  '同步全部账号': ['同步所有帳號', 'Sync all accounts', 'すべてのアカウントを同期', '모든 계정 동기화', 'Synchroniser tous les comptes', 'Alle Konten synchronisieren', 'Sincronizar todas las cuentas'],
  '回复': ['回覆', 'Reply', '返信', '답장', 'Répondre', 'Antworten', 'Responder'],
  '回复全部': ['全部回覆', 'Reply all', '全員に返信', '전체 답장', 'Répondre à tous', 'Allen antworten', 'Responder a todos'],
  '转发': ['轉寄', 'Forward', '転送', '전달', 'Transférer', 'Weiterleiten', 'Reenviar'],
  '发送': ['傳送', 'Send', '送信', '보내기', 'Envoyer', 'Senden', 'Enviar'],
  '收件人': ['收件人', 'To', '宛先', '받는 사람', 'À', 'An', 'Para'],
  '主题（可选）': ['主旨（選填）', 'Subject (optional)', '件名（任意）', '제목(선택)', 'Objet (facultatif)', 'Betreff (optional)', 'Asunto (opcional)'],
  '关闭': ['關閉', 'Close', '閉じる', '닫기', 'Fermer', 'Schließen', 'Cerrar'],
  '取消': ['取消', 'Cancel', 'キャンセル', '취소', 'Annuler', 'Abbrechen', 'Cancelar'],
  '全部': ['全部', 'All', 'すべて', '전체', 'Tout', 'Alle', 'Todo'],
  '标为已读': ['標示為已讀', 'Mark as read', '既読にする', '읽음으로 표시', 'Marquer comme lu', 'Als gelesen markieren', 'Marcar como leído'],
  '标为未读': ['標示為未讀', 'Mark as unread', '未読にする', '읽지 않음으로 표시', 'Marquer comme non lu', 'Als ungelesen markieren', 'Marcar como no leído'],
  '昨天': ['昨天', 'Yesterday', '昨日', '어제', 'Hier', 'Gestern', 'Ayer'],
  '快捷键': ['快速鍵', 'Keyboard shortcuts', 'キーボードショートカット', '키보드 단축키', 'Raccourcis clavier', 'Tastenkürzel', 'Atajos de teclado'],
  '下一封邮件': ['下一封郵件', 'Next email', '次のメール', '다음 메일', 'Message suivant', 'Nächste E-Mail', 'Correo siguiente'],
  '上一封邮件': ['上一封郵件', 'Previous email', '前のメール', '이전 메일', 'Message précédent', 'Vorherige E-Mail', 'Correo anterior'],
  '打开邮件': ['開啟郵件', 'Open email', 'メールを開く', '메일 열기', 'Ouvrir le message', 'E-Mail öffnen', 'Abrir correo'],
  '按下新快捷键': ['按下新的快速鍵', 'Press a new shortcut', '新しいキーを押してください', '새 단축키를 누르세요', 'Appuyez sur un nouveau raccourci', 'Neues Tastenkürzel drücken', 'Pulsa un nuevo atajo'],
  '恢复默认': ['還原預設值', 'Restore defaults', '既定に戻す', '기본값 복원', 'Rétablir les valeurs par défaut', 'Standards wiederherstellen', 'Restaurar valores predeterminados'],
  '禁用': ['停用', 'Disable', '無効にする', '사용 안 함', 'Désactiver', 'Deaktivieren', 'Desactivar'],
  '已禁用': ['已停用', 'Disabled', '無効', '사용 안 함', 'Désactivé', 'Deaktiviert', 'Desactivado'],
  '快捷键已被占用': ['快速鍵已被使用', 'Shortcut is already in use', 'このキーは使用中です', '이미 사용 중인 단축키입니다', 'Ce raccourci est déjà utilisé', 'Tastenkürzel ist bereits belegt', 'El atajo ya está en uso'],
  '此快捷键不可用': ['無法使用此快速鍵', 'This shortcut is unavailable', 'このキーは使用できません', '사용할 수 없는 단축키입니다', 'Ce raccourci est indisponible', 'Dieses Tastenkürzel ist nicht verfügbar', 'Este atajo no está disponible'],
};

let language = 'zh-CN';

export function currentLanguage() {
  return language;
}

export function setLanguage(value) {
  language = Object.hasOwn(languages, value) ? value : 'zh-CN';
  return language;
}

export function t(source, values) {
  const index = Object.keys(languages).indexOf(language) - 1;
  const message = (Object.hasOwn(messages, source) && messages[source][index]) || source;
  return values ? message.replace(/\{(\w+)\}/g, (match, key) => values[key] ?? match) : message;
}

export function bindStaticLabels(root) {
  const labels = [];
  const walker = root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const source = node.data.trim();
    if (Object.hasOwn(messages, source)) {
      const original = node.data;
      labels.push(() => { node.data = original.replace(source, t(source)); });
    }
  }
  for (const node of root.querySelectorAll('[title], [aria-label], [placeholder]')) {
    for (const attr of ['title', 'aria-label', 'placeholder']) {
      const source = node.getAttribute(attr);
      if (Object.hasOwn(messages, source)) labels.push(() => node.setAttribute(attr, t(source)));
    }
  }
  return () => labels.forEach((update) => update());
}
