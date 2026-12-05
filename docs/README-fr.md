# MailMuse

**Un client de messagerie de bureau libre et local d’abord.** Développé avec Rust et Tauri v2, MailMuse conserve vos messages et paramètres sur votre appareil. Les fonctions d’IA utilisent le modèle de votre choix (votre propre clé API ou Ollama en local) ; le contenu des messages ne transite pas par un serveur MailMuse.

[简体中文](../README.md) · [繁體中文](README-zh-TW.md) · [English](README-en.md) · [日本語](README-ja.md) · [한국어](README-ko.md) · [Deutsch](README-de.md) · [Español](README-es.md)

[Télécharger la dernière version](https://github.com/fxxkmkd/MailMuse/releases/latest) · Windows 10/11 · Gratuit et libre

## Fonctionnalités

- Une interface inspirée de Gmail, des conversations regroupées, des raccourcis clavier, un volet de lecture repliable et une recherche locale rapide.
- Connexion Google et Microsoft, ainsi que prise en charge d’IMAP/SMTP, POP3, Exchange EWS et Windows Simple MAPI.
- Synchronisation en temps réel pour IMAP et Exchange, avec notifications de nouveaux messages.
- Brouillons enregistrés automatiquement, signatures, alias d’expéditeur, rappel de pièces jointes et annulation d’envoi.
- Résumés, extraction de tâches, brouillons de réponse et recherche sémantique avec le fournisseur IA de votre choix ou Ollama en local.
- Traduction des messages, lecture vocale et dictée par la voix du système.
- Contacts locaux, centre de pièces jointes, aperçu des messages, niveau d’importance et synchronisation bidirectionnelle des états lu/étoilé.

## Installation et démarrage rapide

Téléchargez l’installateur `.exe` depuis [Releases](https://github.com/fxxkmkd/MailMuse/releases/latest), puis suivez les étapes. L’installation est limitée à l’utilisateur actuel et ne requiert pas de droits administrateur. Microsoft Edge WebView2 Runtime est nécessaire ; l’installateur vous aidera à l’installer s’il manque.

1. Ajoutez un compte avec Google/Microsoft ou choisissez un fournisseur et saisissez votre adresse e-mail et votre mot de passe d’application.
2. Facultatif : dans **Paramètres → Modèles IA**, configurez OpenAI, Anthropic, Gemini, Ollama ou un service compatible avec l’API OpenAI.
3. Consultez, rédigez, traduisez et organisez vos e-mails. Les actions IA portent sur la conversation sélectionnée.

## Confidentialité

MailMuse n’a ni compte utilisateur, ni télémétrie, ni synchronisation cloud. Les e-mails et identifiants restent sur l’appareil. Les requêtes IA sont envoyées directement au fournisseur configuré ; consultez ses règles de confidentialité avant utilisation.

## Documentation

- [Architecture et fonctionnalités](architecture.md)
- [Configuration OAuth](oauth.md)
- [Détection automatique des serveurs de messagerie](discovery.md)
- [Guide de l’interface](ui.md)

Licence MIT ; voir [LICENSE](../LICENSE).
