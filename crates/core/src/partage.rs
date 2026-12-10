//! Partage temporaire d'un site sur Internet : « tunnel rapide » Cloudflare (`cloudflared`,
//! sans compte), adresse publique aléatoire `https://<mots>.trycloudflare.com`.
//!
//! - Le tunnel envoie `Host: <site>.<tld>` : la requête arrive au bon site sans changer la
//!   configuration. L'adresse publique arrive dans `X-Forwarded-Host` ; les gabarits nginx et
//!   Apache la donnent à PHP (`HTTP_HOST`, `HTTPS=on`, port 443) pour les seules adresses
//!   `*.trycloudflare.com` : Laravel, Symfony… génèrent alors des liens publics.
//! - WordPress impose son adresse enregistrée (redirection) : un module « must-use »
//!   temporaire (`wp-content/mu-plugins/rustserv-partage.php`) la remplace pendant le partage,
//!   pour les visites venant du tunnel uniquement. Il est retiré à l'arrêt.
//! - Processus dans un Job Object : il s'arrête avec Rustserv, même en cas de plantage.
//! - `USERPROFILE` = `tmp/cloudflared` : une configuration personnelle de cloudflared
//!   (`~/.cloudflared/config.yml`) empêcherait le tunnel rapide.

use crate::error::{Error, Result};
use crate::{platform, Paths};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Délai maximal pour obtenir l'adresse publique.
const DELAI: std::time::Duration = std::time::Duration::from_secs(60);

/// Nom du module WordPress temporaire.
const MODULE_WP: &str = "rustserv-partage.php";

const CONTENU_MODULE_WP: &str = r#"<?php
/*
 * Rustserv : partage temporaire de ce site sur Internet.
 * Ce fichier est retiré automatiquement à l'arrêt du partage. Il n'agit que pour les visites
 * arrivant par le tunnel (adresse *.trycloudflare.com) : le site local n'est pas modifié.
 */
if (preg_match('/^[a-z0-9-]+\.trycloudflare\.com$/', $_SERVER['HTTP_HOST'] ?? '')) {
    $rustserv_public = 'https://' . $_SERVER['HTTP_HOST'];
    // Adresse locale enregistrée : domaine et port éventuel (http://site.test:8080).
    $rustserv_url = parse_url(get_option('home'));
    $rustserv_local = ($rustserv_url['host'] ?? '') . (isset($rustserv_url['port']) ? ':' . $rustserv_url['port'] : '');
    $_SERVER['HTTPS'] = 'on';
    if ($rustserv_local !== '') {
        $rustserv_remplacer = function ($texte) use ($rustserv_public, $rustserv_local) {
            if (!is_string($texte)) {
                return $texte;
            }
            $echappe = str_replace('/', '\/', $rustserv_public);
            return str_replace(
                ['https://' . $rustserv_local, 'http://' . $rustserv_local, 'https:\\/\\/' . $rustserv_local, 'http:\\/\\/' . $rustserv_local],
                [$rustserv_public, $rustserv_public, $echappe, $echappe],
                $texte
            );
        };
        // Adresse du site (le chemin éventuel, ex. /blog, est conservé).
        add_filter('option_home', $rustserv_remplacer, 99);
        add_filter('option_siteurl', $rustserv_remplacer, 99);
        // Adresses absolues enregistrées dans les contenus, thèmes et extensions.
        ob_start($rustserv_remplacer);
        add_filter('wp_redirect', $rustserv_remplacer, 99);
    }
}
"#;

/// Partage en cours (tunnel vivant tant que la valeur existe).
pub struct Partage {
    pub site: String,
    pub url: String,
    /// Horodatage Unix du démarrage.
    pub depuis: u64,
    child: tokio::process::Child,
    /// Fermer le Job arrête cloudflared.
    _job: platform::JobObject,
    module_wp: Option<PathBuf>,
}

impl Drop for Partage {
    fn drop(&mut self) {
        if let Some(m) = &self.module_wp {
            let _ = std::fs::remove_file(m);
        }
        let _ = self.child.start_kill();
    }
}

/// Partages actifs, par site.
#[derive(Default)]
pub struct Partages(Mutex<HashMap<String, Partage>>);

/// État d'un partage pour l'interface.
#[derive(Debug, Clone, serde::Serialize)]
pub struct EtatPartage {
    pub site: String,
    pub url: String,
    pub depuis: u64,
}

