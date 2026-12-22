//! Host-wide outbound network proxy.
//!
//! Every external connection made by a Braid host goes through one loopback-only HTTP relay so a
//! single resolved upstream (manual setting, macOS system proxy or environment) covers Braid's own
//! HTTP clients, the managed Chromium, the desktop WebView and every spawned child process. Only
//! loopback targets bypass the relay; a configured but unusable proxy fails closed instead of
//! falling back to a direct connection.

use std::fs;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use url::{Host, Url};

use crate::error::CoreError;

/// File under the host data directory holding the operator's network proxy setting.
pub const NETWORK_PROXY_FILE: &str = "network-proxy.json";

/// Hosts that always bypass the proxy and connect directly.
pub const LOOPBACK_NO_PROXY: &str = "localhost,127.0.0.1,::1";

/// Largest HTTP request/response head the relay reads from one connection.
const MAX_HEAD_BYTES: usize = 64 * 1024;
/// Budget for connecting to an upstream proxy or a direct target.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Budget for one upstream proxy handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// How often auto mode re-reads the system proxy and environment.
const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// How the operator chooses the proxy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// Detect from the macOS system proxy, then environment variables, then connect directly.
    #[default]
    Auto,
    /// Use the explicit `manual_url`.
    Manual,
}

/// Persisted network proxy setting.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub manual_url: Option<String>,
}

impl ProxySettings {
    /// Path of the proxy settings document inside a host data directory.
    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join(NETWORK_PROXY_FILE)
    }

    /// Load the setting; an absent file yields the default auto mode.
    pub fn load_from(path: &Path) -> Result<Self, CoreError> {
        match fs::read_to_string(path) {
            Ok(contents) => {
                let settings: ProxySettings = serde_json::from_str(&contents).map_err(|error| {
                    CoreError::InvalidInput(format!(
                        "malformed network proxy setting `{}`: {error}",
                        path.display()
                    ))
                })?;
                settings.validate().map_err(CoreError::InvalidInput)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    /// Validate the setting and canonicalize its fields.
    pub fn validate(mut self) -> Result<Self, String> {
        match self.mode {
            ProxyMode::Auto => {
                self.manual_url = None;
                Ok(self)
            }
            ProxyMode::Manual => {
                let raw = self
                    .manual_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| "manual proxy mode requires a proxy URL".to_owned())?;
                let endpoint = ProxyEndpoint::parse(raw)?;
                self.manual_url = Some(endpoint.to_url());
                Ok(self)
            }
        }
    }

    /// Atomically persist the setting with owner-only permissions.
    pub fn save_to(&self, path: &Path) -> Result<(), CoreError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self)?;
        let temporary = path.with_file_name(format!(".network-proxy.tmp-{}", uuid::Uuid::now_v7()));
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let written = (|| -> std::io::Result<()> {
            let mut file = options.open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, path)?;
            Ok(())
        })();
        if let Err(error) = written {
            let _ = fs::remove_file(&temporary);
            return Err(error.into());
        }
        Ok(())
    }
}

/// Upstream proxy protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyScheme {
    /// Plain HTTP proxy, using CONNECT for HTTPS targets and absolute-form for HTTP targets.
    Http,
    /// SOCKS5 with remote name resolution (`socks5://` and `socks5h://` are treated alike).
    Socks5,
}

/// One parsed upstream proxy endpoint with optional credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyEndpoint {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl ProxyEndpoint {
    /// Parse and validate a proxy URL.
    ///
    /// A bare `host:port` is treated as `http://host:port`. Accepted schemes are `http`,
    /// `socks5` and `socks5h`; credentials are optional URL userinfo.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("proxy URL is empty".to_owned());
        }
        let normalized = if trimmed.contains("://") {
            trimmed.to_owned()
        } else {
            format!("http://{trimmed}")
        };
        let url = Url::parse(&normalized).map_err(|error| format!("invalid proxy URL: {error}"))?;
        let scheme = match url.scheme() {
            "http" => ProxyScheme::Http,
            "socks5" | "socks5h" => ProxyScheme::Socks5,
            "https" => {
                return Err(
                    "https:// proxy transport is not supported; use http://, socks5:// or socks5h://"
                        .to_owned(),
                );
            }
            other => {
                return Err(format!(
                    "unsupported proxy scheme `{other}`; use http://, socks5:// or socks5h://"
                ));
            }
        };
        if !matches!(url.path(), "" | "/") {
            return Err("proxy URL must not include a path".to_owned());
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err("proxy URL must not include a query or fragment".to_owned());
        }
        let host = match url.host() {
            Some(Host::Domain(domain)) => domain.to_owned(),
            Some(Host::Ipv4(address)) => address.to_string(),
            Some(Host::Ipv6(address)) => address.to_string(),
            None => return Err("proxy URL has no host".to_owned()),
        };
        if host.is_empty() {
            return Err("proxy URL has no host".to_owned());
        }
        let default_port = match scheme {
            ProxyScheme::Http => 80,
            ProxyScheme::Socks5 => 1080,
        };
        let port = url.port().unwrap_or(default_port);
        if port == 0 {
            return Err("proxy URL port must be between 1 and 65535".to_owned());
        }
        let has_userinfo = !url.username().is_empty() || url.password().is_some();
        let username = if has_userinfo {
            Some(percent_decode(url.username())?)
        } else {
            None
        };
        let password = url.password().map(percent_decode).transpose()?;
        if let Some(user) = &username
            && user.len() > 255
        {
            return Err("proxy username exceeds 255 bytes".to_owned());
        }
        if let Some(pass) = &password
            && pass.len() > 255
        {
            return Err("proxy password exceeds 255 bytes".to_owned());
        }
        Ok(Self {
            scheme,
            host,
            port,
            username,
            password,
        })
    }

    /// Canonical URL form with userinfo percent-encoded.
    pub fn to_url(&self) -> String {
        let scheme = match self.scheme {
            ProxyScheme::Http => "http",
            ProxyScheme::Socks5 => "socks5",
        };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let auth = match &self.username {
            Some(user) => {
                let user = percent_encode_userinfo(user);
                match &self.password {
                    Some(pass) => format!("{user}:{}@", percent_encode_userinfo(pass)),
                    None => format!("{user}@"),
                }
            }
            None => String::new(),
        };
        format!("{scheme}://{auth}{host}:{}", self.port)
    }

    fn has_credentials(&self) -> bool {
        self.username.is_some() || self.password.is_some()
    }

    fn http_authorization(&self) -> Option<String> {
        if !self.has_credentials() {
            return None;
        }
        let user = self.username.as_deref().unwrap_or("");
        let pass = self.password.as_deref().unwrap_or("");
        Some(base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")))
    }
}

