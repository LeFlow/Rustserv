<p align="center">
  <img src="img/rustserv_logo_horizontal.png" alt="Rustserv" width="480">
</p>

<p align="center">
  <strong>Environnement de développement web local, portable, pour Windows 10 et 11.</strong><br>
  Une alternative à Laragon et WAMP, écrite en Rust (Tauri 2) et Svelte 5.
</p>

<p align="center">
  <em>Local, portable web development stack for Windows 10/11 — interface available in French and English.</em>
</p>

---

## Pourquoi Rustserv ?

- **Portable** : tout tient dans un seul dossier (programmes, réglages, bases, sites). Rien dans le
  registre, aucun service Windows installé. On peut déplacer le dossier, Rustserv corrige ses chemins.
- **Jamais administrateur** : l'application tourne avec vos droits. Les rares modifications système
  (fichier `hosts`) passent par un petit programme séparé, après confirmation de Windows, et sont réversibles.
- **Plusieurs versions en parallèle** : PHP, MariaDB, MySQL, PostgreSQL et Node.js, choisis site par site.
- **Téléchargements vérifiés** : chaque logiciel vient de sa source officielle, en HTTPS, et son
  empreinte SHA-256 est contrôlée avant installation.

## Fonctionnalités

### Serveurs et langages
- **Nginx** (par défaut) ou **Apache**, configurés automatiquement pour chaque site.
- **PHP** multi-versions (7.4 à 8.6), une version par site, mises à jour en un clic avec reprise du
  `php.ini` et des extensions (retour arrière automatique en cas de problème).
- **Extensions PHP** : activation en un clic, extensions PECL (Xdebug, APCu, Redis, Imagick…),
  profils Laravel / Symfony / WordPress.
- **Bases de données** : MariaDB, MySQL et PostgreSQL, plusieurs versions en même temps, et
  migration d'un site d'un moteur à l'autre (conversion MySQL ↔ PostgreSQL avec les données).
- **Composer**, **Node.js** (LTS), **WP-CLI**, **Adminer** (connexion automatique), **Mailpit**
  (les e-mails envoyés par PHP sont capturés au lieu de partir).

### Sites
- Chaque dossier de `www/` devient un site : `www/monsite` → **http://monsite.test**.
- **HTTPS local** : autorité de certification propre au PC, certificats automatiques (cadenas vert).
- **Création en un clic** : WordPress, Laravel, Symfony ou site vide, base comprise.
- **Sauvegarde / restauration** de la base d'un site (sauvegarde automatique avant chaque opération risquée).
- **Partage sur Internet** : adresse publique temporaire (tunnel Cloudflare, sans compte) pour montrer
  un site à un client ou le tester sur un téléphone.
- **Configuration serveur par site** (équivalent des `sites-enabled` de Laragon), vérifiée avant application.
- **Terminal intégré** dans le dossier du site, avec sa version de PHP, Composer, Node.js et le client de sa base.
- **Débogage** : Xdebug prêt à l'emploi et configuration VS Code générée par site.

### Qualité du code
- Tests **PHPUnit / Pest** ou script lancés sur plusieurs versions de PHP en parallèle, résultats comparés.
- Analyse **PHPCompatibility** et **PHPStan** pour préparer un changement de version.

### Migration
- **Import depuis Laragon et WAMP** : sites et bases copiés, adresses WordPress converties en `.test`.
  Laragon et WAMP ne sont **jamais modifiés** : on peut revenir en arrière à tout moment.

## Prérequis

- Windows 10 ou 11, 64 bits.
- **Microsoft Edge WebView2 Runtime** (déjà présent sur Windows 11 ; sous Windows 10, à installer
  depuis le site de Microsoft s'il manque — Rustserv l'indique au démarrage).
- Le **runtime Visual C++** récent (demandé par PHP, Apache, MariaDB) : Rustserv vérifie sa version
  et donne le lien de téléchargement si besoin.

## Installation

