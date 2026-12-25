//! Pluggable browser execution engine contract.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use braid_protocol::browser::{
    BrowserActRequest, BrowserActResponse, BrowserActionKind, BrowserAppearanceMode,
    BrowserCapabilities, BrowserConsoleEntry, BrowserCookieInput, BrowserDisplayMode,
    BrowserDownload, BrowserGrabHoverRequest, BrowserGrabHoverResponse, BrowserGrabPayload,
    BrowserGrabRequest, BrowserNavigateResponse, BrowserNavigationError, BrowserNetworkEntry,
    BrowserPagePrompt, BrowserPolicy, BrowserPromptRespondRequest, BrowserScreenshotRequest,
    BrowserScreenshotResponse, BrowserSession, BrowserSnapshot, BrowserSnapshotRequest,
    BrowserSpace, NavigateBrowserRequest, OpenBrowserSessionRequest, PolicyDecision,
};

use crate::error::{BrowserError, BrowserResult};

pub mod certificate;
pub mod chromium;
pub mod discovery;
pub mod electron;
pub mod grab;
pub mod prompts;

pub use certificate::{
    ApprovedCertificateChallenge, DEFAULT_CERT_CHALLENGE_TTL_MS, LocalCertificateTrustController,
    canonical_origin, classify_navigation_error, is_loopback_url,
};
pub use chromium::{
    BrowserProxyConfig, ChromiumEngine, ChromiumEngineConfig, ScreencastFrame,
    build_screencast_frame,
};
pub use discovery::{
    BrowserDiscovery, BrowserDiscoveryConfig, BrowserInstallSource, BrowserInstallation,
    DownloadProgressSink,
};
pub use electron::{ElectronBridge, ElectronBrowserEngine};
pub use prompts::{
    http_auth_prompt, prompt_from_dialog_event, prompt_kind_from_dialog_type, site_permission_key,
    site_permission_prompt,
};

/// Hard cap on screencast frames awaiting `Page.screencastFrameAck`.
pub const SCREENCAST_MAX_FRAMES_IN_FLIGHT: u32 = 3;

/// Window rectangle used to dock the managed native browser window beside the host workbench.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeWindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Lifecycle events emitted by a browser engine for an active download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadEvent {
    /// A non-executable download started in the browser sandbox.
    DownloadStarted {
        download_id: String,
        session_id: String,
        guid: String,
        url: String,
        filename: String,
        mime: String,
        sandbox_path: String,
        total_bytes: Option<u64>,
    },
    /// Byte progress observed for an in-flight download.
    DownloadProgress {
        download_id: String,
        session_id: String,
        guid: String,
        received_bytes: u64,
        total_bytes: Option<u64>,
    },
    /// A tracked download finished writing into the sandbox.
    DownloadCompleted {
        download_id: String,
        session_id: String,
        guid: String,
        sandbox_path: Option<String>,
        byte_size: u64,
        total_bytes: Option<u64>,
    },
    /// A tracked download was canceled before completion.
    DownloadCanceled {
        download_id: String,
        session_id: String,
        guid: String,
    },
}

/// Runtime events emitted by an engine when targets close or a browser process exits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    /// A session's tab was closed by the operator or lost its target.
    SessionClosed {
        session_id: String,
        space_id: String,
        crashed: bool,
    },
    /// A session's URL, title, favicon or loading state changed through target/navigation events.
    SessionUpdated {
        session_id: String,
        space_id: String,
        url: String,
        title: String,
        favicon_url: Option<String>,
        loading: Option<bool>,
    },
    /// A Chromium target was destroyed.
    TargetDestroyed {
        space_id: String,
        session_id: Option<String>,
        target_id: String,
    },
    /// The managed browser process exited.
    ProcessExited { space_id: String, code: Option<i32> },
    /// A completed or failed redacted network request for one session.
    NetworkEntry { entry: Box<BrowserNetworkEntry> },
    /// One console entry captured through CDP `Runtime.consoleAPICalled` or `Log.entryAdded`.
    ConsoleEntry(BrowserConsoleEntry),
    /// A high-risk executable download was cancelled before reaching disk.
    DownloadDenied { download: Box<BrowserDownload> },
    /// Lifecycle update for one tracked safe download.
    DownloadEvent(DownloadEvent),
    /// A page-level JavaScript dialog is waiting for a decision.
    PagePrompt { prompt: BrowserPagePrompt },
    /// A previously reported page-level prompt was resolved or closed.
    PagePromptResolved {
        session_id: String,
        prompt_id: String,
    },
}

/// Configuration used to launch the managed browser process for one space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserLaunchConfig {
    pub profile_dir: PathBuf,
    pub display_mode: BrowserDisplayMode,
    pub executable_path: Option<PathBuf>,
    pub extra_args: Vec<String>,
}

/// Result of launching one isolated browser space process.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BrowserSpaceRuntime {
    pub space_id: String,
    pub engine: String,
    pub process_id: Option<u32>,
    pub display_mode: BrowserDisplayMode,
    pub browser_version: Option<String>,
    pub native_window_available: bool,
}

