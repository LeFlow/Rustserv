//! Création d'un site en un clic (équivalent du « Quick app » de Laragon).
//!
//! | Modèle    | Outil                                   | Base de données                     |
//! |-----------|-----------------------------------------|-------------------------------------|
//! | WordPress | WP-CLI : `core download/config/install` | MariaDB / MySQL (pas PostgreSQL)    |
//! | Laravel   | `composer create-project laravel/laravel` + `.env` + `artisan migrate` | les 3 moteurs |
//! | Symfony   | `composer create-project symfony/skeleton` + `require webapp` + `.env.local` | les 3 |
//! | Vide      | `index.php` minimal                     | aucune                              |
//!
//! L'appelant (couche app) démarre l'instance de base et décide de l'adresse (HTTPS ou non) ;
//! ici on ne fait que créer. En cas d'échec, le dossier et la base créés sont **retirés** :
//! on ne laisse jamais un site à moitié installé.
//! Les outils tournent avec le PHP du site (php.ini de Rustserv), Composer et WP-CLI étant
//! installés depuis le catalogue s'ils manquent.

use crate::catalog::{Catalog, InstalledPackage, Installer};
use crate::db::Moteur;
use crate::error::{Error, Result};
use crate::migration::run::{self, base_libre, outil, set_env};
use crate::paths::Paths;
use crate::platform;
use crate::services::Stack;
use crate::settings::Settings;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modele {
    Wordpress,
    Laravel,
    Symfony,
    Vide,
}

impl Modele {
    /// Le modèle utilise-t-il une base de données ?
    pub fn avec_base(self) -> bool {
        self != Modele::Vide
    }
}

/// Ce que l'utilisateur a saisi.
#[derive(Debug, Clone, Deserialize)]
pub struct Demande {
    pub nom: String,
    pub modele: Modele,
    /// WordPress : titre du site (défaut : le nom).
    #[serde(default)]
    pub titre: Option<String>,
    /// WordPress : identifiant de l'administrateur (défaut : `admin`).
    #[serde(default)]
    pub admin: Option<String>,
    /// WordPress : mot de passe (défaut : généré).
    #[serde(default)]
    pub mot_de_passe: Option<String>,
    /// WordPress : e-mail de l'administrateur (défaut : `admin@<domaine>`).
    #[serde(default)]
    pub email: Option<String>,
    /// Langue de l'interface (« fr », « en ») : WordPress est installé dans cette langue.
    #[serde(default)]
    pub langue: Option<String>,
}

/// Instance de base de données démarrée par l'appelant.
#[derive(Debug, Clone)]
pub struct BaseCible {
    pub moteur: Moteur,
    pub version: String,
    pub port: u16,
    /// Client en ligne de commande (`mariadb.exe`, `mysql.exe`, `psql.exe`).
    pub client: PathBuf,
}

/// Étapes signalées à l'interface pendant la création.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Etape {
    Outils,
    Base,
    Telechargement,
    Configuration,
    Installation,
}

#[derive(Debug, Clone, Serialize)]
pub struct Resultat {
    pub site: String,
    pub dossier: String,
    pub url: String,
    /// Base créée (nom), si le modèle en utilise une.
    pub base: Option<String>,
    /// WordPress : page d'administration et identifiants.
    pub admin_url: Option<String>,
    pub admin: Option<String>,
    pub mot_de_passe: Option<String>,
}

/// Délais maximaux : un `composer create-project` peut être long sur une connexion lente.
const DELAI_COMPOSER: u64 = 1200;
const DELAI_WP: u64 = 600;

