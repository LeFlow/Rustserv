//! Commandes appelables depuis l'interface (`invoke("nom", {...})`).
//!
//! Convention : chaque commande renvoie `Result<T, rustserv_core::Error>`.
//! L'erreur est sérialisée en `{ code, params, detail }` et traduite côté UI.

use crate::state::{job_key, AppState};
use rustserv_core::catalog::{version, Build, Category, InstalledPackage};
use rustserv_core::orchestrator::{Group, GroupView};
use rustserv_core::process::{logs, ServiceState};
use rustserv_core::{Error, Result, Settings};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

/// Nom de l'événement de progression d'installation.
pub const EVT_INSTALL: &str = "install-progress";
/// Nom de l'événement de changement d'état d'un service.
pub const EVT_SERVICE: &str = "service-status";

#[derive(Serialize)]
pub struct AppInfo {
    version: &'static str,
    racine: String,
}

/// Informations générales affichées dans l'interface.
#[tauri::command]
pub fn app_info(state: State<'_, AppState>) -> Result<AppInfo> {
    Ok(AppInfo { version: env!("CARGO_PKG_VERSION"), racine: state.paths.root().display().to_string() })
}

// ---------------------------------------------------------------- catalogue

#[derive(Serialize)]
pub struct CatalogView {
    updated: String,
    packages: Vec<PackageView>,
    /// Erreur de chargement de catalog.json (repli sur le catalogue intégré).
    warning: Option<serde_json::Value>,
    /// Dernière recherche de mises à jour (horodatage Unix).
    derniere_verification: Option<u64>,
}

#[derive(Serialize)]
pub struct PackageView {
    id: String,
    name: String,
    category: Category,
    releases: Vec<ReleaseView>,
    /// Version plus récente que toutes celles installées (si le paquet est installé).
    maj: Option<String>,
}

#[derive(Serialize)]
pub struct ReleaseView {
    version: String,
    branch: String,
    build: Option<Build>,
    installed: bool,
    installing: bool,
    /// Apparue lors de la dernière recherche de mises à jour.
    nouveau: bool,
}

/// Catalogue + état d'installation de chaque version.
#[tauri::command]
pub fn catalog_list(state: State<'_, AppState>) -> Result<CatalogView> {
    let verif = crate::verification::lire(&state.paths);
    let cat = state.catalog.read().map_err(|e| Error::Interne(e.to_string()))?;
    let jobs = state.jobs.lock().map_err(|e| Error::Interne(e.to_string()))?;
    let packages = cat
        .packages
        .iter()
        .map(|(id, p)| {
            let mut releases: Vec<_> = p
                .releases
                .iter()
                .map(|r| ReleaseView {
                    version: r.version.clone(),
                    branch: r.branch(),
                    build: r.build.clone(),
                    installed: state.installer.is_installed(id, &r.version),
                    installing: jobs.contains_key(&job_key(id, &r.version)),
                    nouveau: verif.as_ref().is_some_and(|v| v.ajouts.contains(&format!("{id} {}", r.version))),
                })
                .collect();
            releases.sort_by(|a, b| version::cmp(&b.version, &a.version));
            let installee = releases.iter().filter(|r| r.installed).map(|r| r.version.clone()).max_by(|a, b| version::cmp(a, b));
            let maj = installee.and_then(|i| releases.iter().find(|r| !r.installed && version::cmp(&r.version, &i).is_gt()).map(|r| r.version.clone()));
            PackageView { id: id.clone(), name: p.name.clone(), category: p.category, releases, maj }
        })
        .collect::<Vec<_>>();
    // Regroupement par catégorie (serveurs web ensemble…), puis par nom.
    let mut packages = packages;
    packages.sort_by(|a, b| a.category.ordre().cmp(&b.category.ordre()).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(CatalogView {
        updated: cat.updated.clone(),
        packages,
        warning: state.catalog_warning.clone(),
        derniere_verification: verif.map(|v| v.verifie_le),
    })
}

/// Recherche de nouvelles versions sur les sites officiels (tous les paquets).
#[tauri::command]
pub async fn catalog_check_updates(state: State<'_, AppState>) -> Result<crate::verification::Verification> {
    crate::verification::verifier(&state).await
}

/// Lance l'installation ; la progression arrive via l'événement `install-progress`.
#[tauri::command]
pub async fn catalog_install(
    app: AppHandle,
    state: State<'_, AppState>,
    package: String,
    version: String,
) -> Result<InstalledPackage> {
    let release = {
        let cat = state.catalog.read().map_err(|e| Error::Interne(e.to_string()))?;
        cat.release(&package, &version)?.clone()
    };
    let key = job_key(&package, &version);
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut jobs = state.jobs.lock().map_err(|e| Error::Interne(e.to_string()))?;
        if jobs.contains_key(&key) {
            return Err(Error::DejaInstalle { id: package, version });
        }
        jobs.insert(key.clone(), cancel.clone());
    }
    let res = state
        .installer
        .install(&package, &release, &cancel, &|p| {
            let _ = app.emit(EVT_INSTALL, &p);
        })
        .await;
    if let Ok(mut jobs) = state.jobs.lock() {
        jobs.remove(&key);
    }
    if let Err(e) = &res {
        tracing::error!(%package, %version, erreur = %e, "installation échouée");
    }
    res
}