/// Host-verified outcome of a navigation request.
#[derive(Debug, Clone, PartialEq)]
pub struct NavigationOutcome {
    pub session: BrowserSession,
    pub final_url: String,
    pub title: String,
    pub navigation_occurred: bool,
    pub policy_decision: PolicyDecision,
    pub policy_rule_id: Option<String>,
    pub navigation_error: Option<BrowserNavigationError>,
}

/// Configuration for a screencast stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreencastConfig {
    pub max_width: u32,
    pub max_height: u32,
    pub dpr_x100: u32,
    pub max_fps: u32,
    pub quality: u32,
}

impl Default for ScreencastConfig {
    fn default() -> Self {
        Self {
            max_width: 1280,
            max_height: 800,
            dpr_x100: 100,
            max_fps: 15,
            quality: 92,
        }
    }
}

/// Low-level execution plane contracted by the control plane.
///
/// The Chromium engine implements this trait first; an optional CEF engine can implement the same
/// contract later without changing the control-plane services.
#[async_trait]
pub trait BrowserEngine: Send + Sync {
    /// Engine identifier such as `chromium`.
    fn name(&self) -> &'static str;

    /// Capability bits currently advertised by this engine.
    fn capabilities(&self) -> BrowserCapabilities;

    /// Launch or reuse the isolated browser process for a space.
    async fn launch_space(
        &self,
        space: &BrowserSpace,
        config: &BrowserLaunchConfig,
    ) -> BrowserResult<BrowserSpaceRuntime>;

    /// Gracefully stop the browser process of a space.
    async fn stop_space(&self, space_id: &str) -> BrowserResult<()>;

    /// Open a new tab session inside a running space.
    async fn create_session(
        &self,
        space_id: &str,
        request: &OpenBrowserSessionRequest,
    ) -> BrowserResult<BrowserSession>;

    /// Close one tab session.
    async fn close_session(&self, session_id: &str) -> BrowserResult<()>;

    /// Navigate, go back/forward or reload one session.
    async fn navigate(
        &self,
        session_id: &str,
        request: &NavigateBrowserRequest,
        policy: &BrowserPolicy,
    ) -> BrowserResult<NavigationOutcome>;

    /// Keep the engine-side navigation policy in sync with a persisted space policy.
    async fn set_space_policy(
        &self,
        _space_id: &str,
        _policy: &BrowserPolicy,
    ) -> BrowserResult<()> {
        Ok(())
    }

    /// Capture a structured snapshot of the current page.
    async fn capture_snapshot(
        &self,
        session_id: &str,
        request: &BrowserSnapshotRequest,
    ) -> BrowserResult<BrowserSnapshot>;

    /// Execute one interaction against the current snapshot reference.
    async fn act(
        &self,
        session_id: &str,
        request: &BrowserActRequest,
    ) -> BrowserResult<BrowserActResponse>;

    /// Resolve one pending page-level prompt for a session.
    async fn respond_prompt(
        &self,
        _session_id: &str,
        _prompt_id: &str,
        _request: &BrowserPromptRespondRequest,
    ) -> BrowserResult<()> {
        Ok(())
    }

    /// Release renderer memory for an idle session while keeping its logical tab alive.
    async fn discard_session(&self, _session_id: &str) -> BrowserResult<()> {
        Ok(())
    }

    /// Restore a previously discarded session to its saved page.
    async fn restore_session(&self, _session_id: &str, _url: &str) -> BrowserResult<()> {
        Ok(())
    }

    /// Resolve the viewport center point `(x, y)` of a snapshot node reference, when known.
    async fn resolve_ref_point(&self, _session_id: &str, _node_ref: &str) -> Option<(f64, f64)> {
        None
    }

    /// Probe the deepest element under viewport coordinates `(x, y)` for grab highlighting.
    async fn grab_hover(
        &self,
        _session_id: &str,
        _request: &BrowserGrabHoverRequest,
    ) -> BrowserResult<BrowserGrabHoverResponse> {
        Err(BrowserError::Unsupported("element grab hover".to_owned()))
    }

    /// Grab structured DOM, style and framework context of the element at `(x, y)`.
    ///
    /// Returns the clamped payload together with an optional element-cropped PNG when
    /// `include_screenshot` was requested.
    async fn grab_element(
        &self,
        _session_id: &str,
        _request: &BrowserGrabRequest,
    ) -> BrowserResult<(BrowserGrabPayload, Option<Vec<u8>>)> {
        Err(BrowserError::Unsupported("element grab".to_owned()))
    }

    /// Capture a screenshot artifact of the viewport or an element.
    async fn screenshot(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
    ) -> BrowserResult<BrowserScreenshotResponse>;

    /// Capture a screenshot artifact together with its PNG bytes when produced by the engine.
    async fn screenshot_bytes(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
    ) -> BrowserResult<(BrowserScreenshotResponse, Option<Vec<u8>>)> {
        Ok((self.screenshot(session_id, request).await?, None))
    }

    /// Update the emulated viewport size and device metrics for one session.
    async fn set_viewport(
        &self,
        _session_id: &str,
        _width: u32,
        _height: u32,
        _dpr_x100: Option<u32>,
        _mobile: bool,
    ) -> BrowserResult<()> {
        Ok(())
    }