/// Result of reading the operating system's proxy configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SystemProxy {
    /// No system proxy is configured.
    None,
    /// A static system proxy URL.
    Proxy(String),
    /// System configuration exists but cannot be used by Braid (for example PAC only).
    Unsupported(String),
}

/// Injectable system proxy probe.
pub type SystemProbe = Arc<dyn Fn() -> SystemProxy + Send + Sync>;
/// Injectable environment lookup.
pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Where the effective proxy came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxySource {
    Manual,
    System,
    Environment,
    None,
}

/// One resolved effective proxy state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedProxy {
    pub source: ProxySource,
    pub endpoint: Option<ProxyEndpoint>,
    pub error: Option<String>,
}

impl ResolvedProxy {
    fn direct() -> Self {
        Self {
            source: ProxySource::None,
            endpoint: None,
            error: None,
        }
    }

    fn error(source: ProxySource, message: impl Into<String>) -> Self {
        Self {
            source,
            endpoint: None,
            error: Some(message.into()),
        }
    }

    fn connection_key(&self) -> Result<Option<ProxyEndpoint>, String> {
        match &self.error {
            Some(error) => Err(error.clone()),
            None => Ok(self.endpoint.clone()),
        }
    }
}

/// Snapshot returned to the settings API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyStatus {
    pub mode: ProxyMode,
    pub manual_url: Option<String>,
    pub effective_url: Option<String>,
    pub source: ProxySource,
    pub error: Option<String>,
}

/// Environment variables injected into child processes so they use the host relay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyEnv {
    entries: Vec<(String, String)>,
}

impl ProxyEnv {
    /// Build the child environment pointing at the loopback relay URL.
    pub fn for_relay(relay_url: &str) -> Self {
        let entry = |key: &str, value: &str| (key.to_owned(), value.to_owned());
        Self {
            entries: vec![
                entry("HTTP_PROXY", relay_url),
                entry("HTTPS_PROXY", relay_url),
                entry("ALL_PROXY", relay_url),
                entry("http_proxy", relay_url),
                entry("https_proxy", relay_url),
                entry("all_proxy", relay_url),
                entry("NO_PROXY", LOOPBACK_NO_PROXY),
                entry("no_proxy", LOOPBACK_NO_PROXY),
            ],
        }
    }

    /// Entries in deterministic order.
    pub fn entries(&self) -> &[(String, String)] {
        &self.entries
    }

    /// Whether nothing is injected.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Append the entries onto an explicit child environment overlay.
    pub fn extend_into(&self, env: &mut Vec<(String, String)>) {
        env.extend(self.entries.iter().cloned());
    }

    /// Apply the entries to a blocking child command.
    pub fn apply_std(&self, command: &mut std::process::Command) {
        for (key, value) in &self.entries {
            command.env(key, value);
        }
    }

    /// Apply the entries to a Tokio child command.
    pub fn apply_tokio(&self, command: &mut tokio::process::Command) {
        for (key, value) in &self.entries {
            command.env(key, value);
        }
    }
}