/// Demande l'annulation d'une installation en cours.
#[tauri::command]
pub fn catalog_cancel(state: State<'_, AppState>, package: String, version: String) -> Result<()> {
    if let Some(flag) = state.jobs.lock().map_err(|e| Error::Interne(e.to_string()))?.get(&job_key(&package, &version)) {
        flag.store(true, Ordering::Relaxed);
    }
    Ok(())
}

#[tauri::command]
pub fn catalog_uninstall(state: State<'_, AppState>, package: String, version: String) -> Result<()> {
    // Refus si un service utilise cette version (Windows bloquerait la suppression à moitié).
    let actif = |s: &ServiceState| !matches!(s, ServiceState::Arrete | ServiceState::Erreur { .. });
    let en_cours = if package == "php" {
        // Plusieurs versions de PHP peuvent tourner : on regarde les processus de celle-ci.
        let prefix = format!("php-{version}#");
        state.supervisor().states().iter().any(|s| s.id.starts_with(&prefix) && actif(&s.state))
    } else {
        let installed = state.installer.installed()?;
        state
            .orchestrator
            .overview(&state.settings(), &installed)
            .into_iter()
            .any(|g| g.software == package && g.version.as_deref() == Some(version.as_str()) && actif(&g.state))
    };
    if en_cours {
        return Err(Error::ServiceDejaDemarre { service: format!("{package} {version}") });
    }
    state.installer.uninstall(&package, &version)
}

#[tauri::command]
pub fn installed_list(state: State<'_, AppState>) -> Result<Vec<InstalledPackage>> {
    state.installer.installed()
}

// ---------------------------------------------------------------- services

#[tauri::command]
pub fn services_overview(state: State<'_, AppState>) -> Result<Vec<GroupView>> {
    let installed = state.installer.installed()?;
    Ok(state.orchestrator.overview(&state.settings(), &installed))
}

#[tauri::command]
pub async fn service_start(state: State<'_, AppState>, group: Group) -> Result<()> {
    let installed = state.installer.installed()?;
    state.orchestrator.start(group, &state.settings(), &installed).await
}

#[tauri::command]
pub async fn service_stop(state: State<'_, AppState>, group: Group) -> Result<()> {
    state.orchestrator.stop(group).await
}

#[tauri::command]
pub async fn service_restart(state: State<'_, AppState>, group: Group) -> Result<()> {
    state.orchestrator.stop(group).await?;
    let installed = state.installer.installed()?;
    state.orchestrator.start(group, &state.settings(), &installed).await
}

