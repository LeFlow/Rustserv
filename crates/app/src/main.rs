//! Point d'entrée de l'application Tauri.
//!
//! Cette couche reste volontairement fine : elle crée la fenêtre et l'icône
//! de notification, puis expose les fonctions du noyau (`rustserv-core`) à
//! l'interface sous forme de « commandes » Tauri.

// Pas de console noire derrière la fenêtre en version finale.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod compat_commands;
mod ext_commands;
mod mariadb_commands;
mod migration_commands;
mod php_commands;
mod site_commands;
mod state;
mod tray;
mod verification;

use rustserv_core::{demarrage, Paths};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

fn main() {
    let paths = Paths::detect().unwrap_or_else(|e| fatal(Fatal::Dossier, &e.to_string()));
    if let Err(e) = paths.ensure_layout() {
        fatal(Fatal::Ecriture(paths.root()), &e.to_string());
    }
    let _log_guard = init_logs(&paths);
    tracing::info!(racine = %paths.root().display(), "démarrage de Rustserv");
    // Une seule instance par dossier : un second lancement (double-clic alors que Rustserv
    // tourne dans la zone de notification) réaffiche la fenêtre existante puis se termine.
    let instance = match rustserv_core::platform::instance_unique(&demarrage::cle_instance(paths.root())) {
        Ok(Some(i)) => Some(i),
        Ok(None) => {
            tracing::info!("Rustserv est déjà lancé : fenêtre existante réaffichée");
            return;
        }
        Err(e) => {
            tracing::warn!(erreur = %e, "verrou d'instance unique indisponible");
            None
        }
    };
    // Lancé par Windows à l'ouverture de session : fenêtre cachée (zone de notification).
    let discret = std::env::args().any(|a| a == demarrage::ARGUMENT);
    if let Ok(exe) = std::env::current_exe() {
        demarrage::corriger_apres_deplacement(&exe);
    }
    // Dossier déplacé (version portable copiée ailleurs) : chemins des configurations corrigés.
    // Modules WordPress de partage laissés par un arrêt brutal.
    rustserv_core::partage::nettoyer(&paths);
    if let Err(e) = rustserv_core::relocation::relocate(&paths) {
        tracing::error!(erreur = %e, "correction des chemins après déplacement impossible");
    }

    let state = state::AppState::new(paths.clone()).unwrap_or_else(|e| fatal(Fatal::Initialisation, &format!("{e} ({})", e.params())));

    tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::catalog_list,
            commands::catalog_check_updates,
            commands::catalog_install,
            commands::catalog_cancel,
            commands::catalog_uninstall,
            commands::installed_list,
            commands::services_overview,
            commands::service_start,
            commands::service_stop,
            commands::service_restart,
            commands::services_start_all,
            commands::demarrage_windows_get,
            commands::demarrage_windows_set,
            commands::services_stop_all,
            commands::service_log,
            commands::settings_get,
            commands::settings_save,
            commands::services_restart_pending,
            commands::services_restart_all,
            commands::adminer_open,
            migration_commands::migration_detect,
            migration_commands::migration_run,
            migration_commands::site_wp_fix,
            mariadb_commands::bases_versions,
            mariadb_commands::site_set_base,
            php_commands::php_overview,
            php_commands::php_set_default,
            php_commands::php_pin,
            php_commands::php_check_updates,
            php_commands::php_upgrade,
            php_commands::sites_list,
            php_commands::site_set_php,
            ext_commands::php_extensions,
            ext_commands::php_extension_set,
            ext_commands::php_pecl_list,
            ext_commands::php_pecl_install,
            ext_commands::php_profiles,
            ext_commands::php_profile_plan,
            ext_commands::php_profile_apply,
            ext_commands::open_path,
            site_commands::hosts_status,
            site_commands::hosts_sync,
            site_commands::sites_refresh,
            site_commands::site_create,
            site_commands::site_vscode_debug,
            site_commands::site_partages,
            site_commands::site_partager,
            site_commands::site_partage_arreter,
            ext_commands::php_xdebug_get,
            ext_commands::php_xdebug_demarrage,
            mariadb_commands::site_backups,
            mariadb_commands::site_backup,
            mariadb_commands::site_restore,
            mariadb_commands::site_backup_delete,
            site_commands::site_config_get,
            site_commands::site_config_save,
            site_commands::ssl_status,
            site_commands::ssl_enable,
            site_commands::ssl_disable,
            site_commands::terminal_open,
            site_commands::terminal_write,
            site_commands::terminal_resize,
            site_commands::terminal_close,
            compat_commands::compat_tools_status,
            compat_commands::compat_tools_install,
            compat_commands::compat_run,
            compat_commands::compat_install_framework,
            compat_commands::compat_phpcs,
            compat_commands::compat_phpstan,
            compat_commands::compat_cancel,
            ext_commands::site_php_plan,
        ])
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            // Fenêtre créée en code pour stocker le profil WebView2 dans le
            // dossier portable (sinon il irait dans %LOCALAPPDATA%).
            // Taille confortable (page Sites lisible), limitée à 92 % de l'écran (petits portables).
            let (mut largeur, mut hauteur) = (1400.0_f64, 900.0_f64);
            if let Ok(Some(ecran)) = app.primary_monitor() {
                let taille = ecran.size().to_logical::<f64>(ecran.scale_factor());
                largeur = largeur.min(taille.width * 0.92);
                hauteur = hauteur.min(taille.height * 0.92);
            }
            WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title("Rustserv")
                .inner_size(largeur, hauteur)
                .min_inner_size(900.0, 600.0)
                .center()
                .visible(!discret)
                .data_directory(paths.tmp().join("webview"))
                .build()?;
            tray::create(app.handle())?;
            forward_service_events(app.handle());
            verification::au_demarrage(app.handle());
            if let Some(instance) = instance {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    while instance.attendre_demande() {
                        show_main(&handle);
                    }
                });
            }
            if app.state::<state::AppState>().settings().services_au_lancement {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let state = handle.state::<state::AppState>();
                    let r = match state.installer.installed() {
                        Ok(installed) => state.orchestrator.start_all(&state.settings(), &installed).await,
                        Err(e) => Err(e),
                    };
                    match r {
                        Ok(()) => tracing::info!("services démarrés au lancement"),
                        Err(e) => tracing::warn!(erreur = %e, "démarrage des services au lancement"),
                    }
                });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Fermer la fenêtre la masque : l'app continue dans la zone de notification.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .unwrap_or_else(|e| fatal(Fatal::Fenetre, &e.to_string()));
}

