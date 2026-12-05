# MailMuse

**開源、以本機為優先的桌面郵件用戶端。** 使用 Rust 與 Tauri v2 建置，郵件與設定保存在你的裝置上。AI 功能使用你自行選擇的模型（自備 API 金鑰或在本機執行 Ollama）；郵件內容不會經由 MailMuse 伺服器轉送。

[简体中文](../README.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[下載最新版](https://github.com/fxxkmkd/MailMuse/releases/latest) · Windows 10/11 · 免費開源

## 特色

- Gmail 風格的版面、郵件對話串、鍵盤快捷鍵、可收合閱讀窗格與快速本機搜尋。
- 支援 Google 與 Microsoft 登入，也可使用 IMAP/SMTP、POP3、Exchange EWS 及 Windows Simple MAPI。
- IMAP 與 Exchange 即時同步，並提供新郵件通知。
- 草稿自動儲存；撰寫時支援簽名、寄件別名、附件提醒與短暫撤回寄送。
- 使用自選 AI 服務或本機 Ollama 摘要郵件、擷取待辦、草擬回覆及語意搜尋。
- 翻譯郵件，並使用系統語音朗讀或聽寫。
- 本機通訊錄、附件中心、郵件預覽、重要度標記，以及已讀狀態與星號雙向同步。

## 安裝與開始使用

從 [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) 下載 `.exe` 安裝程式並依照指示安裝。程式只會安裝給目前使用者，不需要系統管理員權限。需要 Microsoft Edge WebView2 Runtime；若電腦尚未安裝，安裝程式會提供協助。

1. 新增帳號：使用 Google/Microsoft 登入，或選擇郵件服務商並輸入電子郵件與應用程式密碼。
2. 可選：前往「設定 → AI 模型」設定 OpenAI、Anthropic、Gemini、Ollama 或相容 OpenAI API 的服務。
3. 開始閱讀、撰寫、翻譯與整理郵件。AI 操作會使用目前選取的郵件對話串。

## 隱私

MailMuse 沒有帳號系統、遙測或雲端同步。郵件與憑證儲存在本機。AI 請求會直接送至你設定的服務商，使用前請查看該服務商的隱私條款。

## 文件

- [架構與功能](architecture.md)
- [OAuth 設定](oauth.md)
- [郵件伺服器自動探索](discovery.md)
- [介面指南](ui.md)

MIT 授權；詳見 [LICENSE](../LICENSE)。
