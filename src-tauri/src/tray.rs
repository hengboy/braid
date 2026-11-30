//! Native status menu for the tray-resident desktop shell.
//!
//! The workbench publishes a bounded, credential-free snapshot of its cross-host state. This
//! module turns that snapshot into a real menu, suppresses rebuilds while nothing material
//! changed, and routes the selected entry either to the shell itself or to the webview.

use std::sync::Mutex;

use braid_protocol::PROTOCOL_VERSION;
use serde::{Deserialize, Serialize};
use tauri::menu::{
    CheckMenuItem, IsMenuItem, Menu, MenuItem, MenuItemKind, PredefinedMenuItem, Submenu,
};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::{ExitAction, LocalHostHandle, confirm_busy_exit, handle_exit_event};

/// Most hosts the status menu lists, matching the workbench's peer budget.
pub const MAX_TRAY_HOSTS: usize = 12;
/// Most recent threads the status menu lists.
pub const MAX_TRAY_THREADS: usize = 8;
/// Longest host, project or thread label the status menu renders, in Unicode scalars.
pub const MAX_TRAY_LABEL_CHARS: usize = 60;

/// Webview event that carries one recognized status-menu action.
const TRAY_ACTION_EVENT: &str = "braid://tray-action";
/// Tray icon id shared with the badge command.
const TRAY_ID: &str = "braid";
/// Main window label used to reveal the hidden shell.
const MAIN_WINDOW: &str = "main";

/// Cross-host state the status menu renders.
///
/// The model carries only labels and counts: the session token and every other credential stay
/// in the native host. Missing fields fall back to their empty default and unknown fields are
/// ignored, so a slightly older or newer workbench still publishes a usable menu.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrayMenuState {
    /// Number of approvals pending across every host.
    pub total_pending_approvals: u32,
    /// Hosts the workbench can switch to, in switcher order.
    pub hosts: Vec<TrayHost>,
    /// Recently updated threads across all projects of the active host.
    pub recent_threads: Vec<TrayThread>,
}

/// One host row in the status menu.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrayHost {
    /// Stable host identifier.
    pub host_id: String,
    /// Operator-facing host name.
    pub display_name: String,
    /// Whether this host is the active workspace.
    pub active: bool,
    /// Whether the host is connected and selectable.
    pub enabled: bool,
    /// Approvals pending on this host.
    pub pending_approvals: u32,
}

/// One recent-thread row in the status menu.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrayThread {
    /// Host that owns the thread.
    pub host_id: String,
    /// Project that owns the thread.
    pub project_id: String,
    /// Thread identifier to open.
    pub thread_id: String,
    /// Thread title.
    pub title: String,
    /// Project name shown before the title.
    pub project_name: String,
}

impl TrayMenuState {
    /// Clamp the model to the menu's row and label budgets.
    ///
    /// Clamping at the native edge keeps a large host list out of the menu and makes the
    /// rebuild signature ignore rows that would never be rendered.
    pub fn bounded(&self) -> Self {
        let mut bounded = self.clone();
        bounded.hosts.truncate(MAX_TRAY_HOSTS);
        bounded.recent_threads.truncate(MAX_TRAY_THREADS);
        for host in &mut bounded.hosts {
            host.display_name = clamp_label(&host.display_name);
        }
        for thread in &mut bounded.recent_threads {
            thread.title = clamp_label(&thread.title);
            thread.project_name = clamp_label(&thread.project_name);
        }
        bounded
    }
}

/// Shorten an overlong label to the menu budget, ending it with an ellipsis.
fn clamp_label(label: &str) -> String {
    if label.chars().count() <= MAX_TRAY_LABEL_CHARS {
        return label.to_owned();
    }
    let mut clamped: String = label.chars().take(MAX_TRAY_LABEL_CHARS - 1).collect();
    clamped.push('…');
    clamped
}

/// One native menu entry, before it is turned into a `tauri::menu` item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    /// A plain, selectable item.
    Item {
        /// Menu id routed back through [`action_for_menu_id`].
        id: String,
        /// Visible label.
        label: String,
        /// Whether the item can be selected.
        enabled: bool,
    },
    /// An item that shows a check mark.
    Check {
        /// Menu id routed back through [`action_for_menu_id`].
        id: String,
        /// Visible label.
        label: String,
        /// Whether the item can be selected.
        enabled: bool,
        /// Whether the check mark is shown.
        checked: bool,
    },
    /// A nested menu.
    Submenu {
        /// Visible label.
        label: String,
        /// Nested entries.
        entries: Vec<MenuEntry>,
    },
    /// A non-selectable divider.
    Separator,
}

