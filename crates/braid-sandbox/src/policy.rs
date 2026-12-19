//! The compiled session policy: one immutable object that answers decisions and emits sandbox bodies.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::bwrap;
use crate::git;
use crate::hard_deny::{HardDeny, HardDenyInputs};
use crate::paths::{
    RootSet, absolute, push_any, push_dir, push_exact, push_unique, resolve_canonical,
};
use crate::probe::{BackendKind, probe_sandbox};
use crate::provider::ProviderRuntimeProfile;
use crate::seatbelt::{self, ProfileInputs};

/// How a grant may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    ReadOnly,
    ReadWrite,
}

/// One user-authorized path for this session.
#[derive(Debug, Clone)]
pub struct PathGrantSpec {
    pub path: PathBuf,
    pub mode: AccessMode,
    pub is_directory: bool,
}

/// Per-session host capabilities compiled into the sandbox boundary.
///
/// Every capability defaults to off so global tools, software and services stay blocked until the
/// operator authorizes them for one session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SandboxCapabilities {
    pub signing: bool,
    pub terminal: bool,
    pub docker: bool,
    pub browser: bool,
    pub git: bool,
    pub dev_tools: bool,
    pub desktop: bool,
    pub automation: bool,
    pub cloud: bool,
    pub global_install: bool,
}

/// Everything the host knows when it compiles one turn's isolation policy.
#[derive(Debug, Clone)]
pub struct IsolationPolicyInput {
    pub thread_id: String,
    pub workspace_root: PathBuf,
    pub session_runtime: PathBuf,
    pub provider: String,
    pub extra_readonly_roots: Vec<PathBuf>,
    pub extra_hard_deny: Vec<PathBuf>,
    pub grants: Vec<PathGrantSpec>,
    pub capabilities: SandboxCapabilities,
    pub unrestricted: bool,
    /// Host-agent socket injected by the built-in SSH agent; `None` strips host passthrough.
    pub ssh_agent_socket: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyReason {
    /// A protected path or a protected operation. The string names the rule that fired.
    HardDeny(String),
    /// Outside every granted, workspace and runtime scope.
    OutsideScope,
    /// The path cannot be resolved (a dangling symlink), so it is refused rather than guessed.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathDecision {
    AllowRead {
        canonical: PathBuf,
    },
    AllowReadWrite {
        canonical: PathBuf,
    },
    Deny {
        canonical: Option<PathBuf>,
        reason: DenyReason,
    },
}

/// An executable plus arguments that confine the child process tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxCommand {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
}

#[derive(Debug)]
struct GrantEntry {
    set: RootSet,
    mode: AccessMode,
}

#[derive(Debug)]
pub struct SessionIsolationPolicy {
    thread_id: String,
    workspace_root: PathBuf,
    workspace: Option<RootSet>,
    session_runtime: PathBuf,
    session_runtime_set: Option<RootSet>,
    home: PathBuf,
    grants: Vec<GrantEntry>,
    read_only: Vec<RootSet>,
    read_write: Vec<RootSet>,
    /// Paths inside the workspace that are readable but never writable.
    write_protected: Vec<RootSet>,
    hard_deny: HardDeny,
    capabilities: SandboxCapabilities,
    ssh_agent_socket: Option<PathBuf>,
    unrestricted: bool,
    backend: BackendKind,
}

