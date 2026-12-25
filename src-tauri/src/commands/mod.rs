//! The native IPC groups the desktop shell exposes.
//!
//! These commands carry no business state: they read the embedded host endpoint, bridge native
//! desktop affordances and forward window/tray actions. Logic that must be testable without a
//! webview lives in the plain helper functions next to each command.

use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

use crate::LocalHostHandle;

/// Native window operations requested by the custom title bar or recovery shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowAction {
    /// Minimize the window.
    Minimize,
    /// Maximize or restore the window.
    Maximize,
    /// Close the window.
    Close,
    /// Reload the webview content in place.
    Reload,
}

/// Maximum bytes retained for a single webview log message.
const MAX_WEBVIEW_LOG_MESSAGE_BYTES: usize = 512;
/// Maximum bytes retained for a webview log detail payload (such as a stack trace).
const MAX_WEBVIEW_LOG_DETAIL_BYTES: usize = 4096;

/// Bounded, normalized webview log level forwarded into the shell's redacted file logger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebviewLogLevel {
    Info,
    Warn,
    Error,
}

/// Normalize and bound a webview diagnostic message before it reaches the shell logger.
pub fn normalize_webview_log(
    level: &str,
    message: &str,
    detail: Option<&str>,
) -> (WebviewLogLevel, String, Option<String>) {
    let parsed_level = match level.trim().to_ascii_lowercase().as_str() {
        "error" => WebviewLogLevel::Error,
        "warn" | "warning" => WebviewLogLevel::Warn,
        _ => WebviewLogLevel::Info,
    };
    let clean_message = truncate_utf8(message.trim(), MAX_WEBVIEW_LOG_MESSAGE_BYTES);
    let clean_detail = detail
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| truncate_utf8(value, MAX_WEBVIEW_LOG_DETAIL_BYTES));
    (parsed_level, clean_message, clean_detail)
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = input[..end].to_owned();
    out.push_str("...[truncated]");
    out
}

/// Forward a frontend diagnostic or uncaught-error report into the redacted desktop log file.
#[tauri::command]
pub fn log_webview(level: String, message: String, detail: Option<String>) {
    let (parsed, clean_message, clean_detail) =
        normalize_webview_log(&level, &message, detail.as_deref());
    let detail_ref = clean_detail.as_deref().unwrap_or("");
    match parsed {
        WebviewLogLevel::Error => {
            tracing::error!(target: "braid.webview", detail = detail_ref, "{clean_message}");
        }
        WebviewLogLevel::Warn => {
            tracing::warn!(target: "braid.webview", detail = detail_ref, "{clean_message}");
        }
        WebviewLogLevel::Info => {
            tracing::info!(target: "braid.webview", detail = detail_ref, "{clean_message}");
        }
    }
}

/// Return the embedded host endpoint held by the shell.
#[tauri::command]
pub fn get_local_host_endpoint(handle: State<'_, LocalHostHandle>) -> crate::LocalHostEndpoint {
    endpoint_snapshot(&handle)
}

/// Maximum serialized size of the exported desktop UI state file.
const MAX_UI_STATE_BYTES: usize = 5 * 1024 * 1024;
/// Maximum number of keys in the exported desktop UI state file.
const MAX_UI_STATE_KEYS: usize = 1024;