Il n'y a pas encore de version publiée : Rustserv se compile depuis les sources (voir
[Développement](#développement)).

1. Compilez avec `pnpm tauri build`.
2. Créez un dossier qui vous appartient, par exemple `C:\Rustserv` (**pas** dans `Program Files`).
3. Copiez-y `target\release\rustserv.exe` et `target\release\rustserv-helper.exe`.
4. Lancez `rustserv.exe` : l'arborescence est créée au premier lancement.

Pour mettre à jour, recopiez simplement les deux `.exe` : vos sites, bases et réglages restent en place.

## Prise en main

1. **Catalogue** : installez un serveur web, une version de PHP et une base de données.
2. **Services** → « Tout démarrer ».
3. **Sites** → « Nouveau site » (ou créez un dossier dans `www/`), puis acceptez la mise à jour des
   domaines (fenêtre d'autorisation de Windows) pour ouvrir `http://monsite.test`.
4. Facultatif : **Activer le HTTPS** (Windows demande de confirmer l'autorité de certification).

> Rustserv et Laragon / WAMP utilisent les mêmes ports (80, 443, 3306) : ne les faites pas tourner en même temps.

## Dossier portable

```
Rustserv\
├─ rustserv.exe, rustserv-helper.exe
├─ bin\          logiciels téléchargés (non modifiés), une version par dossier
├─ etc\          configurations générées et réglages (rustserv.json, php.ini…)
├─ data\         données des bases (un dossier par moteur et par version)
├─ www\          vos sites
├─ ssl\          autorité de certification locale et certificats
├─ sauvegardes\  sauvegardes SQL des bases, par site
├─ logs\  tmp\   journaux, téléchargements en cours, caches
└─ catalog.json  catalogue des logiciels et de leurs versions
```

## Sécurité

- Tous les services n'écoutent que sur **127.0.0.1** : rien n'est accessible depuis le réseau, sauf
  si vous activez l'option « accès depuis les autres appareils » (pour tester sur un téléphone).
- Les bases de données n'ont **pas de mot de passe** (comme Laragon et WAMP) : c'est un environnement
  de développement, n'y mettez pas de données sensibles réelles.
- Protection contre le *DNS rebinding* (un site malveillant ne peut pas lire vos pages locales ni
  Adminer), fichiers cachés (`.env`, `.git`) jamais servis.
- L'autorité HTTPS locale est limitée aux domaines locaux (`.test`, `.localhost`…) : sa clé ne
  permettrait pas d'usurper un vrai site.
- Un site partagé sur Internet est **public** tant que le partage est actif : arrêtez-le dès que possible.

## Développement

Prérequis : [Rust](https://rustup.rs/) (stable), [Node.js](https://nodejs.org/) et [pnpm](https://pnpm.io/).

| Action | Commande (à la racine) |
|---|---|
| Lancer en développement (rechargement à chaud) | `pnpm tauri dev` |
| Tests du noyau Rust | `cargo test -p rustserv-core` |
| Vérification des types de l'interface | `pnpm check` |
| Version finale (exe portable) | `pnpm tauri build` |

En développement, le dossier portable est `./portable/` (modifiable avec la variable `RUSTSERV_ROOT`).
Niveau de journalisation : variable `RUSTSERV_LOG` (ex. `debug`).

Les tests « réels » téléchargent les vrais logiciels et démarrent les services (ignorés par défaut) :

```
cargo test -p rustserv-core --test pile_reelle -- --ignored --nocapture --test-threads=1
cargo test -p rustserv-core --test reseau -- --ignored --nocapture
```

### Architecture

```
crates/core     bibliothèque sans interface : catalogue, processus, PHP, bases, sites, HTTPS…
crates/app      application Tauri : fenêtre, icône de la zone de notification, commandes
crates/helper   rustserv-helper.exe, lancé avec l'accord de Windows (fichier hosts)
ui/             interface Svelte 5 (TypeScript), textes en français et en anglais
catalog/        catalogue de référence des logiciels
```

Les conventions du projet (erreurs traduites, i18n, points techniques vérifiés) sont détaillées dans
[`CLAUDE.md`](CLAUDE.md).

## Licence

[MIT](LICENSE)