/// Default probe for the running platform.
pub fn default_system_probe() -> SystemProxy {
    #[cfg(target_os = "macos")]
    {
        match std::process::Command::new("scutil").arg("--proxy").output() {
            Ok(output) if output.status.success() => {
                parse_scutil_proxy(&String::from_utf8_lossy(&output.stdout))
            }
            Ok(output) => SystemProxy::Unsupported(format!(
                "macOS system proxy could not be read: scutil exited with {}",
                output.status
            )),
            Err(error) => {
                SystemProxy::Unsupported(format!("macOS system proxy could not be read: {error}"))
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        SystemProxy::None
    }
}

/// Parse `scutil --proxy` output into the static proxy Braid will use.
pub fn parse_scutil_proxy(output: &str) -> SystemProxy {
    let mut values = std::collections::HashMap::new();
    for line in output.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"');
        if !key.is_empty() {
            values.insert(key.to_owned(), value.to_owned());
        }
    }
    let enabled = |key: &str| values.get(key).is_some_and(|value| value == "1");
    let build = |host_key: &str, port_key: &str, scheme: &str| -> SystemProxy {
        let Some(host) = values.get(host_key).map(|value| value.trim()) else {
            return SystemProxy::Unsupported(format!(
                "macOS system proxy enables {scheme} but reports no host"
            ));
        };
        if host.is_empty() {
            return SystemProxy::Unsupported(format!(
                "macOS system proxy enables {scheme} but reports no host"
            ));
        }
        let Some(port) = values
            .get(port_key)
            .and_then(|value| value.trim().parse::<u16>().ok())
            .filter(|port| *port > 0)
        else {
            return SystemProxy::Unsupported(format!(
                "macOS system proxy enables {scheme} but reports no valid port"
            ));
        };
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        SystemProxy::Proxy(format!("{scheme}://{host}:{port}"))
    };
    if enabled("HTTPEnable") {
        return build("HTTPProxy", "HTTPPort", "http");
    }
    if enabled("HTTPSEnable") {
        return build("HTTPSProxy", "HTTPSPort", "http");
    }
    if enabled("SOCKSEnable") {
        return build("SOCKSProxy", "SOCKSPort", "socks5h");
    }
    if enabled("ProxyAutoConfigEnable") || enabled("ProxyAutoDiscoveryEnable") {
        return SystemProxy::Unsupported(
            "macOS system proxy uses PAC or auto-discovery, which Braid does not support; \
             set a manual proxy in Braid or configure a static system proxy"
                .to_owned(),
        );
    }
    SystemProxy::None
}

fn env_proxy(lookup: &EnvLookup) -> Option<Result<(String, &'static str), String>> {
    // HTTPS_PROXY wins because a single upstream handles both schemes; then HTTP_PROXY, then ALL.
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        let Some(value) = lookup(key) else {
            continue;
        };
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        return Some(Ok((trimmed.to_owned(), key)));
    }
    None
}

fn resolve_proxy(
    settings: &ProxySettings,
    probe: &SystemProbe,
    env_lookup: &EnvLookup,
) -> ResolvedProxy {
    match settings.mode {
        ProxyMode::Manual => match settings.manual_url.as_deref() {
            Some(raw) => match ProxyEndpoint::parse(raw) {
                Ok(endpoint) => ResolvedProxy {
                    source: ProxySource::Manual,
                    endpoint: Some(endpoint),
                    error: None,
                },
                Err(error) => ResolvedProxy::error(
                    ProxySource::Manual,
                    format!("manual proxy is invalid: {error}"),
                ),
            },
            None => ResolvedProxy::error(
                ProxySource::Manual,
                "manual proxy mode requires a proxy URL",
            ),
        },
        ProxyMode::Auto => match probe() {
            SystemProxy::Proxy(raw) => match ProxyEndpoint::parse(&raw) {
                Ok(endpoint) => ResolvedProxy {
                    source: ProxySource::System,
                    endpoint: Some(endpoint),
                    error: None,
                },
                Err(error) => ResolvedProxy::error(
                    ProxySource::System,
                    format!("macOS system proxy is invalid: {error}"),
                ),
            },
            SystemProxy::Unsupported(message) => ResolvedProxy::error(ProxySource::System, message),
            SystemProxy::None => match env_proxy(env_lookup) {
                Some(Ok((raw, key))) => match ProxyEndpoint::parse(&raw) {
                    Ok(endpoint) => ResolvedProxy {
                        source: ProxySource::Environment,
                        endpoint: Some(endpoint),
                        error: None,
                    },
                    Err(error) => ResolvedProxy::error(
                        ProxySource::Environment,
                        format!("environment variable {key} is invalid: {error}"),
                    ),
                },
                Some(Err(message)) => ResolvedProxy::error(ProxySource::Environment, message),
                None => ResolvedProxy::direct(),
            },
        },
    }
}

/// Configure a reqwest client builder to use the loopback relay with loopback-only bypass.
pub fn configure_reqwest_with_relay(
    builder: reqwest::ClientBuilder,
    relay_url: &str,
) -> reqwest::ClientBuilder {
    let proxy = reqwest::Proxy::all(relay_url)
        .expect("loopback relay URL is a valid proxy URL")
        .no_proxy(reqwest::NoProxy::from_string(LOOPBACK_NO_PROXY));
    builder.no_proxy().proxy(proxy)
}

struct InnerState {
    settings: ProxySettings,
    resolved: ResolvedProxy,
    revision: u64,
}

struct Inner {
    settings_path: PathBuf,
    state: RwLock<InnerState>,
    generation_tx: watch::Sender<u64>,
    probe: SystemProbe,
    env_lookup: EnvLookup,
}

impl Inner {
    fn current_settings(&self) -> ProxySettings {
        self.state
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .settings
            .clone()
    }

    fn snapshot(&self) -> (u64, ProxySettings) {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        (state.revision, state.settings.clone())
    }

    fn resolved(&self) -> ResolvedProxy {
        self.state
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .resolved
            .clone()
    }

    /// Apply a resolved snapshot only when no newer setting replaced its revision.
    fn apply_resolved(&self, revision: u64, resolved: ResolvedProxy) {
        let changed = {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            if state.revision != revision {
                return;
            }
            let changed = state.resolved.connection_key() != resolved.connection_key();
            state.resolved = resolved;
            changed
        };
        if changed {
            self.generation_tx.send_modify(|generation| {
                *generation = generation.wrapping_add(1);
            });
        }
    }
}

async fn refresh_inner(inner: Arc<Inner>) {
    let (revision, settings) = inner.snapshot();
    let probe = Arc::clone(&inner.probe);
    let env_lookup = Arc::clone(&inner.env_lookup);
    let resolved =
        tokio::task::spawn_blocking(move || resolve_proxy(&settings, &probe, &env_lookup)).await;
    if let Ok(resolved) = resolved {
        inner.apply_resolved(revision, resolved);
    }
}

