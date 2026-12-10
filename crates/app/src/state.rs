//! État partagé de l'application, accessible depuis toutes les commandes.

use rustserv_core::catalog::{Catalog, Installer};
use rustserv_core::orchestrator::Orchestrator;
use rustserv_core::process::Supervisor;
use rustserv_core::{Paths, Result, Settings};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, RwLock};

pub struct AppState {
    pub paths: Paths,
    pub catalog: RwLock<Catalog>,
    pub installer: Installer,
    pub settings: RwLock<Settings>,
    pub orchestrator: Orchestrator,
    /// Installations en cours : clé « paquet@version » → drapeau d'annulation.
    pub jobs: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Problèmes rencontrés au démarrage (catalog.json, rustserv.json illisibles…).
    pub catalog_warning: Option<serde_json::Value>,
    pub settings_warning: Option<serde_json::Value>,
    /// Dernière recherche de mises à jour PHP (session courante).
    pub last_php_check: Mutex<Option<u64>>,
    /// Terminaux intégrés ouverts.
    pub terminals: rustserv_core::terminal::Terminals,
    /// Sites partagés sur Internet (tunnels cloudflared).
    pub partages: rustserv_core::partage::Partages,
    /// Des réglages ont été enregistrés pendant que des services tournaient :
    /// un redémarrage est nécessaire pour les appliquer.
    pub restart_pending: Mutex<bool>,
    /// Drapeau d'annulation de l'exécution de compatibilité en cours.
    pub compat_cancel: Mutex<Arc<AtomicBool>>,
}

impl AppState {
    pub fn new(paths: Paths) -> Result<Self> {
        // Un fichier corrompu ne doit pas empêcher l'app de démarrer :
        // on se replie sur les valeurs intégrées et on prévient l'utilisateur.
        let (catalog, catalog_warning) = match Catalog::load_or_init(&paths) {
            Ok(c) => (c, None),
            Err(e) => {
                // Mis de côté : la prochaine recherche de mises à jour ne doit pas l'écraser.
                let copie = rustserv_core::fichiers::mettre_de_cote(&paths.catalog_file());
                tracing::error!(erreur = %e, ?copie, "catalog.json illisible, utilisation du catalogue intégré");
                (Catalog::embedded()?, serde_json::to_value(&e).ok())
            }
        };
        let (settings, settings_warning) = match Settings::load(&paths) {
            Ok(s) => (s, None),
            Err(e) => {
                // Mis de côté : le prochain enregistrement ne doit pas effacer les choix par site.
                let copie = rustserv_core::fichiers::mettre_de_cote(&paths.settings_file());
                tracing::error!(erreur = %e, ?copie, "rustserv.json illisible, réglages par défaut");
                (Settings::default(), serde_json::to_value(&e).ok())
            }
        };
        let installer = Installer::new(paths.clone())?;
        let orchestrator = Orchestrator::new(paths.clone(), Supervisor::new()?);
        Ok(Self {
            paths,
            catalog: RwLock::new(catalog),
            installer,
            settings: RwLock::new(settings),
            orchestrator,
            jobs: Mutex::new(HashMap::new()),
            catalog_warning,
            settings_warning,
            last_php_check: Mutex::new(None),
            terminals: Default::default(),
            partages: Default::default(),
            restart_pending: Mutex::new(false),
            compat_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
        })
    }

    pub fn supervisor(&self) -> &Arc<Supervisor> {
        self.orchestrator.supervisor()
    }

    /// Copie des réglages courants (on ne garde jamais le verrou pendant un `await`).
    pub fn settings(&self) -> Settings {
        self.settings.read().map(|s| s.clone()).unwrap_or_default()
    }
}

pub fn job_key(package: &str, version: &str) -> String {
    format!("{package}@{version}")
}