/// Complete description of the status menu for one model snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuSpec {
    /// Text naming the active host, or the application name when no host is active.
    pub header: String,
    /// Top-level entries in display order.
    pub entries: Vec<MenuEntry>,
}

/// Build the menu description for a state that has already been bounded.
pub fn menu_spec(state: &TrayMenuState) -> MenuSpec {
    let header = state
        .hosts
        .iter()
        .find(|host| host.active)
        .map(|host| host.display_name.clone())
        .unwrap_or_else(|| "Braid".to_owned());

    // The inbox row is always present; host rows follow a divider so an empty host list never
    // leaves a dangling separator.
    let mut approvals = vec![MenuEntry::Item {
        id: "approvals:inbox".to_owned(),
        label: "Open Inbox".to_owned(),
        enabled: state.total_pending_approvals > 0,
    }];
    if !state.hosts.is_empty() {
        approvals.push(MenuEntry::Separator);
        for host in &state.hosts {
            approvals.push(MenuEntry::Item {
                id: format!("approvals:host:{}", host.host_id),
                label: format!("{} ({})", host.display_name, host.pending_approvals),
                enabled: host.enabled,
            });
        }
    }

    let mut hosts: Vec<MenuEntry> = state
        .hosts
        .iter()
        .map(|host| MenuEntry::Check {
            id: format!("host:{}", host.host_id),
            label: host.display_name.clone(),
            enabled: host.enabled,
            checked: host.active,
        })
        .collect();
    hosts.push(MenuEntry::Separator);
    hosts.push(MenuEntry::Item {
        id: "hosts:add".to_owned(),
        label: "Add Remote Host…".to_owned(),
        enabled: true,
    });

    let recent_threads = if state.recent_threads.is_empty() {
        vec![MenuEntry::Item {
            id: "recent:none".to_owned(),
            label: "No recent threads".to_owned(),
            enabled: false,
        }]
    } else {
        state
            .recent_threads
            .iter()
            .map(|thread| MenuEntry::Item {
                id: format!(
                    "thread:{}:{}:{}",
                    thread.host_id, thread.project_id, thread.thread_id
                ),
                label: format!("{} — {}", thread.project_name, thread.title),
                enabled: true,
            })
            .collect()
    };

    MenuSpec {
        header: header.clone(),
        entries: vec![
            MenuEntry::Item {
                id: "header".to_owned(),
                label: header,
                enabled: false,
            },
            MenuEntry::Item {
                id: "open".to_owned(),
                label: "Open Braid".to_owned(),
                enabled: true,
            },
            MenuEntry::Submenu {
                label: format!("Approvals ({})", state.total_pending_approvals),
                entries: approvals,
            },
            MenuEntry::Submenu {
                label: "Hosts".to_owned(),
                entries: hosts,
            },
            MenuEntry::Submenu {
                label: "Recent Threads".to_owned(),
                entries: recent_threads,
            },
            MenuEntry::Item {
                id: "settings".to_owned(),
                label: "Settings…".to_owned(),
                enabled: true,
            },
            MenuEntry::Item {
                id: "about".to_owned(),
                label: "About Braid".to_owned(),
                enabled: true,
            },
            MenuEntry::Separator,
            MenuEntry::Item {
                id: "quit".to_owned(),
                label: "Quit Braid".to_owned(),
                enabled: true,
            },
        ],
    }
}

/// Action a selected menu entry asks the shell or the workbench to perform.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrayAction {
    /// Reveal the main window.
    Open,
    /// Open the cross-host approval inbox without switching host.
    ApprovalsOpen,
    /// Open the inbox on one host.
    ApprovalsHost {
        /// Host whose approvals should be shown.
        #[serde(rename = "hostId")]
        host_id: String,
    },
    /// Switch to one host.
    Host {
        /// Host to activate.
        #[serde(rename = "hostId")]
        host_id: String,
    },
    /// Open the add-remote-host dialog.
    AddHost,
    /// Open one thread.
    Thread {
        /// Host that owns the thread.
        #[serde(rename = "hostId")]
        host_id: String,
        /// Project that owns the thread.
        #[serde(rename = "projectId")]
        project_id: String,
        /// Thread to open.
        #[serde(rename = "threadId")]
        thread_id: String,
    },
    /// Open the host settings dialog.
    Settings,
    /// Show the native about dialog.
    About,
    /// Quit the application.
    Quit,
}