/// Host-wide proxy runtime owning the loopback relay and effective proxy state.
pub struct ProxyRuntime {
    relay_url: String,
    env: ProxyEnv,
    inner: Arc<Inner>,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl Drop for ProxyRuntime {
    fn drop(&mut self) {
        if let Ok(mut tasks) = self.tasks.lock() {
            for task in tasks.drain(..) {
                task.abort();
            }
        }
    }
}

impl ProxyRuntime {
    /// Start the runtime with the real platform probe and environment lookup.
    pub async fn start(data_dir: &Path) -> Result<Arc<Self>, CoreError> {
        Self::start_with_sources(
            data_dir,
            Arc::new(default_system_probe),
            Arc::new(|key: &str| std::env::var(key).ok()),
        )
        .await
    }

    /// Start the runtime with injected proxy sources (used by tests).
    pub async fn start_with_sources(
        data_dir: &Path,
        probe: SystemProbe,
        env_lookup: EnvLookup,
    ) -> Result<Arc<Self>, CoreError> {
        let settings_path = ProxySettings::path_in(data_dir);
        let settings = ProxySettings::load_from(&settings_path)?;
        let initial = resolve_proxy(&settings, &probe, &env_lookup);
        let (generation_tx, _) = watch::channel(0u64);
        let inner = Arc::new(Inner {
            settings_path,
            state: RwLock::new(InnerState {
                settings,
                resolved: initial,
                revision: 0,
            }),
            generation_tx,
            probe,
            env_lookup,
        });
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let relay_url = format!("http://{address}");
        let env = ProxyEnv::for_relay(&relay_url);
        let runtime = Arc::new(Self {
            relay_url,
            env,
            inner: Arc::clone(&inner),
            tasks: Mutex::new(Vec::new()),
        });
        let accept_inner = Arc::clone(&inner);
        let accept = tokio::spawn(async move {
            accept_loop(listener, accept_inner).await;
        });
        let poll_inner = Arc::clone(&inner);
        let poll = tokio::spawn(async move {
            poll_loop(poll_inner).await;
        });
        let mut tasks = runtime
            .tasks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        tasks.push(accept);
        tasks.push(poll);
        drop(tasks);
        Ok(runtime)
    }

    /// Loopback relay URL every client and child process is pointed at.
    pub fn relay_url(&self) -> &str {
        &self.relay_url
    }

    /// Child environment overlay for the relay.
    pub fn proxy_env(&self) -> ProxyEnv {
        self.env.clone()
    }

    /// Configure a reqwest builder to route non-loopback requests through the relay.
    pub fn configure_reqwest(&self, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        configure_reqwest_with_relay(builder, &self.relay_url)
    }

    /// Current persisted setting.
    pub fn settings(&self) -> ProxySettings {
        self.inner.current_settings()
    }

    /// Current resolved state without refreshing platform sources.
    pub fn resolved(&self) -> ResolvedProxy {
        self.inner.resolved()
    }

    /// Current status snapshot without refreshing platform sources.
    pub fn status(&self) -> ProxyStatus {
        let settings = self.inner.current_settings();
        let resolved = self.inner.resolved();
        ProxyStatus {
            mode: settings.mode,
            manual_url: settings.manual_url,
            effective_url: resolved.endpoint.as_ref().map(ProxyEndpoint::to_url),
            source: resolved.source,
            error: resolved.error,
        }
    }

    /// Re-read the system proxy and environment now.
    pub async fn refresh(&self) {
        refresh_inner(Arc::clone(&self.inner)).await;
    }

    /// Refresh platform sources and return the resulting status.
    pub async fn status_refreshed(&self) -> ProxyStatus {
        self.refresh().await;
        self.status()
    }

    /// Validate, persist and apply a new setting immediately.
    pub async fn update_settings(&self, settings: ProxySettings) -> Result<ProxyStatus, CoreError> {
        let settings = settings.validate().map_err(CoreError::InvalidInput)?;
        settings.save_to(&self.inner.settings_path)?;
        {
            let mut state = self
                .inner
                .state
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            state.settings = settings;
            state.revision = state.revision.wrapping_add(1);
        }
        self.refresh().await;
        Ok(self.status())
    }
}

async fn poll_loop(inner: Arc<Inner>) {
    loop {
        tokio::time::sleep(REFRESH_INTERVAL).await;
        refresh_inner(Arc::clone(&inner)).await;
    }
}

async fn accept_loop(listener: TcpListener, inner: Arc<Inner>) {
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(connection) => connection,
            Err(error) => {
                tracing::debug!(%error, "network proxy relay accept failed");
                continue;
            }
        };
        let worker = Arc::clone(&inner);
        tokio::spawn(async move {
            handle_client(stream, worker).await;
        });
    }
}

fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err("invalid percent escape in proxy credentials".to_owned());
            }
            let high = hex_value(bytes[index + 1])
                .ok_or_else(|| "invalid percent escape in proxy credentials".to_owned())?;
            let low = hex_value(bytes[index + 2])
                .ok_or_else(|| "invalid percent escape in proxy credentials".to_owned())?;
            output.push(high * 16 + low);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output).map_err(|_| "proxy credentials are not valid UTF-8".to_owned())
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_encode_userinfo(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for byte in input.bytes() {
        let allowed = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if allowed {
            output.push(char::from(byte));
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if trimmed == "localhost" || trimmed.ends_with(".localhost") {
        return true;
    }
    match trimmed.parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => address.is_loopback(),
        Ok(IpAddr::V6(address)) => {
            address.is_loopback()
                || address
                    .to_ipv4_mapped()
                    .is_some_and(|mapped| mapped.is_loopback())
        }
        Err(_) => false,
    }
}

fn authority(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn split_authority(raw: &str, default_port: u16) -> Result<(String, u16), String> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((host, tail)) = rest.split_once(']') else {
            return Err("invalid bracketed address".to_owned());
        };
        let port = match tail.strip_prefix(':') {
            Some(port) => port
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| "invalid port".to_owned())?,
            None if tail.is_empty() => default_port,
            None => return Err("invalid address".to_owned()),
        };
        return Ok((host.to_owned(), port));
    }
    if let Some((host, port)) = trimmed.rsplit_once(':')
        && let Ok(port) = port.parse::<u16>()
        && port > 0
        && !host.contains(':')
    {
        return Ok((host.to_owned(), port));
    }
    if trimmed.is_empty() {
        return Err("missing host".to_owned());
    }
    Ok((trimmed.to_owned(), default_port))
}

async fn connect_tcp(host: &str, port: u16) -> std::io::Result<TcpStream> {
    if let Ok(address) = host.parse::<IpAddr>() {
        TcpStream::connect(SocketAddr::new(address, port)).await
    } else {
        TcpStream::connect((host, port)).await
    }
}

async fn connect_with_timeout(host: &str, port: u16) -> Result<TcpStream, String> {
    match tokio::time::timeout(CONNECT_TIMEOUT, connect_tcp(host, port)).await {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(error)) => Err(format!("connect {host}:{port} failed: {error}")),
        Err(_) => Err(format!("connect {host}:{port} timed out")),
    }
}

async fn read_head_bytes<R: AsyncRead + Unpin>(
    stream: &mut R,
) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let leftover = buffer[position + 4..].to_vec();
            buffer.truncate(position);
            return Ok((buffer, leftover));
        }
        if buffer.len() > MAX_HEAD_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HTTP header exceeds the relay limit",
            ));
        }
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed before HTTP header completed",
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

async fn read_client_head(stream: &mut TcpStream) -> Result<(String, Vec<u8>), String> {
    let (head, leftover) =
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, read_head_bytes(stream)).await {
            Ok(Ok(parts)) => parts,
            Ok(Err(error)) => return Err(format!("read request failed: {error}")),
            Err(_) => return Err("timed out reading request header".to_owned()),
        };
    Ok((String::from_utf8_lossy(&head).into_owned(), leftover))
}

#[derive(Clone)]
enum Route {
    Loopback,
    Direct,
    Http(ProxyEndpoint),
    Socks5(ProxyEndpoint),
}

fn route_for(inner: &Inner, host: &str) -> Result<Route, String> {
    if is_loopback_host(host) {
        return Ok(Route::Loopback);
    }
    let resolved = inner.resolved();
    if let Some(error) = resolved.error {
        return Err(error);
    }
    match resolved.endpoint {
        Some(endpoint) => match endpoint.scheme {
            ProxyScheme::Http => Ok(Route::Http(endpoint)),
            ProxyScheme::Socks5 => Ok(Route::Socks5(endpoint)),
        },
        None => Ok(Route::Direct),
    }
}

fn find_header<'a>(headers: &'a [String], name: &str) -> Option<&'a str> {
    headers.iter().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

struct RequestMeta {
    method: String,
    target: String,
    version: String,
    raw_headers: Vec<String>,
    url: Option<Url>,
    host: String,
    port: u16,
    upgrade: bool,
    absolute: bool,
}

impl RequestMeta {
    fn is_connect(&self) -> bool {
        self.method.eq_ignore_ascii_case("CONNECT")
    }
}

fn parse_request(head: &str) -> Result<RequestMeta, String> {
    let mut lines = head.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| "missing request line".to_owned())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "missing request method".to_owned())?
        .to_owned();
    let target = parts
        .next()
        .ok_or_else(|| "missing request target".to_owned())?
        .to_owned();
    let version = parts.next().unwrap_or("HTTP/1.1").to_owned();
    let raw_headers: Vec<String> = lines
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect();
    let upgrade = find_header(&raw_headers, "upgrade").is_some();
    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_authority(&target, 443)?;
        return Ok(RequestMeta {
            method,
            target,
            version,
            raw_headers,
            url: None,
            host,
            port,
            upgrade: false,
            absolute: false,
        });
    }
    if let Ok(url) = Url::parse(&target) {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(format!(
                "unsupported proxy target scheme `{}`",
                url.scheme()
            ));
        }
        let (host, port) = url_host_port(&url)?;
        return Ok(RequestMeta {
            method,
            target,
            version,
            raw_headers,
            url: Some(url),
            host,
            port,
            upgrade,
            absolute: true,
        });
    }
    // Origin-form request from a client that already treats the relay as its origin server.
    let host_header = find_header(&raw_headers, "host")
        .ok_or_else(|| "request has neither absolute target nor Host header".to_owned())?;
    let authority_host = host_header.split('/').next().unwrap_or(host_header);
    let default_port = if target.starts_with("https://") {
        443
    } else {
        80
    };
    let (host, port) = split_authority(authority_host, default_port)?;
    let path = if target.starts_with('/') {
        target.clone()
    } else {
        format!("/{target}")
    };
    let base = if host.contains(':') {
        format!("http://[{host}]:{port}")
    } else {
        format!("http://{host}:{port}")
    };
    let url = Url::parse(&format!("{base}{path}"))
        .map_err(|error| format!("invalid request target: {error}"))?;
    Ok(RequestMeta {
        method,
        target,
        version,
        raw_headers,
        url: Some(url),
        host,
        port,
        upgrade,
        absolute: false,
    })
}

