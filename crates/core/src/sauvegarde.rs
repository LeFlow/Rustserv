//! Sauvegarde et restauration de la base d'un site.
//!
//! Fichiers SQL lisibles dans `sauvegardes/<site>/`, nommés
//! `<horodatage UTC>_<moteur>-<branche>_<type>_<base>.sql`
//! (ex. `20261210T041233Z_mariadb-12.3_manuelle_cree_wp.sql`) : tout ce qu'il faut pour
//! les lister est dans le nom, sans fichier d'index à tenir à jour.
//! MariaDB / MySQL : `mariadb-dump` / `mysqldump` ; PostgreSQL : `pg_dump` (format texte).
//! Une restauration fait d'abord une sauvegarde automatique de l'état actuel.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::db::Moteur;
use crate::error::{Error, Result};
use crate::migration::run;
use crate::paths::Paths;

/// Sauvegardes automatiques gardées par site (les manuelles ne sont jamais supprimées).
pub const AUTO_MAX: usize = 10;

/// Délai maximal d'une sauvegarde ou d'une restauration (secondes).
const DELAI: u64 = 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Genre {
    /// Demandée par l'utilisateur.
    Manuelle,
    /// Faite par Rustserv avant une restauration ou une migration.
    Auto,
}

impl Genre {
    fn texte(self) -> &'static str {
        match self {
            Genre::Manuelle => "manuelle",
            Genre::Auto => "auto",
        }
    }
}

/// Instance de base qui tourne, avec ses outils.
#[derive(Debug, Clone)]
pub struct Instance {
    pub moteur: Moteur,
    /// Branche (« 12.3 », « 8.4 », « 17 »).
    pub branche: String,
    pub port: u16,
    /// Dossier `bin` de l'instance (client, outil d'export).
    pub bin: PathBuf,
    /// Client SQL (mariadb.exe, mysql.exe, psql.exe).
    pub client: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct Sauvegarde {
    /// Nom du fichier (identifiant pour la restauration / suppression).
    pub fichier: String,
    pub chemin: PathBuf,
    /// Secondes depuis 1970 (UTC) : l'interface affiche l'heure locale.
    pub date: i64,
    pub moteur: Moteur,
    pub branche: String,
    pub genre: Genre,
    pub base: String,
    pub taille: u64,
}

/// Dossier des sauvegardes d'un site. Le nom vient de l'interface : un nom qui sortirait
/// du dossier `sauvegardes/` (`..`, séparateurs) est remplacé par un dossier inexistant.
pub fn dossier(paths: &Paths, site: &str) -> PathBuf {
    let racine = paths.root().join("sauvegardes");
    if site_valide(site) {
        racine.join(site)
    } else {
        racine.join("_nom-refuse")
    }
}

/// Nom de site utilisable comme dossier (mêmes caractères que les sites de www/).
pub fn site_valide(site: &str) -> bool {
    !site.is_empty() && site != "." && site != ".." && site.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')) && !site.starts_with('.')
}

fn moteur_texte(m: Moteur) -> &'static str {
    match m {
        Moteur::Mariadb => "mariadb",
        Moteur::Mysql => "mysql",
        Moteur::Postgresql => "postgresql",
    }
}

fn echec(detail: impl Into<String>) -> Error {
    Error::Sauvegarde { detail: detail.into() }
}

/// Erreurs des outils de bases (partagés avec l'import) présentées comme un échec de sauvegarde.
fn convertir(e: Error) -> Error {
    match e {
        Error::Migration { detail } => echec(detail),
        e => e,
    }
}

/// `20261210T041233Z` ↔ secondes UTC.
fn horodatage(secondes: i64) -> String {
    let d = time::OffsetDateTime::from_unix_timestamp(secondes).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}Z", d.year(), u8::from(d.month()), d.day(), d.hour(), d.minute(), d.second())
}