impl Partages {
    /// Partages vivants (ceux dont le processus s'est arrêté sont retirés).
    pub fn lister(&self) -> Vec<EtatPartage> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, p| matches!(p.child.try_wait(), Ok(None)));
        let mut v: Vec<_> = m.values().map(|p| EtatPartage { site: p.site.clone(), url: p.url.clone(), depuis: p.depuis }).collect();
        v.sort_by(|a, b| a.site.cmp(&b.site));
        v
    }

    pub fn ajouter(&self, p: Partage) -> EtatPartage {
        let e = EtatPartage { site: p.site.clone(), url: p.url.clone(), depuis: p.depuis };
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(p.site.clone(), p);
        e
    }

    /// Arrête le partage d'un site (sans effet s'il n'y en a pas).
    pub fn arreter(&self, site: &str) {
        let p = self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(site);
        drop(p);
    }

    pub fn tout_arreter(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

fn echec(detail: impl Into<String>) -> Error {
    Error::Partage { detail: detail.into() }
}

/// Adresse publique dans une ligne du journal de cloudflared.
pub fn adresse_publique(ligne: &str) -> Option<String> {
    for (i, _) in ligne.match_indices("https://") {
        let reste = &ligne[i + 8..];
        let hote: String = reste.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.').collect();
        if let Some(nom) = hote.strip_suffix(".trycloudflare.com") {
            if !nom.is_empty() && nom != "api" && !nom.contains('.') {
                return Some(format!("https://{hote}"));
            }
        }
    }
    None
}

fn maintenant() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Démarre le tunnel vers `http://127.0.0.1:<port_http>` pour `<site>.<tld>` et attend son
/// adresse publique. Le serveur web doit tourner.
pub async fn demarrer(paths: &Paths, cloudflared: &Path, site: &str, tld: &str, port_http: u16) -> Result<Partage> {
    if !crate::sauvegarde::site_valide(site) || !paths.www().join(site).is_dir() {
        return Err(echec(format!("site inconnu : {site}")));
    }
    let maison = paths.tmp().join("cloudflared");
    std::fs::create_dir_all(&maison).map_err(|e| Error::fichier(&maison, e))?;
    let journal_f = paths.logs().join(format!("partage-{site}.log"));
    let mut cmd = tokio::process::Command::new(cloudflared);
    cmd.args(["tunnel", "--no-autoupdate", "--url", &format!("http://127.0.0.1:{port_http}"), "--http-host-header", &format!("{site}.{tld}")])
        .env("USERPROFILE", &maison)
        .env("HOME", &maison)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let job = platform::JobObject::new().map_err(|e| echec(e.to_string()))?;
    let mut child = platform::spawn_in_job(&job, &mut cmd).map_err(|e| echec(format!("{}: {e}", cloudflared.display())))?;
    let stderr = child.stderr.take().ok_or_else(|| echec("sortie de cloudflared indisponible"))?;
    let mut lignes = BufReader::new(stderr).lines();
    let mut journal = tokio::fs::File::create(&journal_f).await.map_err(|e| Error::fichier(&journal_f, e))?;
    let mut lu = Vec::new();

    // L'adresse est annoncée avant que le tunnel soit connecté : on attend aussi la ligne
    // « Registered tunnel connection ». Sinon une visite trop rapide reçoit « nom inconnu »,
    // et Windows garde cette réponse négative en cache plusieurs minutes.
    let attente = async {
        let mut url = None;
        while let Ok(Some(l)) = lignes.next_line().await {
            let _ = journal.write_all(format!("{l}\r\n").as_bytes()).await;
            if url.is_none() {
                url = adresse_publique(&l);
            }
            let connecte = l.contains("Registered tunnel connection");
            lu.push(l);
            if connecte && url.is_some() {
                return url;
            }
        }
        None
    };
    let url = match tokio::time::timeout(DELAI, attente).await {
        Ok(Some(u)) => u,
        Ok(None) => return Err(echec(format!("cloudflared s'est arrêté :\n{}", lu.iter().rev().take(8).rev().cloned().collect::<Vec<_>>().join("\n")))),
        Err(_) => return Err(echec("pas d'adresse publique après 60 s (connexion à Cloudflare impossible ?)")),
    };
    // La suite du journal est recopiée en arrière-plan (diagnostic).
    tokio::spawn(async move {
        while let Ok(Some(l)) = lignes.next_line().await {
            let _ = journal.write_all(format!("{l}\r\n").as_bytes()).await;
        }
    });

    let dossier = paths.www().join(site);
    let module_wp = if dossier.join("wp-includes").join("version.php").exists() {
        let dir = dossier.join("wp-content").join("mu-plugins");
        let f = dir.join(MODULE_WP);
        std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&f, CONTENU_MODULE_WP)).map_err(|e| Error::fichier(&f, e))?;
        Some(f)
    } else {
        None
    };
    tracing::info!(site, %url, "site partagé sur Internet");
    Ok(Partage { site: site.into(), url, depuis: maintenant(), child, _job: job, module_wp })
}

/// Modules WordPress laissés par un arrêt brutal de Rustserv : retirés au démarrage.
pub fn nettoyer(paths: &Paths) {
    let Ok(sites) = std::fs::read_dir(paths.www()) else { return };
    for s in sites.flatten() {
        let f = s.path().join("wp-content").join("mu-plugins").join(MODULE_WP);
        if f.exists() && std::fs::read_to_string(&f).is_ok_and(|t| t.contains("Rustserv : partage temporaire")) {
            let _ = std::fs::remove_file(&f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adresse_dans_le_journal() {
        let l = "2026-12-10T05:00:00Z INF |  https://indicates-captured-template-outside.trycloudflare.com                              |";
        assert_eq!(adresse_publique(l).as_deref(), Some("https://indicates-captured-template-outside.trycloudflare.com"));
        assert_eq!(adresse_publique("ERR failed to request quick Tunnel: Post \"https://api.trycloudflare.com/tunnel\""), None);
        assert_eq!(adresse_publique("Thank you for trying Cloudflare Tunnel https://www.cloudflare.com/website-terms/"), None);
        assert_eq!(adresse_publique("https://a.b.trycloudflare.com"), None);
    }

    #[test]
    fn nettoyage_des_modules_wordpress() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        let dir = paths.www().join("blog").join("wp-content").join("mu-plugins");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MODULE_WP), CONTENU_MODULE_WP).unwrap();
        std::fs::write(dir.join("autre.php"), "<?php").unwrap();
        nettoyer(&paths);
        assert!(!dir.join(MODULE_WP).exists());
        assert!(dir.join("autre.php").exists(), "les autres modules restent");
    }
}