/// Causes d'un échec au démarrage, avant que l'interface (et ses traductions) existe.
enum Fatal<'a> {
    Dossier,
    Ecriture(&'a std::path::Path),
    Initialisation,
    Fenetre,
}

/// Échec au démarrage : journalisé, puis expliqué dans une boîte de dialogue Windows (sinon
/// l'application semble ne jamais s'ouvrir). Seul texte destiné à l'utilisateur côté Rust :
/// l'interface n'est pas disponible ici.
fn fatal(cause: Fatal, detail: &str) -> ! {
    let fr = rustserv_core::platform::langue_systeme() == "fr";
    let message = match (cause, fr) {
        (Fatal::Dossier, true) => "Rustserv ne trouve pas son propre dossier.".to_string(),
        (Fatal::Dossier, false) => "Rustserv cannot find its own folder.".to_string(),
        (Fatal::Ecriture(d), true) => format!(
            "Rustserv ne peut pas écrire dans son dossier :\n{}\n\nRustserv est portable : placez-le dans un dossier qui vous appartient (par exemple C:\\Rustserv), pas dans « Program Files ».",
            d.display()
        ),
        (Fatal::Ecriture(d), false) => format!(
            "Rustserv cannot write to its folder:\n{}\n\nRustserv is portable: put it in a folder you own (for example C:\\Rustserv), not in “Program Files”.",
            d.display()
        ),
        (Fatal::Initialisation, true) => "Rustserv n'a pas pu s'initialiser. Consultez logs\\rustserv.log dans son dossier.".to_string(),
        (Fatal::Initialisation, false) => "Rustserv could not initialise. See logs\\rustserv.log in its folder.".to_string(),
        (Fatal::Fenetre, true) => "La fenêtre de Rustserv n'a pas pu s'ouvrir. Sous Windows 10, installez le « Microsoft Edge WebView2 Runtime » (gratuit, site de Microsoft), puis relancez Rustserv.".to_string(),
        (Fatal::Fenetre, false) => "The Rustserv window could not open. On Windows 10, install the “Microsoft Edge WebView2 Runtime” (free, from Microsoft), then start Rustserv again.".to_string(),
    };
    tracing::error!(detail, "échec au démarrage");
    let detail_titre = if fr { "Détail" } else { "Details" };
    rustserv_core::platform::boite_erreur("Rustserv", &format!("{message}\n\n{detail_titre} : {detail}"));
    std::process::exit(1)
}

/// Journaux : fichier `logs/rustserv.log` (rotation quotidienne) + console en dev.
fn init_logs(paths: &Paths) -> tracing_appender::non_blocking::WorkerGuard {
    use tracing_subscriber::{fmt, prelude::*, EnvFilter};
    // Un fichier par jour : on garde les 14 derniers.
    rustserv_core::process::logs::purge_quotidiens(&paths.logs(), "rustserv.log.", 14);
    let file = tracing_appender::rolling::daily(paths.logs(), "rustserv.log");
    let (writer, guard) = tracing_appender::non_blocking(file);
    let filter = EnvFilter::try_from_env("RUSTSERV_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_writer(writer).with_ansi(false))
        .with(fmt::layer().with_writer(std::io::stderr))
        .init();
    guard
}

/// Relaie les changements d'état des services vers l'interface (`service-status`).
fn forward_service_events(app: &tauri::AppHandle) {
    use tauri::Emitter;
    let mut rx = app.state::<state::AppState>().supervisor().subscribe();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let _ = app.emit(commands::EVT_SERVICE, &ev);
                }
                // Événements perdus (UI trop lente) : on continue, l'UI peut relire l'état complet.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });
}

/// Arrête proprement tous les services (important pour MariaDB) puis quitte.
pub(crate) fn quit(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let sup = app.state::<state::AppState>().supervisor().clone();
        tracing::info!("arrêt de tous les services avant de quitter");
        app.state::<state::AppState>().terminals.close_all();
        app.state::<state::AppState>().partages.tout_arreter();
        sup.stop_all().await;
        app.exit(0);
    });
}

/// Ré-affiche et met au premier plan la fenêtre principale.
pub(crate) fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}