fn lire_horodatage(t: &str) -> Option<i64> {
    let t = t.strip_suffix('Z')?;
    let (j, h) = t.split_once('T')?;
    if j.len() != 8 || h.len() != 6 || !j.chars().chain(h.chars()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n = |s: &str| s.parse::<u32>().ok();
    let mois = time::Month::try_from(n(&j[4..6])? as u8).ok()?;
    let date = time::Date::from_calendar_date(n(&j[..4])? as i32, mois, n(&j[6..])? as u8).ok()?;
    let heure = time::Time::from_hms(n(&h[..2])? as u8, n(&h[2..4])? as u8, n(&h[4..])? as u8).ok()?;
    Some(time::PrimitiveDateTime::new(date, heure).assume_utc().unix_timestamp())
}

/// Nom de fichier d'une sauvegarde.
pub fn nom_fichier(date: i64, moteur: Moteur, branche: &str, genre: Genre, base: &str) -> String {
    format!("{}_{}-{}_{}_{}.sql", horodatage(date), moteur_texte(moteur), branche, genre.texte(), base)
}

/// Lit le nom d'un fichier de sauvegarde (None si ce n'en est pas un).
pub fn lire_nom(nom: &str) -> Option<(i64, Moteur, String, Genre, String)> {
    let mut parts = nom.strip_suffix(".sql")?.splitn(4, '_');
    let date = lire_horodatage(parts.next()?)?;
    let (m, branche) = parts.next()?.split_once('-')?;
    let moteur = match m {
        "mariadb" => Moteur::Mariadb,
        "mysql" => Moteur::Mysql,
        "postgresql" => Moteur::Postgresql,
        _ => return None,
    };
    let genre = match parts.next()? {
        "manuelle" => Genre::Manuelle,
        "auto" => Genre::Auto,
        _ => return None,
    };
    let base = parts.next()?.to_string();
    (!base.is_empty() && !branche.is_empty()).then_some((date, moteur, branche.to_string(), genre, base))
}

/// Sauvegardes d'un site, les plus récentes d'abord.
pub fn lister(paths: &Paths, site: &str) -> Vec<Sauvegarde> {
    let dossier = dossier(paths, site);
    let mut v: Vec<Sauvegarde> = std::fs::read_dir(&dossier)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let fichier = e.file_name().to_string_lossy().into_owned();
            let (date, moteur, branche, genre, base) = lire_nom(&fichier)?;
            let taille = e.metadata().ok().filter(|m| m.is_file())?.len();
            Some(Sauvegarde { chemin: e.path(), fichier, date, moteur, branche, genre, base, taille })
        })
        .collect();
    v.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| b.fichier.cmp(&a.fichier)));
    v
}

/// Chemin d'une sauvegarde du site à partir de son nom (refuse tout autre fichier).
pub fn trouver(paths: &Paths, site: &str, fichier: &str) -> Result<Sauvegarde> {
    lister(paths, site).into_iter().find(|s| s.fichier == fichier).ok_or_else(|| echec(format!("sauvegarde introuvable : {fichier}")))
}

pub fn supprimer(paths: &Paths, site: &str, fichier: &str) -> Result<()> {
    let s = trouver(paths, site, fichier)?;
    std::fs::remove_file(&s.chemin).map_err(|e| Error::fichier(&s.chemin, e))
}

/// Ne garde que les `AUTO_MAX` sauvegardes automatiques les plus récentes.
fn elaguer(paths: &Paths, site: &str) {
    for s in lister(paths, site).into_iter().filter(|s| s.genre == Genre::Auto).skip(AUTO_MAX) {
        if let Err(e) = std::fs::remove_file(&s.chemin) {
            tracing::warn!(fichier = %s.chemin.display(), erreur = %e, "ancienne sauvegarde non supprimée");
        }
    }
}

fn arguments_pg(port: u16, base: &str) -> Vec<String> {
    ["-h", "127.0.0.1", "-p", &port.to_string(), "-U", "postgres", "-d", base].iter().map(|s| s.to_string()).collect()
}

