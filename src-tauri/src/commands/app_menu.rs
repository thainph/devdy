//! Native application menu (File / Edit / View / Session / Go / Tab / Window /
//! Help).
//!
//! The menu's *contents* are described by the frontend and sent down here as a
//! spec, rather than hardcoded in Rust. Two reasons:
//!
//!  - i18n. Labels have to follow the app language, which lives in vue-i18n.
//!    The frontend re-sends the spec whenever the language changes. That covers
//!    the OS-provided items too (Copy, Quit, …): they get an explicit label, or
//!    macOS would title them in the *system* language and mix two languages in
//!    one menu.
//!  - The actions themselves are frontend concerns (route pushes, layout
//!    toggles, the quick-capture overlay). Rust only reports *which* item was
//!    clicked; `src/lib/appMenu.ts` owns what that means.
//!
//! Clicking an item emits `menu://action` to the main window with the item id
//! as payload (see `MENU_ACTION_EVENT`).
//!
//! The Window menu also lists every open window. That list is owned by the tray
//! (`tray.rs`), which any window can refresh, so the last spec is cached here and
//! the menu is rebuilt whenever the tray's window list changes.
//!
//! Rebuilding installs a whole new menu on the main thread, which stalls the
//! webview's paint. So the few items that follow the screen in view (Hide/Show
//! List, the Session items) are patched in place instead, through
//! `update_app_menu_items` and the item handles kept from the last build.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::Deserialize;
use tauri::menu::{
    IsMenuItem, MenuBuilder, MenuItem, MenuItemBuilder, PredefinedMenuItem, Submenu, SubmenuBuilder,
};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use super::tray::{self, TrayItem};