/// Read-only system and toolchain roots every session needs to run a CLI.
const SYSTEM_ROOTS: &[&str] = &[
    "/System",
    "/usr",
    "/bin",
    "/sbin",
    "/Library/Apple",
    "/Library/Preferences",
    "/Library/Keychains",
    // Global macOS developer toolchains: Command Line Tools, Xcode and the developer-directory
    // selection link. Compilers, linkers and SDKs live here; `cc`, `ld` and the `xcode-select`
    // shims cannot run when this read-only environment is denied.
    "/Library/Developer",
    "/Library/Developer/CommandLineTools",
    "/Library/Java",
    "/Applications",
    "/Applications/Xcode.app",
    "/Applications/Xcode-beta.app",
    "/private/var/db/xcode_select_link",
    "/etc",
    "/private/etc/ssl",
    // `xcode-select` resolves the Apple git shim through this directory; without it `/usr/bin/git`
    // refuses to start inside the sandbox even though the developer dir itself is readable.
    "/private/var/select",
    // Environment-injected global tool directories sit on the inherited PATH. They are readable
    // and executable like the other system toolchains, never writable.
    "/pkg/env/global/bin",
    "/opt/homebrew",
    "/opt/local",
];

/// DNS and resolver configuration files: exact, read-only and canonicalized (`/etc` is a symlink to
/// `/private/etc`, and `/etc/resolv.conf` resolves to `/private/var/run/resolv.conf`).
const DNS_ETC_ROOTS: &[&str] = &[
    "/etc/hosts",
    "/etc/resolv.conf",
    "/etc/nsswitch.conf",
    "/etc/protocols",
    "/etc/services",
];

/// Toolchain roots inside `$HOME`, read-only.
const HOME_TOOLCHAINS: &[&str] = &[
    ".cargo",
    ".rustup",
    ".nvm",
    ".pyenv",
    ".local/share/mise",
    ".local/bin",
    ".local/share/fnm",
    ".local/state/fnm_multishells",
    ".local/share/uv",
    ".opencode",
    ".bun",
    ".deno",
    ".sdkman",
    ".m2",
    ".gradle",
    ".npm",
    "go",
    ".antigravity",
    ".orbstack",
    "Library/Application Support/JetBrains/Toolbox/scripts",
];

