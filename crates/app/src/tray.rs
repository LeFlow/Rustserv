//! Icône de la zone de notification et son menu.
//!
//! Le menu natif ne passe pas par l'i18n de l'interface web : ses deux libellés sont
//! traduits ici, selon `Settings::langue_effective`.

use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle,
};

fn libelles(app: &AppHandle) -> [&'static str; 2] {
    use tauri::Manager;
    match app.state::<crate::state::AppState>().settings().langue_effective() {
        "en" => ["Open Rustserv", "Stop the services and quit"],
        _ => ["Ouvrir Rustserv", "Arrêter les services et quitter"],
    }
}

fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let [ouvrir, quitter] = libelles(app);
    let show = MenuItem::with_id(app, "show", ouvrir, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", quitter, true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    Menu::with_items(app, &[&show, &sep, &quit])
}

/// Langue changée dans les Paramètres : menu reconstruit.
pub fn maj_langue(app: &AppHandle) {
    if let (Some(tray), Ok(m)) = (app.tray_by_id("main"), menu(app)) {
        let _ = tray.set_menu(Some(m));
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let menu = menu(app)?;

    TrayIconBuilder::with_id("main")
        .icon(app.default_window_icon().cloned().expect("icône manquante"))
        .tooltip("Rustserv")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => crate::show_main(app),
            "quit" => crate::quit(app.clone()),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // Clic gauche sur l'icône : ouvre la fenêtre.
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                crate::show_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}
