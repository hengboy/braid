//! Approval popover anchored under the menu-bar icon.
//!
//! The workbench pushes a bounded, credential-free snapshot of the approvals waiting across every
//! host; this module shows it in a small, borderless window just below the tray icon and hands a
//! chosen entry back to the workbench. The window is destroyed and recreated for every show,
//! because the only non-activating visibility path is a create-time option: `show()` would call
//! tao's `set_visible(true)` and make the window key, whereas a create with `visible(true)` and
//! `focused(false)` only orders it front. Recreating also means the popover is born at its final
//! position instead of jumping there from a default one.
//!
//! The popover never joins all Spaces: it belongs to the current Space, so another application's
//! full-screen window is never covered.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Emitter, Manager, Monitor, Position, Rect, Size, State, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

/// Most entries the popover renders.
pub const MAX_POPOVER_ENTRIES: usize = 8;
/// Longest host, title or detail label the popover renders, in Unicode scalars.
pub const MAX_POPOVER_LABEL_CHARS: usize = 80;

/// Popover width in logical pixels.
const POPOVER_WIDTH: f64 = 360.0;
/// Popover height in logical pixels.
const POPOVER_HEIGHT: f64 = 420.0;
/// Shortest popover height, enough for the header and one row.
const POPOVER_MIN_HEIGHT: f64 = 72.0;
/// Gap between the tray icon's bottom edge and the popover's top edge, in physical pixels.
const ICON_GAP_PX: i32 = 6;
/// Margin kept from the screen edge when the icon rect is unknown, in physical pixels.
const SCREEN_MARGIN_PX: i32 = 6;
/// How long the popover stays up while the pointer is away.
const AUTO_HIDE_AFTER: Duration = Duration::from_secs(12);
/// Window label prefix of the popover; each show appends its own epoch.
const POPOVER_WINDOW_PREFIX: &str = "approval-popover";
/// Tray icon the popover anchors to.
const TRAY_ID: &str = "braid";
/// Main window a chosen entry reveals.
const MAIN_WINDOW: &str = "main";
/// Webview event that carries a chosen entry to the workbench.
const APPROVAL_OPEN_EVENT: &str = "braid://approval-open";
/// Workbench path and query that selects the popover surface.
const POPOVER_SURFACE: &str = "index.html?surface=approval-popover";

/// One pending approval listed in the popover.
///
/// The entry carries only what the row renders and what the workbench needs to open the thread:
/// no prompt body, no credentials and no host token. Missing fields fall back to their empty
/// default, so a slightly older or newer workbench still renders the list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PopoverEntry {
    /// Host that owns the waiting thread.
    pub host_id: String,
    /// Thread waiting for the operator.
    pub thread_id: String,
    /// Project that owns the thread, absent in the hidden scratch space.
    pub project_id: Option<String>,
    /// Operator-facing host name.
    pub host_name: String,
    /// Thread title.
    pub title: String,
    /// What the agent is asking for, such as the tool and command.
    pub detail: String,
}

/// Entries held by the shell for the currently mounted popover.
///
/// The workbench reads the list once when the popover window mounts, which keeps the pushed
/// snapshot out of the window URL and out of any renderer-visible storage. The active window
/// label lives here too, because each show creates a fresh label: a destroy is queued, so
/// reusing the label would collide with the window that is still being torn down.
#[derive(Default)]
pub struct PopoverState {
    entries: Mutex<Vec<PopoverEntry>>,
    window: Mutex<Option<String>>,
    origin: Mutex<Option<(f64, f64)>>,
    generation: PopoverGeneration,
}