#[tauri::command]
pub async fn services_start_all(state: State<'_, AppState>) -> Result<()> {
    let installed = state.installer.installed()?;
    state.orchestrator.start_all(&state.settings(), &installed).await
}

#[tauri::command]
pub async fn services_stop_all(state: State<'_, AppState>) -> Result<()> {
    state.supervisor().stop_all().await;
    Ok(())
}

/// Dernières lignes du journal d'un groupe.
#[tauri::command]
pub fn service_log(state: State<'_, AppState>, group: Group) -> Result<String> {
    let installed = state.installer.installed()?;
    let view = state.orchestrator.overview(&state.settings(), &installed);
    let file = view.iter().find(|g| g.group == group).map(|g| g.log_file.clone()).unwrap_or_default();
    Ok(logs::tail(std::path::Path::new(&file), 200))
}

// ---------------------------------------------------------------- réglages

#[derive(Serialize)]
pub struct SettingsView {
    settings: Settings,
    warning: Option<serde_json::Value>,
    /// Domaines de sites autorisés (réservés au réseau local), dans l'ordre recommandé.
    tlds: &'static [&'static str],
}

#[tauri::command]
pub fn settings_get(state: State<'_, AppState>) -> Result<SettingsView> {
    Ok(SettingsView {
        settings: state.settings(),
        warning: state.settings_warning.clone(),
        tlds: rustserv_core::hosts::TLD_AUTORISES,
    })
}

#[derive(Serialize)]
pub struct SaveResult {
    /// Le domaine des sites a changé : les domaines doivent être redéclarés dans Windows.
    domaine_change: bool,
    /// Des services tournent avec les anciens réglages.
    redemarrage_requis: bool,
}

/// Enregistre les réglages. Un changement de domaine est appliqué tout de suite
/// (configurations et certificats régénérés, serveur web redémarré s'il tournait) ;
/// les autres réglages s'appliquent au prochain (re)démarrage des services.
#[tauri::command]
pub async fn settings_save(app: tauri::AppHandle, state: State<'_, AppState>, settings: Settings) -> Result<SaveResult> {
    settings.validate()?;
    let ancien = state.settings();
    settings.save(&state.paths)?;
    let domaine_change = settings.tld != ancien.tld;
    // Autres changements (ports, serveur web, pool PHP…) : effectifs au prochain redémarrage.
    // La langue s'applique tout de suite (interface rechargée, menu de la zone de notification).
    let autres_changements = Settings { tld: settings.tld.clone(), langue: settings.langue.clone(), ..ancien.clone() } != settings;
    *state.settings.write().map_err(|e| Error::Interne(e.to_string()))? = settings.clone();
    let en_marche = !state.orchestrator.running_groups().is_empty();
    if autres_changements && en_marche {
        *state.restart_pending.lock().map_err(|e| Error::Interne(e.to_string()))? = true;
    }
    if settings.langue != ancien.langue {
        crate::tray::maj_langue(&app);
    }
    if domaine_change {
        tracing::info!(de = %ancien.tld, vers = %settings.tld, "domaine des sites modifié");
        let installed = state.installer.installed()?;
        state.orchestrator.apply(&settings, &installed).await?;
    }
    Ok(SaveResult { domaine_change, redemarrage_requis: autres_changements && en_marche })
}

