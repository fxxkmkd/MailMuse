# MailMuse

**An open-source, local-first desktop email client.** Built with Rust and Tauri v2, MailMuse keeps your mail and settings on your device. AI features use a model you choose (bring your own key or run Ollama locally); message content is not sent through a MailMuse server.

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[Download the latest release](https://github.com/fxxkmkd/MailMuse/releases/latest) · Windows 10/11 · Free and open source

## Highlights

- A Gmail-inspired layout with conversation threading, keyboard shortcuts, a collapsible reading pane, and fast local search.
- Sign in with Google or Microsoft, or connect accounts over IMAP/SMTP, POP3, Exchange EWS, and Windows Simple MAPI.
- Live mail updates for IMAP and Exchange, plus notifications for new messages.
- Drafts are saved automatically. Compose with signatures, aliases, attachment reminders, and a short undo-send window.
- Summarize a conversation, extract tasks, draft replies, and search semantically with your own AI provider or local Ollama.
- Translate messages and use system speech for read-aloud and dictation.
- Local contacts, attachment center, message previews, importance labels, and two-way read/star sync.

## Install

Download the `.exe` setup installer from [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) and follow the installer. It installs for the current user and does not require administrator access. Microsoft Edge WebView2 Runtime is required; the installer can help install it if missing.

## Quick start

1. Add an account. Use Google/Microsoft sign-in, or choose a mail provider and enter your email and app password.
2. Optional: open **Settings → AI models** and configure OpenAI, Anthropic, Gemini, Ollama, or an OpenAI-compatible endpoint.
3. Read, compose, translate, and organize mail. AI actions use the currently selected thread.

## Privacy

MailMuse has no account system, telemetry, or cloud sync. Mail and credentials are stored locally. AI requests go directly to the provider you configure; review that provider's privacy terms before use.

## Documentation

- [Architecture and capabilities](architecture.md)
- [OAuth setup](oauth.md)
- [Automatic mail-server discovery](discovery.md)
- [Interface guide](ui.md)

For source builds and development tests, see [From source](../README.md#从源码运行). Licensed under MIT; see [LICENSE](../LICENSE).
