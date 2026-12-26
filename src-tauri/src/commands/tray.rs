//! macOS menu-bar (system tray) icon and its dropdown.
//!
//! Same split as the app menu (`app_menu.rs`): the menu's *contents* are described
//! by the frontend and sent down via `set_tray_menu`, so labels follow the app
//! language and each session's human title. Rust only owns the icon, renders the
//! rows it was sent, routes a click, and appends Quit. See `src/lib/tray.ts` for
//! the layout (waiting / running sessions, today's agenda, quick actions, windows,
//! pause notifications, Settings…).
//!
//! Two parts with different owners, cached separately so neither can wipe the
//! other:
//! - `items` — the whole menu body. Only the main window sends it (it alone knows
//!   every live run and keeps the boards loaded); pop-outs omit it.
//! - `windows` — the open-window list. ANY window may resend it as windows come
//!   and go. The body places it with an [`TrayItem::OtherWindows`] row (a submenu
//!   of the pop-outs), and the app menu's Window submenu lists it too (see
//!   `app_menu.rs`, rebuilt whenever the list changes).

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::image::Image;
use tauri::menu::{MenuBuilder, MenuItemBuilder, Submenu, SubmenuBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// Monochrome menu-bar glyph (`</>`), black + alpha so macOS can tint it as a
/// template image — it turns white on a dark menu bar, black on a light one.
const TRAY_ICON_PNG: &[u8] = include_bytes!("../../icons/tray-template.png");

/// Stable id so `set_tray_menu` can find the tray built at startup.
pub const TRAY_ID: &str = "devdy-tray";
/// Reserved menu id: quit the whole app (mirrors closing the main window).
const QUIT_ID: &str = "tray:quit";
/// Prefix for "focus this window" ids; the suffix is the window label.
///
/// Tauri delivers EVERY menu click — app menu AND tray — to one shared global
/// listener list, so both `app_menu::on_menu_event` and `on_menu_event` below run
/// for each click. The `tray:` namespace keeps them from acting on each other's
/// ids: this handler ignores anything without it, and the app-menu handler
/// early-returns on it (see `app_menu::on_menu_event`).
const WIN_PREFIX: &str = "tray:win:";
/// The main window's row in the window list. "Open Devdy" uses it too; the
/// "Other windows" submenu leaves it out.
const MAIN_WIN_ID: &str = "tray:win:main";
/// Prefix for "open this session" ids; the suffix is the run id.
const RUN_PREFIX: &str = "tray:run:";
/// Prefix for app-menu actions run in the main window WITHOUT raising it (they
/// open their own window or tab, e.g. `file.newTodo`, `go./calendar`).
const MENU_PREFIX: &str = "tray:menu:";
/// Prefix for app-menu actions that need the main window in front first (the
/// Settings screen).
const SHOW_PREFIX: &str = "tray:show:";
/// Prefix for tray-only actions the main window handles (`new-session:<projectId>`,
/// `pause:<mode>`, `palette:open`, …); the suffix is sent as the [`ACTION_EVENT`]
/// payload.
const ACTION_PREFIX: &str = "tray:act:";
/// Event sent to the main window for [`ACTION_PREFIX`] rows.
const ACTION_EVENT: &str = "tray://action";
/// Event sent to the main window when a session row is clicked. The main window
/// decides where the run is shown (its pop-out, or itself) — see `src/lib/tray.ts`.
const OPEN_RUN_EVENT: &str = "tray://open-run";
/// Row id that opens the background-process view in the main window.
const PROCS_ID: &str = "tray:procs";
/// Event sent to the main window for [`PROCS_ID`].
const OPEN_PROCS_EVENT: &str = "tray:open-processes";
/// Row id that opens the Focus board (its window; the main window creates it
/// when missing, see `focus::scheduler::open_focus`).
const FOCUS_ID: &str = "tray:focus";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TrayItem {
    /// A clickable row. `id` is one of the `tray:` ids above.
    Item {
        id: String,
        label: String,
    },
    /// A greyed-out, non-clickable row (a section title, or "No running sessions").
    Header {
        label: String,
    },
    /// A nested menu (a conductor with its workers, recent projects, …).
    Submenu {
        label: String,
        items: Vec<TrayItem>,
    },
    /// Where the "Other windows" submenu goes: every cached window but the main
    /// one. Rendered nothing when no pop-out is open.
    OtherWindows {
        label: String,
    },
    Separator,
}

#[derive(Debug, Serialize, Clone)]
struct OpenRunPayload {
    #[serde(rename = "runId")]
    run_id: String,
}

/// Last menu parts received from the frontend, merged into one menu.
pub struct TrayState {
    items: Mutex<Vec<TrayItem>>,
    windows: Mutex<Vec<TrayItem>>,
    quit_label: Mutex<String>,
    /// Last title value sent; `None` = never set (icon-only). Used to skip
    /// redundant `set_title` calls on every session-update resend.
    last_title: Mutex<Option<String>>,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            items: Mutex::default(),
            windows: Mutex::default(),
            quit_label: Mutex::new("Quit Devdy".into()),
            last_title: Mutex::new(None),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct TraySpec {
    /// The open-window list (main window first). Absent → keep the cached one.
    #[serde(default)]
    windows: Option<Vec<TrayItem>>,
    /// The menu body. Only the main window sends it (pop-outs don't know every
    /// live run). Absent → keep the cached one.
    #[serde(default)]
    items: Option<Vec<TrayItem>>,
    /// Localized label for the Quit row. Absent → keep the cached one.
    #[serde(default, rename = "quitLabel")]
    quit_label: Option<String>,
    /// Text shown next to the menu-bar glyph (macOS) — `⚠N` while sessions wait
    /// for the user, else the running count. Only the main window sends this;
    /// other windows omit it so they don't clobber it. The double Option lets
    /// serde tell "key absent" (outer `None` → leave the title untouched) from
    /// "present but empty" (`Some(Some(""))` → clear back to icon-only).
    #[serde(default)]
    title: Option<Option<String>>,
}

/// The pop-out rows of the window list (every clickable row but the main window).
fn other_windows(windows: &[TrayItem]) -> Vec<TrayItem> {
    windows
        .iter()
        .filter(|w| matches!(w, TrayItem::Item { id, .. } if id != MAIN_WIN_ID))
        .cloned()
        .collect()
}

/// Add `items` to a menu or submenu builder (both expose the same methods).
macro_rules! add_items {
    ($app:expr, $builder:expr, $items:expr, $windows:expr) => {{
        let mut b = $builder;
        for item in $items {
            b = match item {
                TrayItem::Separator => b.separator(),
                TrayItem::Item { id, label } => b.item(
                    &MenuItemBuilder::with_id(id.clone(), label)
                        .build($app)
                        .map_err(|e| e.to_string())?,
                ),
                TrayItem::Header { label } => b.item(
                    &MenuItemBuilder::new(label)
                        .enabled(false)
                        .build($app)
                        .map_err(|e| e.to_string())?,
                ),
                TrayItem::Submenu { label, items } => {
                    b.item(&build_submenu($app, label, items, $windows)?)
                }
                TrayItem::OtherWindows { label } => {
                    let rows = other_windows($windows);
                    if rows.is_empty() {
                        b
                    } else {
                        b.item(&build_submenu($app, label, &rows, $windows)?)
                    }
                }
            };
        }
        b
    }};
}

fn build_submenu<R: Runtime>(
    app: &AppHandle<R>,
    label: &str,
    items: &[TrayItem],
    windows: &[TrayItem],
) -> Result<Submenu<R>, String> {
    let sub = add_items!(app, SubmenuBuilder::new(app, label), items, windows);
    sub.build().map_err(|e| e.to_string())
}

/// Build the tray menu: the frontend's rows as sent, then Quit (the frontend's
/// last section ends with Settings…, which Quit joins).
fn build_menu<R: Runtime>(
    app: &AppHandle<R>,
    items: &[TrayItem],
    windows: &[TrayItem],
    quit_label: &str,
) -> Result<tauri::menu::Menu<R>, String> {
    let menu = add_items!(app, MenuBuilder::new(app), items, windows);
    let quit = MenuItemBuilder::with_id(QUIT_ID, quit_label)
        .build(app)
        .map_err(|e| e.to_string())?;
    menu.item(&quit).build().map_err(|e| e.to_string())
}

fn raise_main<R: Runtime>(app: &AppHandle<R>) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

/// Route a tray-menu click. `tray:quit` closes the main window (which runs the
/// normal sidecar-cleanup + exit path, see `lib.rs`); `tray:win:<label>` brings
/// that window to the front; `tray:run:<runId>` is handed to the main window,
/// which focuses the run's pop-out or navigates itself to the run (and brings up
/// its pending permission prompt); `tray:menu:<id>` runs app-menu action `<id>`
/// in the main window without raising it (the actions open their own window or
/// tab), `tray:show:<id>` raises the main window first; `tray:act:<action>` is
/// handed to the main window as a tray action.
fn on_menu_event<R: Runtime>(app: &AppHandle<R>, event: tauri::menu::MenuEvent) {
    let id = event.id().0.as_str();
    if id == QUIT_ID {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.close();
        } else {
            app.exit(0);
        }
        return;
    }
    if id == PROCS_ID {
        raise_main(app);
        let _ = app.emit_to("main", OPEN_PROCS_EVENT, ());
        return;
    }
    if id == FOCUS_ID {
        crate::focus::scheduler::open_focus(app, None);
        return;
    }
    if let Some(label) = id.strip_prefix(WIN_PREFIX) {
        if let Some(win) = app.get_webview_window(label) {
            let _ = win.unminimize();
            let _ = win.show();
            let _ = win.set_focus();
        }
        return;
    }
    if let Some(action) = id.strip_prefix(MENU_PREFIX) {
        let _ = app.emit_to(
            "main",
            super::app_menu::MENU_ACTION_EVENT,
            action.to_string(),
        );
        return;
    }
    if let Some(action) = id.strip_prefix(SHOW_PREFIX) {
        raise_main(app);
        let _ = app.emit_to(
            "main",
            super::app_menu::MENU_ACTION_EVENT,
            action.to_string(),
        );
        return;
    }
    if let Some(action) = id.strip_prefix(ACTION_PREFIX) {
        let _ = app.emit_to("main", ACTION_EVENT, action.to_string());
        return;
    }
    if let Some(run_id) = id.strip_prefix(RUN_PREFIX) {
        let _ = app.emit_to(
            "main",
            OPEN_RUN_EVENT,
            OpenRunPayload {
                run_id: run_id.to_string(),
            },
        );
    }
    // Anything else is an app-menu id; app_menu::on_menu_event owns it.
}

/// The cached open-window list, for the app menu's Window submenu.
pub fn cached_windows<R: Runtime>(app: &AppHandle<R>) -> Vec<TrayItem> {
    app.try_state::<TrayState>()
        .and_then(|s| s.windows.lock().ok().map(|w| w.clone()))
        .unwrap_or_default()
}

/// Create the tray icon once, at startup. The initial menu only carries Quit; the
/// frontend fills in the rest via `set_tray_menu` as soon as it mounts.
pub fn init<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let state = TrayState::default();
    let menu = {
        let quit_label = state.quit_label.lock().map_err(|e| e.to_string())?;
        build_menu(app, &[], &[], &quit_label)?
    };
    app.manage(state);

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("Devdy")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(on_menu_event);

    // Prefer the monochrome template glyph; fall back to the colored app icon if
    // it somehow fails to decode, so the tray still appears.
    match Image::from_bytes(TRAY_ICON_PNG) {
        Ok(icon) => {
            builder = builder.icon(icon).icon_as_template(true);
        }
        Err(e) => {
            tracing::warn!(event = "tray_icon_decode_failed", error = %e);
            if let Some(icon) = app.default_window_icon() {
                builder = builder.icon(icon.clone());
            }
        }
    }

    builder.build(app).map_err(|e| e.to_string())?;
    Ok(())
}

