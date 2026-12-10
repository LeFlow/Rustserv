//! Xdebug prêt à l'emploi : réglages par défaut posés à l'activation, mode de démarrage,
//! et configuration de débogage VS Code (`.vscode/launch.json`) pour un site.
//!
//! Réglages : `xdebug.mode=debug`, connexion à l'éditeur sur 127.0.0.1:9003 (port standard
//! d'Xdebug 3), `log_level=0` (sinon chaque requête sans éditeur à l'écoute écrit
//! « Could not connect to debugging client » dans le journal PHP).

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::ini::IniFile;
use crate::error::{Error, Result};

/// Port standard d'Xdebug 3 (celui qu'attendent VS Code et PhpStorm).
pub const PORT: u16 = 9003;

/// Moment où Xdebug se connecte à l'éditeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Demarrage {
    /// À chaque requête / script (`start_with_request=yes`) : le plus simple.
    Toujours,
    /// Seulement avec `XDEBUG_TRIGGER` (paramètre d'URL, cookie ou extension de navigateur).
    Declencheur,
}

impl Demarrage {
    fn valeur(self) -> &'static str {
        match self {
            Demarrage::Toujours => "yes",
            Demarrage::Declencheur => "trigger",
        }
    }
}

/// Réglages Xdebug d'un php.ini.
#[derive(Debug, Clone, Serialize)]
pub struct Reglages {
    /// `xdebug.mode` (« debug », « debug,develop »…), None = défaut d'Xdebug (develop).
    pub mode: Option<String>,
    /// None : valeur manuelle autre que yes / trigger.
    pub demarrage: Option<Demarrage>,
    pub port: u16,
}

/// Posés à l'activation, sans écraser une valeur déjà réglée à la main.
pub fn reglages_par_defaut(ini: &mut IniFile) {
    let port = PORT.to_string();
    for (cle, valeur) in [
        ("xdebug.mode", "debug"),
        ("xdebug.start_with_request", "yes"),
        ("xdebug.client_host", "127.0.0.1"),
        ("xdebug.client_port", port.as_str()),
        ("xdebug.log_level", "0"),
    ] {
        if !ini.is_set(cle) {
            ini.set(cle, valeur);
        }
    }
}

pub fn lire(ini: &IniFile) -> Reglages {
    let demarrage = match ini.get("xdebug.start_with_request").as_deref().map(str::to_ascii_lowercase).as_deref() {
        Some("yes") | Some("1") | Some("on") | Some("true") => Some(Demarrage::Toujours),
        Some("trigger") | None => Some(Demarrage::Declencheur),
        _ => None,
    };
    Reglages {
        mode: ini.get("xdebug.mode").filter(|m| !m.is_empty()),
        demarrage,
        port: ini.get("xdebug.client_port").and_then(|p| p.parse().ok()).unwrap_or(PORT),
    }
}

pub fn regler_demarrage(ini: &mut IniFile, d: Demarrage) {
    reglages_par_defaut(ini);
    ini.set("xdebug.start_with_request", d.valeur());
    // Le mode « debug » est nécessaire au pas à pas.
    if !ini.get("xdebug.mode").is_some_and(|m| m.split(',').any(|x| x.trim() == "debug")) {
        let m = ini.get("xdebug.mode").filter(|m| !m.is_empty() && m != "off");
        ini.set("xdebug.mode", &m.map_or("debug".to_string(), |m| format!("debug,{m}")));
    }
}

/// Noms des deux configurations (selon la langue de l'interface).
fn noms(anglais: bool) -> [&'static str; 2] {
    if anglais {
        ["Rustserv: listen for Xdebug", "Rustserv: launch current script"]
    } else {
        ["Rustserv : écouter Xdebug", "Rustserv : lancer le script ouvert"]
    }
}

/// Configuration VS Code (extension « PHP Debug » de xdebug.org) :
/// 1. écouter Xdebug (pages ouvertes dans le navigateur) ;
/// 2. lancer le script PHP ouvert, avec le PHP et le php.ini du site.
pub fn launch_json(php_exe: &Path, php_ini: &Path, port: u16, anglais: bool) -> String {
    let [ecouter, script] = noms(anglais);
    let v = serde_json::json!({
        "version": "0.2.0",
        "configurations": [
            {
                "name": ecouter,
                "type": "php",
                "request": "launch",
                "port": port,
            },
            {
                "name": script,
                "type": "php",
                "request": "launch",
                "program": "${file}",
                "cwd": "${fileDirname}",
                "port": 0,
                "runtimeExecutable": php_exe.display().to_string(),
                "runtimeArgs": ["-c", php_ini.display().to_string(), "-dxdebug.mode=debug", "-dxdebug.start_with_request=yes"],
                "env": { "XDEBUG_CONFIG": "client_port=${port}" },
            },
        ],
    });
    let mut s = serde_json::to_string_pretty(&v).unwrap_or_default();
    s.push('\n');
    s
}