/// Réparation automatique (au démarrage d'Apache) : un WordPress sans .htaccess, comme ceux
/// créés par Rustserv avant cette correction, reçoit le bloc standard ; sinon ses articles
/// sont introuvables (404) sous Apache. Un .htaccess existant n'est jamais modifié.
/// Renvoie les sites réparés.
pub fn reparer_htaccess_wordpress(paths: &Paths, tld: &str) -> Vec<String> {
    let mut repares = Vec::new();
    for s in crate::sites::discover(paths, tld).unwrap_or_default() {
        let f = s.root.join(".htaccess");
        if s.root.join("wp-includes").join("version.php").exists() && !f.exists() {
            match std::fs::write(&f, HTACCESS_WORDPRESS) {
                Ok(()) => repares.push(s.name),
                Err(e) => tracing::warn!(site = %s.name, erreur = %e, ".htaccess de WordPress non écrit"),
            }
        }
    }
    if !repares.is_empty() {
        tracing::info!(sites = ?repares, ".htaccess de WordPress ajouté (permaliens sous Apache)");
    }
    repares
}

/// .htaccess standard de WordPress (permaliens sous Apache).
const HTACCESS_WORDPRESS: &str = "# BEGIN WordPress\r
<IfModule mod_rewrite.c>\r
RewriteEngine On\r
RewriteRule .* - [E=HTTP_AUTHORIZATION:%{HTTP:Authorization}]\r
RewriteBase /\r
RewriteRule ^index\\.php$ - [L]\r
RewriteCond %{REQUEST_FILENAME} !-f\r
RewriteCond %{REQUEST_FILENAME} !-d\r
RewriteRule . /index.php [L]\r
</IfModule>\r
# END WordPress\r
";

/// Le nom est-il utilisable pour un nouveau site (`mon-site` → `mon-site.test`) ?
pub fn verifier_nom(paths: &Paths, nom: &str) -> Result<()> {
    if !crate::sites::valid_name(nom) || nom.chars().any(|c| c.is_ascii_uppercase()) {
        return Err(Error::SiteNomInvalide { nom: nom.into() });
    }
    // Windows ne distingue pas les majuscules : « Blog » existant bloque « blog ».
    if paths.www().join(nom).exists() {
        return Err(Error::SiteExiste { site: nom.into() });
    }
    Ok(())
}

/// Mot de passe aléatoire lisible (sans caractères ambigus), pour l'administrateur WordPress :
/// 16 caractères tirés avec l'aléa cryptographique du système (~92 bits). Le site pouvant être
/// partagé sur Internet, il ne doit pas être devinable (ancienne version : dérivé de l'heure).
pub fn mot_de_passe_aleatoire() -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    // Rejet des octets ≥ 220 (= 4 × 55) : chaque caractère est équiprobable.
    let limite = (256 / ALPHABET.len() * ALPHABET.len()) as u8;
    let mut mdp = String::new();
    let mut octets = [0u8; 64];
    while mdp.len() < 16 {
        getrandom::fill(&mut octets).expect("aléa du système indisponible");
        mdp.extend(octets.iter().filter(|b| **b < limite).map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char).take(16 - mdp.len()));
    }
    mdp
}

/// `DATABASE_URL` de Symfony (Doctrine) pour une instance locale.
pub fn database_url(base: &BaseCible, nom_base: &str) -> String {
    match base.moteur {
        Moteur::Postgresql => {
            format!("postgresql://postgres:@127.0.0.1:{}/{nom_base}?serverVersion={}&charset=utf8", base.port, base.moteur.branche(&base.version))
        }
        Moteur::Mariadb => format!("mysql://root:@127.0.0.1:{}/{nom_base}?serverVersion={}-MariaDB&charset=utf8mb4", base.port, base.version),
        Moteur::Mysql => format!("mysql://root:@127.0.0.1:{}/{nom_base}?serverVersion={}&charset=utf8mb4", base.port, base.version),
    }
}