/// « Gérer les bases » : installe Adminer si besoin, démarre le moteur demandé (MariaDB par
/// défaut, MySQL ou PostgreSQL) et le serveur web s'ils sont arrêtés (ou recharge sa
/// configuration), puis renvoie l'adresse d'Adminer connectée à l'instance voulue.
#[tauri::command]
pub async fn adminer_open(state: State<'_, AppState>, port: Option<u16>, moteur: Option<rustserv_core::db::Moteur>) -> Result<String> {
    use rustserv_core::db::Moteur;
    let moteur = moteur.unwrap_or(Moteur::Mariadb);
    use rustserv_core::orchestrator::Group;
    let mut nouveau = false;
    if !state.installer.installed()?.iter().any(|p| p.package == "adminer") {
        let release = {
            let cat = state.catalog.read().map_err(|e| Error::Interne(e.to_string()))?;
            match cat.latest("adminer", None) {
                Some(r) => r.clone(),
                None => rustserv_core::catalog::Catalog::embedded()?
                    .latest("adminer", None)
                    .cloned()
                    .ok_or_else(|| Error::PaquetInconnu { id: "adminer".into() })?,
            }
        };
        state.installer.install("adminer", &release, &std::sync::atomic::AtomicBool::new(false), &|_| {}).await?;
        nouveau = true;
    }
    let settings = state.settings();
    let installed = state.installer.installed()?;
    let actifs = state.orchestrator.running_groups();
    if nouveau && actifs.contains(&Group::Web) {
        // Le serveur web doit connaître la nouvelle adresse /adminer/.
        state.orchestrator.apply(&settings, &installed).await?;
    }
    let groupe = Group::de_moteur(moteur);
    if !actifs.contains(&groupe) {
        state.orchestrator.start(groupe, &settings, &installed).await?;
    }
    if moteur == Moteur::Postgresql {
        // Adminer tourne avec le PHP par défaut : il lui faut l'extension pgsql.
        crate::ext_commands::activer_pgsql(&state, &settings, &installed, None).await;
    }
    if !actifs.contains(&Group::Web) {
        state.orchestrator.start(Group::Web, &settings, &installed).await?;
    }
    let http = settings.ports.http;
    let base = if http == 80 { "http://localhost/adminer/".to_string() } else { format!("http://localhost:{http}/adminer/") };
    let port_defaut = match moteur {
        Moteur::Mariadb => settings.ports.mariadb,
        Moteur::Mysql => settings.ports.mysql,
        Moteur::Postgresql => settings.ports.postgresql,
    };
    let port = port.unwrap_or(port_defaut);
    Ok(match moteur {
        Moteur::Postgresql => format!("{base}?port={port}&driver=pgsql"),
        _ if port != settings.ports.mariadb => format!("{base}?port={port}"),
        _ => base,
    })
}

/// Un redémarrage est-il nécessaire pour appliquer des réglages ?
#[tauri::command]
pub fn services_restart_pending(state: State<'_, AppState>) -> Result<bool> {
    let mut p = state.restart_pending.lock().map_err(|e| Error::Interne(e.to_string()))?;
    // Plus rien ne tourne : les réglages s'appliqueront au prochain démarrage.
    if state.orchestrator.running_groups().is_empty() {
        *p = false;
    }
    Ok(*p)
}

/// Redémarre tout ce qui tourne avec les réglages et configurations actuels.
#[tauri::command]
pub async fn services_restart_all(state: State<'_, AppState>) -> Result<Vec<Group>> {
    let installed = state.installer.installed()?;
    let res = state.orchestrator.restart_running(&state.settings(), &installed).await;
    *state.restart_pending.lock().map_err(|e| Error::Interne(e.to_string()))? = false;
    res
}

// ---------------------------------------------------------------- démarrage avec Windows

/// Inscription de Rustserv au démarrage de Windows (clé Run du compte).
#[tauri::command]
pub fn demarrage_windows_get() -> Result<rustserv_core::demarrage::Etat> {
    let exe = std::env::current_exe().map_err(|e| Error::Interne(e.to_string()))?;
    Ok(rustserv_core::demarrage::etat(&exe))
}

#[tauri::command]
pub fn demarrage_windows_set(actif: bool) -> Result<rustserv_core::demarrage::Etat> {
    let exe = std::env::current_exe().map_err(|e| Error::Interne(e.to_string()))?;
    rustserv_core::demarrage::regler(&exe, actif)
}
