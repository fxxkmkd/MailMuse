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

## Ausführlicher Leitfaden

### Synchronisierung und Suche

MailMuse gruppiert zusammengehörige Nachrichten anhand der Header Message-ID, In-Reply-To und References. Fehlen diese, dient der normalisierte Betreff als Ersatz. Jedes IMAP-Konto hält eine IDLE-Verbindung und synchronisiert Änderungen schrittweise. Exchange nutzt eine erneuerbare StreamingSubscription. POP3 wird regelmäßig abgefragt und liefert keinen serverseitigen Gelesen-Status. Die Liste lädt zuerst leichtgewichtige Metadaten und bei Bedarf den Nachrichtentext. Beim Scrollen werden ältere Nachrichten nachgeladen.

Die Suche läuft lokal und unterstützt Gmail-ähnliche Filter wie from:, subject:, has:attachment, is:unread, after: und larger:. Die optionale semantische Suche sendet nur Absender, Datum, Betreff und einen Auszug möglicher Treffer an das konfigurierte Modell.

### Nachrichten verfassen und verwalten

Der Editor bietet Formatierung, mehrere Empfänger, kontospezifische Signaturen und Absender-Aliase sowie automatische Entwurfsspeicherung. Ein Hinweis kann erscheinen, wenn der Text einen Anhang erwähnt, aber keine Datei ausgewählt wurde. Gesendete Nachrichten lassen sich fünf Sekunden lang zurückrufen. Bei Antworten und Allen antworten werden die Empfänger aus den Nachrichten-Headern ermittelt und eigene Adressen entfernt.

Die Anlagenübersicht sammelt nicht eingebettete Dateien aus den Nachrichten aller Konten. Du kannst nach Dateinamen filtern und Anlagen öffnen oder speichern, ohne die ursprüngliche Nachricht zu suchen. Bilder und PDFs lassen sich im Lesebereich anzeigen; andere Formate öffnet eine Systemanwendung. Die Originalnachricht kann als EML exportiert werden.

### KI, Übersetzung und Sprache einrichten

KI ist optional. Wähle unter Einstellungen → KI-Modelle einen Anbieter und ein Modell. Trage einen API-Schlüssel nur ein, wenn der Dienst ihn verlangt, und teste die Verbindung vor der Nutzung. Für lokales Ollama starte den Dienst unter http://127.0.0.1:11434, nachdem du ein Modell heruntergeladen hast. Die Modellliste fragt den konfigurierten Dienst ab; ein vorgeschlagener Name garantiert nicht, dass das Modell dort verfügbar ist.

Für Übersetzungen stehen mehrere Backends zur Wahl, darunter Microsoft Edge und KI-Modelle. Vorlesen und Diktat verwenden die Sprachkomponenten von Windows. Welche Stimmen verfügbar sind, hängt von den installierten Sprachpaketen ab.

### Speicherort, Sicherungen und Datenschutz

Standardmäßig liegt das Profil im data-Ordner neben der ausführbaren Datei. Mit MAILMUSE_DATA_DIR kannst du vor dem Start einen anderen Speicherort festlegen. Schließe MailMuse und sichere den gesamten Datenordner: Er enthält lokale Nachrichten, Einstellungen und Zugangsdaten. Beim Deinstallieren bleibt der Ordner erhalten. Schütze Sicherungen, da sie Geheimnisse enthalten können.

MailMuse bietet keine Cloud-Synchronisierung und keine Kontowiederherstellung. Bei einem gehosteten KI-Anbieter werden die beschriebenen begrenzten Daten direkt an diesen Anbieter gesendet; dessen Bedingungen und Speicherregeln gelten. Lokales Ollama führt die Inferenz auf deinem Gerät aus, benötigt für den Modelldownload jedoch eine Netzwerkverbindung.

### Weitere Einschränkungen

Die derzeitige Ausgabe ist für Windows 10/11 vorgesehen. Simple MAPI umfasst nur den Posteingang; Outlook und MailMuse müssen beide 32- oder beide 64-Bit sein. Anhänge sind auf 20 MB pro Nachricht und Rohdaten auf 48 MB begrenzt. Geplantes Senden funktioniert nur, solange MailMuse läuft. Fehlgeschlagene geplante Nachrichten werden nicht automatisch erneut gesendet.

## Hinweise zur Entwicklung

web/ enthält ein Frontend aus ES-Modulen ohne Build-Schritt; src-tauri/ enthält die Rust/Tauri-Anwendung. Frontend-Pakete müssen nicht installiert oder gebündelt werden. Ein gepushter Versions-Tag startet den Release-Workflow für Windows-Installer. Dieser Workflow ersetzt keine lokalen Tests.


## Dokumentation

- [Architektur und Funktionen](architecture.md)
- [OAuth einrichten](oauth.md)
- [Automatische Erkennung von Mailservern](discovery.md)
- [Oberflächenhandbuch](ui.md)

MIT-Lizenz; siehe [LICENSE](../LICENSE).