/// Whether an action forwarded to the workbench needs the hidden window shown first.
///
/// Every action the webview handles is unreachable while the main window is hidden or
/// minimized, so the shell reveals the window before forwarding it. The natively handled
/// reveal, about and quit actions never take that path.
pub fn action_reveals_window(action: &TrayAction) -> bool {
    match action {
        TrayAction::ApprovalsOpen
        | TrayAction::ApprovalsHost { .. }
        | TrayAction::Host { .. }
        | TrayAction::AddHost
        | TrayAction::Thread { .. }
        | TrayAction::Settings => true,
        TrayAction::Open | TrayAction::About | TrayAction::Quit => false,
    }
}

/// Resolve a native menu id to the action it stands for.
///
/// Unknown, malformed and out-of-date ids return `None` so a stale menu entry can never reach
/// the workbench. Identifiers are restricted to ASCII letters, digits, `-` and `_`, which keeps
/// a menu id free of separators, whitespace and arbitrary text.
pub fn action_for_menu_id(id: &str) -> Option<TrayAction> {
    match id {
        "open" => Some(TrayAction::Open),
        "approvals:inbox" => Some(TrayAction::ApprovalsOpen),
        "hosts:add" => Some(TrayAction::AddHost),
        "settings" => Some(TrayAction::Settings),
        "about" => Some(TrayAction::About),
        "quit" => Some(TrayAction::Quit),
        other => parse_action_id(other),
    }
}

/// Resolve the `prefix:...` menu ids that carry one or more identifiers.
fn parse_action_id(id: &str) -> Option<TrayAction> {
    let (prefix, rest) = id.split_once(':')?;
    match prefix {
        "approvals" => rest
            .strip_prefix("host:")
            .filter(|host_id| valid_id_segment(host_id))
            .map(|host_id| TrayAction::ApprovalsHost {
                host_id: host_id.to_owned(),
            }),
        "host" => valid_id_segment(rest).then(|| TrayAction::Host {
            host_id: rest.to_owned(),
        }),
        "thread" => {
            let mut parts = rest.split(':');
            let host_id = parts.next()?;
            let project_id = parts.next()?;
            let thread_id = parts.next()?;
            if parts.next().is_some() {
                return None;
            }
            let valid = valid_id_segment(host_id)
                && valid_id_segment(project_id)
                && valid_id_segment(thread_id);
            valid.then(|| TrayAction::Thread {
                host_id: host_id.to_owned(),
                project_id: project_id.to_owned(),
                thread_id: thread_id.to_owned(),
            })
        }
        _ => None,
    }
}

/// Whether one menu-id segment is a non-empty plain identifier.
fn valid_id_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

/// Stable signature of everything the native menu renders.
///
/// Only a changed signature triggers a native rebuild, so publishing the same state twice
/// leaves an open menu untouched.
pub fn menu_signature(state: &TrayMenuState) -> String {
    // The model holds only numbers, strings and vectors, so serialization cannot fail here.
    serde_json::to_string(state).unwrap_or_default()
}

/// Signature of the menu currently on screen.
#[derive(Default)]
pub struct TrayMenuCache(Mutex<Option<String>>);

impl TrayMenuCache {
    /// Start the cache with a menu that is already installed during startup.
    pub fn seeded(signature: String) -> Self {
        Self(Mutex::new(Some(signature)))
    }
}

/// Text shown by the native about dialog.
pub fn about_text(version: &str, protocol: u32, display_name: &str, host_id: &str) -> String {
    format!("Braid {version}\nProtocol version {protocol}\nHost: {display_name} ({host_id})")
}

