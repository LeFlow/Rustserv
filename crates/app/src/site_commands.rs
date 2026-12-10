//! Commandes de la phase 4 : domaines (.test), HTTPS et terminal intégré.

use crate::state::AppState;
use rustserv_core::hosts::{self, HostsStatus};
use rustserv_core::creation;
use rustserv_core::db::{ChoixBase, Moteur};
use rustserv_core::services::Stack;
use rustserv_core::site_config;
use rustserv_core::ssl::{self, SslStatus};
use rustserv_core::{platform, Error, Result};
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

pub const EVT_TERMINAL_OUTPUT: &str = "terminal-output";
pub const EVT_TERMINAL_EXIT: &str = "terminal-exit";

fn interne(e: impl std::fmt::Display) -> Error {
    Error::Interne(e.to_string())
}

/// Regénère les configurations et redémarre ce qui tourne (nouveau site, HTTPS…).
async fn appliquer(state: &AppState) -> Result<()> {
    let installed = state.installer.installed()?;
    state.orchestrator.apply(&state.settings(), &installed).await
}

// ---------------------------------------------------------------- domaines

#[tauri::command]
pub fn hosts_status(state: State<'_, AppState>) -> Result<HostsStatus> {
    hosts::status(&state.paths, &state.settings())
}

/// Met à jour le fichier hosts (fenêtre UAC de Windows).
#[tauri::command]
pub async fn hosts_sync(state: State<'_, AppState>) -> Result<HostsStatus> {
    let (paths, settings) = (state.paths.clone(), state.settings());
    let helper = hosts::helper_path()?;
    tauri::async_runtime::spawn_blocking(move || hosts::sync(&paths, &settings, &helper)).await.map_err(interne)??;
    hosts::status(&state.paths, &state.settings())
}

/// Prend en compte les sites ajoutés/supprimés dans www/ (configs + redémarrage du serveur web).
#[tauri::command]
pub async fn sites_refresh(state: State<'_, AppState>) -> Result<()> {
    appliquer(&state).await
}

// ---------------------------------------------------------------- création de site

pub const EVT_CREATION: &str = "creation-progress";

/// Crée un site (WordPress, Laravel, Symfony ou vide) avec le PHP et la base choisis
/// (`None` = valeurs par défaut). La base est démarrée si besoin ; les choix ne sont
/// enregistrés qu'en cas de succès, puis le serveur web est reconfiguré s'il tourne.
#[tauri::command]
pub async fn site_create(
    app: AppHandle,
    state: State<'_, AppState>,
    demande: creation::Demande,
    php: Option<String>,
    base: Option<String>,
) -> Result<creation::Resultat> {
    creation::verifier_nom(&state.paths, &demande.nom)?;
    let ancien = state.settings();
    let mut nouveau = ancien.clone();
    let installed = state.installer.installed()?;
    let nom = demande.nom.clone();
    if let Some(b) = php.filter(|b| !b.is_empty()) {
        nouveau.site_php.insert(nom.clone(), b);
    }
    // Choisir la base par défaut = aucun choix (même règle que le changement de base d'un site).
    let mut choix = base.as_deref().and_then(ChoixBase::parse);
    if let (Some(c), Ok(defaut)) = (&choix, Stack::new(&state.paths, &ancien, &installed).default_site_db()) {
        let m = Stack::moteur_de(defaut);
        if c.moteur == m && c.branche == m.branche(&defaut.version) {
            choix = None;
        }
    }
    nouveau.set_choix_base(&nom, choix.as_ref());

    let cible = if demande.modele.avec_base() {
        let pkg = Stack::new(&state.paths, &nouveau, &installed).site_db(&nom)?.clone();
        let port = state.orchestrator.ensure_db(&nouveau, &installed, &pkg).await?;
        let moteur = Stack::moteur_de(&pkg);
        if moteur == Moteur::Postgresql {
            crate::ext_commands::activer_pgsql(&state, &nouveau, &installed, Some(&nom)).await;
        }
        let client = Stack::new(&state.paths, &nouveau, &installed).db_client(&pkg)?;
        Some(creation::BaseCible { moteur, version: pkg.version.clone(), port, client })
    } else {
        None
    };

    // Adresse définitive du site : HTTPS si l'autorité locale est approuvée par Windows.
    let https = ssl::status(&state.paths).map(|s| s.ca.is_some() && s.installee).unwrap_or(false);
    let p = &nouveau.ports;
    let url = match (https, p.https, p.http) {
        (true, 443, _) => format!("https://{nom}.{}/", nouveau.tld),
        (true, port, _) => format!("https://{nom}.{}:{port}/", nouveau.tld),
        (false, _, 80) => format!("http://{nom}.{}/", nouveau.tld),
        (false, _, port) => format!("http://{nom}.{}:{port}/", nouveau.tld),
    };
    let catalog = state.catalog.read().map_err(interne)?.clone();
    let progression = |e: creation::Etape| {
        let _ = app.emit(EVT_CREATION, e);
    };
    let resultat = creation::creer(&state.paths, &nouveau, &state.installer, &catalog, &demande, cible.as_ref(), &url, &progression).await?;
    if nouveau != ancien {
        nouveau.save(&state.paths)?;
        *state.settings.write().map_err(interne)? = nouveau.clone();
    }
    state.orchestrator.apply(&nouveau, &state.installer.installed()?).await?;
    Ok(resultat)
}

