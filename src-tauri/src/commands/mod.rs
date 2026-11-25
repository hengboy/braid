//! The four native IPC groups the desktop shell exposes.
//!
//! These commands carry no business state: they read the embedded host endpoint, bridge native
//! desktop affordances and forward window/tray actions. Logic that must be testable without a
//! webview lives in the plain helper functions next to each command.

use std::path::PathBuf;
use std::process::Command;

use tauri::{AppHandle, Emitter, State, Window};

use crate::LocalHostHandle;

/// Native window operations requested by the custom title bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowAction {
    /// Minimize the window.
    Minimize,
    /// Maximize or restore the window.
    Maximize,
    /// Close the window.
    Close,
}

/// Return the embedded host endpoint held by the shell.
#[tauri::command]
pub fn get_local_host_endpoint(handle: State<'_, LocalHostHandle>) -> crate::LocalHostEndpoint {
    endpoint_snapshot(&handle)
}

/// Open the native directory picker and return the chosen absolute path.
#[tauri::command]
pub async fn pick_directory() -> Option<String> {
    let selected = tokio::task::spawn_blocking(|| rfd::FileDialog::new().pick_folder())
        .await
        .ok()
        .flatten();
    directory_selection(selected)
}

/// Open `path` in an external editor, or in the platform default handler when none is named.
#[tauri::command]
pub fn open_in_external_editor(path: String, editor: Option<String>) -> Result<(), String> {
    open_in_editor(&path, editor.as_deref())
}

/// Apply a window control action from the custom title bar.
#[tauri::command]
pub fn window_control(window: Window, action: String) -> Result<(), String> {
    let operation = match resolve_window_action(&action)? {
        WindowAction::Minimize => window.minimize(),
        WindowAction::Maximize => {
            if window.is_maximized().unwrap_or(false) {
                window.unmaximize()
            } else {
                window.maximize()
            }
        }
        WindowAction::Close => window.close(),
    };
    operation.map_err(|error| error.to_string())
}

/// Publish the cross-host pending-approval count for the tray badge.
#[tauri::command]
pub fn update_tray_badge(app: AppHandle, count: Option<u32>) -> Result<(), String> {
    app.emit("braid://tray-badge", tray_badge_text(count))
        .map_err(|error| error.to_string())
}

/// Snapshot the endpoint without requiring any desktop state.
pub fn endpoint_snapshot(handle: &LocalHostHandle) -> crate::LocalHostEndpoint {
    handle.endpoint()
}

/// Normalize a picked directory into the string the webview expects.
pub fn directory_selection(path: Option<PathBuf>) -> Option<String> {
    path.map(|path| path.to_string_lossy().into_owned())
}

/// Parse the title-bar action names used by the frontend adapter.
pub fn resolve_window_action(action: &str) -> Result<WindowAction, String> {
    match action {
        "minimize" => Ok(WindowAction::Minimize),
        "maximize" => Ok(WindowAction::Maximize),
        "close" => Ok(WindowAction::Close),
        other => Err(format!("unsupported window action `{other}`")),
    }
}

/// Render the tray badge label, hiding a zero or absent count.
pub fn tray_badge_text(count: Option<u32>) -> Option<String> {
    count.filter(|count| *count > 0).map(|count| count.to_string())
}

/// Validate and launch an external editor for `path`.
pub fn open_in_editor(path: &str, editor: Option<&str>) -> Result<(), String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("path must not be empty".to_owned());
    }
    let editor = editor.map(str::trim).filter(|editor| !editor.is_empty());

    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("open");
        if let Some(editor) = editor {
            command.arg("-a").arg(editor);
        }
        command.arg(path);
        command
    };

    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("cmd");
        command.args(["/C", "start", ""]);
        if let Some(editor) = editor {
            command.arg(editor);
        }
        command.arg(path);
        command
    };

    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut command = Command::new(editor.unwrap_or("xdg-open"));
        command.arg(path);
        command
    };

    let status = command
        .status()
        .map_err(|error| format!("failed to launch editor: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("editor exited with {status}"))
    }
}