impl SessionIsolationPolicy {
    /// Compile with the operator's `$HOME`.
    ///
    /// Without `$HOME` the policy falls back to a path that cannot exist, so an unexpected
    /// environment can only narrow the grants: `/` would turn every provider profile into a
    /// filesystem-wide read-write root.
    pub fn compile(input: IsolationPolicyInput) -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/nonexistent-home"));
        Self::compile_with_home(input, &home)
    }

    /// Compile against an explicit home directory. Tests and the desktop shell use this; `compile`
    /// is the `$HOME` shortcut.
    pub fn compile_with_home(input: IsolationPolicyInput, home: &Path) -> Self {
        let home = absolute(home).unwrap_or_else(|| PathBuf::from("/"));
        let workspace_root =
            absolute(&input.workspace_root).unwrap_or_else(|| input.workspace_root.clone());
        let session_runtime =
            absolute(&input.session_runtime).unwrap_or_else(|| input.session_runtime.clone());
        let workspace = RootSet::dir(&workspace_root);
        let session_runtime_set = RootSet::dir(&session_runtime);

        let profile = ProviderRuntimeProfile::for_provider(&input.provider, &home);
        let git = git::parse(&workspace_root);

        let mut read_only: Vec<RootSet> = Vec::new();
        for root in SYSTEM_ROOTS {
            push_dir(&mut read_only, Path::new(root));
        }
        for root in DNS_ETC_ROOTS {
            push_exact(&mut read_only, Path::new(root));
        }
        for relative in HOME_TOOLCHAINS {
            push_dir(&mut read_only, &home.join(relative));
        }
        for root in &input.extra_readonly_roots {
            push_any(&mut read_only, root);
        }
        for path in &profile.read_only {
            push_any(&mut read_only, path);
        }
        for set in &git.read_only {
            push_unique(&mut read_only, set.clone());
        }

        let mut read_write: Vec<RootSet> = Vec::new();
        if let Some(set) = &workspace {
            push_unique(&mut read_write, set.clone());
        }
        if let Some(set) = &session_runtime_set {
            push_unique(&mut read_write, set.clone());
        }
        for path in &profile.read_write {
            push_any(&mut read_write, path);
        }
        if let Some(set) = &git.worktree_gitdir {
            push_unique(&mut read_write, set.clone());
        }
        if let Some(set) = &git.main_checkout {
            push_unique(&mut read_write, set.clone());
        }
        for set in &git.shared_write {
            push_unique(&mut read_write, set.clone());
        }
        let braid_worktrees = home.join(".braid/worktrees");
        let workspace_parent = workspace_root
            .parent()
            .filter(|parent| {
                parent.parent().is_some_and(|grand| {
                    let grand = resolve_canonical(grand).unwrap_or_else(|| grand.to_path_buf());
                    let root = resolve_canonical(&braid_worktrees)
                        .unwrap_or_else(|| braid_worktrees.clone());
                    grand == root
                })
            })
            .and_then(RootSet::exact);
        if let Some(set) = &workspace_parent {
            push_unique(&mut read_write, set.clone());
        }
        let mut grants = Vec::new();
        for grant in &input.grants {
            let Some(set) = grant_set(grant) else {
                continue;
            };
            if grant.mode == AccessMode::ReadWrite {
                push_unique(&mut read_write, set.clone());
            } else {
                push_unique(&mut read_only, set.clone());
            }
            grants.push(GrantEntry {
                set,
                mode: grant.mode,
            });
        }
        apply_capabilities(&home, input.capabilities, &mut read_only, &mut read_write);
        // Readable but never writable inside the workspace. `hooks` is hard-denied by default
        // (a hook is executable code); the git capability opens the hooks directories read-only.
        let mut write_protected = git.write_protected.clone();
        if input.capabilities.git {
            let workspace_hooks = RootSet::dir(&workspace_root.join(".git/hooks"));
            for set in git.hooks.iter().chain(workspace_hooks.as_ref()) {
                push_unique(&mut read_only, set.clone());
                push_unique(&mut write_protected, set.clone());
            }
        }
        for path in [
            workspace_root.join(".git/config"),
            workspace_root.join(".braid/config.toml"),
        ] {
            if path.is_file() {
                push_exact(&mut write_protected, &path);
            } else {
                push_dir(&mut write_protected, &path);
            }
        }

        let hard_deny = HardDeny::build(HardDenyInputs {
            home: &home,
            workspace_root: &workspace_root,
            workspace: workspace.as_ref(),
            session_runtime: &session_runtime,
            own_session_runtime: session_runtime_set.as_ref(),
            provider: &input.provider,
            extra: &input.extra_hard_deny,
            git_hooks: &git.hooks,
            git_siblings: &git.sibling_worktrees,
            workspace_parent: workspace_parent.as_ref(),
            signing_access: input.capabilities.signing,
            cloud_access: input.capabilities.cloud,
            browser_access: input.capabilities.browser,
            allow_git_hooks: input.capabilities.git,
        });
        for set in hard_deny.ssh_readable() {
            push_unique(&mut read_only, set);
        }

        Self {
            thread_id: input.thread_id,
            workspace_root,
            workspace,
            session_runtime,
            session_runtime_set,
            home,
            grants,
            read_only,
            read_write,
            write_protected,
            hard_deny,
            capabilities: input.capabilities,
            ssh_agent_socket: input
                .ssh_agent_socket
                .filter(|_| input.capabilities.signing),
            unrestricted: input.unrestricted,
            backend: probe_sandbox().backend,
        }
    }

    /// Read or write, denied or beyond scope, in the fixed priority order.
    pub fn decide(&self, requested: &Path) -> PathDecision {
        let Some(lexical) = absolute(requested) else {
            return PathDecision::Deny {
                canonical: None,
                reason: DenyReason::OutsideScope,
            };
        };
        if self.unrestricted {
            let canonical = resolve_canonical(&lexical).unwrap_or_else(|| lexical.clone());
            return PathDecision::AllowReadWrite { canonical };
        }
        if let Some(reason) = self.hard_deny.check(&lexical) {
            return PathDecision::Deny {
                canonical: resolve_canonical(&lexical),
                reason: DenyReason::HardDeny(reason.to_string()),
            };
        }
        let Some(canonical) = resolve_canonical(&lexical) else {
            return PathDecision::Deny {
                canonical: None,
                reason: DenyReason::Missing,
            };
        };
        // The classifier runs on both forms, so a symlink or an alias cannot hide a protected
        // target behind a path that looks allowed.
        if let Some(reason) = self.hard_deny.check(&canonical) {
            return PathDecision::Deny {
                canonical: Some(canonical),
                reason: DenyReason::HardDeny(reason.to_string()),
            };
        }
        // The scope check follows the path the kernel resolves, which is the canonical one. macOS
        // aliases (`/var` and `/private/var`) would otherwise decide differently from what the
        // sandbox enforces, because git and `canonicalize()` report the `/private` spelling.
        match self.access(&canonical) {
            Ok(Access::Write) => PathDecision::AllowReadWrite { canonical },
            Ok(Access::Read) => PathDecision::AllowRead { canonical },
            Err(reason) => PathDecision::Deny {
                canonical: Some(canonical),
                reason,
            },
        }
    }

    fn access(&self, path: &Path) -> Result<Access, DenyReason> {
        let protected = self.write_protected.iter().any(|set| set.matches(path));
        if self.workspace.as_ref().is_some_and(|set| set.matches(path)) {
            // Inside the workspace everything is read-write except the delayed-escape paths.
            if protected {
                return Ok(Access::Read);
            }
            return Ok(Access::Write);
        }
        if self
            .session_runtime_set
            .as_ref()
            .is_some_and(|set| set.matches(path))
        {
            return Ok(Access::Write);
        }
        for grant in &self.grants {
            if grant.set.matches(path) {
                return Ok(if protected {
                    Access::Read
                } else {
                    match grant.mode {
                        AccessMode::ReadWrite => Access::Write,
                        AccessMode::ReadOnly => Access::Read,
                    }
                });
            }
        }
        // The provider runtime profile, the worktree gitdir and the shared git write roots live here.
        if self.read_write.iter().any(|set| set.matches(path)) {
            return Ok(if protected {
                Access::Read
            } else {
                Access::Write
            });
        }
        if self.read_only.iter().any(|set| set.matches(path)) {
            return Ok(Access::Read);
        }
        Err(DenyReason::OutsideScope)
    }

    /// `Some(reason)` when a grant on `requested` must be refused because the path is protected or
    /// would enclose a protected target (host state, credentials, another session's workspace).
    pub fn grant_deny_reason(&self, requested: &Path) -> Option<String> {
        if self.unrestricted {
            return None;
        }
        let Some(lexical) = absolute(requested) else {
            return Some("path is not absolute".to_owned());
        };
        let canonical = resolve_canonical(&lexical).unwrap_or(lexical);
        if let Some(reason) = self.hard_deny.check(&canonical) {
            return Some(reason.to_owned());
        }
        if let Some(reason) = self.hard_deny.encloses_protected(&canonical) {
            return Some(reason.to_owned());
        }
        None
    }

    fn profile_inputs<'a>(&'a self, read_only: &'a [RootSet]) -> ProfileInputs<'a> {
        ProfileInputs {
            read_only,
            read_write: &self.read_write,
            deny_all: self.hard_deny.snapshot(),
            deny_write: &self.write_protected,
            browser_access: self.capabilities.browser,
            desktop_access: self.capabilities.desktop,
            automation_access: self.capabilities.automation,
            dev_tools_access: self.capabilities.dev_tools,
        }
    }

    /// The macOS Seatbelt body for this policy.
    pub fn sbpl_profile(&self) -> String {
        seatbelt::compile(&self.profile_inputs(&self.read_only))
    }

    /// The macOS Seatbelt body for this policy plus the runtime roots of `program`.
    pub fn sbpl_profile_for_program(&self, program: &str) -> String {
        let read_only = self.read_only_for_program(program);
        seatbelt::compile(&self.profile_inputs(&read_only))
    }

    /// The Linux Bubblewrap argument vector for this policy.
    pub fn bwrap_args(&self) -> Vec<String> {
        bwrap::args(&self.profile_inputs(&self.read_only), &self.home)
    }

    fn bwrap_args_for_program(&self, program: &str) -> Vec<String> {
        let read_only = self.read_only_for_program(program);
        bwrap::args(&self.profile_inputs(&read_only), &self.home)
    }

    fn read_only_for_program(&self, program: &str) -> Vec<RootSet> {
        let mut read_only = self.read_only.clone();
        for set in program_roots(program) {
            push_unique(&mut read_only, set);
        }
        read_only
    }

    /// The executable and arguments that wrap a provider spawn, when this host can enforce one.
    pub fn command_wrapper(&self) -> Option<SandboxCommand> {
        self.command_wrapper_inner(None)
    }

    /// The wrapper for one concrete `program`, whose resolved runtime roots are added read-only.
    pub fn command_wrapper_for(&self, program: &str) -> Option<SandboxCommand> {
        self.command_wrapper_inner(Some(program))
    }

    fn command_wrapper_inner(&self, program: Option<&str>) -> Option<SandboxCommand> {
        if self.unrestricted {
            return None;
        }
        let capability = probe_sandbox();
        match capability.active()? {
            BackendKind::Seatbelt => Some(SandboxCommand {
                program: "/usr/bin/sandbox-exec".to_string(),
                args: vec![
                    "-p".to_string(),
                    match program {
                        Some(program) => self.sbpl_profile_for_program(program),
                        None => self.sbpl_profile(),
                    },
                ],
            }),
            BackendKind::Bubblewrap => Some(SandboxCommand {
                program: "bwrap".to_string(),
                args: match program {
                    Some(program) => self.bwrap_args_for_program(program),
                    None => self.bwrap_args(),
                },
            }),
            BackendKind::Landlock | BackendKind::Degraded | BackendKind::Disabled => None,
        }
    }

    /// The `<workspace_access_scope>` block injected into the provider's turn context.
    pub fn workspace_access_scope_prompt(&self) -> String {
        let read_only: Vec<String> = self
            .grants
            .iter()
            .filter(|grant| grant.mode == AccessMode::ReadOnly)
            .map(|grant| grant.set.display().to_string_lossy().into_owned())
            .collect();
        let read_write: Vec<String> = self
            .grants
            .iter()
            .filter(|grant| grant.mode == AccessMode::ReadWrite)
            .map(|grant| grant.set.display().to_string_lossy().into_owned())
            .collect();
        let mut keep_read_only = read_only.len();
        let mut keep_read_write = read_write.len();
        loop {
            let block = self.render_scope(&read_only, keep_read_only, &read_write, keep_read_write);
            if block.len() <= 1200 {
                return block;
            }
            if keep_read_only == 0 && keep_read_write == 0 {
                return block;
            }
            if keep_read_only >= keep_read_write && keep_read_only > 0 {
                keep_read_only -= 1;
            } else if keep_read_write > 0 {
                keep_read_write = keep_read_write.saturating_sub(1);
            }
        }
    }

    fn render_scope(
        &self,
        read_only: &[String],
        keep_read_only: usize,
        read_write: &[String],
        keep_read_write: usize,
    ) -> String {
        let mut lines = vec![format!(
            "workspace: {} ({})",
            self.workspace_root.display(),
            if self.unrestricted {
                "unrestricted read-write"
            } else {
                "read-write"
            }
        )];
        if let Some(line) = list_line("read-only", read_only, keep_read_only) {
            lines.push(line);
        }
        if let Some(line) = list_line("read-write", read_write, keep_read_write) {
            lines.push(line);
        }
        lines.push(format!(
            "signing: {}",
            if self.capabilities.signing {
                "enabled"
            } else {
                "disabled"
            }
        ));
        let mut services: Vec<&str> = Vec::new();
        if self.capabilities.signing {
            services.push("signing");
        }
        if self.capabilities.terminal {
            services.push("terminal");
        }
        if self.capabilities.docker {
            services.push("docker");
        }
        if self.capabilities.browser {
            services.push("browser");
        }
        if self.capabilities.git {
            services.push("git");
        }
        if self.capabilities.dev_tools {
            services.push("dev_tools");
        }
        if self.capabilities.desktop {
            services.push("desktop");
        }
        if self.capabilities.automation {
            services.push("automation");
        }
        if self.capabilities.cloud {
            services.push("cloud");
        }
        if self.capabilities.global_install {
            services.push("global_install");
        }
        if !services.is_empty() {
            lines.push(format!("capabilities: {}", services.join(", ")));
        }
        lines.push(format!(
            "hard_deny: {} protected paths (other sessions, ~/.braid core state, credentials, $HOME root)",
            self.hard_deny.len()
        ));
        let mut block = String::from("<workspace_access_scope>\n");
        for line in lines {
            block.push_str(&line);
            block.push('\n');
        }
        block.push_str("</workspace_access_scope>");
        block
    }

    pub fn is_unrestricted(&self) -> bool {
        self.unrestricted
    }

    pub fn session_runtime_dir(&self) -> &Path {
        &self.session_runtime
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn backend(&self) -> BackendKind {
        self.backend
    }

    /// Authorized capabilities of this session.
    pub fn capabilities(&self) -> SandboxCapabilities {
        self.capabilities
    }

    /// The built-in Braid SSH agent socket of this session, exposed only when this session holds
    /// the signing capability. The host's own `SSH_AUTH_SOCK` is never passed through.
    pub fn ssh_agent_socket(&self) -> Option<PathBuf> {
        if !self.capabilities.signing {
            return None;
        }
        self.ssh_agent_socket.clone()
    }

    /// The session-private directory the SSH client should use for `ControlPath`.
    ///
    /// Compilation creates nothing: the supervisor creates the directory when it prepares the
    /// session runtime, so a policy object stays free of side effects.
    pub fn ssh_control_path_dir(&self) -> Option<PathBuf> {
        Some(self.session_runtime.join("ssh"))
    }

    /// The inherited `PATH` filtered to directories this policy can read.
    ///
    /// A denied directory on `PATH` makes Node's `spawnSync` fail the lookup with `EPERM` before it
    /// reaches a later allowed directory, so children never receive an entry the sandbox blocks.
    pub fn filter_path(&self, path: &std::ffi::OsStr) -> std::ffi::OsString {
        if self.unrestricted {
            return path.to_os_string();
        }
        let kept: Vec<PathBuf> = std::env::split_paths(path)
            .filter(|dir| {
                matches!(
                    self.decide(dir),
                    PathDecision::AllowRead { .. } | PathDecision::AllowReadWrite { .. }
                )
            })
            .collect();
        std::env::join_paths(kept).unwrap_or_else(|_| path.to_os_string())
    }
}