/// Result of applying a [`TraySpec`] to [`TrayState`].
struct TrayApplyResult {
    menu_changed: bool,
    windows_changed: bool,
    /// `Some(v)` when the title changed and must be re-sent to the OS tray.
    title_update: Option<Option<String>>,
    /// Current items/windows/quit_label (only meaningful when `menu_changed`).
    items: Vec<TrayItem>,
    windows: Vec<TrayItem>,
    quit_label: String,
}

/// Merge `spec` into the cached [`TrayState`] and report what changed.
/// Extracted so unit tests can call this without an `AppHandle`.
fn apply_tray_spec(state: &TrayState, spec: TraySpec) -> Result<TrayApplyResult, String> {
    let mut windows_changed = false;
    let mut menu_changed = false;
    let mut title_update: Option<Option<String>> = None;

    let mut items = state.items.lock().map_err(|e| e.to_string())?;
    let mut windows = state.windows.lock().map_err(|e| e.to_string())?;
    let mut quit_label = state.quit_label.lock().map_err(|e| e.to_string())?;
    if let Some(q) = spec.quit_label.filter(|q| !q.is_empty()) {
        if *quit_label != q {
            menu_changed = true;
            *quit_label = q;
        }
    }
    if let Some(i) = spec.items {
        if *items != i {
            menu_changed = true;
            *items = i;
        }
    }
    if let Some(w) = spec.windows {
        windows_changed = *windows != w;
        if windows_changed {
            menu_changed = true;
        }
        *windows = w;
    }
    if let Some(title) = spec.title {
        let new_title = title
            .as_deref()
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        let mut last_title = state.last_title.lock().map_err(|e| e.to_string())?;
        if *last_title != new_title {
            *last_title = new_title.clone();
            title_update = Some(new_title);
        }
    }
    Ok(TrayApplyResult {
        menu_changed,
        windows_changed,
        title_update,
        items: items.clone(),
        windows: windows.clone(),
        quit_label: quit_label.clone(),
    })
}