/// Validate and atomically write the bridge UI-state export under `<data_dir>`.
///
/// The file is written owner-only (0600 on Unix) through a sibling temp file so
/// a crash can never leave a half-written export that the Electron importer
/// would misread. Schema version 1 carries `{ schemaVersion, exportedAt, entries }`
/// where every entry is a string under the `braid.` namespace.
pub fn write_desktop_ui_state(
    data_dir: &Path,
    state: &serde_json::Value,
) -> Result<PathBuf, String> {
    let object = state
        .as_object()
        .ok_or_else(|| "desktop UI state must be a JSON object".to_owned())?;
    if object
        .get("schemaVersion")
        .and_then(serde_json::Value::as_u64)
        != Some(1)
    {
        return Err("desktop UI state schemaVersion must be 1".to_owned());
    }
    if !object
        .get("exportedAt")
        .is_some_and(serde_json::Value::is_number)
    {
        return Err("desktop UI state exportedAt must be a number".to_owned());
    }
    let entries = object
        .get("entries")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "desktop UI state entries must be an object".to_owned())?;
    if entries.len() > MAX_UI_STATE_KEYS {
        return Err(format!(
            "desktop UI state has too many entries (max {MAX_UI_STATE_KEYS})"
        ));
    }
    for (key, value) in entries {
        if !key.starts_with("braid.") {
            return Err(format!("desktop UI state key `{key}` is outside braid.*"));
        }
        if !value.is_string() {
            return Err(format!(
                "desktop UI state value for `{key}` must be a string"
            ));
        }
    }
    let json = serde_json::to_string_pretty(state)
        .map_err(|error| format!("serialize desktop UI state: {error}"))?;
    let payload = format!("{json}\n");
    if payload.len() > MAX_UI_STATE_BYTES {
        return Err(format!(
            "desktop UI state exceeds {MAX_UI_STATE_BYTES} bytes"
        ));
    }

    std::fs::create_dir_all(data_dir)
        .map_err(|error| format!("create data directory {}: {error}", data_dir.display()))?;
    let path = data_dir.join("desktop-ui-state.json");
    let temp = data_dir.join("desktop-ui-state.json.tmp");
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temp)
            .map_err(|error| format!("open desktop UI state temp {}: {error}", temp.display()))?;
        file.write_all(payload.as_bytes())
            .map_err(|error| format!("write desktop UI state temp {}: {error}", temp.display()))?;
        file.sync_all()
            .map_err(|error| format!("sync desktop UI state temp {}: {error}", temp.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("set desktop UI state permissions: {error}"))?;
    }
    if let Err(error) = std::fs::rename(&temp, &path) {
        // Windows refuses to replace an existing file with rename; fall back to
        // removing the old export after the fresh temp file is fully written.
        if path.exists() {
            let _ = std::fs::remove_file(&path);
            if std::fs::rename(&temp, &path).is_ok() {
                return Ok(path);
            }
        }
        let _ = std::fs::remove_file(&temp);
        return Err(format!(
            "replace desktop UI state {}: {error}",
            path.display()
        ));
    }
    Ok(path)
}

/// Bridge command: persist the workbench's `braid.*` UI state for Electron.
#[tauri::command]
pub fn export_desktop_ui_state(
    handle: State<'_, LocalHostHandle>,
    state: serde_json::Value,
) -> Result<(), String> {
    write_desktop_ui_state(handle.data_dir(), &state).map(|_| ())
}

/// Native runtime environment reported to the workbench.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DesktopEnvironment {
    /// Operating-system identifier such as `macos`, `windows` or `linux`.
    pub os: &'static str,
    /// CPU architecture this binary was built for, such as `aarch64` or `x86_64`.
    pub arch: &'static str,
    /// Whether the machine itself is Apple Silicon, independent of the binary's architecture.
    pub apple_silicon: bool,
}

/// Report the process OS and architecture plus the Apple-Silicon hardware flag.
///
/// The architecture describes this build, so an x86_64 build under Rosetta still reports the
/// hardware as Apple Silicon: the workbench needs that pair to warn about the emulated build.
#[tauri::command]
pub fn desktop_environment() -> DesktopEnvironment {
    DesktopEnvironment {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        apple_silicon: apple_silicon_hardware_flag(),
    }
}

