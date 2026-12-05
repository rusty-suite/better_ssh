# Changelog

Toutes les modifications notables de ce projet sont documentées ici.

Le format suit [Keep a Changelog](https://keepachangelog.com/fr/1.1.0/)
et le projet respecte le [Versionnage sémantique](https://semver.org/lang/fr/) :
`MAJEUR.MINEUR.CORRECTIF`, tags Git `vX.Y.Z` identiques à la version de `Cargo.toml`.

## [Non publié]

## [0.12.2] - 2026-12-04

### Modifié
- Kit Rusty Suite v0.14.0 : la mise à jour automatique sous Linux installe le paquet .deb publié (le binaire brut n'est plus publié).

### Corrigé
- Linux : le logo du programme s'affiche dans le dock et la barre des tâches (identifiant d'application = lanceur du paquet .deb).

## [0.12.1] - 2026-12-04

### Ajouté
- Terminal : **double-clic** sur une ligne pour la sélectionner entière (avec sa suite si elle est coupée) et la copier.
- Terminal : un glissé au-delà du haut ou du bas de la fenêtre fait défiler l'historique et étend la sélection.

### Corrigé
- **Coller à une invite de mot de passe** (sudo, su, phrase secrète) : Ctrl+V colle au lieu d'envoyer ^V, le texte part sans marqueurs « bracketed paste » ni saut de ligne final (on valide soi-même).
- Fichiers glissés dans l'explorateur SFTP : ils allaient à la racine. L'explorateur s'ouvre maintenant dans le **dossier courant du terminal** (lu dans l'invite `utilisateur@hôte:chemin$`), sinon dans le dossier personnel, et les fichiers vont dans le dossier affiché.
- La question « fichiers déjà présents » apparaissait à tort pour un fichier neuf : le même dépôt était envoyé deux fois (deux passes d'affichage) et la seconde vérification trouvait le fichier tout juste envoyé.
- Sélection à la souris dans le terminal : elle **suit le texte quand on fait défiler** l'historique (et se copie entière, même partie de l'écran) ; le point de départ est pris là où le bouton est enfoncé, à la frontière entre deux caractères la plus proche (un caractère de décalage auparavant).

## [0.12.0] - 2026-12-04

### Ajouté
- Glisser-déposer vers l'explorateur SFTP : si des fichiers **existent déjà** à destination, une question les liste et propose « Écraser », « Ignorer les existants » ou « Annuler » ; rien n'est remplacé sans accord.
- **Barre d'envoi animée** sous l'explorateur : vérification préalable, puis fichier en cours, nombre de fichiers et octets envoyés (même pendant un gros fichier).

## [0.11.0] - 2026-12-03

### Ajouté
- Explorateur SFTP : **fichiers cachés** (`.env`, `.gitignore`…) masqués par défaut, affichés avec le bouton œil ou Ctrl+H ; la barre d'état indique combien sont masqués.

### Corrigé
- Envoi de fichiers : un fichier qui n'existait pas encore sur le serveur n'était pas créé (échec « No such file ») et un fichier remplacé par un plus court gardait la fin de l'ancien contenu. Les fichiers sont maintenant créés ou vidés avant l'écriture, puis fermés avant d'annoncer l'envoi.
- Terminal : des caractères disparaissaient en éditant une commande (historique, flèches) : le curseur cachait la lettre sous lui et les lettres tracées en bloc pouvaient glisser et se chevaucher. Chaque caractère est maintenant tracé à sa case, et la lettre sous le curseur reste lisible.
- Historique des commandes : choisir une commande remplace la ligne en cours au lieu de s'y ajouter.

## [0.10.0] - 2026-12-02

### Ajouté
- Explorateur SFTP : **dossiers** entiers. Un dossier glissé depuis l'explorateur du système est envoyé avec tout son contenu, l'arborescence est recréée sur le serveur ; clic droit sur un dossier distant « Télécharger » : il est recréé en local avec tout son contenu. Liens symboliques non suivis, noms dangereux (`..`, `/`) refusés, profondeur bornée.

### Corrigé
- Terminal : après avoir créé ou renommé un dossier dans l'explorateur (ou modifié le chemin), le premier caractère tapé dans le terminal n'apparaissait pas. Le champ rend maintenant le focus aussitôt, et le terminal reprend le clavier dès qu'un champ disparaît, quel qu'il soit.

### Modifié
- Kit de la suite v0.9.0 : une mise à jour non signée par Rusty Suite est refusée.

## [0.9.1] - 2026-12-01

### Corrigé
- Terminal : Ctrl+X, Ctrl+C et Ctrl+V arrivent de nouveau à la console (nano, vim, interruption) ; egui les transformait en Couper / Copier / Coller.
- Terminal : Ctrl+W, Ctrl+R et F2 à F5 sont laissés à la console quand une session est ouverte (recherche de nano, effacement de mot et recherche de bash, htop, mc).
- Terminal : les dernières lignes (barre d'état et aide de nano) ne sont plus coupées quand la vue des dossiers est ouverte.
- Vue des dossiers : barre d'outils sur deux lignes (le filtre ne chevauche plus les boutons) ; favoris et légende défilent si la fenêtre est basse.

### Modifié
- Raccourcis du programme en Ctrl+Maj quand une session est ouverte : Ctrl+Maj+T (nouvelle connexion), Ctrl+Maj+W (fermer), Ctrl+Maj+E (dossiers), Ctrl+Maj+M (moniteur), Ctrl+Maj+S (snippets), Ctrl+Maj+N (scan réseau), Ctrl+Maj+R (historique local). Les touches courtes restent valables sur la page d'accueil.

## [0.9.0] - 2026-11-30

### Modifié
- Recherche des mises à jour à chaque démarrage (et non plus une fois par jour) : une nouvelle version est proposée dès le lancement suivant (kit rusty_kit v0.7.0).

### Ajouté
- Connexion série (port COM) : liste des ports détectés (adaptateur USB, Bluetooth) avec saisie
  libre et actualisation, vitesse (liste ou valeur libre), bits de données, parité, bits d'arrêt,
  contrôle de flux (XON/XOFF, RTS/CTS), fin de ligne envoyée par Entrée (CR, LF, CR+LF) et écho
  local. Les derniers réglages sont mémorisés ; « Reconnecter » rouvre le même port.
- Vue des dossiers (SFTP) : glisser-déposer. Fichiers glissés depuis l'explorateur du
  système : zone de dépôt allumée et dossier de destination indiqué, envoi au relâchement
  (la vue s'ouvre d'elle-même pendant le survol d'une session SSH). Éléments de la liste
  glissés sur un dossier : déplacés, avec un aperçu sous le pointeur et le dossier encadré.
- Bouton « Vue des dossiers (F2) » dans la barre des sessions.

### Modifié
- Mise à jour : animation de travail pendant le téléchargement et l'installation, fenêtre maintenue ouverte (kit rusty_kit v0.6.0).

## [0.8.0] - 2026-11-30

### Corrigé
- Kit rusty_kit v0.5.1 : un fichier de réglages illisible est sauvegardé avant d'être remplacé.
- Le mot de passe saisi n'était pas conservé quand aucune clé maître n'était renseignée.
- Données préservées à la mise à jour : un `vault.toml`, `config.toml` ou `profiles.toml` illisible n'est plus remplacé par des valeurs par défaut ; une copie `<nom>.bak-<date>` est conservée et un avertissement est affiché. Un profil invalide n'empêche plus de lire les autres.
- Champs absents des anciens fichiers (profils, réglages) pris en charge par des valeurs par défaut ; écritures des fichiers de données atomiques ; copie unique avant la migration du coffre v1.

### Ajouté
- Profil non verrouillé : sans mot de passe maître, les mots de passe et phrases secrètes sont quand même enregistrés (chiffrés par une clé liée à l'utilisateur : DPAPI sous Windows, fichier 0600 ailleurs) et utilisés pour se connecter. Un bandeau non bloquant l'indique et propose de définir un mot de passe maître ; le passage verrouillé / non verrouillé est sans perte (copie `vault.toml.bak-…` conservée).
- Champ mot de passe : huit points fixes indiquent qu'un secret est déjà enregistré (sans le déchiffrer ni révéler sa longueur) ; le laisser intact ne le réécrit pas, et un bouton « Effacer » le supprime.

## [0.7.0] - 2026-11-29

### Modifié
- Kit Rusty Suite mis à jour en v0.5.0.
- Vérification des mises à jour sans API GitHub, au plus une fois par 24 h, avec un bouton « Vérifier maintenant » dans les Préférences.

### Corrigé
- Connexion SSH refusée malgré des identifiants corrects : le mot de passe est désormais aussi présenté en `keyboard-interactive` (serveurs OpenSSH/PAM qui désactivent `password`), la demande `none` qui bloquait cette méthode avec russh 0.45 n'est plus envoyée en premier.
- Hôte, utilisateur et port nettoyés avant connexion (espaces, retours à la ligne, `user@hôte`, `hôte:port`, IPv6 entre crochets) ; la résolution et la connexion TCP essaient toutes les adresses (IPv6 et IPv4).
- Clé privée : la phrase secrète (enregistrée dans le coffre) est enfin utilisée ; clés RSA signées en `rsa-sha2-512` puis `rsa-sha2-256` ; authentification par agent SSH (Unix et Windows).
- Vérification de la clé d'hôte (`known_hosts`) : approbation de l'empreinte à la première connexion, refus net si la clé change (plus d'acceptation silencieuse).
- Messages d'erreur précis et traduits : DNS, connexion refusée, délai, négociation, clé d'hôte modifiée, phrase secrète, méthodes d'authentification essayées.
- Une clé maître de coffre erronée n'écrase plus le coffre et ne lance plus de connexion avec des champs vides.
- Terminal : taille du PTY calculée depuis le widget et `window-change` au redimensionnement, Entrée envoyée en CR, tabulations sur 8 colonnes, séquences CSI terminées par `~`, effacement de ligne `K`, couleurs 256 / vraies couleurs / fonds, saisie des mots de passe masquée et exclue de l'historique.
- Le logo d'en-tête suit le travail réel (connexion, SFTP, scan réseau) : jaune, puis vert ou rouge.

### Modifié
- Terminal réécrit autour d'un vrai émulateur à grille (crate `vt100`) : écran alternatif (vim, nano, htop, less, top), régions de défilement, curseur, historique de défilement à la molette, mode curseur d'application, collage protégé (bracketed paste), caractères larges, 256 couleurs et vraies couleurs, gras / souligné / inverse. Chaque touche part immédiatement vers le serveur (flèches, Début/Fin, Page, F1-F12, Ctrl, Alt, Tab, Échap). Sélection à la souris, copier (Ctrl+Maj+C, ou Ctrl+C avec une sélection), coller (Ctrl+Maj+V, Maj+Inser, clic droit). L'historique des commandes (Ctrl+R) insère le texte dans le terminal ; rien de ce qui est tapé à une invite de mot de passe n'y est enregistré.

### Ajouté
- Bouton « Reconnecter » dans la barre d'état pour une session terminée.
- Champ « Phrase secrète de la clé » pour les profils à clé privée.
- Tests d'intégration contre un serveur SSH en mémoire (mot de passe, keyboard-interactive, ed25519, RSA, clé chiffrée, TOFU, erreurs réseau, PTY).

- Le statut final des chargements (point vert ou rouge du scan réseau) reste visible 1 s avant de disparaître.

## [0.6.0] - 2026-11-29

### Ajouté
- Nouvelle icône de l'application (fenêtre et exécutable Windows, `icon.ico` généré par `build.rs`).
- Réglage « Rechercher les mises à jour » dans la fenêtre Préférences.

### Modifié
- Kit Rusty Suite mis à jour en v0.4.0.
- Anciens fichiers `assets/icon.png` et `assets/icon.ico` remplacés par `assets/img/logo-app-*.png`.

### Corrigé
- Après une mise à jour, la nouvelle version se relance correctement (rusty_kit v0.4.0).

## [0.5.0] - 2026-11-29

### Modifié

- Renommage de l'application : BetterSSH (`betterssh`) devient **Rusty BSSH** (`rusty_bssh`).
- Nouveaux noms de fichiers de téléchargement : `rusty_bssh.exe` (Windows) et `rusty_bssh-linux-x86_64` (Linux) ; le dépôt devient `rusty-suite/rusty_bssh` (les anciennes URL sont redirigées par GitHub).
- Le dossier de données portable `better_ssh-data` est renommé automatiquement en `rusty_bssh-data` au premier lancement : profils, réglages et langues sont conservés.

## [0.4.1] - 2026-11-29

### Corrigé
- Kit rusty_kit v0.3.4 : le champ chemin ne bloque plus la sélection des autres champs.

### Modifié
- Barre du haut conforme à la charte : le bouton À propos n'est plus dans la barre des
  sessions, il est dans la fenêtre Paramètres (bouton du kit).

## [0.4.0] - 2026-11-28

### Ajouté
- Interface selon la charte Rusty Suite (rusty_kit) : en-tête avec logo, bouton Langue
  et Paramètres, barre d'état commune (réseau, langues, mise à jour, version).
- Fenêtres communes Langue, À propos et Mise à jour.
- Mise à jour intégrée : téléchargement vérifié (SHA-256), retour automatique à la
  version précédente si la nouvelle ne démarre pas.
- Programme portable : données dans `better_ssh-data` à côté de l'exécutable.
- Instance unique : un second lancement ramène la fenêtre ouverte.

### Modifié
- Thème sombre, polices (Inter, JetBrains Mono) et icônes de la charte ; le choix
  clair/sombre est retiré.
- Langues gérées par la bibliothèque commune ; le choix de langue précédent est repris.
- Le dossier `~/.betterssh` reste utilisé s'il contient déjà des profils, une
  configuration ou un coffre ; un dossier `better_ssh-data` à côté de l'exécutable
  l'emporte toujours.
- Scan réseau, snippets et À propos dans la barre des sessions.
- Fenêtre centrée de 560 pt de haut (écran 1080p à 150 %) ; Préférences et dialogue
  de connexion défilent au besoin.
- Textes sans emoji décoratifs ni tirets cadratins.

### Supprimé
- Ancienne fenêtre de langues et section À propos des Préférences (remplacées par
  les fenêtres communes).

## [0.3.0] - 2026-11-28

### Modifié
- Licence : GNU GPL v3 ou ultérieure (`GPL-3.0-or-later`) à la place de PolyForm Noncommercial 1.0.0. Le programme devient un logiciel libre, utilisable par tous.

## [0.2.0] - 2026-11-27

### Ajouté
- Interface entièrement traduite dans les 7 langues (EN, FR, DE, IT, CH-fr, CH-de, CH-it) :
  barre de statut, préférences, à propos, scanner réseau, snippets, moniteur système,
  terminal, dialogues Telnet et de connexion depuis le scan.
- Messages de session (connexion, fin, erreurs, opérations SFTP) traduits.
- Tests garantissant que toutes les langues ont les mêmes clés.
- Binaire Linux x86_64 publié avec la release.

### Modifié
- Un fichier de langue téléchargé ou local incomplet est complété par la version
  intégrée de sa langue, puis par l'anglais.
- Tailles de fichier affichées avec les unités de la langue active.
- Licence déclarée : PolyForm Noncommercial 1.0.0 (comme le fichier de licence du dépôt).

### Corrigé
- Fonctionnalités perdues lors d'un merge (mai 2026) rétablies : explorateur SFTP complet
  (navigation, menu contextuel, renommage, vue grille / liste), vault chiffré (adresse,
  utilisateur, historique, vérification de la clé maître), téléchargement et choix des
  langues, historique du terminal.
- La fenêtre de profil perdait le focus à la première lettre saisie dans « Nom ».
- Dates de l'explorateur SFTP fausses (années bissextiles et longueurs de mois ignorées).
- Le titre de la fenêtre de langue restait « Language / Langue ».

## [0.1.0] - 2026-04-20

Première pré-release publique (tag historique `Win_&_Linux`).

[Non publié]: https://github.com/rusty-suite/better_ssh/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/rusty-suite/better_ssh/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/rusty-suite/better_ssh/compare/Win_%26_Linux...v0.2.0
[0.1.0]: https://github.com/rusty-suite/better_ssh/releases/tag/Win_%26_Linux