/// Update the part(s) the frontend sent and rebuild the tray menu.
/// Early-returns without rebuilding the menu (or touching the tray) when
/// nothing actually changed — the main window resends on every session update.
#[tauri::command]
pub fn set_tray_menu<R: Runtime>(app: AppHandle<R>, spec: TraySpec) -> Result<(), String> {
    let Some(state) = app.try_state::<TrayState>() else {
        return Ok(());
    };
    let r = apply_tray_spec(&state, spec)?;
    let menu = if r.menu_changed {
        Some(build_menu(&app, &r.items, &r.windows, &r.quit_label)?)
    } else {
        None
    };
    // The app menu's Window submenu mirrors the window list. Rebuilt only on a
    // real change: the main window resends the tray on every session update.
    if r.windows_changed {
        super::app_menu::rebuild(&app)?;
    }
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        if let Some(menu) = menu {
            tray.set_menu(Some(menu)).map_err(|e| e.to_string())?;
        }
        // Only touch the title when the frontend actually sent one (outer Some).
        // Compare with the last value to avoid a redundant syscall every resend.
        if let Some(new_title) = r.title_update {
            tray.set_title(new_title.as_deref())
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> TrayItem {
        TrayItem::Item {
            id: id.into(),
            label: id.into(),
        }
    }

    #[test]
    fn other_windows_skips_the_main_window_and_non_rows() {
        let windows = vec![
            TrayItem::Header { label: "x".into() },
            item(MAIN_WIN_ID),
            item("tray:win:calendar"),
            item("tray:win:session-1"),
        ];
        assert_eq!(
            other_windows(&windows),
            vec![item("tray:win:calendar"), item("tray:win:session-1")]
        );
        assert!(other_windows(&[item(MAIN_WIN_ID)]).is_empty());
    }

    fn spec_items(items: Vec<TrayItem>) -> TraySpec {
        TraySpec {
            items: Some(items),
            windows: None,
            quit_label: None,
            title: None,
        }
    }

    fn spec_title(title: Option<&str>) -> TraySpec {
        TraySpec {
            items: None,
            windows: None,
            quit_label: None,
            title: Some(title.map(str::to_string)),
        }
    }

    #[test]
    fn dedup_state_detects_changes() {
        let state = TrayState::default();
        let items_a = vec![item("tray:win:main")];
        let items_b = vec![item("tray:win:main"), item("tray:win:calendar")];

        // First update: items change from empty to items_a.
        let r = apply_tray_spec(&state, spec_items(items_a.clone())).unwrap();
        assert!(r.menu_changed, "first update must be detected as a change");

        // Second update with the same items: no change.
        let r2 = apply_tray_spec(&state, spec_items(items_a.clone())).unwrap();
        assert!(
            !r2.menu_changed,
            "identical re-send must not be detected as a change"
        );

        // Third update with different items: change detected.
        let r3 = apply_tray_spec(&state, spec_items(items_b)).unwrap();
        assert!(
            r3.menu_changed,
            "actually different items must be detected as a change"
        );

        // Title dedup: first send is a change.
        let rt1 = apply_tray_spec(&state, spec_title(Some("⚠1"))).unwrap();
        assert!(
            rt1.title_update.is_some(),
            "new title must trigger an update"
        );

        // Same title again: no change.
        let rt2 = apply_tray_spec(&state, spec_title(Some("⚠1"))).unwrap();
        assert!(rt2.title_update.is_none(), "same title must not be re-sent");

        // Different title: change detected.
        let rt3 = apply_tray_spec(&state, spec_title(Some("⚠2"))).unwrap();
        assert!(
            rt3.title_update.is_some(),
            "changed title must trigger an update"
        );
    }

    #[test]
    fn spec_parses_the_other_windows_placeholder() {
        let spec: TraySpec = serde_json::from_value(serde_json::json!({
            "items": [
                { "kind": "item", "id": "tray:win:main", "label": "Open Devdy" },
                { "kind": "otherWindows", "label": "Other windows" },
                { "kind": "separator" }
            ],
            "title": ""
        }))
        .unwrap();
        assert_eq!(spec.items.unwrap().len(), 3);
        assert!(spec.windows.is_none());
        assert_eq!(spec.title, Some(Some(String::new())));
    }
}
