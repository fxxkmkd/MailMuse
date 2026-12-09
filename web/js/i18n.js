import { extraMessages } from './i18n-extra.js';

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
  'OAuth state 校验模式': ['OAuth state 驗證模式', 'OAuth state validation mode', 'OAuth state 検証モード', 'OAuth state 검증 모드', 'Mode de validation du state OAuth', 'OAuth-state-Prüfmodus', 'Modo de validación de state OAuth'],
  '保存 OAuth 设置': ['儲存 OAuth 設定', 'Save OAuth settings', 'OAuth 設定を保存', 'OAuth 설정 저장', 'Enregistrer les paramètres OAuth', 'OAuth-Einstellungen speichern', 'Guardar ajustes de OAuth'],
  'OAuth 设置已保存': ['OAuth 設定已儲存', 'OAuth settings saved', 'OAuth 設定を保存しました', 'OAuth 설정을 저장했습니다', 'Paramètres OAuth enregistrés', 'OAuth-Einstellungen gespeichert', 'Ajustes de OAuth guardados'],
  '普通模式（推荐）': ['一般模式（推薦）', 'Standard (recommended)', '標準モード（推奨）', '일반 모드(권장)', 'Mode standard (recommandé)', 'Standardmodus (empfohlen)', 'Modo estándar (recomendado)'],
  '严格模式': ['嚴格模式', 'Strict', '厳格モード', '엄격 모드', 'Mode strict', 'Strikter Modus', 'Modo estricto'],
  '普通模式允许自动或手动回调的 state 缺失或被改写；授权码仍须通过 PKCE 和身份令牌 nonce 验证。严格模式要求 state 完全匹配。': ['一般模式允許自動或手動回呼的 state 缺漏或遭改寫；授權碼仍須通過 PKCE 與身分權杖 nonce 驗證。嚴格模式要求 state 完全相符。', 'Standard mode accepts missing or rewritten state for automatic and pasted callbacks. PKCE and the ID-token nonce are still verified; strict mode requires an exact state match.', '標準モードでは、自動・手動のどちらのコールバックでも state の欠落や書き換えを許容します。PKCE と ID トークンの nonce は引き続き検証され、厳格モードでは state の完全一致が必要です。', '일반 모드에서는 자동 및 붙여넣은 콜백의 state 누락 또는 변경을 허용합니다. PKCE와 ID 토큰 nonce는 계속 검증되며, 엄격 모드에서는 state가 정확히 일치해야 합니다.', 'Le mode standard accepte un state absent ou modifié pour les rappels automatiques et collés. PKCE et le nonce du jeton ID restent vérifiés ; le mode strict exige une correspondance exacte.', 'Der Standardmodus akzeptiert fehlenden oder geänderten state bei automatischen und eingefügten Rückrufen. PKCE und die ID-Token-Nonce werden weiterhin geprüft; der strenge Modus verlangt eine exakte Übereinstimmung.', 'El modo estándar acepta un state ausente o modificado en callbacks automáticos y pegados. PKCE y el nonce del token ID siguen verificándose; el modo estricto exige una coincidencia exacta.'],
  '先点上面的登录按钮，等浏览器地址栏变成 localhost 链接后，把整条地址复制到这里。': ['先按上方的登入按鈕，等瀏覽器網址列變成 localhost 連結後，將整條網址複製到這裡。', 'Click a sign-in button above, wait for the browser to show a localhost URL, then paste the full URL here.', '上のログインボタンをクリックし、ブラウザーのアドレスバーに localhost の URL が表示されたら、URL 全体をここに貼り付けてください。', '위의 로그인 버튼을 누르고 브라우저 주소 표시줄에 localhost URL이 나타나면 전체 URL을 여기에 붙여넣으세요.', 'Cliquez sur un bouton de connexion ci-dessus, attendez que le navigateur affiche une URL localhost, puis collez l’URL complète ici.', 'Klicken Sie oben auf eine Anmeldeschaltfläche, warten Sie, bis der Browser eine localhost-URL anzeigt, und fügen Sie die vollständige URL hier ein.', 'Haz clic en un botón de inicio de sesión, espera a que el navegador muestre una URL localhost y pega aquí la URL completa.'],
  '回调必须来自当前 3 分钟内的登录。普通模式允许 state 缺失或被改写，但 PKCE 与身份令牌 nonce 仍会验证；严格模式要求 state 完全匹配。过期后请重新登录。': ['回呼必須來自目前 3 分鐘內的登入。一般模式允許 state 缺漏或遭改寫，但 PKCE 與身分權杖 nonce 仍會驗證；嚴格模式要求 state 完全相符。逾時後請重新登入。', 'The callback must come from the current sign-in and be used within 3 minutes. Standard mode allows missing or rewritten state, while PKCE and the ID-token nonce remain verified. Strict mode requires an exact match. Sign in again if it expires.', 'コールバックは現在のログインから 3 分以内に使用してください。標準モードでは state の欠落や書き換えを許容しますが、PKCE と ID トークンの nonce は引き続き検証されます。厳格モードでは完全一致が必要です。期限切れの場合は再度ログインしてください。', '콜백은 현재 로그인에서 시작해 3분 이내에 사용해야 합니다. 일반 모드는 state 누락 또는 변경을 허용하지만 PKCE와 ID 토큰 nonce는 계속 검증됩니다. 엄격 모드에서는 정확히 일치해야 합니다. 만료되면 다시 로그인하세요.', 'Le rappel doit provenir de la connexion en cours et être utilisé dans les 3 minutes. Le mode standard autorise un state absent ou modifié, tandis que PKCE et le nonce du jeton ID restent vérifiés. Le mode strict exige une correspondance exacte. Reconnectez-vous après expiration.', 'Der Rückruf muss aus der aktuellen Anmeldung stammen und innerhalb von 3 Minuten verwendet werden. Der Standardmodus erlaubt fehlenden oder geänderten state, während PKCE und die ID-Token-Nonce weiterhin geprüft werden. Der strenge Modus verlangt eine exakte Übereinstimmung. Melden Sie sich nach Ablauf erneut an.', 'El callback debe proceder del inicio de sesión actual y usarse en un plazo de 3 minutos. El modo estándar permite un state ausente o modificado, mientras PKCE y el nonce del token ID siguen verificándose. El modo estricto exige una coincidencia exacta. Si caduca, inicia sesión de nuevo.'],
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
  '正在后台下载邮件正文…': ['正在後台下載郵件正文…', 'Downloading email text in the background...', 'バックグラウンドで電子メールのテキストをダウンロードしています...', '백그라운드에서 이메일 텍스트를 다운로드하는 중...', "Téléchargement du texte de l'e-mail en arrière-plan...", 'E-Mail-Text wird im Hintergrund heruntergeladen...', 'Descargando texto de correo electrónico en segundo plano...'],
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
  '收件人': ['收件者', 'To', '宛先', '받는 사람', 'À', 'An', 'Para'],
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
const localizationCache = new Map();
const templatePlans = new Map();
const compiledTemplateMatchers = new Map();
const LOCALIZATION_CACHE_LIMIT = 4096;
const TEMPLATE_MATCHER_CACHE_LIMIT = 2048;