/// Sauvegarde la base `base` du site (l'instance doit tourner).
pub async fn sauvegarder(paths: &Paths, site: &str, base: &str, inst: &Instance, genre: Genre) -> Result<Sauvegarde> {
    if !site_valide(site) {
        return Err(echec(format!("nom de site refusé : « {site} »")));
    }
    if !base.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(echec(format!("nom de base refusé : « {base} »")));
    }
    if !run::base_existe(&inst.client, inst.moteur, inst.port, base).await.map_err(convertir)? {
        return Err(echec(format!("la base « {base} » n'existe pas dans {} {}", inst.moteur.nom(), inst.branche)));
    }
    let dossier = dossier(paths, site);
    std::fs::create_dir_all(&dossier).map_err(|e| Error::fichier(&dossier, e))?;
    let maintenant = time::OffsetDateTime::now_utc().unix_timestamp();
    let mut nom = nom_fichier(maintenant, inst.moteur, &inst.branche, genre, base);
    // Deux sauvegardes dans la même seconde (restauration juste après une sauvegarde…).
    let mut decalage = 1;
    while dossier.join(&nom).exists() {
        nom = nom_fichier(maintenant + decalage, inst.moteur, &inst.branche, genre, base);
        decalage += 1;
    }
    let final_ = dossier.join(&nom);
    let partiel = dossier.join(format!("{nom}.part"));
    let r = if inst.moteur.famille_mysql() {
        run::exporter_base(&inst.bin, inst.moteur == Moteur::Mariadb, inst.port, base, &partiel).await.map_err(convertir)
    } else {
        let pg_dump = inst.bin.join("pg_dump.exe");
        let mut args = arguments_pg(inst.port, base);
        args.extend(["--no-owner", "--no-acl", "--encoding=UTF8", "-f"].map(String::from));
        args.push(partiel.display().to_string());
        match run::executer(&pg_dump, &args, None, DELAI).await.map_err(convertir)? {
            (true, _, _) => Ok(()),
            (false, _, err) => Err(echec(format!("pg_dump : {}", err.trim()))),
        }
    };
    if let Err(e) = r {
        let _ = std::fs::remove_file(&partiel);
        return Err(e);
    }
    std::fs::rename(&partiel, &final_).map_err(|e| Error::fichier(&final_, e))?;
    tracing::info!(site, base, fichier = %final_.display(), "base sauvegardée");
    if genre == Genre::Auto {
        elaguer(paths, site);
    }
    lister(paths, site).into_iter().find(|s| s.fichier == nom).ok_or_else(|| echec("sauvegarde écrite mais illisible"))
}

/// Remplace la base `base` par le contenu de la sauvegarde. L'état actuel est d'abord
/// sauvegardé (sauvegarde automatique, renvoyée) si la base existe.
/// MariaDB ↔ MySQL accepté ; une sauvegarde PostgreSQL ne va que vers PostgreSQL.
pub async fn restaurer(paths: &Paths, site: &str, fichier: &str, base: &str, inst: &Instance) -> Result<Option<Sauvegarde>> {
    let s = trouver(paths, site, fichier)?;
    if s.moteur.famille_mysql() != inst.moteur.famille_mysql() {
        return Err(Error::SauvegardeMoteur {
            fichier: s.fichier,
            source_moteur: format!("{} {}", s.moteur.nom(), s.branche),
            cible: format!("{} {}", inst.moteur.nom(), inst.branche),
        });
    }
    if !base.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(echec(format!("nom de base refusé : « {base} »")));
    }
    let avant = if run::base_existe(&inst.client, inst.moteur, inst.port, base).await.map_err(convertir)? {
        Some(sauvegarder(paths, site, base, inst, Genre::Auto).await?)
    } else {
        None
    };
    // Copie de travail : l'import peut convertir les collations dans le fichier.
    let travail = paths.tmp().join("sauvegardes");
    std::fs::create_dir_all(&travail).map_err(|e| Error::fichier(&travail, e))?;
    let copie = travail.join(&s.fichier);
    std::fs::copy(&s.chemin, &copie).map_err(|e| Error::fichier(&copie, e))?;
    let r = importer(&copie, base, inst).await;
    let _ = std::fs::remove_file(&copie);
    if let Err(e) = r {
        // Base dans un état partiel : on remet l'état d'avant si on l'a.
        if let Some(a) = &avant {
            tracing::warn!(site, base, "restauration échouée, retour à l'état précédent");
            let copie = travail.join(&a.fichier);
            if std::fs::copy(&a.chemin, &copie).is_ok() {
                if let Err(e2) = importer(&copie, base, inst).await {
                    tracing::error!(site, base, erreur = %e2, "retour à l'état précédent impossible");
                }
                let _ = std::fs::remove_file(&copie);
            }
        }
        return Err(e);
    }
    tracing::info!(site, base, fichier = %s.fichier, "base restaurée");
    Ok(avant)
}

async fn importer(fichier: &Path, base: &str, inst: &Instance) -> Result<()> {
    if inst.moteur.famille_mysql() {
        if inst.moteur == Moteur::Mysql {
            retirer_sandbox(fichier)?;
        }
        return run::importer_base(&inst.client, inst.port, base, fichier).await.map_err(convertir);
    }
    // PostgreSQL : base supprimée (connexions coupées) puis recréée, script en mode strict.
    let admin = |sql: String| {
        let mut a = arguments_pg(inst.port, "postgres");
        a.extend(["-c".to_string(), sql]);
        a
    };
    for sql in [format!("DROP DATABASE IF EXISTS \"{base}\" WITH (FORCE)"), format!("CREATE DATABASE \"{base}\" ENCODING 'UTF8'")] {
        if let (false, _, err) = run::executer(&inst.client, &admin(sql), None, 120).await.map_err(convertir)? {
            return Err(echec(err.trim().to_string()));
        }
    }
    let mut args = arguments_pg(inst.port, base);
    args.extend(["-v", "ON_ERROR_STOP=1", "-q", "-f"].map(String::from));
    args.push(fichier.display().to_string());
    match run::executer(&inst.client, &args, None, DELAI).await.map_err(convertir)? {
        (true, _, _) => Ok(()),
        (false, _, err) => Err(echec(format!("psql : {}", err.trim()))),
    }
}