/// Read `hw.optional.arm64` from the macOS kernel directly, without a shell or a child process.
#[cfg(target_os = "macos")]
fn apple_silicon_hardware_flag() -> bool {
    let mut value: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    let read = unsafe {
        libc::sysctlbyname(
            c"hw.optional.arm64".as_ptr(),
            (&mut value as *mut libc::c_int).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    read == 0 && value == 1
}

/// No other platform reports Apple Silicon, so the probe never touches hardware there.
#[cfg(not(target_os = "macos"))]
fn apple_silicon_hardware_flag() -> bool {
    false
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

/// Open the native picker for one external file or directory and return its chosen path.
///
/// `kind` selects a file (`"file"`) or a directory (`"directory"`); any other value is refused.
#[tauri::command]
pub async fn pick_external_path(kind: String) -> Result<Option<String>, String> {
    let directory = match kind.as_str() {
        "directory" => true,
        "file" => false,
        other => return Err(format!("unsupported path kind `{other}`")),
    };
    let selected = tokio::task::spawn_blocking(move || {
        if directory {
            rfd::FileDialog::new().pick_folder()
        } else {
            rfd::FileDialog::new().pick_file()
        }
    })
    .await
    .ok()
    .flatten();
    Ok(directory_selection(selected))
}

/// Ask the operator where to save one Markdown document and write it there.
///
/// `Ok(None)` means the panel was cancelled and nothing was written. The panel owns the overwrite
/// confirmation; a write that fails reports the OS error instead of a partial success.
#[tauri::command]
pub async fn save_text_file(
    suggested_name: String,
    content: String,
) -> Result<Option<String>, String> {
    let file_name = markdown_file_name(&suggested_name);
    let selected = tokio::task::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_file_name(file_name)
            .add_filter("Markdown", &["md"])
            .save_file()
    })
    .await
    .ok()
    .flatten();
    let Some(path) = selected else {
        return Ok(None);
    };
    std::fs::write(&path, content.as_bytes()).map_err(|error| error.to_string())?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Open `path` in an external editor, or in the platform default handler when none is named.
///
/// The chosen editor must be one of the supported ones and the path must pass the injection
/// guards, so the webview can never turn this command into arbitrary process execution.
#[tauri::command]
pub fn open_in_external_editor(path: String, editor: Option<String>) -> Result<(), String> {
    launch_editor(&path, editor.as_deref())
}

/// Reveal `path` in the platform file manager.
///
/// The same validation as an editor launch applies, and the handler is spawned directly without a
/// shell, so the webview can never turn this command into arbitrary process execution.
#[tauri::command]
pub fn reveal_in_file_manager(path: String) -> Result<(), String> {
    launch_reveal(&path)
}

/// Hand one validated `http`/`https` URL to the operating system's default browser.
///
/// Any other scheme, a missing host, or a value carrying whitespace or control characters is
/// refused before a browser process is spawned.
#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    launch_external_url(&url)
}

/// Outer rectangle of the main workbench window in logical screen coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct MainWindowBounds {
    /// Horizontal screen coordinate of the window's left edge.
    pub x: f64,
    /// Vertical screen coordinate of the window's top edge.
    pub y: f64,
    /// Window width in logical pixels.
    pub width: f64,
    /// Window height in logical pixels.
    pub height: f64,
}

/// Read the main window's outer rectangle without mutating or focusing it.
///
/// The managed browser window uses these bounds to dock beside the workbench on
/// desktop hosts; browser tabs fall back to `null` in the web adapter.
#[tauri::command]
pub fn get_main_window_bounds(window: WebviewWindow) -> Result<MainWindowBounds, String> {
    let position = window.outer_position().map_err(|error| error.to_string())?;
    let size = window.outer_size().map_err(|error| error.to_string())?;
    let scale = window.scale_factor().map_err(|error| error.to_string())?;
    let factor = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    Ok(MainWindowBounds {
        x: f64::from(position.x) / factor,
        y: f64::from(position.y) / factor,
        width: f64::from(size.width) / factor,
        height: f64::from(size.height) / factor,
    })
}

/// Apply a window control action from the custom title bar or recovery shortcuts.
#[tauri::command]
pub fn window_control(window: WebviewWindow, action: String) -> Result<(), String> {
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
        WindowAction::Reload => window.reload(),
    };
    operation.map_err(|error| error.to_string())
}

