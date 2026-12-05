# MailMuse

**Ein quelloffener Desktop-E-Mail-Client mit lokalem Fokus.** MailMuse basiert auf Rust und Tauri v2 und speichert E-Mails sowie Einstellungen auf deinem Gerät. KI-Funktionen verwenden ein Modell deiner Wahl (eigener API-Schlüssel oder lokales Ollama); E-Mail-Inhalte werden nicht über einen MailMuse-Server geleitet.

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Español](README-es.md)

[Neueste Version herunterladen](https://github.com/fxxkmkd/MailMuse/releases/latest) · Windows 10/11 · Kostenlos und Open Source

## Funktionen

- Gmail-ähnliche Oberfläche, gruppierte Unterhaltungen, Tastenkürzel, einklappbarer Lesebereich und schnelle lokale Suche.
- Anmeldung mit Google und Microsoft sowie Unterstützung für IMAP/SMTP, POP3, Exchange EWS und Windows Simple MAPI.
- Live-Synchronisierung für IMAP und Exchange mit Benachrichtigungen für neue Nachrichten.
- Automatisch gespeicherte Entwürfe, Signaturen, Absender-Aliase, Anlagenhinweis und Widerruf kurz nach dem Senden.
- Zusammenfassungen, Aufgabenextraktion, Antwortentwürfe und semantische Suche mit deinem KI-Anbieter oder lokalem Ollama.
- Übersetzung, Vorlesen und Diktat mit der Systemstimme.
- Lokale Kontakte, Anlagenübersicht, Nachrichtenvorschau, Wichtigkeitsmarkierungen sowie beidseitige Synchronisierung von Gelesen- und Sternstatus.

## Installation und Schnellstart

Lade den `.exe`-Installer unter [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) herunter und folge den Schritten. Die Installation gilt nur für den aktuellen Benutzer und benötigt keine Administratorrechte. Microsoft Edge WebView2 Runtime wird benötigt; falls sie fehlt, hilft der Installer bei der Installation.

1. Füge ein Konto hinzu: per Google/Microsoft-Anmeldung oder durch Auswahl eines E-Mail-Anbieters und Eingabe deiner Adresse und deines App-Passworts.
2. Optional: Richte unter **Einstellungen → KI-Modelle** OpenAI, Anthropic, Gemini, Ollama oder einen OpenAI-kompatiblen Dienst ein.
3. Lies, verfasse, übersetze und organisiere E-Mails. KI-Aktionen beziehen sich auf den aktuell ausgewählten Gesprächsverlauf.

## Datenschutz

MailMuse hat weder Benutzerkonten noch Telemetrie oder Cloud-Synchronisierung. E-Mails und Zugangsdaten bleiben lokal. KI-Anfragen gehen direkt an den konfigurierten Anbieter; prüfe vor der Nutzung dessen Datenschutzbedingungen.

## Dokumentation

- [Architektur und Funktionen](architecture.md)
- [OAuth einrichten](oauth.md)
- [Automatische Erkennung von Mailservern](discovery.md)
- [Oberflächenhandbuch](ui.md)

MIT-Lizenz; siehe [LICENSE](../LICENSE).