fn url_host_port(url: &Url) -> Result<(String, u16), String> {
    let host = match url.host() {
        Some(Host::Domain(domain)) => domain.to_owned(),
        Some(Host::Ipv4(address)) => address.to_string(),
        Some(Host::Ipv6(address)) => address.to_string(),
        None => return Err("request URL has no host".to_owned()),
    };
    let port = url
        .port_or_known_default()
        .ok_or_else(|| "request URL has no port".to_owned())?;
    Ok((host, port))
}

fn build_outgoing_head(
    meta: &RequestMeta,
    absolute_form: bool,
    proxy_auth: Option<&str>,
) -> Result<Vec<u8>, String> {
    let url = meta
        .url
        .as_ref()
        .ok_or_else(|| "non-CONNECT request has no URL".to_owned())?;
    let request_target = if absolute_form {
        let mut absolute = url.clone();
        absolute.set_fragment(None);
        absolute.to_string()
    } else if meta.absolute {
        let mut origin = url.path().to_owned();
        if origin.is_empty() {
            origin.push('/');
        }
        if let Some(query) = url.query() {
            origin.push('?');
            origin.push_str(query);
        }
        origin
    } else {
        meta.target.clone()
    };
    let mut output = String::new();
    output.push_str(&format!(
        "{} {} {}\r\n",
        meta.method, request_target, meta.version
    ));
    let mut has_host = false;
    for line in &meta.raw_headers {
        let Some((key, _)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if key.eq_ignore_ascii_case("proxy-authorization")
            || key.eq_ignore_ascii_case("proxy-connection")
            || key.eq_ignore_ascii_case("connection")
        {
            continue;
        }
        if key.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        output.push_str(line);
        output.push_str("\r\n");
    }
    if !has_host {
        output.push_str(&format!("Host: {}\r\n", authority(&meta.host, meta.port)));
    }
    if meta.upgrade {
        output.push_str("Connection: Upgrade\r\n");
    } else {
        output.push_str("Connection: close\r\n");
    }
    if let Some(credentials) = proxy_auth {
        output.push_str(&format!("Proxy-Authorization: Basic {credentials}\r\n"));
    }
    output.push_str("\r\n");
    Ok(output.into_bytes())
}

async fn connect_http_tunnel(
    endpoint: &ProxyEndpoint,
    host: &str,
    port: u16,
) -> Result<(TcpStream, Vec<u8>), String> {
    let mut stream = connect_with_timeout(&endpoint.host, endpoint.port).await?;
    let target_authority = authority(host, port);
    let mut request =
        format!("CONNECT {target_authority} HTTP/1.1\r\nHost: {target_authority}\r\n");
    if let Some(credentials) = endpoint.http_authorization() {
        request.push_str(&format!("Proxy-Authorization: Basic {credentials}\r\n"));
    }
    request.push_str("Proxy-Connection: keep-alive\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|error| format!("write CONNECT to upstream HTTP proxy failed: {error}"))?;
    let (head, leftover) =
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, read_head_bytes(&mut stream)).await {
            Ok(Ok(parts)) => parts,
            Ok(Err(error)) => {
                return Err(format!("read upstream HTTP proxy response failed: {error}"));
            }
            Err(_) => return Err("upstream HTTP proxy timed out".to_owned()),
        };
    let head = String::from_utf8_lossy(&head);
    let status_line = head.lines().next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status) {
        return Err(format!(
            "upstream HTTP proxy rejected CONNECT with status {status}"
        ));
    }
    Ok((stream, leftover))
}

