# MailMuse

**An open-source, local-first desktop email client.** MailMuse is built with Rust and Tauri v2. Mail and account data stay on your device and are encrypted according to the security level you choose during setup. AI is optional; when enabled, relevant content is sent directly to the service you configure, not through a MailMuse server.

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](../LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-lightgrey.svg)](https://github.com/fxxkmkd/MailMuse/releases/latest)
[![Release](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml/badge.svg)](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/fxxkmkd/MailMuse?label=latest)](https://github.com/fxxkmkd/MailMuse/releases/latest)

**[Download MailMuse](https://github.com/fxxkmkd/MailMuse/releases/latest)** · Windows 10 / 11 · MIT licensed

## Features

- Conversation threading, local search with Gmail-style operators, keyboard shortcuts, and an adjustable reading pane.
- Google / Microsoft OAuth sign-in, plus IMAP/SMTP, POP3, Exchange EWS, and Windows Simple MAPI.
- IMAP IDLE and EWS StreamingSubscription provide updates when supported; unsupported push services fall back to polling. POP3 is polled.
- Compose with automatic drafts, signatures, From aliases, attachment reminders, and a five-second undo-send window. Includes an attachment center, local contacts, and EML export.
- Optional AI summaries, task extraction, reply drafts, and semantic search; optional translation, system read-aloud, and dictation.
- Choose local-data encryption during first-run setup: OS credential-store auto-unlock, master-password portable mode, or five-minute idle auto-lock.
- Interface available in Simplified Chinese, Traditional Chinese, English, Japanese, Korean, French, German, and Spanish.

## Install and get started

Download a Windows installer from [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) and follow the prompts. Installation is per-user and does not require administrator rights. MailMuse requires Microsoft Edge WebView2 Runtime; the installer guides you through installing it if needed.

1. On first launch, choose the interface language and local-data encryption level. Portable and strict modes require a master password; keep it safe.
2. Add an account using its sign-in flow, or choose a protocol and enter the server details. IMAP/SMTP is the usual option; some providers require an app-specific password.
3. AI and translation are optional. Configure a provider, model, or local Ollama in Settings.

## Privacy and security

- Mail, attachments, drafts, account credentials, and settings are encrypted on this device. This protects local data; it does not provide OpenPGP / S/MIME end-to-end encryption between correspondents.
- MailMuse cannot reset a portable or strict-mode master password. Without the password or a backup, encrypted data cannot be recovered. Exported messages and attachments may be unencrypted. See [local encryption and data flows](security.md).
- AI and translation features ask for explicit consent before sending the required content to the currently configured service. Each provider controls its own data handling and retention.
- Automatic summaries are off by default. Email-address and partial phone-number redaction are on by default but cannot remove all personal information. AI drafts require your review and are never sent automatically.
- Ollama runs inference locally. Requests to hosted services go directly to the provider you configure. MailMuse has no account system, telemetry, or cloud sync.

## Mail protocols and limitations

- Push depends on the server: IMAP uses IDLE; EWS can push when StreamingSubscription is supported, otherwise it falls back to polling. POP3 has no push and cannot sync server-side read state.
- EWS uses Basic authentication, which must be allowed by the hosted service. EWS push also depends on the provider's implementation and policy.
- Simple MAPI covers the inbox only, requires Outlook on this PC, and requires Outlook and MailMuse to use the same 32-bit or 64-bit architecture.
- Attachments are limited to 20 MB per message; raw message files are limited to 48 MB.
- Scheduled send requires MailMuse to remain running. Failed scheduled sends are not retried automatically.

MailMuse currently provides installers for Windows 10/11. Provider-specific authentication, folders, push support, and server policies can affect available features.

## Data location

The default data folder is beside the application. If that location is not writable, MailMuse falls back to the user's application-data folder. Set `MAILMUSE_DATA_DIR` before launch to choose another location. Close MailMuse before backing up the entire data folder; it contains cached mail and sensitive information. Uninstalling the app does not automatically remove this folder.

## Documentation and development

- [Architecture and capabilities](architecture.md)
- [OAuth setup](oauth.md)
- [Automatic mail-server discovery](discovery.md)
- [Security, encryption, and AI data flows](security.md)
- [Interface guide](ui.md)

The frontend is plain ES modules in `web/`; the Rust/Tauri app is in `src-tauri/`. Run checks with:

```bash
cargo check --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
node --test web/tests/to-command.test.mjs
```

Pushing a version tag triggers GitHub Actions to check dependency policy and build Windows installers.

## License

MIT; see [LICENSE](../LICENSE).