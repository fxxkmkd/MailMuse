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

## Guide d’utilisation détaillé

### Synchronisation et recherche

MailMuse regroupe les messages liés en conversations à l’aide des en-têtes Message-ID, In-Reply-To et References, puis utilise le sujet normalisé comme solution de repli. Chaque compte IMAP maintient une connexion IDLE et ne synchronise que les changements. Exchange utilise une StreamingSubscription renouvelable. POP3 est interrogé périodiquement et ne fournit pas l’état lu du serveur. La liste charge d’abord les métadonnées, puis le corps si nécessaire ; le défilement permet de charger les messages plus anciens.

La recherche est locale et comprend les filtres de type Gmail : from:, subject:, has:attachment, is:unread, after: et larger:. La recherche sémantique facultative envoie au modèle choisi uniquement l’expéditeur, la date, l’objet et un extrait des messages candidats.

### Rédaction et gestion des messages

L’éditeur propose la mise en forme, plusieurs destinataires, des signatures et alias d’expéditeur propres à chaque compte, ainsi que l’enregistrement automatique des brouillons. Une alerte peut signaler qu’un message mentionne une pièce jointe sans fichier sélectionné. Un message envoyé peut être annulé pendant cinq secondes. Les réponses et réponses à tous déterminent les destinataires à partir des en-têtes et retirent vos propres adresses.

Le centre des pièces jointes rassemble les fichiers non intégrés aux messages de tous les comptes. Filtrez par nom, puis ouvrez ou enregistrez un fichier sans retrouver le message d’origine. Les images et les PDF sont prévisualisés dans le volet de lecture ; les autres formats s’ouvrent avec une application du système. Le message original peut être exporté au format EML.

### Configuration de l’IA, de la traduction et de la voix

L’IA est facultative. Choisissez le fournisseur et le modèle dans Paramètres → Modèles IA. Saisissez une clé uniquement pour les services qui en ont besoin et testez la connexion avant usage. Pour Ollama en local, démarrez le service à http://127.0.0.1:11434 après avoir téléchargé un modèle. La liste des modèles interroge le service configuré ; un nom suggéré ne garantit pas que le modèle existe chez ce fournisseur.

Plusieurs moteurs de traduction sont disponibles, dont Microsoft Edge et des modèles d’IA. La lecture vocale et la dictée utilisent les composants vocaux de Windows ; les voix disponibles dépendent des langues installées.

### Emplacement des données, sauvegardes et confidentialité

Par défaut, le profil se trouve dans le dossier data à côté de l’exécutable. Définissez MAILMUSE_DATA_DIR avant le lancement pour choisir un autre emplacement. Fermez l’application avant de sauvegarder tout ce dossier : il contient le cache local des messages, les paramètres et les identifiants. La désinstallation conserve le dossier. Une sauvegarde pouvant contenir des secrets, protégez-la.

MailMuse ne propose ni synchronisation cloud ni récupération de compte. Si vous configurez un fournisseur d’IA hébergé, les seules données décrites plus haut lui sont envoyées directement et restent soumises à ses conditions et à sa politique de conservation. Ollama exécute les modèles localement, mais leur téléchargement nécessite une connexion réseau.

### Autres limites

La version distribuée cible Windows 10/11. Simple MAPI ne couvre que la boîte de réception et Outlook doit avoir la même architecture que MailMuse (32 ou 64 bits). Les pièces jointes sont limitées à 20 Mo par message et les messages bruts à 48 Mo. L’envoi programmé nécessite que MailMuse reste ouvert ; un échec n’est pas automatiquement réessayé.

## Notes de développement

Le dossier web/ contient le frontend en modules ES sans étape de compilation ; src-tauri/ contient l’application Rust/Tauri. Aucun paquet frontend n’est à installer. Le workflow de publication construit les installateurs Windows lorsqu’un tag de version est poussé ; il ne remplace pas les tests locaux.


## Documentation

- [Architecture et fonctionnalités](architecture.md)
- [Configuration OAuth](oauth.md)
- [Détection automatique des serveurs de messagerie](discovery.md)
- [Guide de l’interface](ui.md)

Licence MIT ; voir [LICENSE](../LICENSE).
