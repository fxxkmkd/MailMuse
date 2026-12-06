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

## Using MailMuse in more detail

### Mail sync and search

MailMuse groups related messages into conversations using Message-ID, In-Reply-To, and References headers, with a normalized subject as a fallback. IMAP sync keeps a long-lived IDLE connection per account and fetches changes incrementally. Exchange uses a renewable StreamingSubscription. POP3 is polled and cannot report server-side read state. The list first loads lightweight message metadata and fetches bodies as needed; scrolling loads older mail.

Search runs locally and understands Gmail-style filters such as from:, subject:, has:attachment, is:unread, after:, and larger:. Semantic search is an optional fallback that sends only candidate sender, date, subject, and excerpt details to your selected model.

### Writing and managing messages

The composer supports rich-text formatting, multiple recipient chips, account-specific signatures and From aliases, and automatic draft saving. A warning can appear when the text mentions an attachment but no file is attached. Sent messages can be undone for five seconds. Replies and reply-all use message headers and remove your own addresses from the recipient list.

The attachment center gathers non-inline attachments from across accounts so you can filter by filename and open or save a file without locating the original message. Images and PDFs can be previewed in the reading pane; other file types open with a system application. The original message can be exported as EML.

### AI and translation setup

AI is optional. Configure a provider and model under Settings → AI models, enter a key only for services that require one, and explicitly consent before mail content can be sent. Consent is tied to that provider and service URL. Automatic summaries are off by default, and email/phone redaction is on by default; redaction is best-effort and does not remove all personal information. Ollama can be configured at http://127.0.0.1:11434 after pulling a model locally. Model discovery queries the configured service; suggested model names are not proof that a remote model is available.

Translation has multiple selectable backends, including Microsoft Edge translation and model-backed options. Mail content is sent only after explicit consent for the selected provider and service URL. Translation sends only the selected text from the current message, not the full thread. Voice read-aloud and dictation use the speech services installed by the operating system. Availability and supported voices depend on the Windows language components.

### Data, backups, and privacy

MailMuse stores its profile beside the executable by default. Set MAILMUSE_DATA_DIR before launching to use another folder. Back up the data folder while the app is closed; it contains your local mail cache, settings, and credentials. Uninstalling the app preserves this folder. Keep backups private because they may contain account secrets.

MailMuse does not provide cloud sync or account recovery. Hosted AI and translation providers receive relevant message content only after you consent, and their own terms and retention policies apply. MailMuse accepts HTTPS or local loopback HTTP for AI/translation service URLs and disables redirects on requests carrying mail content. Local Ollama keeps model inference on your machine, though downloading a model requires network access. See [Security and encryption](security.md) for the full data-flow and encryption details.

### Additional limitations

The app is currently distributed for Windows 10/11. Simple MAPI is limited to the inbox and requires Outlook and MailMuse to use the same 32-bit or 64-bit architecture. Attachment size is limited to 20 MB per message, and raw message files to 48 MB. Scheduled send only runs while MailMuse is open; failed scheduled sends are not retried automatically.

## Development notes

The repository contains a plain ES-module frontend in web/ and the Rust/Tauri application in src-tauri/. There is no frontend package installation or bundling step. The release workflow builds Windows installers when a version tag is pushed; it does not replace running local checks.


## Documentation

- [Architecture and capabilities](architecture.md)
- [OAuth setup](oauth.md)
- [Automatic mail-server discovery](discovery.md)
- [Interface guide](ui.md)

For source builds and development tests, see [From source](../README.md#从源码运行). Licensed under MIT; see [LICENSE](../LICENSE).
