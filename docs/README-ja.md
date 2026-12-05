# MailMuse

**オープンソースのローカル優先メールクライアント。** Rust と Tauri v2 で構築され、メールと設定はお使いの端末に保存されます。AI 機能では選択したモデル（API キーの持ち込み、またはローカルの Ollama）を利用し、メール本文が MailMuse のサーバーを経由することはありません。

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[最新版をダウンロード](https://github.com/fxxkmkd/MailMuse/releases/latest) · Windows 10/11 · 無料・オープンソース

## 主な機能

- Gmail に似たレイアウト、スレッド表示、キーボードショートカット、折りたたみ可能な閲覧ペイン、高速なローカル検索。
- Google / Microsoft のログインに加え、IMAP/SMTP、POP3、Exchange EWS、Windows Simple MAPI に対応。
- IMAP と Exchange のリアルタイム同期、新着メール通知。
- 下書きの自動保存、署名、差出人エイリアス、添付忘れの確認、送信取り消し。
- 選択した AI サービスまたはローカル Ollama による要約、タスク抽出、返信案作成、意味検索。
- メール翻訳、システム音声による読み上げと音声入力。
- ローカル連絡先、添付ファイルセンター、メールプレビュー、重要度表示、既読・スターの双方向同期。

## インストールとクイックスタート

[Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) から `.exe` インストーラーをダウンロードして実行してください。現在のユーザーだけにインストールされ、管理者権限は不要です。Microsoft Edge WebView2 Runtime が必要です。未導入の場合、インストーラーが導入を案内します。

1. アカウントを追加します。Google / Microsoft でログインするか、メールサービスを選んでメールアドレスとアプリパスワードを入力します。
2. 必要に応じて「設定 → AI モデル」で OpenAI、Anthropic、Gemini、Ollama、または OpenAI 互換サービスを設定します。
3. メールの閲覧、作成、翻訳、整理を始めましょう。AI 操作は現在選択中のスレッドを対象にします。

## プライバシー

MailMuse にアカウント登録、テレメトリー、クラウド同期はありません。メールと認証情報はローカルに保存されます。AI リクエストは設定したプロバイダーへ直接送信されます。利用前に各プロバイダーのプライバシー条件をご確認ください。

## ドキュメント

- [アーキテクチャと機能](architecture.md)
- [OAuth の設定](oauth.md)
- [メールサーバーの自動検出](discovery.md)
- [画面ガイド](ui.md)

MIT ライセンス。詳細は [LICENSE](../LICENSE) をご覧ください。