/// Event carrying a clicked item's id to the main window's webview.
pub const MENU_ACTION_EVENT: &str = "menu://action";
/// Id of the Quit item. The OS-provided Quit sends `terminate:` straight to
/// NSApp, which exits without a prevent-able `ExitRequested`, so Quit is a
/// normal item that closes the main window instead: the same path as tray Quit,
/// which asks first when work is still running (see `procs::quit`).
const QUIT_ITEM_ID: &str = "app:quit";

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ItemSpec {
    /// A normal, clickable item that reports back to the frontend.
    #[serde(rename_all = "camelCase")]
    Item {
        id: String,
        label: String,
        /// e.g. "CmdOrCtrl+B". The OS handles it; no webview keydown involved.
        accelerator: Option<String>,
        /// Greyed out when false (e.g. "Stop" with no running session in view).
        #[serde(default = "default_true")]
        enabled: bool,
    },
    /// An OS-provided item (copy/paste/quit/…). Handled entirely by the system,
    /// which is exactly why Edit must keep them: without a Copy item in the
    /// menu, macOS never delivers ⌘C to the webview at all.
    Predefined {
        role: String,
        label: Option<String>,
    },
    /// A nested submenu.
    Submenu {
        label: String,
        items: Vec<ItemSpec>,
    },
    /// Placeholder for the list of open windows (from the tray's cache).
    WindowList,
    Separator,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct SubmenuSpec {
    label: String,
    items: Vec<ItemSpec>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MenuSpec {
    submenus: Vec<SubmenuSpec>,
}

/// The last spec the frontend sent, so the menu can be rebuilt when only the
/// window list changed.
#[derive(Default)]
pub struct AppMenuState {
    spec: Mutex<Option<MenuSpec>>,
}

/// Handles of the installed menu's clickable items, by id, so an update can
/// change a label or the enabled state without a rebuild. Managed on the first
/// build (it is generic over the runtime, unlike `AppMenuState`).
struct AppMenuItems<R: Runtime>(Mutex<HashMap<String, MenuItem<R>>>);

/// A change to one clickable item: its label and/or whether it is enabled.
#[derive(Debug, Clone, Deserialize)]
pub struct ItemUpdate {
    id: String,
    label: Option<String>,
    enabled: Option<bool>,
}

/// Apply `update` to the item with its id in the cached spec. Whether it was found.
fn patch_spec(items: &mut [ItemSpec], update: &ItemUpdate) -> bool {
    for item in items {
        match item {
            ItemSpec::Item {
                id, label, enabled, ..
            } if *id == update.id => {
                if let Some(l) = &update.label {
                    *label = l.clone();
                }
                if let Some(e) = update.enabled {
                    *enabled = e;
                }
                return true;
            }
            ItemSpec::Submenu { items, .. } => {
                if patch_spec(items, update) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Build one OS-provided item with the given label. Unknown roles yield `None`
/// rather than failing the whole menu: a typo should cost one item, not the
/// entire menu bar. Roles a platform doesn't support (services/hide on
/// Windows, …) are no-ops there, so the frontend only sends them on macOS.
fn predefined<R: Runtime>(
    app: &AppHandle<R>,
    role: &str,
    label: Option<&str>,
) -> tauri::Result<Option<PredefinedMenuItem<R>>> {
    let item = match role {
        "undo" => PredefinedMenuItem::undo(app, label)?,
        "redo" => PredefinedMenuItem::redo(app, label)?,
        "cut" => PredefinedMenuItem::cut(app, label)?,
        "copy" => PredefinedMenuItem::copy(app, label)?,
        "paste" => PredefinedMenuItem::paste(app, label)?,
        "selectAll" => PredefinedMenuItem::select_all(app, label)?,
        "minimize" => PredefinedMenuItem::minimize(app, label)?,
        "maximize" => PredefinedMenuItem::maximize(app, label)?,
        "fullscreen" => PredefinedMenuItem::fullscreen(app, label)?,
        "closeWindow" => PredefinedMenuItem::close_window(app, label)?,
        "about" => PredefinedMenuItem::about(app, label, None)?,
        "services" => PredefinedMenuItem::services(app, label)?,
        "hide" => PredefinedMenuItem::hide(app, label)?,
        "hideOthers" => PredefinedMenuItem::hide_others(app, label)?,
        "showAll" => PredefinedMenuItem::show_all(app, label)?,
        "bringAllToFront" => PredefinedMenuItem::bring_all_to_front(app, label)?,
        _ => return Ok(None),
    };
    Ok(Some(item))
}

fn build_submenu<R: Runtime>(
    app: &AppHandle<R>,
    label: &str,
    items: &[ItemSpec],
    windows: &[TrayItem],
    handles: &mut HashMap<String, MenuItem<R>>,
) -> Result<Submenu<R>, String> {
    let mut submenu = SubmenuBuilder::new(app, label);
    for item in items {
        submenu = match item {
            ItemSpec::Separator => submenu.separator(),
            ItemSpec::Predefined { role, label } if role == "quit" => {
                let label = label.as_deref().unwrap_or("Quit Devdy");
                let builder = MenuItemBuilder::with_id(QUIT_ITEM_ID, label);
                // Like the OS-provided item: ⌘Q on macOS, no shortcut elsewhere
                // (Ctrl+Q is not a platform convention there).
                #[cfg(target_os = "macos")]
                let builder = builder.accelerator("Cmd+Q");
                let built = builder.build(app).map_err(|e| e.to_string())?;
                submenu.item(&built)
            }
            ItemSpec::Predefined { role, label } => {
                match predefined(app, role, label.as_deref()).map_err(|e| e.to_string())? {
                    Some(p) => submenu.item(&p),
                    None => submenu,
                }
            }
            ItemSpec::Item {
                id,
                label,
                accelerator,
                enabled,
            } => {
                let mut builder = MenuItemBuilder::with_id(id.clone(), label).enabled(*enabled);
                if let Some(acc) = accelerator {
                    builder = builder.accelerator(acc);
                }
                let built = builder.build(app).map_err(|e| e.to_string())?;
                let submenu = submenu.item(&built);
                handles.insert(id.clone(), built);
                submenu
            }
            ItemSpec::Submenu { label, items } => {
                submenu.item(&build_submenu(app, label, items, windows, handles)?)
            }
            ItemSpec::WindowList => {
                // Only the clickable rows; the tray's section header is redundant
                // inside a menu already titled "Window". The ids keep their
                // `tray:win:` prefix, so `tray::on_menu_event` focuses the window.
                let rows: Vec<_> = windows
                    .iter()
                    .filter_map(|w| match w {
                        TrayItem::Item { id, label } => Some(
                            MenuItemBuilder::with_id(id.clone(), label)
                                .build(app)
                                .map_err(|e| e.to_string()),
                        ),
                        _ => None,
                    })
                    .collect::<Result<_, _>>()?;
                let refs: Vec<&dyn IsMenuItem<R>> =
                    rows.iter().map(|r| r as &dyn IsMenuItem<R>).collect();
                submenu.items(&refs)
            }
        };
    }
    submenu.build().map_err(|e| e.to_string())
}

/// Build the cached spec (if any) and install it app-wide.
pub fn rebuild<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let Some(state) = app.try_state::<AppMenuState>() else {
        return Ok(());
    };
    let spec = state.spec.lock().map_err(|e| e.to_string())?.clone();
    let Some(spec) = spec else {
        return Ok(());
    };
    let windows = tray::cached_windows(app);

    let mut handles = HashMap::new();
    let mut menu = MenuBuilder::new(app);
    for sub in &spec.submenus {
        menu = menu.item(&build_submenu(
            app,
            &sub.label,
            &sub.items,
            &windows,
            &mut handles,
        )?);
    }
    let menu = menu.build().map_err(|e| e.to_string())?;
    app.set_menu(menu).map_err(|e| e.to_string())?;
    match app.try_state::<AppMenuItems<R>>() {
        Some(items) => *items.0.lock().map_err(|e| e.to_string())? = handles,
        None => {
            app.manage(AppMenuItems(Mutex::new(handles)));
        }
    }
    Ok(())
}

/// Build the described menu and install it app-wide, replacing Tauri's default
/// (which is where the empty File/Edit/View menus came from).
#[tauri::command]
pub fn set_app_menu<R: Runtime>(app: AppHandle<R>, spec: MenuSpec) -> Result<(), String> {
    if let Some(state) = app.try_state::<AppMenuState>() {
        *state.spec.lock().map_err(|e| e.to_string())? = Some(spec);
    }
    rebuild(&app)
}

/// Change labels / enabled states of items in the installed menu, in place. The
/// cached spec is patched too, so a later rebuild (window list) keeps them. An id
/// with no installed item falls back to a full rebuild from the patched spec.
#[tauri::command]
pub fn update_app_menu_items<R: Runtime>(
    app: AppHandle<R>,
    updates: Vec<ItemUpdate>,
) -> Result<(), String> {
    let Some(state) = app.try_state::<AppMenuState>() else {
        return Ok(());
    };
    {
        let mut spec = state.spec.lock().map_err(|e| e.to_string())?;
        let Some(spec) = spec.as_mut() else {
            return Ok(());
        };
        for update in &updates {
            spec.submenus
                .iter_mut()
                .any(|sub| patch_spec(&mut sub.items, update));
        }
    }
    let Some(items) = app.try_state::<AppMenuItems<R>>() else {
        return rebuild(&app);
    };
    let handles = items.0.lock().map_err(|e| e.to_string())?.clone();
    for update in &updates {
        let Some(item) = handles.get(&update.id) else {
            return rebuild(&app);
        };
        if let Some(label) = &update.label {
            item.set_text(label).map_err(|e| e.to_string())?;
        }
        if let Some(enabled) = update.enabled {
            item.set_enabled(enabled).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Items that act on the main window's own UI — the command palette and its tab
/// strip (`palette.*`, `tabs.*`), the session in view (`session.*`), the list
/// pane and Focus (`view.toggleList`, `view.toggleFocus`). Their accelerators
/// (⌘K, ⌘P, ⌘1…⌘9, ⌘⇧W, `⌘\`, ⌘⇧.) belong to the main window only, but the
/// macOS menu bar is app-wide: pressed in a pop-out they would yank the main
/// window forward and switch or close a tab — or stop a session — the user isn't
/// looking at. So they're dropped while another window has the focus.
fn is_main_window_only(id: &str) -> bool {
    // ⌘B / ⌘. too: a pop-out's own editor would lose ⌘B, and neither should
    // reach for the main window's list or Focus from another window.
    id.starts_with("palette.")
        || id.starts_with("tabs.")
        || id.starts_with("session.")
        || id == "view.toggleList"
        || id == "view.toggleFocus"
}

/// UI-scale items (`view.zoomIn` / `view.zoomOut` / `view.zoomReset`): the main
/// window persists the new scale and broadcasts it to every window, so ⌘= in a
/// pop-out must reach main without pulling it in front of the pop-out.
fn keeps_focus(id: &str) -> bool {
    id.starts_with("view.zoom")
}

fn other_window_focused<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.webview_windows()
        .iter()
        .any(|(label, win)| label != "main" && win.is_focused().unwrap_or(false))
}

/// Forward a menu click to the main window. Registered once on the builder.
///
/// On macOS the menu bar is app-global, so an item can be clicked while a
/// pop-out (permission / delivery radar) holds focus — hence focusing main
/// first: a "Go → Todos" that navigated an invisible window would look broken.
pub fn on_menu_event<R: Runtime>(app: &AppHandle<R>, event: tauri::menu::MenuEvent) {
    let id = event.id().0.clone();
    // Tauri routes tray-menu clicks through this same global listener. Tray ids are
    // namespaced `tray:` and handled in `tray::on_menu_event`; ignore them here so a
    // tray "focus session" click doesn't also yank focus back to the main window.
    // (The Window menu's window rows reuse those ids on purpose.)
    if id.starts_with("tray:") {
        return;
    }
    if id == QUIT_ITEM_ID {
        match app.get_webview_window("main") {
            Some(win) => {
                let _ = win.close();
            }
            None => app.exit(0),
        }
        return;
    }
    if is_main_window_only(&id) && other_window_focused(app) {
        return;
    }
    if !keeps_focus(&id) {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.set_focus();
        }
    }
    let _ = app.emit_to("main", MENU_ACTION_EVENT, id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_tab_and_session_items_are_main_window_only() {
        assert!(is_main_window_only("palette.open"));
        assert!(is_main_window_only("tabs.goto.9"));
        assert!(is_main_window_only("session.stop"));
        assert!(is_main_window_only("session.approve"));
        assert!(is_main_window_only("view.toggleList"));
        assert!(is_main_window_only("view.toggleFocus"));
        assert!(!is_main_window_only("go./settings"));
        assert!(!is_main_window_only("file.newTodo"));
        assert!(!is_main_window_only("file.newSession"));
    }

    #[test]
    fn zoom_items_keep_the_focused_window() {
        assert!(keeps_focus("view.zoomIn"));
        assert!(keeps_focus("view.zoomOut"));
        assert!(keeps_focus("view.zoomReset"));
        assert!(!keeps_focus("view.toggleSidebar"));
        assert!(!is_main_window_only("view.zoomIn"));
    }

    #[test]
    fn deserializes_frontend_spec() {
        let spec: MenuSpec = serde_json::from_str(
            r#"{"submenus":[{"label":"Window","items":[
                {"kind":"item","id":"session.stop","label":"Stop","enabled":false},
                {"kind":"item","id":"go./settings","label":"Settings…","accelerator":"CmdOrCtrl+,"},
                {"kind":"predefined","role":"copy","label":"Copy"},
                {"kind":"submenu","label":"Developer","items":[{"kind":"item","id":"help.reload","label":"Reload"}]},
                {"kind":"windowList"},
                {"kind":"separator"}
            ]}]}"#,
        )
        .expect("spec should deserialize");
        let items = &spec.submenus[0].items;
        assert!(matches!(&items[0], ItemSpec::Item { enabled: false, .. }));
        assert!(matches!(
            &items[1],
            ItemSpec::Item {
                enabled: true,
                accelerator: Some(_),
                ..
            }
        ));
        assert!(matches!(&items[3], ItemSpec::Submenu { items, .. } if items.len() == 1));
        assert!(matches!(items[4], ItemSpec::WindowList));
    }
}
