# MailMuse

**Un client de messagerie de bureau libre, conçu pour fonctionner localement.** MailMuse est construit avec Rust et Tauri v2. Les messages et les comptes restent sur votre appareil et sont chiffrés selon le niveau choisi lors de la configuration initiale. L’IA est facultative : lorsqu’elle est activée, les données nécessaires sont envoyées directement au service que vous avez configuré, sans passer par un serveur MailMuse.

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Français](README-fr.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](../LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-lightgrey.svg)](https://github.com/fxxkmkd/MailMuse/releases/latest)
[![Release](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml/badge.svg)](https://github.com/fxxkmkd/MailMuse/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/fxxkmkd/MailMuse?label=latest)](https://github.com/fxxkmkd/MailMuse/releases/latest)

**[Télécharger MailMuse](https://github.com/fxxkmkd/MailMuse/releases/latest)** · Windows 10 / 11 · Licence MIT

## Fonctionnalités

- Regroupement des messages en conversations, recherche locale avec opérateurs de type Gmail, raccourcis clavier et volet de lecture ajustable.
- Connexion OAuth Google / Microsoft, ainsi que protocoles IMAP/SMTP, POP3, Exchange EWS et Windows Simple MAPI.
- IMAP IDLE et EWS StreamingSubscription transmettent les mises à jour lorsque le serveur les prend en charge ; sinon, le client utilise l’interrogation périodique. POP3 est interrogé périodiquement.
- Rédaction avec sauvegarde automatique des brouillons, signatures, alias d’expéditeur, rappel de pièce jointe et annulation pendant cinq secondes. Centre des pièces jointes, contacts locaux et export EML inclus.
- Résumés IA, extraction de tâches, brouillons de réponse et recherche sémantique facultatifs ; traduction, lecture vocale et dictée du système également disponibles.
- Choix du chiffrement des données locales lors de la première configuration : déverrouillage via le coffre-fort du système, mode portable avec mot de passe maître ou verrouillage après cinq minutes d’inactivité.
- Interface disponible en chinois simplifié et traditionnel, anglais, japonais, coréen, français, allemand et espagnol.

## Installation et démarrage

Téléchargez un installateur Windows depuis [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest), puis suivez les étapes. L’installation concerne l’utilisateur actuel et ne requiert pas de droits administrateur. Microsoft Edge WebView2 Runtime est nécessaire ; si elle manque, l’installateur vous guidera pour l’installer.

1. Au premier démarrage, choisissez la langue de l’interface et le niveau de chiffrement local. Les modes portable et strict nécessitent un mot de passe maître ; conservez-le en lieu sûr.
2. Ajoutez un compte avec la procédure de connexion du fournisseur, ou choisissez un protocole et saisissez les paramètres du serveur. IMAP/SMTP est le choix courant ; certains fournisseurs exigent un mot de passe d’application.
3. L’IA et la traduction sont facultatives. Configurez un fournisseur, un modèle ou Ollama en local dans les paramètres.

## Confidentialité et sécurité

- Les messages, pièces jointes, brouillons, identifiants de compte et paramètres sont chiffrés sur l’appareil. Cela protège les données locales et ne fournit pas de chiffrement de bout en bout OpenPGP / S/MIME entre correspondants.
- MailMuse ne peut pas réinitialiser le mot de passe maître des modes portable et strict. Sans mot de passe ni sauvegarde, les données chiffrées sont irrécupérables. Les messages ou pièces jointes exportés peuvent ne pas être chiffrés. Consultez [chiffrement local et flux de données](security.md).
- Les fonctions d’IA et de traduction demandent un consentement explicite avant d’envoyer le contenu nécessaire au service configuré. Chaque fournisseur définit ses propres règles de traitement et de conservation.
- Les résumés automatiques sont désactivés par défaut. Le masquage des adresses e-mail et de certains numéros de téléphone est activé, sans garantir la suppression de toutes les données personnelles. Les brouillons IA doivent être vérifiés et ne sont jamais envoyés automatiquement.
- Ollama exécute les modèles localement. Les requêtes aux services hébergés vont directement au fournisseur choisi. MailMuse ne propose ni compte, ni télémétrie, ni synchronisation cloud.

## Protocoles et limites

- Les notifications push dépendent du serveur. IMAP utilise IDLE ; EWS utilise StreamingSubscription lorsqu’il est pris en charge et bascule sinon vers l’interrogation périodique. POP3 ne prend pas en charge le push ni la synchronisation de l’état lu côté serveur.
- EWS utilise l’authentification Basic, qui doit être autorisée par le service hébergé. Le push EWS dépend également de l’implémentation et des règles du fournisseur.
- Simple MAPI ne couvre que la boîte de réception, nécessite Outlook sur ce PC et la même architecture 32 ou 64 bits pour Outlook et MailMuse.
- Les pièces jointes sont limitées à 20 MB par message ; les fichiers de messages bruts à 48 MB.
- L’envoi programmé nécessite que MailMuse reste ouvert. Les échecs ne sont pas réessayés automatiquement.

MailMuse fournit actuellement des installateurs pour Windows 10/11. L’authentification, les dossiers, le push et les règles du serveur varient selon le fournisseur et peuvent limiter certaines fonctions.

## Emplacement des données

Par défaut, le dossier de données se trouve à côté de l’application. S’il n’est pas accessible en écriture, MailMuse utilise le dossier de données applicatives de l’utilisateur. Définissez `MAILMUSE_DATA_DIR` avant le lancement pour choisir un autre emplacement. Fermez MailMuse avant de sauvegarder le dossier entier : il contient le cache des messages et des informations sensibles. La désinstallation ne supprime pas automatiquement ce dossier.

## Documentation et développement

- [Architecture et fonctionnalités](architecture.md)
- [Configuration OAuth](oauth.md)
- [Découverte automatique des serveurs](discovery.md)
- [Sécurité, chiffrement et flux des données IA](security.md)
- [Guide de l’interface](ui.md)

Le frontend est composé de modules ES dans `web/` ; l’application Rust/Tauri se trouve dans `src-tauri/`. Vérifiez le projet avec :

```bash
cargo check --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
node --test web/tests/to-command.test.mjs
```

L’envoi d’un tag de version déclenche GitHub Actions, qui vérifie la politique des dépendances et construit les installateurs Windows.

## Licence

MIT ; voir [LICENSE](../LICENSE).