/// Publish the cross-host pending-approval count to the tray, the Dock and the webview.
///
/// The OS tray is the surface an operator sees while the window is hidden, so the title (macOS
/// menu bar) and the tooltip are updated before the event reaches the workbench. The Dock tile
/// carries the same count as the tray badge, and a zero or absent count clears both. A missing
/// tray icon is not an error: the event still carries the same badge for the in-app indicator.
#[tauri::command]
pub fn update_tray_badge(app: AppHandle, count: Option<u32>) -> Result<(), String> {
    let (badge, tooltip) = tray_badge(count);
    if let Some(tray) = app.tray_by_id("braid") {
        // Windows does not render a tray title and Linux denies tooltips at runtime, so each
        // update stays best effort: the emitted event always carries the same badge.
        let _ = tray.set_title(badge.as_deref());
        let _ = tray.set_tooltip(Some(tooltip.as_str()));
    }
    // The Dock badge is best effort too: Windows and some Linux desktops ignore it.
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_badge_count(dock_badge_count(count));
    }
    app.emit("braid://tray-badge", TrayBadgePayload { badge, tooltip })
        .map_err(|error| error.to_string())
}

/// Apply the status-menu snapshot the workbench publishes.
///
/// The tray module owns bounding, signature comparison and the native rebuild, so this command
/// only forwards the model.
#[tauri::command]
pub fn update_tray_menu(app: AppHandle, model: crate::tray::TrayMenuState) -> Result<(), String> {
    crate::tray::apply_menu(&app, model).map_err(|error| error.to_string())
}

/// Snapshot the endpoint without requiring any desktop state.
pub fn endpoint_snapshot(handle: &LocalHostHandle) -> crate::LocalHostEndpoint {
    handle.endpoint()
}

/// Normalize a picked directory into the string the webview expects.
pub fn directory_selection(path: Option<PathBuf>) -> Option<String> {
    path.map(|path| path.to_string_lossy().into_owned())
}

/// Give the save panel a Markdown file name, adding `.md` only when the caller passed a bare name.
///
/// The workbench suggests a topic and a date; a name that already carries an extension is left
/// alone, so the operator can still save the document under another file type from the same panel.
pub fn markdown_file_name(suggested_name: &str) -> String {
    if Path::new(suggested_name).extension().is_some() {
        suggested_name.to_owned()
    } else {
        format!("{suggested_name}.md")
    }
}

/// Parse the title-bar action names used by the frontend adapter.
pub fn resolve_window_action(action: &str) -> Result<WindowAction, String> {
    match action {
        "minimize" => Ok(WindowAction::Minimize),
        "maximize" => Ok(WindowAction::Maximize),
        "close" => Ok(WindowAction::Close),
        "reload" => Ok(WindowAction::Reload),
        other => Err(format!("unsupported window action `{other}`")),
    }
}

/// Tray payload carrying both the numeric badge and its accessible tooltip.
#[derive(Clone, Debug, Serialize)]
struct TrayBadgePayload {
    badge: Option<String>,
    tooltip: String,
}

/// Map a pending-approval count to the tray badge label and tooltip.
///
/// Absent and zero counts hide the badge and keep a neutral tooltip. Every representable count
/// renders as its decimal string, so no input can overflow or panic.
pub fn tray_badge(count: Option<u32>) -> (Option<String>, String) {
    match count {
        Some(pending) if pending > 0 => (
            Some(pending.to_string()),
            format!("{pending} pending approval(s)"),
        ),
        _ => (None, "No pending approvals".to_owned()),
    }
}

/// Render the tray badge label, hiding a zero or absent count.
pub fn tray_badge_text(count: Option<u32>) -> Option<String> {
    tray_badge(count).0
}

/// Map the same pending-approval count onto the Dock tile badge.
///
/// The tray and the Dock share one number; zero and absent both clear the Dock badge, which is
/// what `set_badge_count(None)` and a zero value already mean.
pub fn dock_badge_count(count: Option<u32>) -> Option<i64> {
    match count {
        Some(pending) if pending > 0 => Some(i64::from(pending)),
        _ => None,
    }
}