/// `.env` de Laravel pointé vers l'instance locale. `mariadb` n'est utilisé que si le projet
/// connaît ce pilote (Laravel 11+), sinon `mysql` (compatible).
pub fn env_laravel(env: &str, base: &BaseCible, nom_base: &str, url: &str, pilote_mariadb: bool) -> String {
    let (connexion, utilisateur) = match base.moteur {
        Moteur::Postgresql => ("pgsql", "postgres"),
        Moteur::Mariadb if pilote_mariadb => ("mariadb", "root"),
        _ => ("mysql", "root"),
    };
    let mut t = env.to_string();
    for (cle, valeur) in [
        ("APP_URL", url),
        ("DB_CONNECTION", connexion),
        ("DB_HOST", "127.0.0.1"),
        ("DB_PORT", &base.port.to_string()),
        ("DB_DATABASE", nom_base),
        ("DB_USERNAME", utilisateur),
        ("DB_PASSWORD", ""),
    ] {
        t = set_env(&t, cle, valeur);
    }
    t
}

/// API officielle : dernière version de WordPress et adresse de son archive.
const API_WORDPRESS: &str = "https://api.wordpress.org/core/version-check/1.7/";

/// Adresse de l'archive acceptée : HTTPS, serveur officiel de WordPress uniquement.
pub fn archive_wordpress_valide(url: &str) -> bool {
    url.starts_with("https://downloads.wordpress.org/release/") && url.ends_with(".zip") && !url.contains("..")
}