fn list_line(label: &str, items: &[String], keep: usize) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let shown = items
        .iter()
        .take(keep)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let dropped = items.len().saturating_sub(keep);
    if shown.is_empty() {
        return Some(format!("{label}: (+{dropped} more)"));
    }
    if dropped == 0 {
        Some(format!("{label}: {shown}"))
    } else {
        Some(format!("{label}: {shown} (+{dropped} more)"))
    }
}

fn grant_set(grant: &PathGrantSpec) -> Option<RootSet> {
    if grant.is_directory {
        RootSet::dir(&grant.path)
    } else {
        RootSet::exact(&grant.path)
    }
}

/// Add the paths and services one session authorized on top of the default boundary.
fn apply_capabilities(
    home: &Path,
    capabilities: SandboxCapabilities,
    read_only: &mut Vec<RootSet>,
    read_write: &mut Vec<RootSet>,
) {
    if capabilities.terminal {
        for relative in [
            ".zshrc",
            ".zprofile",
            ".zshenv",
            ".zlogin",
            ".zlogout",
            ".bashrc",
            ".bash_profile",
            ".bash_login",
            ".profile",
            ".zsh_history",
            ".bash_history",
            ".inputrc",
            ".editrc",
        ] {
            push_exact(read_write, &home.join(relative));
        }
        for relative in [
            ".config/fish",
            ".local/share/fish",
            ".config/zsh",
            ".local/state/fnm_multishells",
            ".zsh_sessions",
        ] {
            push_dir(read_write, &home.join(relative));
        }
        push_dir(read_only, &home.join(".oh-my-zsh"));
    }
    if capabilities.docker {
        for relative in [
            ".docker",
            ".orbstack/run",
            ".colima",
            ".local/share/containers",
        ] {
            push_dir(read_write, &home.join(relative));
        }
        for socket in [
            "/var/run/docker.sock",
            "/private/var/run/docker.sock",
            "/run/docker.sock",
            "/var/run/podman/podman.sock",
            "/run/podman/podman.sock",
        ] {
            push_exact(read_write, Path::new(socket));
        }
        for relative in [
            ".docker/run/docker.sock",
            ".colima/default/docker.sock",
            ".colima/docker.sock",
            ".orbstack/run/docker.sock",
        ] {
            push_exact(read_write, &home.join(relative));
        }
    }
    if capabilities.browser {
        // Chrome and Chromium put ProcessSingleton sockets in the Darwin user temp directory; the
        // default profile additionally lives under BROWSER_PROFILES (hard-denied without this
        // capability).
        push_dir(read_write, Path::new("/var/folders"));
        for profile in crate::hard_deny::BROWSER_PROFILES {
            push_dir(
                read_write,
                &home.join("Library/Application Support").join(profile),
            );
            push_dir(read_write, &home.join("Library/Caches").join(profile));
        }
        for relative in [
            "Library/Caches/ms-playwright",
            "Library/Caches/puppeteer",
            ".cache/ms-playwright",
            ".cache/puppeteer",
        ] {
            push_dir(read_only, &home.join(relative));
        }
    }
    if capabilities.git {
        for relative in [".config/gh", "Library/Caches/gh", ".cache/gh"] {
            push_dir(read_write, &home.join(relative));
        }
        push_exact(read_write, &home.join(".git-credentials"));
        for relative in [".gitconfig", ".config/git"] {
            push_any(read_only, &home.join(relative));
        }
    }
    if capabilities.dev_tools {
        for relative in [
            ".cargo",
            ".rustup",
            ".npm",
            ".pnpm-store",
            ".local/share/pnpm",
            ".cache/pnpm",
            ".cache/node",
            ".local/share/fnm",
            ".local/state/fnm_multishells",
            ".cache/uv",
            ".local/share/uv",
            ".cache/pip",
            ".bun",
            ".deno",
            ".gradle",
            ".m2",
            ".pyenv",
            "go",
            "Library/Developer/Xcode/DerivedData",
            "Library/Developer/Xcode/UserData",
            "Library/Developer/Xcode/Archives",
            "Library/Developer/CoreSimulator",
            "Library/Caches/com.apple.dt.Xcode",
            "Library/Caches/org.swift.swiftpm",
            "Library/org.swift.swiftpm",
            ".swiftpm",
        ] {
            push_dir(read_write, &home.join(relative));
        }
    }
    if capabilities.signing {
        push_dir(read_write, &home.join(".gnupg"));
    }
    if capabilities.desktop {
        push_dir(read_write, Path::new("/var/folders"));
        // LaunchServices reads the user's URL-scheme and default-app bindings (including the
        // default browser) directly from this file when resolving `open` targets.
        push_exact(
            read_only,
            &home.join("Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist"),
        );
    }
    if capabilities.cloud {
        for relative in [".aws", ".config/gcloud", ".azure", ".kube", ".oci"] {
            push_dir(read_write, &home.join(relative));
        }
    }
    if capabilities.global_install {
        for root in ["/opt/homebrew", "/opt/local", "/usr/local"] {
            push_dir(read_write, Path::new(root));
        }
        for relative in [
            ".local/bin",
            ".local/share/pnpm",
            ".local/share/fnm",
            ".cargo/bin",
            "go/bin",
            ".npm-global",
            ".bun/bin",
            ".deno/bin",
            "Library/Caches/Homebrew",
        ] {
            push_dir(read_write, &home.join(relative));
        }
    }
}