// ---------------------------------------------------------------- débogage (Xdebug + VS Code)

/// Crée (ou met à jour) `.vscode/launch.json` du site avec le PHP du site.
#[tauri::command]
pub fn site_vscode_debug(state: State<'_, AppState>, site: String, langue: Option<String>) -> Result<rustserv_core::php::xdebug::ConfigVscode> {
    use rustserv_core::php::{setup::php_ini_path, xdebug};
    let dossier = state.paths.www().join(&site);
    if !rustserv_core::sauvegarde::site_valide(&site) || !dossier.is_dir() {
        return Err(Error::Interne(format!("site introuvable : {site}")));
    }
    let settings = state.settings();
    let installed = state.installer.installed()?;
    let php = Stack::new(&state.paths, &settings, &installed).site_php(&site).cloned().ok_or_else(|| Error::NonInstalle { id: "php".into(), version: String::new() })?;
    let reglages = state.orchestrator.xdebug_reglages(&state.installer, &settings, &php.version)?;
    let contenu = xdebug::launch_json(&php.path.join("php.exe"), &php_ini_path(&state.paths, &php.version), reglages.port, langue.as_deref() == Some("en"));
    xdebug::ecrire_vscode(&dossier, &contenu)
}

// ---------------------------------------------------------------- configuration personnalisée

/// Configuration personnalisée d'un site (ou de localhost : `_localhost`).
#[derive(Serialize)]
pub struct SiteConfig {
    /// Serveur web concerné (« nginx » / « apache ») : chacun a son propre fichier.
    serveur: rustserv_core::settings::WebServer,
    chemin: String,
    contenu: String,
}

#[tauri::command]
pub fn site_config_get(state: State<'_, AppState>, site: String) -> Result<SiteConfig> {
    let serveur = state.settings().web_server;
    let chemin = site_config::chemin(&state.paths, serveur, &site)?;
    let contenu = site_config::lire(&state.paths, serveur, &site)?;
    Ok(SiteConfig { serveur, chemin: chemin.display().to_string(), contenu })
}

/// Enregistre après validation par le serveur web (`nginx -t` / `httpd -t`) : en cas
/// d'erreur, l'ancien fichier est remis et l'erreur du serveur renvoyée. Puis le serveur
/// web est redémarré s'il tournait. Contenu vide = retour à la configuration standard.
#[tauri::command]
pub async fn site_config_save(state: State<'_, AppState>, site: String, contenu: String) -> Result<()> {
    let (paths, settings) = (state.paths.clone(), state.settings());
    let installed = state.installer.installed()?;
    let inst = installed.clone();
    tauri::async_runtime::spawn_blocking(move || site_config::enregistrer(&Stack::new(&paths, &settings, &inst), &site, &contenu))
        .await
        .map_err(interne)??;
    state.orchestrator.apply(&state.settings(), &installed).await
}

// ---------------------------------------------------------------- HTTPS

#[tauri::command]
pub fn ssl_status(state: State<'_, AppState>) -> Result<SslStatus> {
    ssl::status(&state.paths)
}

/// Crée l'autorité locale (si besoin), la fait approuver par Windows (fenêtre de
/// confirmation) puis active le HTTPS sur les serveurs en marche.
#[tauri::command]
pub async fn ssl_enable(state: State<'_, AppState>) -> Result<SslStatus> {
    let paths = state.paths.clone();
    let approuvee = tauri::async_runtime::spawn_blocking(move || -> Result<bool> {
        let ca = ssl::ensure_ca(&paths)?;
        if platform::root_cert_installed(&ca.der) {
            return Ok(true);
        }
        platform::install_root_cert(&ca.der).map_err(|e| Error::Ssl { detail: e.to_string() })
    })
    .await
    .map_err(interne)??;
    if !approuvee {
        return Err(Error::AdminRefuse { operation: "approbation du certificat Rustserv".into() });
    }
    appliquer(&state).await?;
    ssl::status(&state.paths)
}