/// A shell-free command that opens one path in an allowlisted editor or the platform default.
///
/// The launcher never goes through a shell, so a path is an argument and nothing else; `args`
/// always carries the canonical path as its last element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorLaunchSpec {
    /// Executable to start, resolved from `PATH` by the platform launcher.
    pub program: String,
    /// Arguments passed verbatim; the last one is the canonical target path.
    pub args: Vec<String>,
    /// Always true: the caller spawns the child and returns without waiting for it.
    pub non_blocking: bool,
}

/// Editors the desktop shell is willing to start by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApprovedEditor {
    /// Visual Studio Code, also reachable through its `code` binary.
    VsCode,
    /// Cursor.
    Cursor,
    /// Zed.
    Zed,
}

impl ApprovedEditor {
    /// Match an already-lowercased editor name against the allowlist.
    fn parse(lowercased: &str) -> Option<Self> {
        match lowercased {
            "vscode" | "code" => Some(Self::VsCode),
            "cursor" => Some(Self::Cursor),
            "zed" => Some(Self::Zed),
            _ => None,
        }
    }

    /// Binary used to start the editor directly on Windows and Linux.
    #[cfg(not(target_os = "macos"))]
    fn binary(self) -> &'static str {
        match self {
            Self::VsCode => "code",
            Self::Cursor => "cursor",
            Self::Zed => "zed",
        }
    }

    /// Application name `open -a` expects on macOS.
    #[cfg(target_os = "macos")]
    fn macos_app(self) -> &'static str {
        match self {
            Self::VsCode => "Visual Studio Code",
            Self::Cursor => "Cursor",
            Self::Zed => "Zed",
        }
    }
}

/// Resolve an optional editor name to an allowlisted editor.
///
/// An absent or blank name means the platform default handler. Anything else must be a bare,
/// allowlisted editor name: separators, flags, whitespace and control characters are refused so a
/// caller cannot smuggle an executable path or an extra argument through this field.
fn resolve_editor(editor: Option<&str>) -> Result<Option<ApprovedEditor>, String> {
    let Some(raw) = editor else {
        return Ok(None);
    };
    let name = raw.trim();
    if name.is_empty() {
        return Ok(None);
    }
    if name
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
        || name.contains(['/', '\\'])
    {
        return Err(format!("unsupported editor `{name}`"));
    }
    ApprovedEditor::parse(&name.to_ascii_lowercase())
        .map(Some)
        .ok_or_else(|| format!("unsupported editor `{name}`"))
}

/// Canonicalize `path` after proving it is a plain, existing filesystem target.
///
/// The path must be a real filesystem path rather than a URL or a flag, must not carry control
/// characters, and must be absolute without `..`; canonicalization resolves symlinks and proves
/// the target exists.
fn canonical_editor_target(path: &str) -> Result<PathBuf, String> {
    if path.is_empty() {
        return Err("path must not be empty".to_owned());
    }
    if path.trim() != path {
        return Err("path must not start or end with whitespace".to_owned());
    }
    if path.chars().any(char::is_control) {
        return Err("path must not contain control characters".to_owned());
    }
    if path.starts_with('-') {
        return Err("path must not start with `-`".to_owned());
    }
    if has_url_scheme(path) {
        return Err("path must be a filesystem path, not a URL".to_owned());
    }

    let requested = Path::new(path);
    if !requested.is_absolute()
        || requested
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err("path must be an absolute path without `..`".to_owned());
    }
    std::fs::canonicalize(requested)
        .map_err(|error| format!("path `{path}` does not resolve: {error}"))
}

/// Whether `path` starts with a URL scheme such as `file:` or `https:`.
///
/// A single-letter prefix is left alone so a Windows drive path (`C:\...`) still reads as a path.
fn has_url_scheme(path: &str) -> bool {
    let Some((prefix, _)) = path.split_once(':') else {
        return false;
    };
    let mut characters = prefix.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    prefix.len() >= 2
        && first.is_ascii_alphabetic()
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        })
}

