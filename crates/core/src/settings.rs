//! Réglages utilisateur (`etc/rustserv.json`).
//!
//! Tous les champs ont une valeur par défaut : un fichier absent, partiel ou
//! venant d'une ancienne version reste lisible.

use crate::db::ChoixBase;
use crate::error::{Error, Result};
use crate::paths::Paths;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WebServer {
    #[default]
    Nginx,
    Apache,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Ports {
    pub http: u16,
    pub https: u16,
    pub mariadb: u16,
    /// MySQL par défaut : 3307 (MariaDB garde le 3306 historique).
    pub mysql: u16,
    pub postgresql: u16,
    /// Mailpit : réception SMTP des e-mails envoyés par PHP.
    pub smtp: u16,
    /// Mailpit : interface web (http://127.0.0.1:8025).
    pub mail_web: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Self { http: 80, https: 443, mariadb: 3306, mysql: 3307, postgresql: 5432, smtp: 1025, mail_web: 8025 }
    }
}

/// Versions choisies ; `None` = la plus récente installée.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Versions {
    pub nginx: Option<String>,
    pub apache: Option<String>,
    pub mariadb: Option<String>,
    pub mysql: Option<String>,
    pub postgresql: Option<String>,
    /// **Branche** de PHP par défaut des sites (ex. « 8.3 »). Une version complète
    /// (« 8.3.37 », anciens réglages) est acceptée et ramenée à sa branche.
    pub php: Option<String>,
}

