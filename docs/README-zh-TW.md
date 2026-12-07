# MailMuse

**開源、本機優先的桌面郵件用戶端。** MailMuse 使用 Rust 與 Tauri v2 建置。郵件和帳號資料保存在您的裝置上，並依首次設定時選擇的安全等級加密。AI 為選用功能；啟用後，相關內容會直接傳送到您設定的服務，不會經過 MailMuse 伺服器轉送。

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](../LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-lightgrey.svg)](https://github.com/fxxkmkd/MailMuse/releases/latest)
[![Release](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml/badge.svg)](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/fxxkmkd/MailMuse?label=latest)](https://github.com/fxxkmkd/MailMuse/releases/latest)

**[下載 MailMuse](https://github.com/fxxkmkd/MailMuse/releases/latest)** · Windows 10 / 11 · MIT 授權

## 功能特色

- 以對話串整理郵件，支援本機搜尋、Gmail 風格搜尋條件、鍵盤快捷鍵及可調整的閱讀窗格。
- 支援 Google / Microsoft OAuth 登入，以及 IMAP/SMTP、POP3、Exchange EWS 和 Windows Simple MAPI。
- IMAP IDLE 與 EWS StreamingSubscription 可在伺服器支援時提供更新；不支援推播時會改用輪詢。POP3 使用輪詢。
- 撰寫郵件時自動儲存草稿，支援簽名、寄件別名、附件提醒及 5 秒內撤銷寄送；另有附件中心、本機通訊錄及 EML 匯出。
- 可選 AI 摘要、待辦擷取、回覆草稿和語意搜尋；也支援翻譯、系統語音朗讀與聽寫。
- 首次設定可選擇本機資料加密等級：系統憑據庫自動解鎖、主密碼便攜模式，或閒置 5 分鐘後自動鎖定。
- 介面提供簡體中文、繁體中文、English、日本語、한국어、Français、Deutsch 和 Español。

## 安裝與開始使用

從 [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) 下載 Windows 安裝程式並依照提示安裝。安裝僅適用目前使用者，不需管理員權限。MailMuse 需要 Microsoft Edge WebView2 Runtime；若尚未安裝，安裝程式會提供引導。

1. 首次啟動時選擇介面語言及本機資料加密等級。便攜與嚴格模式需要設定主密碼，請妥善保存。
2. 依服務商登入流程新增帳號，或選擇協定並輸入伺服器資料。一般可使用 IMAP/SMTP；部分服務商要求使用應用程式專用密碼。
3. AI 與翻譯皆為選用功能，可在設定中配置服務商、模型或本機 Ollama。

## 隱私與安全

- 郵件、附件、草稿、帳號憑據與設定會在本機加密保存。此功能保護本機資料，不提供寄件者與收件者之間的 OpenPGP / S/MIME 端對端加密。
- MailMuse 無法重設便攜或嚴格模式的主密碼。若忘記密碼且沒有備份，加密資料便無法復原。匯出的郵件與附件可能未加密。詳見[本機加密與資料流](security.md)。
- AI 與翻譯功能會先取得明確同意，才將所需內容傳送到目前設定的服務。各服務商自行決定其資料處理與保留方式。
- 自動摘要預設關閉；電子郵件地址和部分電話號碼的遮蔽預設開啟，但無法移除所有個人資訊。AI 草稿需由您檢查，絕不會自動寄出。
- Ollama 在本機執行推論。雲端服務請求會直接傳送至您設定的服務商。MailMuse 沒有帳號系統、遙測或雲端同步。

## 郵件協定與限制

- 推播能力取決於伺服器：IMAP 使用 IDLE；EWS 在支援 StreamingSubscription 時可推播，否則會改用輪詢。POP3 不支援推播，也無法同步伺服器端已讀狀態。
- EWS 使用 Basic 驗證，託管服務必須允許此驗證方式。EWS 推播也取決於服務商實作與政策。
- Simple MAPI 僅支援收件匣，需要在本機安裝 Outlook，且 MailMuse 與 Outlook 必須使用相同的 32 位元或 64 位元架構。
- 每封郵件的附件上限為 20 MB；原始郵件檔案上限為 48 MB。
- 定時寄送需要 MailMuse 持續執行；失敗的定時郵件不會自動重試。

MailMuse 目前提供 Windows 10/11 安裝程式。不同服務商的驗證方式、資料夾、推播支援及伺服器政策可能影響可用功能。

## 資料位置

預設資料夾位於應用程式旁邊；若該位置無法寫入，MailMuse 會改用使用者的應用程式資料目錄。啟動前設定 `MAILMUSE_DATA_DIR` 可指定其他位置。備份整個資料目錄前請先關閉 MailMuse；其中含有郵件快取和敏感資訊。解除安裝不會自動刪除該資料夾。

## 文件與開發

- [架構與功能](architecture.md)
- [OAuth 設定](oauth.md)
- [郵件伺服器自動探索](discovery.md)
- [安全、加密與 AI 資料流](security.md)
- [介面指南](ui.md)

前端是 `web/` 中的原生 ES 模組；Rust/Tauri 應用程式位於 `src-tauri/`。可執行以下檢查：

```bash
cargo check --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
node --test web/tests/to-command.test.mjs
```

推送版本標籤後，GitHub Actions 會檢查依賴政策並建置 Windows 安裝程式。

## License

MIT 授權，詳見 [LICENSE](../LICENSE)。