/// Build the command that opens `path` without a shell.
///
/// Every branch passes the canonical path as its own argument: Windows uses `explorer.exe` or an
/// allowlisted editor binary, macOS uses `open` with an optional `-a <MappedApp>`, and Linux uses
/// `xdg-open` or the allowlisted editor binary. `--` terminates option parsing so a path can never
/// be read as a flag.
pub fn editor_launch_spec(path: &str, editor: Option<&str>) -> Result<EditorLaunchSpec, String> {
    let editor = resolve_editor(editor)?;
    let canonical = canonical_editor_target(path)?;
    let target = canonical.to_string_lossy().into_owned();

    #[cfg(target_os = "macos")]
    let (program, args) = match editor {
        Some(editor) => (
            "open".to_owned(),
            vec![
                "-a".to_owned(),
                editor.macos_app().to_owned(),
                "--".to_owned(),
            ],
        ),
        None => ("open".to_owned(), vec!["--".to_owned()]),
    };

    #[cfg(target_os = "windows")]
    let (program, args) = match editor {
        Some(editor) => (editor.binary().to_owned(), vec!["--".to_owned()]),
        None => ("explorer.exe".to_owned(), Vec::new()),
    };

    #[cfg(all(unix, not(target_os = "macos")))]
    let (program, args) = match editor {
        Some(editor) => (editor.binary().to_owned(), vec!["--".to_owned()]),
        None => ("xdg-open".to_owned(), Vec::new()),
    };

    let mut args = args;
    args.push(target);
    Ok(EditorLaunchSpec {
        program,
        args,
        non_blocking: true,
    })
}

/// Build the launch command for `path` and start it without waiting for the editor to exit.
///
/// The spawned child is reaped on a detached thread so a long-lived shell never accumulates
/// zombies while the editor keeps running.
pub fn launch_editor(path: &str, editor: Option<&str>) -> Result<(), String> {
    let spec = editor_launch_spec(path, editor)?;
    let mut child = Command::new(&spec.program)
        .args(&spec.args)
        .spawn()
        .map_err(|error| format!("failed to launch editor: {error}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Build the shell-free command that reveals `path` in the platform file manager.
///
/// The path is validated exactly like an editor target: a canonical, existing absolute path with no
/// control characters, no leading `-`, no URL scheme and no `..`. The single argument is the
/// validated path, so the handler never runs through a shell and never receives an option.
pub fn reveal_in_file_manager_spec(path: &str) -> Result<(String, Vec<String>), String> {
    let canonical = canonical_editor_target(path)?;
    let target = canonical.to_string_lossy().into_owned();

    #[cfg(target_os = "macos")]
    let program = "open";

    #[cfg(target_os = "windows")]
    let program = "explorer";

    #[cfg(all(unix, not(target_os = "macos")))]
    let program = "xdg-open";

    Ok((program.to_owned(), vec![target]))
}

/// Build the reveal command for `path` and spawn it without waiting for the handler to exit.
pub fn launch_reveal(path: &str) -> Result<(), String> {
    let (program, args) = reveal_in_file_manager_spec(path)?;
    let mut child = Command::new(&program)
        .args(&args)
        .spawn()
        .map_err(|error| format!("failed to reveal the path: {error}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Validate an external URL before it reaches a browser launch.
///
/// Only an absolute `http` or `https` URL with a non-empty host is accepted. Empty values and any
/// value carrying whitespace or control characters are refused, and the authority is parsed by
/// hand so the shell needs no additional URL dependency.
pub fn validate_external_url(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("url must not be empty".to_owned());
    }
    if raw
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err("url must not contain whitespace or control characters".to_owned());
    }
    let Some((scheme, remainder)) = raw.split_once("://") else {
        return Err("url must be an absolute http or https URL".to_owned());
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(format!("unsupported URL scheme `{scheme}`"));
    }
    let authority_end = remainder.find(['/', '?', '#']).unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    if authority.is_empty() {
        return Err("url must include a host".to_owned());
    }
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(authority);
    if let Some(rest) = host_port.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            return Err("url host is malformed".to_owned());
        };
        if inside.is_empty()
            || !inside
                .chars()
                .all(|character| character.is_ascii_hexdigit() || matches!(character, ':' | '.'))
        {
            return Err("url host is malformed".to_owned());
        }
        if !after.is_empty() {
            let Some(port) = after.strip_prefix(':') else {
                return Err("url host is malformed".to_owned());
            };
            if !is_valid_port(port) {
                return Err("url host is malformed".to_owned());
            }
        }
    } else {
        let (host, port) = match host_port.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_port, None),
        };
        if host.is_empty() || host.contains(':') || host.contains('\\') {
            return Err("url must include a host".to_owned());
        }
        if let Some(port) = port
            && !is_valid_port(port)
        {
            return Err("url host is malformed".to_owned());
        }
    }
    Ok(raw.to_owned())
}

