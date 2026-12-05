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

## 使用功能補充說明

### 郵件同步與搜尋

MailMuse 會根據 Message-ID、In-Reply-To、References 標頭整理對話串；缺少標頭時，會以標準化主旨作為備援。IMAP 帳號會維持 IDLE 長連線並增量同步，Exchange 使用可續訂的 StreamingSubscription。POP3 以輪詢方式收信，無法取得伺服器端已讀狀態。清單先讀取較輕量的郵件中繼資料，需要時才載入正文；捲動清單可繼續載入更早郵件。

搜尋在本機執行，支援 Gmail 類似條件，例如 from:、subject:、has:attachment、is:unread、after:、larger:。選用語意搜尋時，只會把候選郵件的寄件者、日期、主旨與摘錄交給你設定的模型。

### 撰寫與管理郵件

撰寫器提供格式工具列、多收件者標籤、依帳號設定的簽名與寄件別名，以及草稿自動儲存。若內文提到附件但沒有選擇檔案，可顯示提醒；寄出後五秒內可撤銷。回覆與全部回覆會依郵件標頭組成收件者，並排除你自己的地址。

附件中心彙整各帳號郵件中的非內嵌附件，可依檔名篩選，不必先找到原始郵件。圖片與 PDF 可在閱讀窗格預覽，其他格式交由系統程式開啟。原始郵件可匯出為 EML 檔。

### AI、翻譯與語音設定

AI 功能為選用。到「設定 → AI 模型」選擇服務商與模型；需要金鑰的服務才填入 API Key，使用功能前可先測試連線。本機 Ollama 可在下載模型後以 http://127.0.0.1:11434 設定。拉取模型會查詢實際設定的服務；建議模型名稱不代表遠端一定有提供該模型。

翻譯有多種可切換後端，包含 Microsoft Edge 翻譯與模型服務。朗讀與聽寫使用作業系統提供的語音服務；可用語音取決於 Windows 已安裝的語言元件。

### 資料位置、備份與隱私

預設使用執行檔旁的資料目錄。啟動前設定 MAILMUSE_DATA_DIR 可改用其他位置。建議在關閉程式後備份整個資料目錄，其中包含本機郵件快取、設定與憑證；解除安裝不會刪除此資料夾。備份可能含有帳號機密，請妥善保管。

MailMuse 不提供雲端同步或帳號復原。若使用雲端 AI 服務，有限的資料會依前述範圍直接送至該服務商，並受其條款與資料保留政策規範。本機 Ollama 在電腦上執行推論，但下載模型仍需要網路。

### 其他限制

目前提供 Windows 10/11 版本。Simple MAPI 僅支援收件匣，而且 Outlook 與 MailMuse 必須同為 32 位元或同為 64 位元。每封郵件附件上限 20 MB，原始郵件上限 48 MB。定時寄送需要 MailMuse 持續開啟；失敗的排程不會自動重試。

## 開發補充

web/ 是原生 ES 模組前端，src-tauri/ 是 Rust/Tauri 應用程式，不需要安裝前端套件或執行打包步驟。推送版本標籤會觸發 Windows 安裝包工作流程；發佈工作流程不會取代本機測試。


## 文件

- [架構與功能](architecture.md)
- [OAuth 設定](oauth.md)
- [郵件伺服器自動探索](discovery.md)
- [介面指南](ui.md)

MIT 授權；詳見 [LICENSE](../LICENSE)。
