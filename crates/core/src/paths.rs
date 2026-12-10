//! Résolution du dossier portable et de ses sous-dossiers.
//!
//! Tout Rustserv vit dans **un seul dossier** (la « racine ») :
//!
//! ```text
//! <racine>/
//! ├── bin/     binaires téléchargés (php-8.3.15, nginx-1.27.x, mariadb-…)
//! ├── etc/     configurations générées (nginx, apache, php/<version>/php.ini, my.ini)
//! ├── data/    bases de données
//! ├── www/     projets (un dossier = un site <nom>.test)
//! ├── ssl/     autorité de certification locale + certificats
//! ├── logs/    journaux de l'app et des services
//! ├── tmp/     téléchargements en cours, extractions, profil WebView2
//! └── catalog.json
//! ```
//!
//! Ordre de détection de la racine :
//! 1. variable d'environnement `RUSTSERV_ROOT` (utile pour les tests) ;
//! 2. en build de développement : `<dépôt>/portable` ;
//! 3. sinon : le dossier qui contient l'exécutable (mode portable réel).

use crate::error::{Error, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    root: PathBuf,
}

impl Paths {
    /// Crée un `Paths` à partir d'une racine explicite.
    /// Le chemin est rendu absolu et nettoyé des `..` : php-cgi refuse les
    /// SCRIPT_FILENAME contenant `..` (« No input file specified »).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root: PathBuf = root.into();
        let abs = if root.is_absolute() {
            root
        } else {
            std::env::current_dir().map(|d| d.join(&root)).unwrap_or(root)
        };
        Self { root: normalize(&abs) }
    }

    /// Détecte automatiquement la racine (voir doc du module).
    pub fn detect() -> Result<Self> {
        if let Some(r) = std::env::var_os("RUSTSERV_ROOT") {
            return Ok(Self::new(r));
        }
        if cfg!(debug_assertions) {
            // CARGO_MANIFEST_DIR = <dépôt>/crates/core au moment de la compilation.
            let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
            let root = repo.join("portable");
            return Ok(Self::new(normalize(&root)));
        }
        let exe = std::env::current_exe()?;
        let dir = exe
            .parent()
            .ok_or_else(|| Error::Interne("exécutable sans dossier parent".into()))?;
        Ok(Self::new(dir))
    }

    pub fn root(&self) -> &Path { &self.root }
    pub fn bin(&self) -> PathBuf { self.root.join("bin") }
    pub fn etc(&self) -> PathBuf { self.root.join("etc") }
    pub fn data(&self) -> PathBuf { self.root.join("data") }
    pub fn www(&self) -> PathBuf { self.root.join("www") }
    pub fn ssl(&self) -> PathBuf { self.root.join("ssl") }
    pub fn logs(&self) -> PathBuf { self.root.join("logs") }
    pub fn tmp(&self) -> PathBuf { self.root.join("tmp") }
    pub fn catalog_file(&self) -> PathBuf { self.root.join("catalog.json") }
    /// Réglages utilisateur de l'application (ports, services actifs…).
    pub fn settings_file(&self) -> PathBuf { self.etc().join("rustserv.json") }

    /// Crée l'arborescence si elle n'existe pas encore (idempotent).
    pub fn ensure_layout(&self) -> Result<()> {
        for dir in [self.bin(), self.etc(), self.data(), self.www(), self.ssl(), self.logs(), self.tmp()] {
            std::fs::create_dir_all(&dir).map_err(|e| Error::fichier(&dir, e))?;
        }
        Ok(())
    }
}

/// Chemin avec des `/` : format attendu par nginx, Apache et php.ini sous Windows
/// (évite les problèmes d'échappement des `\`).
pub fn slash(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// Extensions jamais ouvertes par « Ouvrir » : l'application associée les **exécuterait**.
const EXECUTABLES: &[&str] = &["exe", "com", "bat", "cmd", "ps1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "msi", "msc", "lnk", "scr", "pif", "cpl", "hta", "reg", "jar", "url", "website", "application", "appref-ms", "settingcontent-ms", "psm1", "psd1", "msp", "mst", "msix", "msixbundle", "appx", "appxbundle", "appinstaller", "chm", "scf", "inf", "ws", "gadget", "xbap", "diagcab", "library-ms", "search-ms", "cab"];

impl Paths {
    /// Vérifie qu'un chemin à ouvrir avec l'application Windows associée (php.ini, dossier
    /// d'un site…) est **réellement** dans le dossier Rustserv et n'est pas un programme.
    /// Le chemin est résolu (`..`, liens) avant la comparaison : `C:\Rustserv\..\Windows`
    /// commence par `C:\Rustserv` au sens de `Path::starts_with`, mais n'y est pas.
    pub fn chemin_ouvrable(&self, chemin: &Path) -> Option<PathBuf> {
        let reel = std::fs::canonicalize(chemin).ok()?;
        let racine = std::fs::canonicalize(&self.root).ok()?;
        if !reel.starts_with(&racine) {
            return None;
        }
        let ext = reel.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
        if reel.is_file() && ext.is_some_and(|e| EXECUTABLES.contains(&e.as_str())) {
            return None;
        }
        Some(chemin.to_path_buf())
    }
}

/// Supprime les composants `..` sans exiger que le chemin existe
/// (contrairement à `canonicalize`, qui ajoute en plus un préfixe `\\?\` gênant).
fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => { out.pop(); }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chemin_ouvrable_reste_dans_la_racine() {
        let t = tempfile::tempdir().unwrap();
        let racine = t.path().join("Rustserv");
        let p = Paths::new(&racine);
        p.ensure_layout().unwrap();
        std::fs::write(p.etc().join("php.ini"), "").unwrap();
        std::fs::write(p.www().join("outil.exe"), "").unwrap();
        std::fs::write(t.path().join("dehors.txt"), "").unwrap();
        assert!(p.chemin_ouvrable(&p.etc().join("php.ini")).is_some());
        assert!(p.chemin_ouvrable(&p.www()).is_some());
        assert!(p.chemin_ouvrable(&racine.join("..").join("dehors.txt")).is_none(), "« .. » sort de la racine");
        assert!(p.chemin_ouvrable(&p.www().join("outil.exe")).is_none(), "programme refusé");
        assert!(p.chemin_ouvrable(&p.etc().join("absent.ini")).is_none());
    }

    #[test]
    fn cree_l_arborescence() {
        let tmp = tempfile::tempdir().unwrap();
        let p = Paths::new(tmp.path());
        p.ensure_layout().unwrap();
        for d in ["bin", "etc", "data", "www", "ssl", "logs", "tmp"] {
            assert!(tmp.path().join(d).is_dir(), "{d} manquant");
        }
        // Idempotent : un second appel ne doit pas échouer.
        p.ensure_layout().unwrap();
    }

    #[test]
    fn normalise_les_points() {
        let n = normalize(Path::new(r"C:\a\b\..\..\c"));
        assert_eq!(n, PathBuf::from(r"C:\c"));
    }
}