/// Télécharge la dernière version de WordPress et l'extrait **dans** `dossier` (vide).
/// Fait par Rustserv plutôt que par `wp core download` : WP-CLI décompresse dans le dossier
/// temporaire, où les chemins de WordPress 7 dépassent la limite Windows de 260 caractères,
/// et se rabat sur un `tar` absent du PATH. Ici : HTTPS + SHA-1 publié par wordpress.org
/// (pas de SHA-256 disponible), extraction protégée (« zip slip ») et chemins longs gérés.
async fn telecharger_wordpress(paths: &Paths, client: &reqwest::Client, dossier: &Path) -> Result<String> {
    use sha1::{Digest, Sha1};
    let echec = |d: String| Error::CreationSite { detail: d };
    let api: serde_json::Value = client.get(API_WORDPRESS).send().await.and_then(|r| r.error_for_status()).map_err(|e| echec(format!("{API_WORDPRESS} : {e}")))?
        .json()
        .await
        .map_err(|e| echec(format!("{API_WORDPRESS} : {e}")))?;
    let offre = &api["offers"][0];
    let (version, url) = (offre["version"].as_str().unwrap_or_default(), offre["packages"]["full"].as_str().unwrap_or_default());
    if version.is_empty() || !archive_wordpress_valide(url) {
        return Err(echec(format!("réponse inattendue de {API_WORDPRESS} : {url}")));
    }
    let sha1_publie = client.get(format!("{url}.sha1")).send().await.and_then(|r| r.error_for_status()).map_err(|e| echec(format!("{url}.sha1 : {e}")))?
        .text()
        .await
        .map_err(|e| echec(e.to_string()))?;
    let sha1_publie = sha1_publie.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();

    let archive = paths.tmp().join("downloads").join(format!("wordpress-{version}.zip"));
    std::fs::create_dir_all(archive.parent().unwrap()).map_err(|e| Error::fichier(&archive, e))?;
    let deja = std::fs::read(&archive).ok().filter(|o| hex::encode(Sha1::digest(o)) == sha1_publie);
    if deja.is_none() {
        crate::catalog::download::download_unverified(client, url, &archive, &std::sync::atomic::AtomicBool::new(false), &|_, _| {}).await?;
        let octets = std::fs::read(&archive).map_err(|e| Error::fichier(&archive, e))?;
        let calcule = hex::encode(Sha1::digest(&octets));
        if calcule != sha1_publie {
            let _ = std::fs::remove_file(&archive);
            return Err(Error::HashInvalide { fichier: archive.display().to_string(), attendu: sha1_publie, obtenu: calcule });
        }
    }

    let travail = paths.tmp().join("extract").join(format!("wordpress-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&travail);
    let r = (|| -> Result<()> {
        crate::catalog::extract::extract_zip(&archive, &travail, &[], |_, _| {})?;
        let racine = crate::catalog::extract::content_root(&travail, None, "wordpress.zip")?;
        // Le dossier du site existe (vide) : on y déplace le contenu de « wordpress/ ».
        for e in std::fs::read_dir(&racine).map_err(|e| Error::fichier(&racine, e))?.flatten() {
            let dest = dossier.join(e.file_name());
            std::fs::rename(e.path(), &dest).map_err(|er| Error::fichier(&dest, er))?;
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&travail);
    r?;
    Ok(version.to_string())
}

/// Contenu du site vide.
const INDEX_VIDE: &str = "<?php\n// Point de départ du site : remplacez ce fichier par votre code.\n?>\n<!doctype html>\n<html lang=\"fr\">\n<head><meta charset=\"utf-8\"><title><?= htmlspecialchars(basename(__DIR__)) ?></title></head>\n<body>\n  <h1><?= htmlspecialchars(basename(__DIR__)) ?></h1>\n  <p>PHP <?= PHP_VERSION ?></p>\n</body>\n</html>\n";

/// Lance PHP (`php -c <ini> <args>`) dans `cwd`, avec le PHP du site en tête du PATH
/// (Composer appelle `php` pour ses scripts) et un COMPOSER_HOME portable.
async fn php(paths: &Paths, php: &InstalledPackage, ini: &Path, cwd: &Path, args: &[String], delai: u64) -> Result<String> {
    let mut cmd = tokio::process::Command::new(php.path.join(platform::exe_name("php")));
    cmd.arg("-c")
        .arg(ini)
        .args(args)
        .current_dir(cwd)
        .env("COMPOSER_HOME", paths.tmp().join("composer"))
        .env("COMPOSER_NO_INTERACTION", "1")
        .env("PATH", format!("{};{}", php.path.display(), std::env::var("PATH").unwrap_or_default()))
        .env("PHPRC", ini.parent().unwrap_or(ini))
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    cmd.creation_flags(platform::CREATE_NO_WINDOW);
    let out = tokio::time::timeout(Duration::from_secs(delai), cmd.output())
        .await
        .map_err(|_| Error::CreationSite { detail: format!("délai de {} min dépassé", delai / 60) })?
        .map_err(|e| Error::CreationSite { detail: e.to_string() })?;
    let texte = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        let lignes: Vec<&str> = texte.lines().filter(|l| !l.trim().is_empty()).collect();
        return Err(Error::CreationSite { detail: lignes[lignes.len().saturating_sub(15)..].join("\n") });
    }
    Ok(texte)
}

/// Crée le site. `base` : instance démarrée (obligatoire si le modèle a une base).
/// `url` : adresse du site (https://mon-site.test/…), choisie par l'appelant.
#[allow(clippy::too_many_arguments)]
pub async fn creer(
    paths: &Paths,
    settings: &Settings,
    installer: &Installer,
    catalog: &Catalog,
    demande: &Demande,
    base: Option<&BaseCible>,
    url: &str,
    progression: &(dyn Fn(Etape) + Sync),
) -> Result<Resultat> {
    let nom = demande.nom.as_str();
    verifier_nom(paths, nom)?;
    if demande.modele == Modele::Wordpress && base.is_some_and(|b| b.moteur == Moteur::Postgresql) {
        return Err(Error::WordpressPostgresql { site: nom.into() });
    }
    if demande.modele.avec_base() && base.is_none() {
        return Err(Error::AucuneVersion { id: "mariadb".into() });
    }
    let dossier = paths.www().join(nom);
    std::fs::create_dir_all(&dossier).map_err(|e| Error::fichier(&dossier, e))?;

    let mut base_creee: Option<String> = None;
    let r = etapes(paths, settings, installer, catalog, demande, base, url, &dossier, &mut base_creee, progression)
        .await
        // Erreurs des outils de bases (partagés avec l'import) : présentées comme un échec de création.
        .map_err(|e| match e {
            Error::Migration { detail } => Error::CreationSite { detail },
            e => e,
        });
    if r.is_err() {
        // Retour en arrière : ni dossier ni base à moitié installés.
        let _ = std::fs::remove_dir_all(&dossier);
        if let (Some(b), Some(nom_base)) = (base, &base_creee) {
            let _ = run::supprimer_base(&b.client, b.moteur, b.port, nom_base).await;
        }
    }
    r
}

#[allow(clippy::too_many_arguments)]
async fn etapes(
    paths: &Paths,
    settings: &Settings,
    installer: &Installer,
    catalog: &Catalog,
    demande: &Demande,
    base: Option<&BaseCible>,
    url: &str,
    dossier: &Path,
    base_creee: &mut Option<String>,
    progression: &(dyn Fn(Etape) + Sync),
) -> Result<Resultat> {
    let nom = demande.nom.as_str();
    let mut resultat = Resultat {
        site: nom.into(),
        dossier: dossier.display().to_string(),
        url: url.into(),
        base: None,
        admin_url: None,
        admin: None,
        mot_de_passe: None,
    };
    if demande.modele == Modele::Vide {
        let f = dossier.join("index.php");
        std::fs::write(&f, INDEX_VIDE).map_err(|e| Error::fichier(&f, e))?;
        return Ok(resultat);
    }

    // PHP du site (choisi par l'appelant dans `settings.site_php`) et outils.
    progression(Etape::Outils);
    let installed = installer.installed()?;
    let php_site = Stack::new(paths, settings, &installed).site_php(nom).cloned().ok_or_else(|| Error::AucuneVersion { id: "php".into() })?;
    let ini = crate::php::ensure_php_ini(paths, &php_site.path, &php_site.version, settings)?;
    let outil_id = if demande.modele == Modele::Wordpress { "wp-cli" } else { "composer" };
    let outil = outil(installer, catalog, outil_id).await?;

    // Base de données : nom libre dérivé du nom du site (« mon-site » → « mon_site »).
    progression(Etape::Base);
    let b = base.expect("base vérifiée plus haut");
    let voulu = nom.replace('-', "_");
    let mut existantes = Vec::new();
    for candidat in std::iter::once(voulu.clone()).chain((2..50).map(|k| format!("{voulu}_{k}"))) {
        if !run::base_existe(&b.client, b.moteur, b.port, &candidat).await? {
            break;
        }
        existantes.push(candidat);
    }
    let nom_base = base_libre(&voulu, &existantes);
    run::creer_base(&b.client, b.moteur, b.port, &nom_base).await?;
    *base_creee = Some(nom_base.clone());
    resultat.base = Some(nom_base.clone());

    match demande.modele {
        Modele::Wordpress => {
            let wp = |args: &[&str]| -> Vec<String> {
                let mut a = vec![outil.path.join("wp.phar").display().to_string(), format!("--path={}", dossier.display())];
                a.extend(args.iter().map(|s| s.to_string()));
                a
            };
            progression(Etape::Telechargement);
            // Version anglaise puis traduction : le paquet complet en français n'est publié
            // que quelques jours après chaque nouvelle version de WordPress.
            telecharger_wordpress(paths, installer.client(), dossier).await?;

            progression(Etape::Configuration);
            let hote = format!("--dbhost=127.0.0.1:{}", b.port);
            let dbname = format!("--dbname={nom_base}");
            php(paths, &php_site, &ini, dossier, &wp(&["config", "create", &dbname, "--dbuser=root", "--dbpass=", &hote]), DELAI_WP).await?;

            progression(Etape::Installation);
            let titre = demande.titre.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| nom.to_string());
            let admin = demande.admin.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "admin".into());
            let mdp = demande.mot_de_passe.clone().filter(|t| !t.is_empty()).unwrap_or_else(mot_de_passe_aleatoire);
            let domaine = format!("{nom}.{}", settings.tld);
            let email = demande.email.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| format!("admin@{domaine}"));
            let args = [
                "core".to_string(),
                "install".into(),
                format!("--url={}", url.trim_end_matches('/')),
                format!("--title={titre}"),
                format!("--admin_user={admin}"),
                format!("--admin_password={mdp}"),
                format!("--admin_email={email}"),
                "--skip-email".into(),
            ];
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            php(paths, &php_site, &ini, dossier, &wp(&args), DELAI_WP).await?;
            // Adresses « jolies » (/mon-article/) : nginx les gère déjà ; Apache a besoin du
            // .htaccess, que WP-CLI n'écrit pas (il ne détecte pas mod_rewrite en ligne de
            // commande) : bloc standard de WordPress écrit s'il manque.
            php(paths, &php_site, &ini, dossier, &wp(&["rewrite", "structure", "/%postname%/", "--hard"]), DELAI_WP).await?;
            let htaccess = dossier.join(".htaccess");
            if !htaccess.exists() {
                std::fs::write(&htaccess, HTACCESS_WORDPRESS).map_err(|e| Error::fichier(&htaccess, e))?;
            }
            // Français (sauf interface en anglais) : facultatif (traduction indisponible = site
            // en anglais, pas un échec).
            if demande.langue.as_deref() != Some("en") {
                if let Err(e) = php(paths, &php_site, &ini, dossier, &wp(&["language", "core", "install", "fr_FR", "--activate"]), DELAI_WP).await {
                    tracing::warn!(site = nom, erreur = %e, "traduction française de WordPress non installée");
                }
            }
            resultat.admin_url = Some(format!("{}/wp-admin/", url.trim_end_matches('/')));
            resultat.admin = Some(admin);
            resultat.mot_de_passe = Some(mdp);
        }
        Modele::Laravel | Modele::Symfony => {
            let composer = outil.path.join("composer.phar").display().to_string();
            let paquet = if demande.modele == Modele::Laravel { "laravel/laravel" } else { "symfony/skeleton" };
            progression(Etape::Telechargement);
            // Composer choisit la version la plus récente compatible avec le PHP du site.
            let args = [composer.clone(), "create-project".into(), paquet.into(), dossier.display().to_string(), "--prefer-dist".into(), "--no-interaction".into()];
            php(paths, &php_site, &ini, &paths.www(), &args, DELAI_COMPOSER).await?;

            progression(Etape::Configuration);
            if demande.modele == Modele::Laravel {
                let env = dossier.join(".env");
                let texte = std::fs::read_to_string(&env).map_err(|e| Error::fichier(&env, e))?;
                let pilote_mariadb = std::fs::read_to_string(dossier.join("config").join("database.php")).is_ok_and(|t| t.contains("'mariadb' =>"));
                std::fs::write(&env, env_laravel(&texte, b, &nom_base, url.trim_end_matches('/'), pilote_mariadb)).map_err(|e| Error::fichier(&env, e))?;
                progression(Etape::Installation);
                php(paths, &php_site, &ini, dossier, &["artisan".into(), "migrate".into(), "--force".into(), "--no-interaction".into()], DELAI_WP).await?;
            } else {
                // Application web complète (Twig, Doctrine, formulaires…) au lieu du squelette nu.
                progression(Etape::Installation);
                php(paths, &php_site, &ini, dossier, &[composer, "require".into(), "webapp".into(), "--no-interaction".into()], DELAI_COMPOSER).await?;
                let f = dossier.join(".env.local");
                std::fs::write(&f, format!("DATABASE_URL=\"{}\"\n", database_url(b, &nom_base))).map_err(|e| Error::fichier(&f, e))?;
            }
        }
        Modele::Vide => unreachable!("traité plus haut"),
    }
    Ok(resultat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reparation_du_htaccess_wordpress() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        for s in ["blog", "perso", "laravel"] {
            std::fs::create_dir_all(paths.www().join(s)).unwrap();
        }
        for s in ["blog", "perso"] {
            std::fs::create_dir_all(paths.www().join(s).join("wp-includes")).unwrap();
            std::fs::write(paths.www().join(s).join("wp-includes").join("version.php"), "<?php").unwrap();
        }
        std::fs::write(paths.www().join("perso").join(".htaccess"), "# à moi").unwrap();
        assert_eq!(reparer_htaccess_wordpress(&paths, "test"), ["blog"]);
        assert!(std::fs::read_to_string(paths.www().join("blog").join(".htaccess")).unwrap().contains("RewriteRule . /index.php [L]"));
        assert_eq!(std::fs::read_to_string(paths.www().join("perso").join(".htaccess")).unwrap(), "# à moi", "fichier existant intact");
        assert!(!paths.www().join("laravel").join(".htaccess").exists(), "seulement WordPress");
        assert!(reparer_htaccess_wordpress(&paths, "test").is_empty(), "une seule fois");
    }

    fn base(moteur: Moteur, version: &str, port: u16) -> BaseCible {
        BaseCible { moteur, version: version.into(), port, client: PathBuf::new() }
    }

    #[test]
    fn noms_de_site() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::new(t.path());
        p.ensure_layout().unwrap();
        std::fs::create_dir_all(p.www().join("blog")).unwrap();
        assert!(verifier_nom(&p, "mon-site").is_ok());
        assert!(verifier_nom(&p, "site2").is_ok());
        for ko in ["", "Mon-Site", "mon site", "mon_site", "café", "-site", "site-", "a/b", ".."] {
            assert_eq!(verifier_nom(&p, ko).unwrap_err().code(), "site.nom_invalide", "{ko}");
        }
        assert_eq!(verifier_nom(&p, "blog").unwrap_err().code(), "site.existe");
    }

    #[test]
    fn archive_wordpress_officielle_uniquement() {
        assert!(archive_wordpress_valide("https://downloads.wordpress.org/release/wordpress-7.2.zip"));
        for ko in ["http://downloads.wordpress.org/release/wordpress-7.2.zip", "https://evil.example/release/wordpress.zip", "https://downloads.wordpress.org/release/../x.zip", "https://downloads.wordpress.org/release/wordpress-7.2.tar.gz"] {
            assert!(!archive_wordpress_valide(ko), "{ko}");
        }
    }

    #[test]
    fn mot_de_passe_genere() {
        let a = mot_de_passe_aleatoire();
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric() && !"0O1lI".contains(c)));
    }

    #[test]
    fn database_url_symfony() {
        assert_eq!(database_url(&base(Moteur::Mariadb, "11.4.9", 3306), "blog"), "mysql://root:@127.0.0.1:3306/blog?serverVersion=11.4.9-MariaDB&charset=utf8mb4");
        assert_eq!(database_url(&base(Moteur::Mysql, "8.4.7", 3307), "blog"), "mysql://root:@127.0.0.1:3307/blog?serverVersion=8.4.7&charset=utf8mb4");
        assert_eq!(database_url(&base(Moteur::Postgresql, "17.6", 5432), "blog"), "postgresql://postgres:@127.0.0.1:5432/blog?serverVersion=17&charset=utf8");
    }

    #[test]
    fn env_laravel_selon_le_moteur() {
        let env = "APP_URL=http://localhost\nDB_CONNECTION=sqlite\n# DB_HOST=127.0.0.1\n";
        let t = env_laravel(env, &base(Moteur::Mariadb, "11.4.9", 31104), "blog", "https://blog.test", true);
        assert!(t.contains("APP_URL=https://blog.test\n") && t.contains("DB_CONNECTION=mariadb\n") && t.contains("DB_PORT=31104\n"));
        assert!(t.contains("DB_DATABASE=blog\n") && t.contains("DB_USERNAME=root\n") && t.contains("DB_PASSWORD=\n"));
        assert!(env_laravel(env, &base(Moteur::Mariadb, "11.4.9", 3306), "blog", "u", false).contains("DB_CONNECTION=mysql\n"), "ancien Laravel");
        let pg = env_laravel(env, &base(Moteur::Postgresql, "17.6", 5432), "blog", "u", true);
        assert!(pg.contains("DB_CONNECTION=pgsql\n") && pg.contains("DB_USERNAME=postgres\n"));
    }
}
