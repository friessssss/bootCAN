//! The app's menu. On a Mac it is at the top of the screen, elsewhere at the
//! top of the window.

#[cfg(not(target_os = "macos"))]
use tauri::menu::Submenu;
use tauri::menu::{Menu, MenuEvent, MenuItem};
#[cfg(target_os = "macos")]
use tauri::menu::{MenuItemKind, HELP_SUBMENU_ID};
use tauri::{AppHandle, Emitter, Manager, Runtime};

const CHECK_SETUP: &str = "check-setup";

/// Adds Help → Check Setup… to what every Mac app has, such as Copy and Quit.
#[cfg(target_os = "macos")]
pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let menu = Menu::default(app)?;
    if let Some(MenuItemKind::Submenu(help)) = menu.get(HELP_SUBMENU_ID) {
        help.append(&check_setup(app)?)?;
    }
    Ok(menu)
}

/// Only Help → Check Setup…, because the rest works without a menu.
#[cfg(not(target_os = "macos"))]
pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let help = Submenu::with_items(app, "&Help", true, &[&check_setup(app)?])?;
    Menu::with_items(app, &[&help])
}

fn check_setup<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<MenuItem<R>> {
    MenuItem::with_id(app, CHECK_SETUP, "&Check Setup…", true, None::<&str>)
}

/// The page opens the screen, unless a dialog is in the way.
pub fn on_event<R: Runtime>(app: &AppHandle<R>, event: MenuEvent) {
    if event.id() != CHECK_SETUP {
        return;
    }
    // A Mac app can be in front while its window is in the Dock.
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
    if let Err(e) = app.emit("open-setup", ()) {
        log::error!("Failed to emit open-setup: {:?}", e);
    }
}