/// Read-only roots a program needs at runtime: the directory holding the executable and, for a
/// script with a `#!` line, the directory holding its interpreter. Both the lexical and canonical
/// spellings contribute so a symlinked toolchain path works the same as its real target.
fn program_roots(program: &str) -> Vec<RootSet> {
    let mut roots = Vec::new();
    let Some(path) = resolve_program(program) else {
        return roots;
    };
    push_program_path(&mut roots, &path);
    for interpreter in shebang_interpreters(&path) {
        if let Some(interpreter) = resolve_program(&interpreter) {
            push_program_path(&mut roots, &interpreter);
        }
    }
    roots
}

/// Resolves a program the way `execvp` does: a path with a separator is used as given, a bare name
/// is searched on `PATH`. The lexical candidate is preserved so the parent root carries both its
/// lexical and canonical forms.
fn resolve_program(program: &str) -> Option<PathBuf> {
    if program.is_empty() {
        return None;
    }
    let candidate = Path::new(program);
    if candidate.is_absolute() || program.contains('/') {
        let lexical = if candidate.is_absolute() {
            absolute(candidate)?
        } else {
            let cwd = std::env::current_dir().ok()?;
            absolute(&cwd.join(candidate))?
        };
        return lexical.exists().then_some(lexical);
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return absolute(&candidate);
        }
    }
    None
}

