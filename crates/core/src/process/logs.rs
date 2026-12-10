//! Lecture des journaux des services.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Taille maximale lue en fin de fichier (les journaux peuvent être énormes).
const MAX_TAIL: u64 = 64 * 1024;

/// Renvoie les `n` dernières lignes d'un fichier (chaîne vide si absent).
pub fn tail(path: &Path, n: usize) -> String {
    let Ok(mut f) = std::fs::File::open(path) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(MAX_TAIL);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    // Les binaires Windows écrivent parfois en ANSI : on reste tolérant.
    let txt = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = txt.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Taille au-delà de laquelle un journal est archivé.
pub const TAILLE_MAX: u64 = 10 * 1024 * 1024;
/// Nombre d'archives gardées par journal (`x.log.1` … `x.log.3`).
pub const ARCHIVES: u32 = 3;

/// Archive les journaux `*.log` trop gros de `dossier` (et de ses sous-dossiers, ex.
/// `logs/sites/`) : `x.log.2` → `x.log.3`, `x.log.1` → `x.log.2`, `x.log` → `x.log.1`,
/// la plus ancienne archive est supprimée. Un journal ouvert par un service en marche ne
/// peut pas être renommé sous Windows : il est simplement laissé pour la prochaine fois.
/// Renvoie les journaux archivés.
pub fn rotate(dossier: &Path, taille_max: u64, archives: u32) -> Vec<std::path::PathBuf> {
    let mut faits = Vec::new();
    let Ok(entrees) = std::fs::read_dir(dossier) else { return faits };
    for e in entrees.flatten() {
        let p = e.path();
        if p.is_dir() {
            faits.extend(rotate(&p, taille_max, archives));
            continue;
        }
        let gros = e.metadata().map(|m| m.len() > taille_max).unwrap_or(false);
        if !gros || p.extension().is_none_or(|x| x != "log") {
            continue;
        }
        let archive = |n: u32| {
            let mut nom = p.file_name().unwrap_or_default().to_os_string();
            nom.push(format!(".{n}"));
            p.with_file_name(nom)
        };
        // D'abord libérer le nom « .1 » ; si le journal est verrouillé, on s'arrête là.
        let _ = std::fs::remove_file(archive(archives));
        for n in (1..archives).rev() {
            let _ = std::fs::rename(archive(n), archive(n + 1));
        }
        if std::fs::rename(&p, archive(1)).is_ok() {
            faits.push(p);
        }
    }
    faits
}

/// Supprime les journaux quotidiens de Rustserv (`rustserv.log.AAAA-MM-JJ`) au-delà des
/// `garder` plus récents.
pub fn purge_quotidiens(dossier: &Path, prefixe: &str, garder: usize) {
    let Ok(entrees) = std::fs::read_dir(dossier) else { return };
    let mut fichiers: Vec<_> = entrees
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(prefixe)))
        .collect();
    // Le nom contient la date ISO : l'ordre alphabétique est l'ordre chronologique.
    fichiers.sort();
    let n = fichiers.len().saturating_sub(garder);
    for p in &fichiers[..n] {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_les_gros_journaux() {
        let t = tempfile::tempdir().unwrap();
        let sites = t.path().join("sites");
        std::fs::create_dir_all(&sites).unwrap();
        let gros = sites.join("blog-access.log");
        let petit = t.path().join("nginx.log");
        std::fs::write(&petit, "ok").unwrap();
        for tour in 1..=5 {
            std::fs::write(&gros, format!("tour {tour} ").repeat(20)).unwrap();
            assert_eq!(rotate(t.path(), 50, 3), [gros.clone()]);
        }
        assert!(!gros.exists());
        assert_eq!(std::fs::read_to_string(sites.join("blog-access.log.1")).unwrap(), "tour 5 ".repeat(20));
        assert_eq!(std::fs::read_to_string(sites.join("blog-access.log.3")).unwrap(), "tour 3 ".repeat(20));
        assert!(!sites.join("blog-access.log.4").exists(), "3 archives au plus");
        assert_eq!(std::fs::read_to_string(&petit).unwrap(), "ok", "petit journal intact");
        // Les archives elles-mêmes ne sont jamais ré-archivées.
        assert!(rotate(t.path(), 50, 3).is_empty());
    }

    #[test]
    fn garde_les_journaux_quotidiens_recents() {
        let t = tempfile::tempdir().unwrap();
        for j in ["2026-11-20", "2026-11-21", "2026-11-22", "2026-12-01"] {
            std::fs::write(t.path().join(format!("rustserv.log.{j}")), "").unwrap();
        }
        std::fs::write(t.path().join("nginx.log"), "").unwrap();
        purge_quotidiens(t.path(), "rustserv.log.", 2);
        let mut restants: Vec<_> = std::fs::read_dir(t.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        restants.sort();
        assert_eq!(restants, ["nginx.log", "rustserv.log.2026-11-22", "rustserv.log.2026-12-01"]);
    }

    #[test]
    fn dernieres_lignes() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.log");
        std::fs::write(&p, "1\n2\n\n3\n4\n").unwrap();
        assert_eq!(tail(&p, 2), "3\n4");
        assert_eq!(tail(&p, 10), "1\n2\n3\n4");
        assert_eq!(tail(&t.path().join("absent.log"), 3), "");
    }
}