/// Retire l'autorité de Windows, supprime les certificats et désactive le HTTPS.
#[tauri::command]
pub async fn ssl_disable(state: State<'_, AppState>) -> Result<SslStatus> {
    let paths = state.paths.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<()> {
        if let Some(ca) = ssl::load_ca(&paths)? {
            platform::remove_root_cert(&ca.der).map_err(|e| Error::Ssl { detail: e.to_string() })?;
        }
        ssl::delete_all(&paths)
    })
    .await
    .map_err(interne)??;
    appliquer(&state).await?;
    ssl::status(&state.paths)
}

// ---------------------------------------------------------------- terminal

#[derive(Serialize, Clone)]
struct TerminalOutput {
    id: u32,
    data: String,
}

#[derive(Serialize)]
pub struct TerminalInfo {
    id: u32,
    cwd: String,
    php: Option<String>,
}

#[tauri::command]
pub fn terminal_open(app: AppHandle, state: State<'_, AppState>, site: Option<String>, cols: u16, rows: u16) -> Result<TerminalInfo> {
    let settings = state.settings();
    let installed = state.installer.installed()?;
    let stack = rustserv_core::services::Stack::new(&state.paths, &settings, &installed);
    let env = stack.terminal_env(site.as_deref())?;
    // php.ini de la version utilisée (créé au besoin) pour que PHPRC soit valide.
    if let Some(php) = site.as_deref().and_then(|s| stack.site_php(s)).or_else(|| stack.default_php()) {
        rustserv_core::php::ensure_php_ini(&state.paths, &php.path, &php.version, &settings)?;
    }
    let (a1, a2) = (app.clone(), app.clone());
    let id = state.terminals.open(
        &env,
        cols.max(20),
        rows.max(5),
        Arc::new(move |id, data| {
            let _ = a1.emit(EVT_TERMINAL_OUTPUT, TerminalOutput { id, data });
        }),
        Arc::new(move |id| {
            let _ = a2.emit(EVT_TERMINAL_EXIT, id);
        }),
    )?;
    Ok(TerminalInfo { id, cwd: env.cwd.display().to_string(), php: env.php })
}

#[tauri::command]
pub fn terminal_write(state: State<'_, AppState>, id: u32, data: String) -> Result<()> {
    state.terminals.write(id, &data)
}

#[tauri::command]
pub fn terminal_resize(state: State<'_, AppState>, id: u32, cols: u16, rows: u16) -> Result<()> {
    state.terminals.resize(id, cols.max(20), rows.max(5))
}

#[tauri::command]
pub fn terminal_close(state: State<'_, AppState>, id: u32) {
    state.terminals.close(id);
}

// ------------------------------------------------------------------ Partage sur Internet

/// Partages en cours (adresse publique par site).
#[tauri::command]
pub fn site_partages(state: State<'_, AppState>) -> Vec<rustserv_core::partage::EtatPartage> {
    state.partages.lister()
}

/// Partage un site sur Internet : installe cloudflared s'il manque, démarre le serveur web
/// (et la base du site) si besoin, ouvre le tunnel et renvoie son adresse publique.
#[tauri::command]
pub async fn site_partager(state: State<'_, AppState>, site: String) -> Result<rustserv_core::partage::EtatPartage> {
    use rustserv_core::orchestrator::Group;
    if let Some(e) = state.partages.lister().into_iter().find(|p| p.site == site) {
        return Ok(e);
    }
    let outil = match state.installer.installed()?.into_iter().filter(|p| p.package == "cloudflared").max_by(|a, b| rustserv_core::catalog::version::cmp(&a.version, &b.version)) {
        Some(p) => p,
        None => {
            let release = {
                let cat = state.catalog.read().map_err(interne)?;
                match cat.latest("cloudflared", None) {
                    Some(r) => r.clone(),
                    None => rustserv_core::catalog::Catalog::embedded()?.latest("cloudflared", None).cloned().ok_or_else(|| Error::PaquetInconnu { id: "cloudflared".into() })?,
                }
            };
            state.installer.install("cloudflared", &release, &std::sync::atomic::AtomicBool::new(false), &|_| {}).await?
        }
    };
    let settings = state.settings();
    let installed = state.installer.installed()?;
    if !state.orchestrator.running_groups().contains(&Group::Web) {
        state.orchestrator.start(Group::Web, &settings, &installed).await?;
    }
    // Base du site : démarrée si possible (un site sans base fonctionne quand même).
    if let Ok(pkg) = Stack::new(&state.paths, &settings, &installed).site_db(&site).cloned() {
        if let Err(e) = state.orchestrator.ensure_db(&settings, &installed, &pkg).await {
            tracing::warn!(site, erreur = %e, "base du site non démarrée pour le partage");
        }
    }
    let p = rustserv_core::partage::demarrer(&state.paths, &outil.path.join("cloudflared.exe"), &site, &settings.tld, settings.ports.http).await?;
    Ok(state.partages.ajouter(p))
}

#[tauri::command]
pub fn site_partage_arreter(state: State<'_, AppState>, site: String) {
    state.partages.arreter(&site);
}