/// Whether `port` is a non-empty run of decimal digits in the `u16` range.
fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok()
}

/// Build the shell-free command that opens `url` in the platform default browser.
///
/// The URL is validated to be an absolute `http`/`https` URL with a host and is passed as its own
/// argument: macOS uses `open -- <url>`, Windows uses `explorer.exe <url>` and Linux uses
/// `xdg-open <url>`, so the handler never runs through a shell and never receives an option.
pub fn external_url_launch_spec(url: &str) -> Result<(String, Vec<String>), String> {
    let target = validate_external_url(url)?;

    #[cfg(target_os = "macos")]
    let (program, args) = ("open".to_owned(), vec!["--".to_owned(), target]);

    #[cfg(target_os = "windows")]
    let (program, args) = ("explorer.exe".to_owned(), vec![target]);

    #[cfg(all(unix, not(target_os = "macos")))]
    let (program, args) = ("xdg-open".to_owned(), vec![target]);

    Ok((program, args))
}

/// Build the browser command for `url` and spawn it without waiting for the browser to exit.
///
/// The spawned child is reaped on a detached thread so a long-lived shell never accumulates
/// zombies while the browser keeps running.
pub fn launch_external_url(url: &str) -> Result<(), String> {
    let (program, args) = external_url_launch_spec(url)?;
    let mut child = Command::new(&program)
        .args(&args)
        .spawn()
        .map_err(|error| format!("failed to open the URL: {error}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Validate and launch an external editor with the same guards the Tauri command applies.
pub fn open_in_editor(path: &str, editor: Option<&str>) -> Result<(), String> {
    launch_editor(path, editor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_ui_state_writes_are_validated_atomic_and_owner_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        let valid = serde_json::json!({
            "schemaVersion": 1,
            "exportedAt": 1700000000,
            "entries": {
                "braid.preferences": "{\"theme\":\"dark\"}",
                "braid.unknown.key": "kept"
            }
        });
        let path = write_desktop_ui_state(dir.path(), &valid).expect("valid export");
        assert_eq!(path, dir.path().join("desktop-ui-state.json"));
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read export"))
                .expect("export json");
        assert_eq!(written, valid);
        assert!(!dir.path().join("desktop-ui-state.json.tmp").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path)
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "export must be owner-only");
        }

        // A later valid write atomically replaces the previous export.
        let mut next = valid.clone();
        next["entries"]["braid.preferences"] = serde_json::json!("{\"theme\":\"light\"}");
        write_desktop_ui_state(dir.path(), &next).expect("replace export");
        let replaced: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read replaced"))
                .expect("replaced json");
        assert_eq!(
            replaced["entries"]["braid.preferences"],
            "{\"theme\":\"light\"}"
        );

        for invalid in [
            serde_json::json!({"schemaVersion": 2, "exportedAt": 1, "entries": {}}),
            serde_json::json!({"schemaVersion": 1, "exportedAt": "now", "entries": {}}),
            serde_json::json!({"schemaVersion": 1, "exportedAt": 1, "entries": {"other": "x"}}),
            serde_json::json!({"schemaVersion": 1, "exportedAt": 1, "entries": {"braid.x": 1}}),
            serde_json::json!({"schemaVersion": 1, "exportedAt": 1, "entries": []}),
            serde_json::json!([]),
        ] {
            assert!(
                write_desktop_ui_state(dir.path(), &invalid).is_err(),
                "invalid export {invalid} must be rejected"
            );
        }
        // Rejections leave the previous valid export intact.
        let survived: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read survived"))
                .expect("survived json");
        assert_eq!(survived["schemaVersion"], 1);
    }

    #[test]
    fn markdown_file_name_adds_the_extension_only_to_a_bare_name() {
        assert_eq!(
            markdown_file_name("braid-save-20261214"),
            "braid-save-20261214.md"
        );
        assert_eq!(
            markdown_file_name("braid-save-20261214.md"),
            "braid-save-20261214.md"
        );
        assert_eq!(markdown_file_name("notes.txt"), "notes.txt");
    }

    #[test]
    fn dock_badge_mirrors_the_tray_count_and_clears_at_zero() {
        assert_eq!(dock_badge_count(None), None);
        assert_eq!(dock_badge_count(Some(0)), None);
        assert_eq!(dock_badge_count(Some(1)), Some(1));
        assert_eq!(dock_badge_count(Some(7)), Some(7));
        assert_eq!(dock_badge_count(Some(u32::MAX)), Some(4_294_967_295));
    }

    #[test]
    fn resolve_window_action_accepts_reload() {
        assert_eq!(resolve_window_action("reload"), Ok(WindowAction::Reload));
        assert!(resolve_window_action("unknown").is_err());
    }

    #[test]
    fn normalize_webview_log_maps_levels_and_bounds_payloads() {
        let (lvl, msg, detail) = normalize_webview_log("ERROR", "  boom  ", Some("   "));
        assert_eq!(lvl, WebviewLogLevel::Error);
        assert_eq!(msg, "boom");
        assert_eq!(detail, None);

        let long_msg = "a".repeat(MAX_WEBVIEW_LOG_MESSAGE_BYTES + 128);
        let long_detail = "中".repeat(MAX_WEBVIEW_LOG_DETAIL_BYTES);
        let (lvl2, msg2, detail2) = normalize_webview_log("warning", &long_msg, Some(&long_detail));
        assert_eq!(lvl2, WebviewLogLevel::Warn);
        assert!(msg2.ends_with("...[truncated]"));
        assert!(msg2.len() <= MAX_WEBVIEW_LOG_MESSAGE_BYTES + "...[truncated]".len());
        let detail2 = detail2.expect("detail retained");
        assert!(detail2.ends_with("...[truncated]"));
        assert!(detail2.len() <= MAX_WEBVIEW_LOG_DETAIL_BYTES + "...[truncated]".len());
    }

    #[test]
    fn external_url_launch_spec_accepts_http_and_https_urls() {
        for url in [
            "http://example.com",
            "https://example.com/path?q=1#frag",
            "https://example.com:8443/docs",
            "https://[::1]:8443/docs",
            "HTTPS://Example.COM",
            "https://user@example.com/a",
        ] {
            let (program, args) = external_url_launch_spec(url).expect("valid URL");
            assert!(!program.is_empty());
            assert_eq!(args.last().map(String::as_str), Some(url));
        }

        #[cfg(target_os = "macos")]
        {
            let (program, args) =
                external_url_launch_spec("https://example.com").expect("valid URL");
            assert_eq!(program, "open");
            assert_eq!(
                args,
                vec!["--".to_owned(), "https://example.com".to_owned()]
            );
        }
    }

    #[test]
    fn external_url_launch_spec_rejects_unsupported_and_unsafe_urls() {
        for url in [
            "",
            "   ",
            "example.com",
            "ftp://example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "braid-ctx://workspace/one",
            "https://",
            "http:///path",
            "http://:80",
            "https://example.com:",
            "https://example.com:notaport",
            "https://host:70000",
            "https://example.com/a b",
            " https://example.com",
            "https://example.com ",
            "https://example.com/\n",
            "https://example.com/\u{0}",
            "https://example.com/\u{7}",
        ] {
            assert!(
                external_url_launch_spec(url).is_err(),
                "unsafe or unsupported URL {url:?} must be rejected"
            );
        }
        assert!(open_external_url("ftp://example.com".to_owned()).is_err());
    }
}
