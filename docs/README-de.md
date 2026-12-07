# MailMuse

**Ein quelloffener Desktop-Mailclient mit lokalem Speicher.** MailMuse basiert auf Rust und Tauri v2. E-Mails und Kontodaten bleiben auf Ihrem Gerät und werden entsprechend der Sicherheitsstufe verschlüsselt, die Sie bei der Ersteinrichtung auswählen. KI ist optional. Bei aktivierter Nutzung werden erforderliche Inhalte direkt an den konfigurierten Dienst gesendet, nicht über einen MailMuse-Server.

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](../LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-lightgrey.svg)](https://github.com/fxxkmkd/MailMuse/releases/latest)
[![Release](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml/badge.svg)](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/fxxkmkd/MailMuse?label=latest)](https://github.com/fxxkmkd/MailMuse/releases/latest)

**[MailMuse herunterladen](https://github.com/fxxkmkd/MailMuse/releases/latest)** · Windows 10 / 11 · MIT-Lizenz

## Funktionen

- E-Mails in Unterhaltungen gruppieren, lokal mit Gmail-ähnlichen Suchoperatoren suchen, Tastenkürzel nutzen und den Lesebereich anpassen.
- Anmeldung mit Google / Microsoft OAuth sowie IMAP/SMTP, POP3, Exchange EWS und Windows Simple MAPI.
- IMAP IDLE und EWS StreamingSubscription liefern Aktualisierungen, wenn der Server dies unterstützt; andernfalls wird regelmäßig abgefragt. POP3 wird regelmäßig abgefragt.
- Automatisches Speichern von Entwürfen, Signaturen, Absenderaliasse, Anhang-Erinnerungen und fünf Sekunden Rückgängig-Zeit nach dem Senden. Dazu kommen Anhangübersicht, lokale Kontakte und EML-Export.
- Optionale KI-Zusammenfassungen, Aufgabenextraktion, Antwortentwürfe und semantische Suche sowie Übersetzung, Vorlesen und Spracheingabe des Systems.
- Bei der Ersteinrichtung wählen Sie die Verschlüsselung lokaler Daten: automatische Entsperrung über den Betriebssystem-Tresor, portabler Modus mit Master-Passwort oder automatische Sperre nach fünf Minuten Inaktivität.
- Die Oberfläche ist auf vereinfachtem und traditionellem Chinesisch, Englisch, Japanisch, Koreanisch, Französisch, Deutsch und Spanisch verfügbar.

## Installation und Schnellstart

Laden Sie einen Windows-Installer von [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest) herunter und folgen Sie den Hinweisen. Die Installation gilt nur für den aktuellen Benutzer und benötigt keine Administratorrechte. Microsoft Edge WebView2 Runtime wird benötigt; falls sie fehlt, hilft der Installer bei der Installation.

1. Wählen Sie beim ersten Start die Oberflächensprache und die Verschlüsselungsstufe für lokale Daten. Für den portablen und strikten Modus benötigen Sie ein Master-Passwort. Bewahren Sie es sicher auf.
2. Fügen Sie ein Konto über den Anmeldeablauf des Anbieters hinzu oder wählen Sie ein Protokoll und tragen Sie die Serverdaten ein. Üblicherweise wird IMAP/SMTP verwendet; einige Anbieter verlangen ein App-Passwort.
3. KI und Übersetzung sind optional. Konfigurieren Sie in den Einstellungen einen Anbieter, ein Modell oder Ollama lokal.

## Datenschutz und Sicherheit

- E-Mails, Anhänge, Entwürfe, Zugangsdaten und Einstellungen werden auf dem Gerät verschlüsselt. Das schützt lokale Daten, bietet aber keine OpenPGP- / S/MIME-Ende-zu-Ende-Verschlüsselung zwischen Kommunikationspartnern.
- MailMuse kann ein Master-Passwort im portablen oder strikten Modus nicht zurücksetzen. Ohne Passwort oder Sicherungskopie lassen sich die verschlüsselten Daten nicht wiederherstellen. Exportierte E-Mails und Anhänge können unverschlüsselt sein. Siehe [lokale Verschlüsselung und Datenflüsse](security.md).
- KI- und Übersetzungsfunktionen holen eine ausdrückliche Zustimmung ein, bevor erforderliche Inhalte an den aktuell konfigurierten Dienst gesendet werden. Jeder Anbieter bestimmt seine eigenen Regeln für Verarbeitung und Aufbewahrung.
- Automatische Zusammenfassungen sind standardmäßig ausgeschaltet. Die Maskierung von E-Mail-Adressen und Teilen von Telefonnummern ist eingeschaltet, entfernt aber nicht alle personenbezogenen Daten. KI-Entwürfe müssen geprüft werden und werden nie automatisch versendet.
- Ollama führt Modelle lokal aus. Anfragen an gehostete Dienste gehen direkt an den ausgewählten Anbieter. MailMuse bietet kein Benutzerkonto, keine Telemetrie und keine Cloud-Synchronisierung.

## Mailprotokolle und Einschränkungen

- Push hängt vom Server ab: IMAP verwendet IDLE; EWS kann mit unterstützter StreamingSubscription Push nutzen und fragt andernfalls regelmäßig ab. POP3 unterstützt weder Push noch die Synchronisierung des serverseitigen Gelesen-Status.
- EWS verwendet Basic-Authentifizierung, die der gehostete Dienst zulassen muss. EWS-Push hängt außerdem von Implementierung und Richtlinien des Anbieters ab.
- Simple MAPI unterstützt nur den Posteingang, benötigt Outlook auf diesem PC und dieselbe 32- oder 64-Bit-Architektur für Outlook und MailMuse.
- Anhänge sind auf 20 MB pro Nachricht begrenzt; rohe Nachrichtendateien auf 48 MB.
- Für geplantes Senden muss MailMuse geöffnet bleiben. Fehlgeschlagene geplante Sendungen werden nicht automatisch wiederholt.

Derzeit gibt es Installer für Windows 10/11. Authentifizierung, Ordner, Push und Serverrichtlinien unterscheiden sich je Anbieter und können den Funktionsumfang beeinflussen.

## Speicherort der Daten

Standardmäßig liegt der Datenordner neben der Anwendung. Ist dieser Ort nicht beschreibbar, verwendet MailMuse den AppData-Ordner des Benutzers. Mit `MAILMUSE_DATA_DIR` vor dem Start können Sie einen anderen Speicherort festlegen. Beenden Sie MailMuse vor einer Sicherung und sichern Sie den gesamten Datenordner; er enthält Mailcache und vertrauliche Daten. Bei der Deinstallation wird dieser Ordner nicht automatisch gelöscht.

## Dokumentation und Entwicklung

- [Architektur und Funktionen](architecture.md)
- [OAuth einrichten](oauth.md)
- [Mailserver automatisch erkennen](discovery.md)
- [Sicherheit, Verschlüsselung und KI-Datenflüsse](security.md)
- [Oberflächenhandbuch](ui.md)

Das Frontend besteht aus ES-Modulen in `web/`; die Rust/Tauri-Anwendung liegt in `src-tauri/`. Führen Sie diese Prüfungen aus:

```bash
cargo check --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
node --test web/tests/to-command.test.mjs
```

Ein Versions-Tag löst GitHub Actions aus. Der Workflow prüft die Abhängigkeitsrichtlinien und erstellt Windows-Installer.

## Lizenz

MIT; siehe [LICENSE](../LICENSE).