export function currentLanguage() {
  return language;
}

export function setLanguage(value) {
  const next = Object.hasOwn(languages, value) ? value : 'zh-CN';
  if (next !== language) localizationCache.clear();
  language = next;
  return language;
}

export function t(source, values) {
  const index = Object.keys(languages).indexOf(language) - 1;
  const translations = Object.hasOwn(messages, source)
    ? messages[source]
    : Object.hasOwn(extraMessages, source) ? extraMessages[source] : undefined;
  const message = translations?.[index] || source;
  return values ? message.replace(/\{(\w+)\}/g, (match, key) => values[key] ?? match) : message;
}

const catalog = { ...extraMessages, ...messages };
const reverseMessages = new Map();
const messageTemplates = [];
for (const [source, translations] of Object.entries(catalog)) {
  for (const [index, translated] of translations.entries()) {
    if (translated && translated !== source && !reverseMessages.has(translated)) {
      reverseMessages.set(translated, source);
    }
  }
  if (/\{\w+\}/.test(source) && !/[\r\n<>`]/.test(source)) {
    messageTemplates.push({ source, translations });
  }
}
messageTemplates.sort((a, b) => b.source.length - a.source.length);

function compileTemplateMatcher(template) {
  const names = [];
  let cursor = 0;
  let expression = '^';
  for (const token of template.matchAll(/\{(\w+)\}/g)) {
    expression += template.slice(cursor, token.index).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    expression += '([\\s\\S]*?)';
    names.push(token[1]);
    cursor = token.index + token[0].length;
  }
  expression += template.slice(cursor).replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '$';
  return { names, expression: new RegExp(expression) };
}

function templateMatcher(template) {
  let matcher = compiledTemplateMatchers.get(template);
  if (!matcher) {
    matcher = compileTemplateMatcher(template);
    if (compiledTemplateMatchers.size >= TEMPLATE_MATCHER_CACHE_LIMIT) {
      compiledTemplateMatchers.delete(compiledTemplateMatchers.keys().next().value);
    }
    compiledTemplateMatchers.set(template, matcher);
  }
  return matcher;
}

function templatePlanForCurrentLanguage() {
  let plan = templatePlans.get(language);
  if (plan) return plan;

  const localeIndex = Object.keys(languages).indexOf(language) - 1;
  const buckets = new Map();
  let order = 0;
  for (const { source, translations } of messageTemplates) {
    const localeOrder = [
      ...(localeIndex >= 0 ? [localeIndex] : []),
      ...translations.map((_, index) => index).filter((index) => index !== localeIndex),
      -1,
    ];
    const seen = new Set();
    for (const index of localeOrder) {
      const inputTemplate = index < 0 ? source : translations[index];
      if (!inputTemplate || seen.has(inputTemplate)) continue;
      seen.add(inputTemplate);

      const literalPrefix = inputTemplate.split(/\{\w+\}/, 1)[0];
      const bucketKey = literalPrefix.length >= 2 ? literalPrefix.slice(0, 2) : literalPrefix || '';
      const candidates = buckets.get(bucketKey) || [];
      candidates.push({
        source,
        inputTemplate,
        targetTemplate: localeIndex < 0 ? source : translations[localeIndex] || source,
        order: order++,
      });
      buckets.set(bucketKey, candidates);
    }
  }
  plan = buckets;
  templatePlans.set(language, plan);
  return plan;
}

function rememberLocalization(source, localized) {
  // This cache is process-local and bounded. Avoid retaining long, potentially
  // user-provided error strings while keeping repeated UI labels cheap.
  if (source.length <= 512) {
    if (localizationCache.size >= LOCALIZATION_CACHE_LIMIT) {
      localizationCache.delete(localizationCache.keys().next().value);
    }
    localizationCache.set(source, localized);
  }
  return localized;
}

function fillTemplate(template, names, values) {
  const queues = new Map();
  names.forEach((name, index) => {
    if (!queues.has(name)) queues.set(name, []);
    queues.get(name).push(values[index]);
  });
  return template.replace(/\{(\w+)\}/g, (placeholder, name) => {
    const queue = queues.get(name);
    return queue?.length ? queue.shift() : placeholder;
  });
}

function localizeUiText(source) {
  const text = typeof source === 'string' ? source : String(source ?? '');
  const cached = localizationCache.get(text);
  if (cached) return cached;
  if (Object.hasOwn(catalog, text)) {
    return rememberLocalization(text, { text: t(text), matched: true });
  }
  const canonical = reverseMessages.get(text);
  if (canonical) {
    return rememberLocalization(text, { text: t(canonical), matched: true });
  }

  const plan = templatePlanForCurrentLanguage();
  const candidates = [
    ...(plan.get('') || []),
    ...(text.length > 1 ? plan.get(text.slice(0, 2)) || [] : []),
    ...(plan.get(text.slice(0, 1)) || []),
  ].sort((left, right) => left.order - right.order);
  for (const candidate of candidates) {
    const { names, expression } = templateMatcher(candidate.inputTemplate);
    const match = expression.exec(text);
    if (match) {
      return rememberLocalization(text, {
        text: fillTemplate(candidate.targetTemplate, names, match.slice(1)),
        matched: true,
      });
    }
  }
  return rememberLocalization(text, { text, matched: false });
}

export function translateUiText(source) {
  return localizeUiText(source).text;
}

export function bindStaticLabels(root) {
  const document = root.ownerDocument || root;
  const textLabels = new Map();
  const attributeLabels = new Map();
  const skippedText = [
    'script', 'style', 'textarea', 'input', 'iframe',
    '.email-text:not(.body-pending)', '.email-frame', '.preview:not(.body-pending)', '.subject', '.sender', '.row-account',
    '.contact-name', '.contact-email', '.contact-note', '.thread-labels .tag',
    '[contenteditable="true"]', '#ai-answer', '.ai-output', '.model-output',
  ].join(',');
  const skippedAttributes = [
    'script', 'style', 'iframe', '.email-text:not(.body-pending)', '.email-frame',
    '.preview:not(.body-pending)', '.subject', '.sender', '.row-account',
    '.contact-name', '.contact-email', '.contact-note', '.thread-labels .tag',
    '[contenteditable="true"]', '#ai-answer', '.ai-output', '.model-output',
  ].join(',');
  const translatableAttributes = ['title', 'aria-label', 'placeholder', 'data-placeholder', 'alt'];
  const attributeSelector = translatableAttributes.map((name) => `[${name}]`).join(',');

  const translateTextNode = (node) => {
    if (!node.isConnected || node.parentElement?.closest(skippedText)) {
      textLabels.delete(node);
      return;
    }
    let entry = textLabels.get(node);
    if (entry && node.data === entry.rendered && entry.language === language) return;
    if (entry && node.data !== entry.rendered) entry.source = node.data;
    const source = entry?.source ?? node.data;
    const localized = localizeUiText(source);
    if (!localized.matched) {
      textLabels.delete(node);
      return;
    }
    if (!entry) {
      entry = { source, rendered: node.data };
      textLabels.set(node, entry);
    }
    entry.rendered = localized.text;
    entry.language = language;
    if (node.data !== localized.text) node.data = localized.text;
  };

  const translateAttributes = (element) => {
    if (!element.isConnected || element.closest(skippedAttributes)) {
      attributeLabels.delete(element);
      return;
    }
    let entries = attributeLabels.get(element);
    for (const name of translatableAttributes) {
      const value = element.getAttribute(name);
      if (value === null) {
        entries?.delete(name);
        continue;
      }
      let entry = entries?.get(name);
      if (entry && value === entry.rendered && entry.language === language) continue;
      if (entry && value !== entry.rendered) entry.source = value;
      const source = entry?.source ?? value;
      const localized = localizeUiText(source);
      if (!localized.matched) {
        entries?.delete(name);
        continue;
      }
      if (!entries) {
        entries = new Map();
        attributeLabels.set(element, entries);
      }
      if (!entry) {
        entry = { source, rendered: value };
        entries.set(name, entry);
      }
      entry.rendered = localized.text;
      entry.language = language;
      if (value !== localized.text) element.setAttribute(name, localized.text);
    }
    if (entries && !entries.size) attributeLabels.delete(element);
  };

  const scan = (node) => {
    if (node.nodeType === 3) {
      translateTextNode(node);
      return;
    }
    if (node.nodeType !== 1 && node !== root) return;
    if (node.nodeType === 1) {
      if (node.matches(attributeSelector)) translateAttributes(node);
      if (node.matches(skippedText) || node.closest(skippedAttributes)) return;
    }
    const walker = document.createTreeWalker(
      node,
      NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT,
      {
        acceptNode(current) {
          if (current.nodeType === 1) {
            if (current.matches(skippedText) || current.matches(skippedAttributes)) {
              return NodeFilter.FILTER_REJECT;
            }
            if (current.matches(attributeSelector)) translateAttributes(current);
            return NodeFilter.FILTER_SKIP;
          }
          translateTextNode(current);
          return NodeFilter.FILTER_ACCEPT;
        },
      },
    );
    while (walker.nextNode()) { /* The filter translates accepted labels. */ }
  };

  scan(root);
  const observer = new MutationObserver((records) => {
    for (const record of records) {
      if (record.type === 'childList') {
        for (const node of record.addedNodes) scan(node);
        for (const node of record.removedNodes) {
          if (node.nodeType === 3) textLabels.delete(node);
          else if (node.nodeType === 1) {
            attributeLabels.delete(node);
            if (node.matches(skippedText) || node.matches(skippedAttributes)) continue;
            const walker = document.createTreeWalker(
              node,
              NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT,
              {
                acceptNode(current) {
                  if (current.nodeType === 1) {
                    if (current.matches(skippedText) || current.matches(skippedAttributes)) {
                      return NodeFilter.FILTER_REJECT;
                    }
                    attributeLabels.delete(current);
                    return NodeFilter.FILTER_SKIP;
                  }
                  textLabels.delete(current);
                  return NodeFilter.FILTER_ACCEPT;
                },
              },
            );
            while (walker.nextNode()) { /* The filter forgets tracked labels. */ }
          }
        }
      } else if (record.type === 'characterData') {
        translateTextNode(record.target);
      } else if (record.type === 'attributes') {
        translateAttributes(record.target);
      }
    }
  });
  observer.observe(root, {
    subtree: true,
    childList: true,
    characterData: true,
    attributes: true,
    attributeFilter: translatableAttributes,
  });

  return () => {
    for (const node of textLabels.keys()) translateTextNode(node);
    for (const element of attributeLabels.keys()) translateAttributes(element);
  };
}