impl PopoverState {
    /// Entries the mounted popover renders.
    pub fn snapshot(&self) -> Vec<PopoverEntry> {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Replace the entries a newly mounted popover should read.
    fn store(&self, entries: Vec<PopoverEntry>) {
        *self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = entries;
    }

    /// Label of the popover currently on screen.
    fn window(&self) -> Option<String> {
        self.window
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Remember the window a show just created, or forget a window that is being torn down.
    fn set_window(&self, label: Option<String>) {
        *self
            .window
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = label;
    }

    /// Top-left corner the current popover was anchored at, in logical pixels.
    fn origin(&self) -> Option<(f64, f64)> {
        *self
            .origin
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Remember the anchor so a content-sized resize keeps the top edge in place.
    fn set_origin(&self, origin: Option<(f64, f64)>) {
        *self
            .origin
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = origin;
    }
}

/// Monotonic token that retires a superseded auto-hide timer.
///
/// Every show, hide and pointer hold starts a new epoch; a timer that wakes with an older token
/// returns without touching the window, so a re-armed popover never disappears early.
#[derive(Debug, Default)]
pub struct PopoverGeneration(AtomicU64);

impl PopoverGeneration {
    /// Start a new epoch and return its token; every earlier timer becomes stale.
    pub fn begin(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Whether `token` is still the newest epoch.
    pub fn is_current(&self, token: u64) -> bool {
        self.0.load(Ordering::SeqCst) == token
    }
}

/// A rectangle in physical pixels with a top-left origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenRect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
}

/// Convert a tray `Rect` into physical pixels with a top-left origin.
///
/// The tray rect is physical on macOS, but a logical rect from another platform is scaled with
/// the display's factor so the anchor math keeps one unit.
pub fn physical_rect(rect: &Rect, scale: f64) -> ScreenRect {
    let (x, y) = match &rect.position {
        Position::Physical(position) => (position.x, position.y),
        Position::Logical(position) => (
            (position.x * scale).round() as i32,
            (position.y * scale).round() as i32,
        ),
    };
    let (width, height) = match &rect.size {
        Size::Physical(size) => (size.width as i32, size.height as i32),
        Size::Logical(size) => (
            (size.width * scale).round() as i32,
            (size.height * scale).round() as i32,
        ),
    };
    ScreenRect {
        x,
        y,
        width,
        height,
    }
}

/// Top-left corner of a popover centered under the tray icon and kept inside the screen.
///
/// The popover hangs `gap` below the icon and slides back inside `screen` at each edge, so an
/// icon near a corner still gets a fully visible window. A screen smaller than the popover pins
/// it to the screen's top-left corner instead of pushing it off-screen.
pub fn popover_origin(
    icon: ScreenRect,
    screen: ScreenRect,
    width: i32,
    height: i32,
    gap: i32,
) -> (i32, i32) {
    let centered = icon.x + (icon.width - width) / 2;
    let left = clamp_between(centered, screen.x, screen.x + screen.width - width);
    let preferred_top = icon.y + icon.height + gap;
    let top = clamp_between(preferred_top, screen.y, screen.y + screen.height - height);
    (left, top)
}

/// Top-right corner of the screen, inset by `margin`; the anchor used without an icon rect.
pub fn fallback_origin(screen: ScreenRect, width: i32, height: i32, margin: i32) -> (i32, i32) {
    let left = clamp_between(
        screen.x + screen.width - width - margin,
        screen.x,
        screen.x + screen.width - width,
    );
    let top = clamp_between(
        screen.y + margin,
        screen.y,
        screen.y + screen.height - height,
    );
    (left, top)
}

/// Constrain `value` to `[min, max]`, treating an inverted interval as `min`.
fn clamp_between(value: i32, min: i32, max: i32) -> i32 {
    value.max(min).min(max.max(min))
}

/// Drop unusable entries and fit the rest into the popover budget.
///
/// An entry without a host or thread identifier could never open anything, and identifiers stay
/// untouched so they keep matching the workbench's own records; only labels are shortened.
pub fn bounded_entries(entries: Vec<PopoverEntry>) -> Vec<PopoverEntry> {
    entries
        .into_iter()
        .filter(|entry| usable_id(&entry.host_id) && usable_id(&entry.thread_id))
        .take(MAX_POPOVER_ENTRIES)
        .map(|entry| PopoverEntry {
            host_id: entry.host_id,
            thread_id: entry.thread_id,
            project_id: entry.project_id,
            host_name: clamp_label(&entry.host_name),
            title: clamp_label(&entry.title),
            detail: clamp_label(&entry.detail),
        })
        .collect()
}

/// Whether an identifier is non-empty after trimming, so blank rows never reach the popover.
fn usable_id(id: &str) -> bool {
    !id.trim().is_empty()
}

/// Shorten one label to the popover budget, ending it with an ellipsis.
fn clamp_label(label: &str) -> String {
    if label.chars().count() <= MAX_POPOVER_LABEL_CHARS {
        return label.to_owned();
    }
    let mut clamped: String = label.chars().take(MAX_POPOVER_LABEL_CHARS - 1).collect();
    clamped.push('…');
    clamped
}

/// Entry chosen in the popover, forwarded to the workbench.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalOpenPayload {
    host_id: String,
    thread_id: String,
    project_id: Option<String>,
}

/// Show the approvals waiting across every host below the tray icon.
///
/// An empty list is the same as hiding: it leaves nothing to show, so the window goes away. The
/// call always rebuilds the window, which is what lets the content follow the newest snapshot
/// without the popover taking focus.
#[tauri::command]
pub fn show_approval_popover(
    app: AppHandle,
    entries: Vec<PopoverEntry>,
    state: State<'_, PopoverState>,
) -> Result<(), String> {
    let entries = bounded_entries(entries);
    let empty = entries.is_empty();
    state.store(entries);
    if empty {
        state.generation.begin();
        dismiss_current(&app, &state);
        return Ok(());
    }
    let token = state.generation.begin();
    present(&app, &state, token)?;
    arm_auto_hide(&app, token);
    Ok(())
}

/// Take the popover down and cancel its pending auto-hide.
#[tauri::command]
pub fn hide_approval_popover(app: AppHandle, state: State<'_, PopoverState>) -> Result<(), String> {
    state.generation.begin();
    dismiss_current(&app, &state);
    Ok(())
}

/// Pause the auto-hide while the pointer rests on the popover, then restart its countdown.
#[tauri::command]
pub fn hold_approval_popover(
    app: AppHandle,
    holding: bool,
    state: State<'_, PopoverState>,
) -> Result<(), String> {
    if holding {
        state.generation.begin();
    } else {
        let token = state.generation.begin();
        arm_auto_hide(&app, token);
    }
    Ok(())
}

/// Entries the popover window renders when it mounts.
#[tauri::command]
pub fn approval_popover_state(state: State<'_, PopoverState>) -> Vec<PopoverEntry> {
    state.snapshot()
}

/// Fit the popover to the height its rendered card reports.
///
/// The window is created at its tallest size so the first paint is never clipped, then shrunk to
/// the card. Sizing it to the content matters beyond looks: a taller window would leave a
/// transparent area above other applications that still swallows their clicks.
#[tauri::command]
pub fn resize_approval_popover(
    window: WebviewWindow,
    height: f64,
    state: State<'_, PopoverState>,
) -> Result<(), String> {
    let height = clamp_height(height);
    window
        .set_size(Size::Logical(tauri::LogicalSize::new(
            POPOVER_WIDTH,
            height,
        )))
        .map_err(|error| error.to_string())?;
    // A size change may keep the bottom edge instead of the top on some platforms; re-applying the
    // recorded anchor keeps the card hanging from the menu bar.
    if let Some((x, y)) = state.origin() {
        window
            .set_position(Position::Logical(tauri::LogicalPosition::new(x, y)))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Constrain a reported content height to the popover's own range.
pub fn clamp_height(height: f64) -> f64 {
    if !height.is_finite() {
        return POPOVER_HEIGHT;
    }
    height.clamp(POPOVER_MIN_HEIGHT, POPOVER_HEIGHT)
}

/// Open one entry: dismiss the popover, reveal the main window and hand it the entry.
///
/// The workbench switches host and selects the thread on `braid://approval-open`, so the shell
/// only has to prove the identifiers are usable before it focuses the window.
#[tauri::command]
pub fn open_approval_entry(
    app: AppHandle,
    state: State<'_, PopoverState>,
    host_id: String,
    thread_id: String,
    project_id: Option<String>,
) -> Result<(), String> {
    if !usable_id(&host_id) {
        return Err("host id must not be empty".to_owned());
    }
    if !usable_id(&thread_id) {
        return Err("thread id must not be empty".to_owned());
    }
    state.generation.begin();
    dismiss_current(&app, &state);
    crate::tray::show_main_window(&app);
    app.emit(
        APPROVAL_OPEN_EVENT,
        ApprovalOpenPayload {
            host_id,
            thread_id,
            project_id,
        },
    )
    .map_err(|error| error.to_string())
}

/// Take the popover down: hide it at once and queue its destruction.
///
/// Hiding is immediate on the main thread, so a replacement never shows two popovers at the same
/// time; the destroy that follows is queued to the event loop, which is why each show uses a fresh
/// label instead of the one that is still being torn down.
fn dismiss_current(app: &AppHandle, state: &PopoverState) {
    let Some(label) = state.window() else {
        return;
    };
    state.set_window(None);
    state.set_origin(None);
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.hide();
        let _ = window.destroy();
    }
}

/// Build the popover window at its anchored position.
///
/// `token` names the window so a later show never reuses a label whose window is still closing.
fn present(app: &AppHandle, state: &PopoverState, token: u64) -> Result<(), String> {
    dismiss_current(app, state);
    let label = format!("{POPOVER_WINDOW_PREFIX}-{token}");
    let mut builder =
        WebviewWindowBuilder::new(app, label.clone(), WebviewUrl::App(POPOVER_SURFACE.into()))
            .title("Approvals")
            .decorations(false)
            .transparent(true)
            .shadow(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .accept_first_mouse(true)
            .visible(true)
            // Ordering the window front without making it key is what keeps the app inactive; `show()`
            // would make it key and steal typing focus from whatever the operator is doing.
            .focused(false)
            .inner_size(POPOVER_WIDTH, POPOVER_HEIGHT);
    if let Some((x, y)) = placement(app) {
        state.set_origin(Some((x, y)));
        builder = builder.position(x, y);
    }
    builder.build().map_err(|error| error.to_string())?;
    state.set_window(Some(label));
    Ok(())
}

/// Logical top-left of the popover under the tray icon, or `None` when no display resolves.
fn placement(app: &AppHandle) -> Option<(f64, f64)> {
    let window = app.get_webview_window(MAIN_WINDOW)?;
    let default_scale = window.scale_factor().unwrap_or(1.0);
    let icon = tray_icon_rect(app, default_scale);
    let monitor = monitor_for(&window, icon)?;
    let scale = if monitor.scale_factor() > 0.0 {
        monitor.scale_factor()
    } else {
        1.0
    };
    let width = (POPOVER_WIDTH * scale).round() as i32;
    let height = (POPOVER_HEIGHT * scale).round() as i32;
    let screen = work_area(&monitor);
    let (left, top) = match icon {
        Some(icon) => popover_origin(icon, screen, width, height, ICON_GAP_PX),
        None => fallback_origin(screen, width, height, SCREEN_MARGIN_PX),
    };
    Some((f64::from(left) / scale, f64::from(top) / scale))
}

/// Physical rectangle of the tray icon, or `None` before the icon is laid out.
fn tray_icon_rect(app: &AppHandle, scale: f64) -> Option<ScreenRect> {
    let tray = app.tray_by_id(TRAY_ID)?;
    let rect = tray.rect().ok().flatten()?;
    Some(physical_rect(&rect, scale))
}

/// Display the icon sits on, falling back to the primary display.
fn monitor_for(window: &WebviewWindow, icon: Option<ScreenRect>) -> Option<Monitor> {
    if let Some(icon) = icon
        && let Ok(Some(monitor)) = window.monitor_from_point(
            f64::from(icon.x) + f64::from(icon.width) / 2.0,
            f64::from(icon.y) + f64::from(icon.height) / 2.0,
        )
    {
        return Some(monitor);
    }
    window.primary_monitor().ok().flatten()
}

/// Usable part of a display in physical pixels, excluding the menu bar and the Dock.
fn work_area(monitor: &Monitor) -> ScreenRect {
    let area = monitor.work_area();
    ScreenRect {
        x: area.position.x,
        y: area.position.y,
        width: area.size.width as i32,
        height: area.size.height as i32,
    }
}

/// Start the auto-hide countdown for the popover shown in `token`'s epoch.
fn arm_auto_hide(app: &AppHandle, token: u64) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(AUTO_HIDE_AFTER).await;
        if let Some(state) = app.try_state::<PopoverState>()
            && state.generation.is_current(token)
        {
            dismiss_current(&app, &state);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::{LogicalPosition, LogicalSize};

    fn rect(x: i32, y: i32, width: i32, height: i32) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    fn entry(host_id: &str, thread_id: &str, title: &str) -> PopoverEntry {
        PopoverEntry {
            host_id: host_id.to_owned(),
            thread_id: thread_id.to_owned(),
            project_id: Some("project-1".to_owned()),
            host_name: "studio".to_owned(),
            title: title.to_owned(),
            detail: "Bash: pnpm test".to_owned(),
        }
    }

    #[test]
    fn entries_without_identifiers_are_dropped() {
        let bounded = bounded_entries(vec![
            entry("", "thread-1", "blank host"),
            entry("host-1", "  ", "blank thread"),
            entry("host-1", "thread-1", "usable"),
        ]);
        assert_eq!(bounded.len(), 1);
        assert_eq!(bounded[0].title, "usable");
        assert_eq!(bounded[0].project_id.as_deref(), Some("project-1"));
    }

    #[test]
    fn entries_are_truncated_to_the_budget() {
        let many: Vec<PopoverEntry> = (0..MAX_POPOVER_ENTRIES + 4)
            .map(|index| entry("host-1", &format!("thread-{index}"), "title"))
            .collect();
        let bounded = bounded_entries(many);
        assert_eq!(bounded.len(), MAX_POPOVER_ENTRIES);
        assert_eq!(bounded[MAX_POPOVER_ENTRIES - 1].thread_id, "thread-7");
    }

    #[test]
    fn labels_are_clamped_by_unicode_scalars() {
        let long = "审".repeat(MAX_POPOVER_LABEL_CHARS + 10);
        let bounded = bounded_entries(vec![entry("host-1", "thread-1", &long)]);
        let title = &bounded[0].title;
        assert_eq!(title.chars().count(), MAX_POPOVER_LABEL_CHARS);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn short_labels_are_untouched() {
        let bounded = bounded_entries(vec![entry("host-1", "thread-1", "Short title")]);
        assert_eq!(bounded[0].title, "Short title");
    }

    #[test]
    fn popover_is_centered_under_the_icon() {
        let icon = rect(1000, 0, 40, 24);
        let screen = rect(0, 0, 1920, 1080);
        assert_eq!(popover_origin(icon, screen, 360, 420, 6), (840, 30));
    }

    #[test]
    fn popover_slides_inside_the_screen_edges() {
        let screen = rect(0, 0, 1920, 1080);
        assert_eq!(
            popover_origin(rect(10, 0, 40, 24), screen, 360, 420, 6),
            (0, 30)
        );
        assert_eq!(
            popover_origin(rect(1900, 0, 40, 24), screen, 360, 420, 6),
            (1560, 30)
        );
        assert_eq!(
            popover_origin(rect(1000, 1040, 40, 24), screen, 360, 420, 6),
            (840, 660)
        );
    }

    #[test]
    fn a_screen_smaller_than_the_popover_pins_the_top_left() {
        let icon = rect(0, 0, 40, 24);
        let screen = rect(-100, -50, 320, 300);
        assert_eq!(popover_origin(icon, screen, 360, 420, 6), (-100, -50));
    }

    #[test]
    fn fallback_anchors_the_top_right_corner() {
        assert_eq!(
            fallback_origin(rect(0, 0, 1920, 1080), 360, 420, 6),
            (1554, 6)
        );
    }

    #[test]
    fn logical_rects_are_scaled_to_physical_pixels() {
        let logical = Rect {
            position: Position::Logical(LogicalPosition::new(10.0, 20.0)),
            size: Size::Logical(LogicalSize::new(30.0, 40.0)),
        };
        assert_eq!(physical_rect(&logical, 2.0), rect(20, 40, 60, 80));
    }

    #[test]
    fn physical_rects_ignore_the_scale() {
        let physical = Rect {
            position: Position::Physical(tauri::PhysicalPosition::new(1000, 12)),
            size: Size::Physical(tauri::PhysicalSize::new(40, 24)),
        };
        assert_eq!(physical_rect(&physical, 2.0), rect(1000, 12, 40, 24));
    }

    #[test]
    fn a_newer_generation_retires_the_older_timer() {
        let generation = PopoverGeneration::default();
        let first = generation.begin();
        assert!(generation.is_current(first));
        let second = generation.begin();
        assert!(!generation.is_current(first));
        assert!(generation.is_current(second));
    }

    #[test]
    fn content_height_is_clamped_to_the_popover_range() {
        assert_eq!(clamp_height(0.0), POPOVER_MIN_HEIGHT);
        assert_eq!(clamp_height(200.0), 200.0);
        assert_eq!(clamp_height(f64::MAX), POPOVER_HEIGHT);
        assert_eq!(clamp_height(f64::NAN), POPOVER_HEIGHT);
    }
}