/// Langues de l'interface (fichiers ui/src/i18n/<langue>.json).
pub const LANGUES: &[&str] = &["fr", "en"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    pub web_server: WebServer,
    pub ports: Ports,
    pub versions: Versions,
    /// Nombre de processus php-cgi par version (1 à 10).
    pub php_pool_size: u8,
    /// Sites accessibles depuis les autres appareils du réseau (téléphone, tablette…).
    /// Faux par défaut : nginx/Apache n'écoutent que sur 127.0.0.1 et ::1.
    pub acces_reseau: bool,
    /// Démarrer les services (« Tout démarrer ») dès le lancement de Rustserv. Faux par défaut.
    pub services_au_lancement: bool,
    /// Langue de l'interface (« fr », « en ») ; absent = langue de Windows.
    pub langue: Option<String>,
    /// Domaine des sites (`monsite.test`).
    pub tld: String,
    /// Fuseau horaire PHP par défaut (date.timezone).
    pub timezone: String,
    /// Branche de PHP choisie par site (nom du site → « 7.4 »). Absent = PHP par défaut.
    pub site_php: BTreeMap<String, String>,
    /// Version épinglée par branche (« 8.3 » → « 8.3.36 »). Absent = la plus récente installée.
    pub php_pins: BTreeMap<String, String>,
    /// Base de données choisie par site (nom du site → « mariadb:11.4 », « mysql:8.4 »,
    /// « postgresql:17 »). Absent = MariaDB par défaut. Voir [`ChoixBase`].
    pub site_db: BTreeMap<String, String>,
    /// Ancien format (site → branche de MariaDB) : converti en `site_db` au chargement.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub site_mariadb: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            web_server: WebServer::Nginx,
            ports: Ports::default(),
            versions: Versions::default(),
            php_pool_size: 4,
            acces_reseau: false,
            services_au_lancement: false,
            langue: None,
            tld: "test".into(),
            timezone: "Europe/Paris".into(),
            site_php: BTreeMap::new(),
            php_pins: BTreeMap::new(),
            site_db: BTreeMap::new(),
            site_mariadb: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// Charge les réglages (valeurs par défaut si le fichier est absent).
    pub fn load(paths: &Paths) -> Result<Self> {
        let f = paths.settings_file();
        if !f.exists() {
            return Ok(Self::default());
        }
        let txt = std::fs::read_to_string(&f).map_err(|e| Error::fichier(&f, e))?;
        let mut s: Settings = serde_json::from_str(&txt)
            .map_err(|e| Error::JsonInvalide { fichier: f.display().to_string(), detail: e.to_string() })?;
        s.php_pool_size = s.php_pool_size.clamp(1, 10);
        // Réglages d'avant MySQL/PostgreSQL : « site → 11.4 » devient « site → mariadb:11.4 ».
        for (site, branche) in std::mem::take(&mut s.site_mariadb) {
            s.site_db.entry(site).or_insert(format!("mariadb:{branche}"));
        }
        Ok(s)
    }

    /// Base de données choisie pour un site (None = MariaDB par défaut).
    pub fn choix_base(&self, site: &str) -> Option<ChoixBase> {
        self.site_db
            .get(site)
            .and_then(|c| ChoixBase::parse(c))
            .or_else(|| self.site_mariadb.get(site).and_then(|b| ChoixBase::parse(b)))
    }

    /// Change la base de données d'un site (None = revenir au défaut).
    pub fn set_choix_base(&mut self, site: &str, choix: Option<&ChoixBase>) {
        self.site_mariadb.remove(site);
        match choix {
            Some(c) => {
                self.site_db.insert(site.to_string(), c.texte());
            }
            None => {
                self.site_db.remove(site);
            }
        }
    }

    /// Vérifie la cohérence des réglages avant enregistrement.
    pub fn validate(&self) -> Result<()> {
        let invalide = |d: String| Err(Error::ReglagesInvalides { detail: d });
        let p = &self.ports;
        let tous = [("HTTP", p.http), ("HTTPS", p.https), ("MariaDB", p.mariadb), ("MySQL", p.mysql), ("PostgreSQL", p.postgresql), ("Mailpit SMTP", p.smtp), ("Mailpit web", p.mail_web)];
        for (nom, port) in tous {
            if port == 0 {
                return invalide(format!("le port {nom} ne peut pas être 0"));
            }
            if (9000..=9999).contains(&port) {
                return invalide(format!("le port {nom} ({port}) est dans la plage 9000-9999 réservée aux processus PHP"));
            }
        }
        for (i, (a, pa)) in tous.iter().enumerate() {
            if let Some((b, _)) = tous[i + 1..].iter().find(|(_, pb)| pb == pa) {
                return invalide(format!("les ports {a} et {b} doivent être différents ({pa})"));
            }
        }
        if !(1..=10).contains(&self.php_pool_size) {
            return invalide("le nombre de processus PHP doit être compris entre 1 et 10".into());
        }
        // Uniquement des domaines réservés au local : un vrai domaine (.dev, .com…)
        // rendrait des sites Internet inaccessibles et .dev impose en plus le HTTPS.
        if !crate::hosts::TLD_AUTORISES.contains(&self.tld.as_str()) {
            return invalide(format!(
                "le domaine « .{} » n'est pas autorisé ; choisissez parmi : .{}",
                self.tld,
                crate::hosts::TLD_AUTORISES.join(", .")
            ));
        }
        if self.timezone.trim().is_empty() {
            return invalide("le fuseau horaire est obligatoire".into());
        }
        if let Some(l) = &self.langue {
            if !LANGUES.contains(&l.as_str()) {
                return invalide(format!("langue inconnue : {l}"));
            }
        }
        Ok(())
    }

    /// Langue à utiliser : celle choisie, sinon celle de Windows (français ou anglais).
    pub fn langue_effective(&self) -> &str {
        match self.langue.as_deref() {
            Some(l) if LANGUES.contains(&l) => l,
            _ => crate::platform::langue_systeme(),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        let f = paths.settings_file();
        let json = serde_json::to_string_pretty(self).map_err(|e| Error::Interne(e.to_string()))?;
        crate::fichiers::ecrire_atomique(&f, json.as_bytes()).map_err(|e| Error::fichier(&f, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defauts_et_fichier_partiel() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::new(t.path());
        p.ensure_layout().unwrap();
        assert_eq!(Settings::load(&p).unwrap(), Settings::default());

        std::fs::write(p.settings_file(), r#"{ "web_server": "apache", "ports": { "http": 8080 }, "php_pool_size": 99 }"#).unwrap();
        let s = Settings::load(&p).unwrap();
        assert_eq!(s.web_server, WebServer::Apache);
        assert_eq!(s.ports.http, 8080);
        assert_eq!(s.ports.mariadb, 3306, "les champs absents gardent leur défaut");
        assert_eq!(s.php_pool_size, 10, "taille de pool bornée");

        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p).unwrap(), s);
    }

    #[test]
    fn validation() {
        assert!(Settings::default().validate().is_ok());
        let mut s = Settings::default();
        s.ports.mariadb = 80;
        assert_eq!(s.validate().unwrap_err().code(), "reglages.invalides");
        let mut s = Settings::default();
        s.ports.http = 9830;
        assert!(s.validate().is_err(), "conflit avec le pool PHP");
        let mut s = Settings::default();
        s.tld = "mon tld".into();
        assert!(s.validate().is_err());
        s.tld = "dev".into();
        assert!(s.validate().is_err(), ".dev est un vrai domaine");
        s.tld = "localhost".into();
        assert!(s.validate().is_ok());
        let mut s = Settings::default();
        s.ports.mysql = 3306;
        assert!(s.validate().is_err(), "MySQL et MariaDB sur le même port");
    }

    #[test]
    fn anciens_choix_mariadb_convertis() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::new(t.path());
        p.ensure_layout().unwrap();
        std::fs::write(p.settings_file(), r#"{ "site_mariadb": { "blog": "11.4" } }"#).unwrap();
        let mut s = Settings::load(&p).unwrap();
        assert_eq!(s.site_db.get("blog").map(String::as_str), Some("mariadb:11.4"));
        assert!(s.site_mariadb.is_empty());
        let c = crate::db::ChoixBase::parse("postgresql:17").unwrap();
        s.set_choix_base("blog", Some(&c));
        assert_eq!(s.choix_base("blog"), Some(c));
        s.save(&p).unwrap();
        assert!(!std::fs::read_to_string(p.settings_file()).unwrap().contains("site_mariadb"));
    }
}