/// Résultat de la création de `.vscode/launch.json`.
#[derive(Debug, Clone, Serialize)]
pub struct ConfigVscode {
    pub fichier: String,
    /// false : un launch.json qui n'est pas de Rustserv existait (laissé intact) ;
    /// `contenu` est alors à copier à la main.
    pub ecrit: bool,
    pub contenu: String,
}

/// Écrit `.vscode/launch.json` dans le site s'il est absent ou créé par Rustserv
/// (mise à jour : chemin de PHP changé…). Un fichier personnel n'est jamais remplacé.
pub fn ecrire_vscode(dossier_site: &Path, contenu: &str) -> Result<ConfigVscode> {
    let dossier = dossier_site.join(".vscode");
    let fichier = dossier.join("launch.json");
    let existant = std::fs::read_to_string(&fichier).ok();
    let ecrit = existant.as_deref().is_none_or(|t| [false, true].iter().any(|&a| t.contains(&format!("\"{}\"", noms(a)[0]))));
    if ecrit && existant.as_deref() != Some(contenu) {
        std::fs::create_dir_all(&dossier).map_err(|e| Error::fichier(&dossier, e))?;
        crate::fichiers::ecrire_atomique(&fichier, contenu.as_bytes()).map_err(|e| Error::fichier(&fichier, e))?;
    }
    Ok(ConfigVscode { fichier: fichier.display().to_string(), ecrit, contenu: contenu.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reglages_sans_ecraser() {
        let mut ini = IniFile::parse("[xdebug]\nxdebug.client_port = 9100\n;xdebug.mode = profile\n");
        reglages_par_defaut(&mut ini);
        assert_eq!(ini.get("xdebug.mode").as_deref(), Some("debug"));
        assert_eq!(ini.get("xdebug.client_port").as_deref(), Some("9100"), "réglage manuel gardé");
        assert_eq!(ini.get("xdebug.log_level").as_deref(), Some("0"));
        let r = lire(&ini);
        assert_eq!((r.demarrage, r.port), (Some(Demarrage::Toujours), 9100));

        regler_demarrage(&mut ini, Demarrage::Declencheur);
        assert_eq!(ini.get("xdebug.start_with_request").as_deref(), Some("trigger"));
        let mut ini = IniFile::parse("xdebug.mode = develop,coverage\n");
        regler_demarrage(&mut ini, Demarrage::Toujours);
        assert_eq!(ini.get("xdebug.mode").as_deref(), Some("debug,develop,coverage"));
        assert_eq!(lire(&IniFile::parse("")).demarrage, Some(Demarrage::Declencheur), "défaut d'Xdebug 3 : trigger");
    }

    #[test]
    fn launch_json_valide_et_fichier_personnel_respecte() {
        let c = launch_json(Path::new(r"C:\Rustserv\bin\php\php-8.3.30\php.exe"), Path::new(r"C:\Rustserv\etc\php\8.3.30\php.ini"), 9003, false);
        let v: serde_json::Value = serde_json::from_str(&c).unwrap();
        assert_eq!(v["configurations"][0]["port"], 9003);
        assert_eq!(v["configurations"][1]["runtimeExecutable"], r"C:\Rustserv\bin\php\php-8.3.30\php.exe");
        assert_eq!(v["configurations"][1]["env"]["XDEBUG_CONFIG"], "client_port=${port}");

        let t = tempfile::tempdir().unwrap();
        let r = ecrire_vscode(t.path(), &c).unwrap();
        assert!(r.ecrit && Path::new(&r.fichier).is_file());
        // Fichier de Rustserv : mis à jour.
        let c2 = c.replace("8.3.30", "8.3.31");
        assert!(ecrire_vscode(t.path(), &c2).unwrap().ecrit);
        assert!(std::fs::read_to_string(&r.fichier).unwrap().contains("8.3.31"));
        // Fichier de Rustserv en anglais : remplacé aussi (changement de langue).
        assert!(ecrire_vscode(t.path(), &launch_json(Path::new("php.exe"), Path::new("php.ini"), 9003, true)).unwrap().ecrit);
        assert!(std::fs::read_to_string(&r.fichier).unwrap().contains("Rustserv: listen for Xdebug"));
        assert!(ecrire_vscode(t.path(), &c).unwrap().ecrit);
        // Fichier personnel : intact.
        std::fs::write(&r.fichier, "{ \"configurations\": [] }").unwrap();
        let r = ecrire_vscode(t.path(), &c).unwrap();
        assert!(!r.ecrit);
        assert_eq!(std::fs::read_to_string(&r.fichier).unwrap(), "{ \"configurations\": [] }");
    }
}