    /// Clear any custom device metrics and touch emulation overrides for one session.
    async fn clear_viewport_override(&self, _session_id: &str) -> BrowserResult<()> {
        Ok(())
    }

    /// Enable or disable touch emulation for one session.
    async fn set_touch_emulation(&self, _session_id: &str, _enabled: bool) -> BrowserResult<()> {
        Ok(())
    }

    /// Emulate the `prefers-color-scheme` media feature for one session (`System` clears it).
    async fn set_color_scheme(
        &self,
        _session_id: &str,
        _mode: BrowserAppearanceMode,
    ) -> BrowserResult<()> {
        Ok(())
    }

    /// Override the user agent presented by one session.
    async fn set_user_agent(&self, _session_id: &str, _user_agent: &str) -> BrowserResult<()> {
        Ok(())
    }

    /// Inject validated cookies into one session's browser context.
    async fn import_cookies(
        &self,
        _session_id: &str,
        _cookies: &[BrowserCookieInput],
    ) -> BrowserResult<()> {
        Ok(())
    }

    /// Clear all cookies of one session, optionally filtered by domain.
    async fn clear_cookies(&self, _session_id: &str, _domain: Option<&str>) -> BrowserResult<()> {
        Ok(())
    }

    /// Cancel an in-flight download identified by its browser GUID.
    async fn cancel_download(&self, _session_id: &str, _guid: &str) -> BrowserResult<()> {
        Ok(())
    }

    /// Stop an in-flight navigation or page load for one session.
    async fn stop_loading(&self, _session_id: &str) -> BrowserResult<()> {
        Ok(())
    }

    /// Reload the current page of one session.
    async fn reload(&self, session_id: &str) -> BrowserResult<BrowserNavigateResponse> {
        let response = self
            .act(
                session_id,
                &BrowserActRequest {
                    kind: BrowserActionKind::Reload,
                    ..BrowserActRequest::default()
                },
            )
            .await?;
        let url = response.action.host_facts.final_url.unwrap_or_default();
        Ok(BrowserNavigateResponse {
            session: BrowserSession {
                session_id: session_id.to_owned(),
                url,
                ..BrowserSession::default()
            },
            snapshot: response.snapshot,
            navigation_error: None,
        })
    }

    /// Reload the current page with optional cache-bypass (hard reload).
    async fn reload_with_options(
        &self,
        session_id: &str,
        _ignore_cache: bool,
    ) -> BrowserResult<BrowserNavigateResponse> {
        self.reload(session_id).await
    }

    /// Mute or unmute page audio playback for one session.
    async fn set_muted(&self, _session_id: &str, _muted: bool) -> BrowserResult<()> {
        Ok(())
    }

    /// Toggle temporary certificate error bypass for one session (used strictly for approved
    /// local loopback development origins).
    async fn set_ignore_certificate_errors(
        &self,
        _session_id: &str,
        _ignore: bool,
    ) -> BrowserResult<()> {
        Ok(())
    }

    /// Route Chromium downloads into a per-session sandbox directory.
    async fn set_download_behavior(&self, space_id: &str, directory: &Path) -> BrowserResult<()>;

    /// Start streaming viewport frames for one session.
    async fn start_screencast(
        &self,
        session_id: &str,
        config: &ScreencastConfig,
    ) -> BrowserResult<()>;

    /// Stop a previously started screencast stream.
    async fn stop_screencast(&self, session_id: &str) -> BrowserResult<()>;

    /// Raise the real browser window for human takeover.
    async fn open_native_window(&self, session_id: &str) -> BrowserResult<()>;

    /// Raise the native browser window and dock it inside the supplied workbench rectangle.
    async fn open_native_window_with_bounds(
        &self,
        session_id: &str,
        bounds: Option<NativeWindowBounds>,
    ) -> BrowserResult<()> {
        let _ = bounds;
        self.open_native_window(session_id).await
    }

    /// Subscribe to runtime session/process lifecycle events, when the engine publishes them.
    fn subscribe_events(&self) -> Option<tokio::sync::broadcast::Receiver<EngineEvent>> {
        None
    }

    /// Search the current page text and return `(matches_count, active_match_ordinal)`.
    async fn find_in_page(
        &self,
        session_id: &str,
        text: &str,
        forward: bool,
        find_next: bool,
    ) -> BrowserResult<(u32, u32)> {
        let _ = (session_id, text, forward, find_next);
        Err(BrowserError::Unsupported("page find".to_owned()))
    }

    /// Set the page zoom percentage of one session.
    async fn set_zoom(&self, session_id: &str, percent: u32) -> BrowserResult<()> {
        let _ = (session_id, percent);
        Err(BrowserError::Unsupported("page zoom".to_owned()))
    }

    /// Return `(can_go_back, can_go_forward, zoom_percent)` for one session.
    async fn navigation_state(&self, session_id: &str) -> BrowserResult<(bool, bool, u32)> {
        let _ = session_id;
        Ok((false, false, 100))
    }

    /// Whether the space's browser process is still healthy.
    async fn health(&self, space_id: &str) -> BrowserResult<bool>;
}