async fn connect_socks5(
    endpoint: &ProxyEndpoint,
    host: &str,
    port: u16,
) -> Result<TcpStream, String> {
    let mut stream = connect_with_timeout(&endpoint.host, endpoint.port).await?;
    let handshake = async {
        let mut greeting = vec![0x05u8];
        if endpoint.has_credentials() {
            greeting.extend_from_slice(&[0x02, 0x00, 0x02]);
        } else {
            greeting.extend_from_slice(&[0x01, 0x00]);
        }
        stream
            .write_all(&greeting)
            .await
            .map_err(|error| format!("SOCKS5 greeting failed: {error}"))?;
        let mut choice = [0u8; 2];
        stream
            .read_exact(&mut choice)
            .await
            .map_err(|error| format!("SOCKS5 greeting reply failed: {error}"))?;
        if choice[0] != 0x05 {
            return Err("upstream SOCKS5 proxy returned an invalid version".to_owned());
        }
        match choice[1] {
            0x00 => {}
            0x02 => {
                let user = endpoint.username.as_deref().unwrap_or("");
                let pass = endpoint.password.as_deref().unwrap_or("");
                if user.len() > 255 || pass.len() > 255 {
                    return Err("SOCKS5 credentials exceed 255 bytes".to_owned());
                }
                let mut auth = Vec::with_capacity(3 + user.len() + pass.len());
                auth.push(0x01);
                auth.push(user.len() as u8);
                auth.extend_from_slice(user.as_bytes());
                auth.push(pass.len() as u8);
                auth.extend_from_slice(pass.as_bytes());
                stream
                    .write_all(&auth)
                    .await
                    .map_err(|error| format!("SOCKS5 authentication write failed: {error}"))?;
                let mut reply = [0u8; 2];
                stream
                    .read_exact(&mut reply)
                    .await
                    .map_err(|error| format!("SOCKS5 authentication reply failed: {error}"))?;
                if reply[1] != 0x00 {
                    return Err("upstream SOCKS5 proxy rejected authentication".to_owned());
                }
            }
            0xff => {
                return Err(
                    "upstream SOCKS5 proxy offered no acceptable authentication method".to_owned(),
                );
            }
            other => {
                return Err(format!(
                    "upstream SOCKS5 proxy selected unsupported authentication method {other}"
                ));
            }
        }
        let mut request = vec![0x05u8, 0x01, 0x00];
        if let Ok(address) = host.parse::<Ipv4Addr>() {
            request.push(0x01);
            request.extend_from_slice(&address.octets());
        } else if let Ok(address) = host.parse::<Ipv6Addr>() {
            request.push(0x04);
            request.extend_from_slice(&address.octets());
        } else {
            let bytes = host.as_bytes();
            if bytes.len() > 255 {
                return Err("SOCKS5 target host exceeds 255 bytes".to_owned());
            }
            request.push(0x03);
            request.push(bytes.len() as u8);
            request.extend_from_slice(bytes);
        }
        request.extend_from_slice(&port.to_be_bytes());
        stream
            .write_all(&request)
            .await
            .map_err(|error| format!("SOCKS5 connect request failed: {error}"))?;
        let mut reply = [0u8; 4];
        stream
            .read_exact(&mut reply)
            .await
            .map_err(|error| format!("SOCKS5 connect reply failed: {error}"))?;
        if reply[0] != 0x05 {
            return Err("upstream SOCKS5 proxy returned an invalid connect reply".to_owned());
        }
        if reply[1] != 0x00 {
            return Err(format!(
                "upstream SOCKS5 proxy rejected connect with code {}",
                reply[1]
            ));
        }
        let remaining = match reply[3] {
            0x01 => 4 + 2,
            0x04 => 16 + 2,
            0x03 => {
                let mut length = [0u8; 1];
                stream
                    .read_exact(&mut length)
                    .await
                    .map_err(|error| format!("SOCKS5 address length failed: {error}"))?;
                usize::from(length[0]) + 2
            }
            other => {
                return Err(format!("SOCKS5 reply has unsupported address type {other}"));
            }
        };
        let mut discard = vec![0u8; remaining];
        stream
            .read_exact(&mut discard)
            .await
            .map_err(|error| format!("SOCKS5 address reply failed: {error}"))?;
        Ok(())
    };
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake).await {
        Ok(Ok(())) => Ok(stream),
        Ok(Err(error)) => Err(error),
        Err(_) => Err("upstream SOCKS5 handshake timed out".to_owned()),
    }
}

