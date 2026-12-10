//! Lancement de Rustserv à l'ouverture de session Windows (désactivé par défaut).
//!
//! Inscription dans la clé `Run` du compte (pas d'admin) : `"<rustserv.exe>" --demarrage-windows`.
//! Avec cet argument, la fenêtre reste cachée (Rustserv démarre dans la zone de notification).
//! Rustserv est portable : si son dossier a été déplacé, le chemin inscrit est corrigé au
//! lancement suivant ([`corriger_apres_deplacement`]).

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{Error, Result};
use crate::platform;

/// Nom de la valeur dans la clé Run.
pub const NOM: &str = "Rustserv";
/// Argument ajouté par l'inscription : démarrage discret.
pub const ARGUMENT: &str = "--demarrage-windows";

#[derive(Debug, Clone, Serialize)]
pub struct Etat {
    /// Rustserv est inscrit au démarrage de Windows.
    pub actif: bool,
    /// Inscrit avec un autre exécutable (autre copie de Rustserv, version de dev…).
    pub autre_chemin: Option<String>,
    /// Exécutable actuel.
    pub exe: String,
}

/// Commande à inscrire pour cet exécutable.
pub fn commande(exe: &Path) -> String {
    format!("\"{}\" {ARGUMENT}", exe.display())
}

/// Exécutable d'une commande inscrite (`"C:\…\rustserv.exe" --demarrage-windows`).
pub fn exe_de(commande: &str) -> Option<PathBuf> {
    let c = commande.trim();
    let exe = match c.strip_prefix('"') {
        Some(reste) => reste.split('"').next()?,
        None => c.split_whitespace().next()?,
    };
    (!exe.is_empty()).then(|| PathBuf::from(exe))
}

fn meme_fichier(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
    }
}

pub fn etat(exe: &Path) -> Etat {
    let inscrit = platform::lancement_auto_lire(NOM);
    let autre = inscrit.as_deref().and_then(exe_de).filter(|e| !meme_fichier(e, exe));
    Etat { actif: inscrit.is_some() && autre.is_none(), autre_chemin: autre.map(|p| p.display().to_string()), exe: exe.display().to_string() }
}

/// Active (inscrit cet exécutable, en remplaçant une autre inscription) ou désactive.
pub fn regler(exe: &Path, actif: bool) -> Result<Etat> {
    let c = actif.then(|| commande(exe));
    platform::lancement_auto_ecrire(NOM, c.as_deref()).map_err(|e| Error::Interne(format!("clé Run du registre : {e}")))?;
    tracing::info!(actif, exe = %exe.display(), "démarrage avec Windows");
    Ok(etat(exe))
}

/// Dossier déplacé : l'inscription pointe vers un exécutable qui n'existe plus → elle est
/// reportée sur l'exécutable actuel. Une inscription vers une autre copie **existante**
/// (version de dev, autre dossier) n'est jamais modifiée. Renvoie `true` si corrigée.
pub fn corriger_apres_deplacement(exe: &Path) -> bool {
    let Some(inscrit) = platform::lancement_auto_lire(NOM) else { return false };
    let Some(ancien) = exe_de(&inscrit) else { return false };
    if !inscrit.contains(ARGUMENT) || ancien.exists() || meme_fichier(&ancien, exe) {
        return false;
    }
    match platform::lancement_auto_ecrire(NOM, Some(&commande(exe))) {
        Ok(()) => {
            tracing::info!(ancien = %ancien.display(), nouveau = %exe.display(), "démarrage avec Windows : chemin corrigé");
            true
        }
        Err(e) => {
            tracing::warn!(erreur = %e, "démarrage avec Windows : correction du chemin impossible");
            false
        }
    }
}

/// Clé d'instance unique propre à un dossier Rustserv (deux copies dans des dossiers
/// différents peuvent tourner, pas deux fois la même).
pub fn cle_instance(racine: &Path) -> String {
    // FNV-1a 64 bits du chemin en minuscules (stable d'une version à l'autre).
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for o in racine.to_string_lossy().to_lowercase().bytes() {
        h ^= u64::from(o);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commande_et_exe() {
        let exe = Path::new(r"C:\Mes outils\Rustserv\rustserv.exe");
        let c = commande(exe);
        assert_eq!(c, r#""C:\Mes outils\Rustserv\rustserv.exe" --demarrage-windows"#);
        assert_eq!(exe_de(&c).as_deref(), Some(exe));
        assert_eq!(exe_de(r"C:\Rustserv\rustserv.exe --x").as_deref(), Some(Path::new(r"C:\Rustserv\rustserv.exe")));
        assert_eq!(exe_de("  "), None);
        assert_eq!(exe_de("\"\""), None);
    }

    #[test]
    fn cle_d_instance_stable() {
        assert_eq!(cle_instance(Path::new(r"C:\Rustserv")), cle_instance(Path::new(r"c:\rustserv")));
        assert_ne!(cle_instance(Path::new(r"C:\Rustserv")), cle_instance(Path::new(r"D:\Rustserv")));
        assert_eq!(cle_instance(Path::new(r"C:\Rustserv")).len(), 16);
    }
}
