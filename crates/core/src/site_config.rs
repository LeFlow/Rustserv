//! Configuration personnalisée d'un site (équivalent des `sites-enabled` de Laragon).
//!
//! Fichiers écrits par l'utilisateur, jamais réécrits par Rustserv :
//! - `etc/nginx/sites/<site>.conf` : inclus dans le bloc `server { }` du site ;
//! - `etc/apache/sites/<site>.conf` : inclus dans ses `<VirtualHost>` ;
//! - `<site>` = [`LOCALHOST`] pour la page d'accueil http://localhost/.
//!
//! nginx refuse deux `location /` dans un même `server` : si le fichier en définit un,
//! Rustserv n'écrit pas le sien ([`remplace_location_racine`]).
//!
//! Enregistrement ([`enregistrer`]) : l'ancien contenu est gardé, la configuration complète
//! est régénérée et validée (`nginx -t` / `httpd -t`) ; en cas d'erreur, l'ancien fichier
//! est remis en place et l'erreur du serveur renvoyée.

use crate::error::{Error, Result};
use crate::paths::Paths;
use crate::services::Stack;
use crate::settings::WebServer;
use std::path::PathBuf;

/// Nom réservé à la page d'accueil (http://localhost/, http://localhost/<dossier>/).
pub const LOCALHOST: &str = "_localhost";

/// Dossier du serveur web dans `etc/`.
fn dossier(serveur: WebServer) -> &'static str {
    match serveur {
        WebServer::Nginx => "nginx",
        WebServer::Apache => "apache",
    }
}

/// Un nom de site sûr pour un nom de fichier (pas de chemin, pas de `..`).
fn nom_valide(site: &str) -> bool {
    !site.is_empty()
        && site.len() <= 100
        && site.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !site.starts_with('.')
}

/// Chemin du fichier personnalisé d'un site.
pub fn chemin(paths: &Paths, serveur: WebServer, site: &str) -> Result<PathBuf> {
    if !nom_valide(site) {
        return Err(Error::Interne(format!("nom de site invalide : {site}")));
    }
    Ok(paths.etc().join(dossier(serveur)).join("sites").join(format!("{site}.conf")))
}

/// Fichier personnalisé existant et non vide (sinon rien à inclure).
pub fn existant(paths: &Paths, serveur: WebServer, site: &str) -> Option<PathBuf> {
    let p = chemin(paths, serveur, site).ok()?;
    let texte = std::fs::read_to_string(&p).ok()?;
    if sans_commentaires(&texte).trim().is_empty() {
        return None;
    }
    Some(p)
}

/// Contenu actuel (vide si le fichier n'existe pas).
pub fn lire(paths: &Paths, serveur: WebServer, site: &str) -> Result<String> {
    let p = chemin(paths, serveur, site)?;
    match std::fs::read_to_string(&p) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(Error::fichier(&p, e)),
    }
}

/// Texte sans les commentaires `#` (nginx et Apache), pour l'analyse.
fn sans_commentaires(texte: &str) -> String {
    texte.lines().map(|l| l.split('#').next().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

/// Le fichier nginx définit-il son propre `location /` (ou `location ^~ /`) ?
pub fn remplace_location_racine(texte: &str) -> bool {
    let t = sans_commentaires(texte);
    let mots: Vec<&str> = t.split_whitespace().collect();
    mots.windows(2).enumerate().any(|(i, w)| {
        if w[0] != "location" {
            return false;
        }
        // location / {   |   location ^~ / {   |   location /{
        let cible = if w[1] == "^~" { mots.get(i + 2).copied().unwrap_or("") } else { w[1] };
        cible == "/" || cible == "/{"
    })
}

/// Enregistre le fichier d'un site après validation par le serveur web choisi.
/// Contenu vide = suppression (retour à la configuration standard).
pub fn enregistrer(stack: &Stack, site: &str, contenu: &str) -> Result<PathBuf> {
    let serveur = stack.settings.web_server;
    let p = chemin(stack.paths, serveur, site)?;
    let ancien = std::fs::read(&p).ok();
    let ecrire = |octets: Option<&[u8]>| -> Result<()> {
        match octets {
            Some(o) => {
                if let Some(d) = p.parent() {
                    std::fs::create_dir_all(d).map_err(|e| Error::fichier(d, e))?;
                }
                std::fs::write(&p, o).map_err(|e| Error::fichier(&p, e))
            }
            None => match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::fichier(&p, e)),
                _ => Ok(()),
            },
        }
    };
    let vide = contenu.trim().is_empty();
    ecrire(if vide { None } else { Some(contenu.as_bytes()) })?;
    // Régénère nginx.conf / httpd.conf et lance `-t`.
    if let Err(e) = stack.web_server() {
        ecrire(ancien.as_deref())?;
        // Remet aussi la configuration générée dans son état valide précédent.
        let _ = stack.web_server();
        return Err(e);
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detecte_le_location_racine() {
        assert!(remplace_location_racine("location / {\n try_files $uri /index.php; }"));
        assert!(remplace_location_racine("  location ^~ / { }"));
        assert!(remplace_location_racine("location /{ }"));
        assert!(!remplace_location_racine("location /wordpress/ { }"));
        assert!(!remplace_location_racine("location ~ \\.php$ { }"));
        assert!(!remplace_location_racine("# location / { }\nexpires off;"));
        assert!(!remplace_location_racine("location = / { }"), "correspondance exacte : pas de conflit");
    }

    #[test]
    fn noms_de_fichier_surs() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::new(t.path());
        assert!(chemin(&p, WebServer::Nginx, "agence-web").unwrap().ends_with("etc/nginx/sites/agence-web.conf"));
        assert!(chemin(&p, WebServer::Apache, LOCALHOST).unwrap().ends_with("etc/apache/sites/_localhost.conf"));
        for ko in ["", "..", "../x", "a/b", "a\\b", ".cache", "c:x"] {
            assert!(chemin(&p, WebServer::Nginx, ko).is_err(), "{ko}");
        }
    }

    #[test]
    fn fichier_vide_ou_commentaires_seuls_ignore() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::new(t.path());
        let f = chemin(&p, WebServer::Nginx, "blog").unwrap();
        assert!(existant(&p, WebServer::Nginx, "blog").is_none());
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "# rien\n\n").unwrap();
        assert!(existant(&p, WebServer::Nginx, "blog").is_none());
        std::fs::write(&f, "expires off;\n").unwrap();
        assert_eq!(existant(&p, WebServer::Nginx, "blog"), Some(f));
    }
}