async fn write_error(stream: &mut TcpStream, status: &str, detail: &str) {
    let body = format!("Braid network proxy error: {detail}\n");
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn tunnel(
    client: &mut TcpStream,
    upstream: &mut TcpStream,
    cancel: Option<watch::Receiver<u64>>,
) {
    if let Some(mut generation) = cancel {
        tokio::select! {
            _ = tokio::io::copy_bidirectional(client, upstream) => {}
            _ = async {
                let _ = generation.changed().await;
            } => {}
        }
    } else {
        let _ = tokio::io::copy_bidirectional(client, upstream).await;
    }
}

async fn handle_client(mut client: TcpStream, inner: Arc<Inner>) {
    let _ = client.set_nodelay(true);
    let (head, leftover) = match read_client_head(&mut client).await {
        Ok(parts) => parts,
        Err(detail) => {
            write_error(&mut client, "400 Bad Request", &detail).await;
            return;
        }
    };
    let meta = match parse_request(&head) {
        Ok(meta) => meta,
        Err(detail) => {
            write_error(&mut client, "400 Bad Request", &detail).await;
            return;
        }
    };
    let route = match route_for(&inner, &meta.host) {
        Ok(route) => route,
        Err(detail) => {
            write_error(&mut client, "502 Bad Gateway", &detail).await;
            return;
        }
    };
    let cancellable = !matches!(route, Route::Loopback);
    let generation = inner.generation_tx.subscribe();
    if meta.is_connect() {
        let target = match &route {
            Route::Loopback | Route::Direct => connect_with_timeout(&meta.host, meta.port)
                .await
                .map(|s| (s, Vec::new())),
            Route::Http(endpoint) => connect_http_tunnel(endpoint, &meta.host, meta.port).await,
            Route::Socks5(endpoint) => connect_socks5(endpoint, &meta.host, meta.port)
                .await
                .map(|s| (s, Vec::new())),
        };
        let (mut upstream, upstream_leftover) = match target {
            Ok(pair) => pair,
            Err(detail) => {
                write_error(&mut client, "502 Bad Gateway", &detail).await;
                return;
            }
        };
        if generation.has_changed().unwrap_or(false) {
            return;
        }
        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        if !upstream_leftover.is_empty() && client.write_all(&upstream_leftover).await.is_err() {
            return;
        }
        if !leftover.is_empty() && upstream.write_all(&leftover).await.is_err() {
            return;
        }
        tunnel(
            &mut client,
            &mut upstream,
            cancellable.then_some(generation),
        )
        .await;
        return;
    }
    let proxy_auth = match &route {
        Route::Http(endpoint) => endpoint.http_authorization(),
        _ => None,
    };
    let head = match build_outgoing_head(
        &meta,
        matches!(route, Route::Http(_)),
        proxy_auth.as_deref(),
    ) {
        Ok(head) => head,
        Err(detail) => {
            write_error(&mut client, "400 Bad Request", &detail).await;
            return;
        }
    };
    let upstream = match &route {
        Route::Loopback | Route::Direct => connect_with_timeout(&meta.host, meta.port).await,
        Route::Http(endpoint) => connect_with_timeout(&endpoint.host, endpoint.port).await,
        Route::Socks5(endpoint) => connect_socks5(endpoint, &meta.host, meta.port).await,
    };
    let mut upstream = match upstream {
        Ok(stream) => stream,
        Err(detail) => {
            write_error(&mut client, "502 Bad Gateway", &detail).await;
            return;
        }
    };
    if generation.has_changed().unwrap_or(false) {
        return;
    }
    if upstream.write_all(&head).await.is_err() {
        write_error(
            &mut client,
            "502 Bad Gateway",
            "upstream request write failed",
        )
        .await;
        return;
    }
    if !leftover.is_empty() && upstream.write_all(&leftover).await.is_err() {
        write_error(
            &mut client,
            "502 Bad Gateway",
            "upstream request body write failed",
        )
        .await;
        return;
    }
    tunnel(
        &mut client,
        &mut upstream,
        cancellable.then_some(generation),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proxy_urls_and_credentials() {
        let http = ProxyEndpoint::parse("127.0.0.1:7890").expect("bare host:port");
        assert_eq!(http.scheme, ProxyScheme::Http);
        assert_eq!(http.host, "127.0.0.1");
        assert_eq!(http.port, 7890);
        assert_eq!(http.username, None);
        assert_eq!(http.to_url(), "http://127.0.0.1:7890");

        let socks = ProxyEndpoint::parse("socks5h://user%40x:p%3Ass@[::1]:1080")
            .expect("socks with credentials");
        assert_eq!(socks.scheme, ProxyScheme::Socks5);
        assert_eq!(socks.host, "::1");
        assert_eq!(socks.port, 1080);
        assert_eq!(socks.username.as_deref(), Some("user@x"));
        assert_eq!(socks.password.as_deref(), Some("p:ss"));
        assert_eq!(socks.to_url(), "socks5://user%40x:p%3Ass@[::1]:1080");

        assert!(ProxyEndpoint::parse("https://proxy.example:443").is_err());
        assert!(ProxyEndpoint::parse("http://proxy.example:80/path").is_err());
        assert!(ProxyEndpoint::parse("http://proxy.example:80?x=1").is_err());
        assert!(ProxyEndpoint::parse("").is_err());
    }

    #[test]
    fn parses_scutil_static_proxy_and_rejects_pac() {
        let sample = r#"<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
  }
  HTTPEnable : 1
  HTTPPort : 6152
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 6152
  HTTPSProxy : 127.0.0.1
  ProxyAutoConfigEnable : 0
}"#;
        assert_eq!(
            parse_scutil_proxy(sample),
            SystemProxy::Proxy("http://127.0.0.1:6152".to_owned())
        );
        let socks = "<dictionary> {\n  SOCKSEnable : 1\n  SOCKSPort : 6153\n  SOCKSProxy : ::1\n}";
        assert_eq!(
            parse_scutil_proxy(socks),
            SystemProxy::Proxy("socks5h://[::1]:6153".to_owned())
        );
        let pac = "<dictionary> {\n  ProxyAutoConfigEnable : 1\n  ProxyAutoDiscoveryEnable : 0\n}";
        assert!(matches!(
            parse_scutil_proxy(pac),
            SystemProxy::Unsupported(_)
        ));
        assert_eq!(
            parse_scutil_proxy("<dictionary> {\n  HTTPEnable : 0\n}"),
            SystemProxy::None
        );
    }

    #[test]
    fn auto_prefers_system_then_environment_then_direct() {
        let env: EnvLookup = Arc::new(|key: &str| match key {
            "HTTPS_PROXY" => Some("http://env-proxy:3128".to_owned()),
            _ => None,
        });
        let settings = ProxySettings::default();
        let system: SystemProbe =
            Arc::new(|| SystemProxy::Proxy("http://127.0.0.1:6152".to_owned()));
        assert_eq!(
            resolve_proxy(&settings, &system, &env)
                .endpoint
                .unwrap()
                .to_url(),
            "http://127.0.0.1:6152"
        );
        let none: SystemProbe = Arc::new(|| SystemProxy::None);
        let resolved = resolve_proxy(&settings, &none, &env);
        assert_eq!(resolved.source, ProxySource::Environment);
        assert_eq!(resolved.endpoint.unwrap().to_url(), "http://env-proxy:3128");
        let no_env: EnvLookup = Arc::new(|_| None);
        let direct = resolve_proxy(&settings, &none, &no_env);
        assert_eq!(direct.source, ProxySource::None);
        assert!(direct.endpoint.is_none() && direct.error.is_none());
    }

    #[test]
    fn invalid_configured_proxy_fails_closed() {
        let env: EnvLookup =
            Arc::new(|key: &str| (key == "HTTPS_PROXY").then(|| "not a url %%".to_owned()));
        let none: SystemProbe = Arc::new(|| SystemProxy::None);
        let resolved = resolve_proxy(&ProxySettings::default(), &none, &env);
        assert!(resolved.endpoint.is_none());
        assert!(resolved.error.is_some());

        let manual = ProxySettings {
            mode: ProxyMode::Manual,
            manual_url: Some("ftp://proxy:21".to_owned()),
        };
        assert!(manual.validate().is_err());
    }

    #[test]
    fn loopback_detection_is_literal_and_name_based() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("LOCALHOST."));
        assert!(is_loopback_host("sub.localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("127.5.6.7"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(is_loopback_host("::ffff:127.0.0.1"));
        assert!(!is_loopback_host("10.0.0.1"));
        assert!(!is_loopback_host("example.com"));
    }
}
