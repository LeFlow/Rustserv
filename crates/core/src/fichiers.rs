//! Écriture sûre des fichiers importants (réglages, catalogue).
//!
//! `std::fs::write` tronque puis réécrit le fichier : une coupure de courant ou un arrêt
//! brutal au mauvais moment laisse un fichier vide ou à moitié écrit. Ici, le contenu est
//! écrit dans un fichier voisin, forcé sur le disque, puis **renommé** par-dessus l'ancien
//! (opération atomique sous Windows comme sous Unix) : on a toujours l'ancien OU le nouveau.

use std::io::Write;
use std::path::{Path, PathBuf};

/// Remplace `chemin` par `contenu` de façon atomique.
pub fn ecrire_atomique(chemin: &Path, contenu: &[u8]) -> std::io::Result<()> {
    let mut nom = chemin.file_name().unwrap_or_default().to_os_string();
    nom.push(".tmp");
    let tmp = chemin.with_file_name(nom);
    let resultat = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(contenu)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, chemin)
    })();
    if resultat.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    resultat
}

/// Met de côté un fichier illisible (`rustserv.json` → `rustserv.json.illisible-<horodatage>`)
/// pour qu'il ne soit pas écrasé par le prochain enregistrement : son contenu peut encore
/// être récupéré à la main. Renvoie le nouveau chemin.
pub fn mettre_de_cote(chemin: &Path) -> Option<PathBuf> {
    if !chemin.is_file() {
        return None;
    }
    let horodatage = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut nom = chemin.file_name()?.to_os_string();
    nom.push(format!(".illisible-{horodatage}"));
    let dest = chemin.with_file_name(nom);
    std::fs::rename(chemin, &dest).ok()?;
    Some(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ecriture_atomique_remplace_sans_fichier_temporaire() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("rustserv.json");
        ecrire_atomique(&f, b"{\"a\":1}").unwrap();
        ecrire_atomique(&f, b"{\"a\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "{\"a\":2}");
        assert!(!t.path().join("rustserv.json.tmp").exists());
    }

    #[test]
    fn fichier_illisible_mis_de_cote() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("rustserv.json");
        assert!(mettre_de_cote(&f).is_none());
        std::fs::write(&f, "{abîmé").unwrap();
        let copie = mettre_de_cote(&f).unwrap();
        assert!(!f.exists());
        assert!(copie.file_name().unwrap().to_string_lossy().starts_with("rustserv.json.illisible-"));
        assert_eq!(std::fs::read_to_string(copie).unwrap(), "{abîmé");
    }
}
