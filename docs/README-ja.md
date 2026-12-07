# MailMuse

**オープンソースのローカル優先メールクライアント。** Rust と Tauri v2 で構築されています。メールとアカウント情報は端末内に保存され、初回設定で選んだセキュリティレベルに応じて暗号化されます。AI は任意機能です。有効にすると、必要な内容は MailMuse のサーバーを経由せず、設定したサービスへ直接送信されます。

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](../LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-lightgrey.svg)](https://github.com/fxxkmkd/MailMuse/releases/latest)
[![Release](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml/badge.svg)](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/fxxkmkd/MailMuse?label=latest)](https://github.com/fxxkmkd/MailMuse/releases/latest)

**[MailMuse をダウンロード](https://github.com/fxxkmkd/MailMuse/releases/latest)** · Windows 10 / 11 · MIT ライセンス

## 主な機能

- メールをスレッドで整理し、ローカル検索、Gmail 形式の検索条件、キーボード操作、調整可能な閲覧ペインを利用できます。
- Google / Microsoft OAuth ログインのほか、IMAP/SMTP、POP3、Exchange EWS、Windows Simple MAPI に対応します。
- サーバーが対応している場合、IMAP IDLE と EWS StreamingSubscription で更新を受信します。非対応の場合はポーリングに切り替わります。POP3 はポーリング方式です。
- 下書きの自動保存、署名、差出人エイリアス、添付忘れの通知、送信後 5 秒以内の取り消しに対応。添付ファイルセンター、ローカル連絡先、EML 書き出しも利用できます。
- 任意の AI 要約、タスク抽出、返信案、意味検索に加え、翻訳、システム音声の読み上げと音声入力を利用できます。
- 初回設定でローカルデータの暗号化方式を選択できます。OS 資格情報による自動ロック解除、マスターパスワード方式、または 5 分間のアイドル後に自動ロックする方式があります。
- UI は簡体字中国語、繁体字中国語、英語、日本語、韓国語、フランス語、ドイツ語、スペイン語に対応します。

## インストールとクイックスタート

[Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) から Windows インストーラーをダウンロードし、画面の案内に従ってください。現在のユーザーだけにインストールされ、管理者権限は不要です。Microsoft Edge WebView2 Runtime が必要です。未導入の場合はインストーラーが導入を案内します。

1. 初回起動時に UI の言語とローカルデータの暗号化レベルを選択します。ポータブルおよび厳格モードではマスターパスワードを設定し、安全に保管してください。
2. サービスのログイン方法でアカウントを追加するか、プロトコルを選んでサーバー情報を入力します。一般的には IMAP/SMTP を使います。サービスによってはアプリ専用パスワードが必要です。
3. AI と翻訳は任意です。設定からサービス、モデル、またはローカル Ollama を指定します。

## プライバシーとセキュリティ

- メール、添付ファイル、下書き、アカウント認証情報、設定は端末上で暗号化されます。これはローカルデータの保護であり、送受信者間の OpenPGP / S/MIME エンドツーエンド暗号化ではありません。
- MailMuse はポータブル／厳格モードのマスターパスワードをリセットできません。パスワードとバックアップがなければ暗号化データを復旧できません。エクスポートしたメールや添付ファイルは暗号化されていない場合があります。[ローカル暗号化とデータフロー](security.md)をご覧ください。
- AI と翻訳は、明示的な同意を得てから必要な内容を現在設定されているサービスへ送信します。データの取り扱いと保存期間は各サービスのポリシーに従います。
- 自動要約は初期状態でオフ、メールアドレスと一部電話番号のマスキングはオンです。ただし、すべての個人情報を除去できるわけではありません。AI の返信案は確認が必要で、自動送信されません。
- Ollama の推論は端末内で実行されます。ホスト型サービスへのリクエストは設定した提供元へ直接送信されます。MailMuse にアカウント登録、テレメトリー、クラウド同期はありません。

## メールプロトコルと制限

- プッシュ通知はサーバーの対応状況によります。IMAP は IDLE、EWS は StreamingSubscription に対応する場合にプッシュし、それ以外はポーリングします。POP3 はプッシュに対応せず、サーバー側の既読状態も同期できません。
- EWS は Basic 認証を使用するため、ホスト型サービスがこの認証方式を許可している必要があります。EWS のプッシュもサービスの実装とポリシーに依存します。
- Simple MAPI は受信トレイのみ対応し、この PC に Outlook が必要です。Outlook と MailMuse は同じ 32-bit または 64-bit である必要があります。
- 添付ファイルは 1 通あたり 20 MB、元メールファイルは 48 MB が上限です。
- 予約送信には MailMuse を起動したままにする必要があります。失敗した予約送信は自動再試行されません。

現在の配布対象は Windows 10/11 です。認証方式、フォルダー、プッシュ機能、サーバーポリシーはサービスごとに異なり、利用できる機能に影響する場合があります。

## データの保存場所

既定のデータフォルダーはアプリケーションの隣に作成されます。書き込みできない場合はユーザーのアプリデータフォルダーに保存されます。起動前に `MAILMUSE_DATA_DIR` を設定すると保存先を変更できます。バックアップ前に MailMuse を終了し、データフォルダー全体を保存してください。メールキャッシュや機密情報が含まれます。アンインストールしても自動削除されません。

## ドキュメントと開発

- [アーキテクチャと機能](architecture.md)
- [OAuth の設定](oauth.md)
- [メールサーバーの自動検出](discovery.md)
- [セキュリティ、暗号化、AI データフロー](security.md)
- [画面ガイド](ui.md)

フロントエンドは `web/` の ES Modules、Rust/Tauri アプリは `src-tauri/` にあります。次のコマンドで確認できます。

```bash
cargo check --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
node --test web/tests/to-command.test.mjs
```

バージョンタグを push すると、GitHub Actions が依存関係ポリシーを確認し、Windows インストーラーをビルドします。

## License

MIT ライセンス。詳細は [LICENSE](../LICENSE) をご覧ください。