/// Les exports de MariaDB ≥ 10.5.25 commencent par `/*M!999999\- enable the sandbox mode */`,
/// que le client MySQL refuse : la ligne est retirée avant un import dans MySQL.
fn retirer_sandbox(fichier: &Path) -> Result<()> {
    let texte = std::fs::read(fichier).map_err(|e| Error::fichier(fichier, e))?;
    if texte.starts_with(b"/*M!999999") {
        let debut = texte.iter().position(|&c| c == b'\n').map_or(texte.len(), |i| i + 1);
        std::fs::write(fichier, &texte[debut..]).map_err(|e| Error::fichier(fichier, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noms_de_fichiers() {
        let date = 1_796_874_753; // 2026-12-10 03:52:33 UTC
        let nom = nom_fichier(date, Moteur::Mariadb, "12.3", Genre::Manuelle, "cree_wp");
        assert_eq!(nom, "20261210T035233Z_mariadb-12.3_manuelle_cree_wp.sql");
        assert_eq!(lire_nom(&nom), Some((date, Moteur::Mariadb, "12.3".into(), Genre::Manuelle, "cree_wp".into())));
        let pg = nom_fichier(date, Moteur::Postgresql, "17", Genre::Auto, "app-test_2");
        assert_eq!(lire_nom(&pg).map(|x| (x.1, x.2, x.3, x.4)), Some((Moteur::Postgresql, "17".into(), Genre::Auto, "app-test_2".into())));
        for faux in ["notes.sql", "20261210T043233Z_mariadb-12.3_manuelle_x.sql.part", "20261310T043233Z_mysql-8.4_auto_x.sql", "20261210T043233Z_oracle-1_auto_x.sql", "20261210T043233Z_mysql-8.4_auto_.sql"] {
            assert_eq!(lire_nom(faux), None, "{faux}");
        }
    }

    #[test]
    fn liste_triee_et_elagage() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::new(t.path());
        let d = dossier(&paths, "blog");
        std::fs::create_dir_all(&d).unwrap();
        for i in 0..(AUTO_MAX as i64 + 3) {
            std::fs::write(d.join(nom_fichier(1_800_000_000 + i, Moteur::Mysql, "8.4", Genre::Auto, "blog")), "--").unwrap();
        }
        std::fs::write(d.join(nom_fichier(1_700_000_000, Moteur::Mysql, "8.4", Genre::Manuelle, "blog")), "--").unwrap();
        std::fs::write(d.join("lisez-moi.txt"), "").unwrap();
        assert_eq!(lister(&paths, "blog").len(), AUTO_MAX + 4);
        elaguer(&paths, "blog");
        let l = lister(&paths, "blog");
        assert_eq!(l.len(), AUTO_MAX + 1, "manuelle gardée");
        assert_eq!(l[0].date, 1_800_000_000 + AUTO_MAX as i64 + 2, "plus récente d'abord");
        assert_eq!(l.last().unwrap().genre, Genre::Manuelle);
        assert!(trouver(&paths, "blog", "lisez-moi.txt").is_err());
        assert!(trouver(&paths, "blog", "../blog/lisez-moi.txt").is_err());
        assert!(lister(&paths, "../sauvegardes/blog").is_empty(), "nom de site qui sort du dossier");
        assert!(!site_valide("..") && !site_valide("a/b") && !site_valide("a\\b") && !site_valide(".git"));
        assert!(site_valide("agence-web.fr") && site_valide("cree_wp"));
    }

    #[test]
    fn ligne_sandbox_retiree() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("x.sql");
        std::fs::write(&f, "/*M!999999\\- enable the sandbox mode */ \n-- MariaDB dump\nCREATE TABLE a (b int);\n").unwrap();
        retirer_sandbox(&f).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "-- MariaDB dump\nCREATE TABLE a (b int);\n");
        retirer_sandbox(&f).unwrap();
        assert!(std::fs::read_to_string(&f).unwrap().starts_with("-- MariaDB"));
    }
}