fn push_program_path(roots: &mut Vec<RootSet>, program: &Path) {
    if let Some(parent) = program.parent() {
        push_program_dir(roots, parent);
    }
    if let Some(canonical) = resolve_canonical(program)
        && let Some(parent) = canonical.parent()
    {
        push_program_dir(roots, parent);
    }
}

fn push_program_dir(roots: &mut Vec<RootSet>, dir: &Path) {
    if dir.as_os_str().is_empty() || dir == Path::new("/") {
        return;
    }
    push_dir(roots, dir);
}

/// Interpreter commands named by a script's `#!` line, including the command after `/usr/bin/env`.
fn shebang_interpreters(program: &Path) -> Vec<String> {
    let Ok(mut file) = std::fs::File::open(program) else {
        return Vec::new();
    };
    let mut buffer = [0u8; 512];
    let Ok(read) = file.read(&mut buffer) else {
        return Vec::new();
    };
    let bytes = &buffer[..read];
    if !bytes.starts_with(b"#!") {
        return Vec::new();
    }
    let first_line = bytes.split(|byte| *byte == b'\n').next().unwrap_or(bytes);
    let text = String::from_utf8_lossy(first_line);
    let text = text.trim_start_matches("#!").trim();
    let mut tokens = text.split_whitespace();
    let Some(interpreter) = tokens.next() else {
        return Vec::new();
    };
    let mut interpreters = vec![interpreter.to_owned()];
    if Path::new(interpreter)
        .file_name()
        .and_then(|name| name.to_str())
        == Some("env")
    {
        for token in tokens {
            if token.starts_with('-') || token.contains('=') {
                continue;
            }
            interpreters.push(token.to_owned());
            break;
        }
    }
    interpreters
}