/// Apply a published model to the native status menu.
///
/// The model is bounded and compared by signature, so an unchanged state performs no native
/// work and an unmanaged tray is a no-op.
pub(crate) fn apply_menu(app: &AppHandle, model: TrayMenuState) -> tauri::Result<()> {
    let bounded = model.bounded();
    let signature = menu_signature(&bounded);
    let cache = app.try_state::<TrayMenuCache>();
    if let Some(cache) = cache.as_deref() {
        let current = cache.0.lock().unwrap_or_else(|poison| poison.into_inner());
        if current.as_deref() == Some(signature.as_str()) {
            return Ok(());
        }
    }

    let menu = build_tray_menu(app, &bounded)?;
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return Ok(());
    };
    tray.set_menu(Some(menu))?;

    if let Some(cache) = cache.as_deref() {
        *cache.0.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(signature);
    }
    Ok(())
}

/// Build the native menu that renders `state`.
pub(crate) fn build_tray_menu<R: Runtime>(
    app: &AppHandle<R>,
    state: &TrayMenuState,
) -> tauri::Result<Menu<R>> {
    let spec = menu_spec(state);
    let items = build_entries(app, &spec.entries)?;
    let items = menu_item_refs(&items);
    Menu::with_items(app, &items)
}

/// Turn entry descriptions into tauri menu items.
fn build_entries<R: Runtime>(
    app: &AppHandle<R>,
    entries: &[MenuEntry],
) -> tauri::Result<Vec<MenuItemKind<R>>> {
    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let item =
            match entry {
                MenuEntry::Item { id, label, enabled } => MenuItemKind::MenuItem(
                    MenuItem::with_id(app, id.clone(), label, *enabled, None::<&str>)?,
                ),
                MenuEntry::Check {
                    id,
                    label,
                    enabled,
                    checked,
                } => MenuItemKind::Check(CheckMenuItem::with_id(
                    app,
                    id.clone(),
                    label,
                    *enabled,
                    *checked,
                    None::<&str>,
                )?),
                MenuEntry::Submenu { label, entries } => {
                    let children = build_entries(app, entries)?;
                    let children = menu_item_refs(&children);
                    MenuItemKind::Submenu(Submenu::with_items(app, label, true, &children)?)
                }
                MenuEntry::Separator => {
                    MenuItemKind::Predefined(PredefinedMenuItem::separator(app)?)
                }
            };
        items.push(item);
    }
    Ok(items)
}

/// Borrow built items in the form `Menu::with_items` and `Submenu::with_items` accept.
fn menu_item_refs<R: Runtime>(items: &[MenuItemKind<R>]) -> Vec<&dyn IsMenuItem<R>> {
    items
        .iter()
        .map(|item| item as &dyn IsMenuItem<R>)
        .collect()
}

/// Route a selected native menu entry.
///
/// Reveal, about and quit stay inside the shell so they work even when the webview is hidden or
/// unresponsive; every other recognized entry is forwarded to the workbench, which needs the
/// window brought forward first, and an unknown id is ignored.
pub(crate) fn handle_menu_event(app: &AppHandle, id: &str) {
    match id {
        "open" => show_main_window(app),
        "about" => show_about(app),
        "quit" => quit(app),
        other => {
            if let Some(action) = action_for_menu_id(other) {
                if action_reveals_window(&action) {
                    show_main_window(app);
                }
                let _ = app.emit(TRAY_ACTION_EVENT, action);
            }
        }
    }
}

/// Show, unminimize and focus the main window.
pub(crate) fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Describe this build and host in a native dialog.
fn show_about(app: &AppHandle) {
    let (protocol, display_name, host_id) = match app.try_state::<LocalHostHandle>() {
        Some(handle) => {
            let descriptor = handle.descriptor();
            (
                descriptor.protocol_version,
                descriptor.display_name,
                descriptor.host_id,
            )
        }
        None => (PROTOCOL_VERSION, String::new(), String::new()),
    };
    let text = about_text(env!("CARGO_PKG_VERSION"), protocol, &display_name, &host_id);
    rfd::MessageDialog::new()
        .set_title("About Braid")
        .set_description(text)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// Stop the embedded host after the same busy confirmation as any other exit, then leave.
fn quit(app: &AppHandle) {
    if let Some(handle) = app.try_state::<LocalHostHandle>() {
        let has_active_turn = tauri::async_runtime::block_on(handle.has_active_turn());
        let action = tauri::async_runtime::block_on(handle_exit_event(
            &handle,
            has_active_turn,
            &confirm_busy_exit,
        ));
        if action == ExitAction::Block {
            return;
        }
    }
    app.exit(0);
}
