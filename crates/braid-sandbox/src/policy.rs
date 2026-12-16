//! The compiled session policy: one immutable object that answers decisions and emits sandbox bodies.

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
    pub ssh_agent_access: bool,
    pub unrestricted: bool,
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
    ssh_agent_access: bool,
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
    "/private/etc/ssl",
    // `xcode-select` resolves the Apple git shim through this directory; without it `/usr/bin/git`
    // refuses to start inside the sandbox even though the developer dir itself is readable.
    "/private/var/select",
    "/opt/homebrew",
    "/opt/local",
];

/// Toolchain roots inside `$HOME`, read-only.
const HOME_TOOLCHAINS: &[&str] = &[
    ".cargo",
    ".rustup",
    ".nvm",
    ".pyenv",
    ".local/share/mise",
    ".bun",
    ".deno",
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
        // Readable but never writable inside the workspace. `hooks` is not listed: it is a hard
        // deny for reads as well, because a hook is executable code.
        let mut write_protected = git.write_protected.clone();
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
            git_hooks: &git.hard_deny,
            ssh_agent_access: input.ssh_agent_access,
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
            ssh_agent_access: input.ssh_agent_access,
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
        if self.workspace.as_ref().is_some_and(|set| set.matches(path)) {
            // Inside the workspace everything is read-write except the delayed-escape paths.
            if self.write_protected.iter().any(|set| set.matches(path)) {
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
                return Ok(match grant.mode {
                    AccessMode::ReadWrite => Access::Write,
                    AccessMode::ReadOnly => Access::Read,
                });
            }
        }
        // The provider runtime profile and the worktree gitdir live here.
        if self.read_write.iter().any(|set| set.matches(path)) {
            return Ok(Access::Write);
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

    /// The macOS Seatbelt body for this policy.
    pub fn sbpl_profile(&self) -> String {
        seatbelt::compile(&ProfileInputs {
            read_only: &self.read_only,
            read_write: &self.read_write,
            deny_all: self.hard_deny.snapshot(),
            deny_write: &self.write_protected,
        })
    }

    /// The Linux Bubblewrap argument vector for this policy.
    pub fn bwrap_args(&self) -> Vec<String> {
        bwrap::args(
            &ProfileInputs {
                read_only: &self.read_only,
                read_write: &self.read_write,
                deny_all: self.hard_deny.snapshot(),
                deny_write: &self.write_protected,
            },
            &self.home,
        )
    }

    /// The executable and arguments that wrap a provider spawn, when this host can enforce one.
    pub fn command_wrapper(&self) -> Option<SandboxCommand> {
        if self.unrestricted {
            return None;
        }
        let capability = probe_sandbox();
        match capability.active()? {
            BackendKind::Seatbelt => Some(SandboxCommand {
                program: "/usr/bin/sandbox-exec".to_string(),
                args: vec!["-p".to_string(), self.sbpl_profile()],
            }),
            BackendKind::Bubblewrap => Some(SandboxCommand {
                program: "bwrap".to_string(),
                args: self.bwrap_args(),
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
            "ssh_agent: {} (private keys blocked)",
            if self.ssh_agent_access {
                "enabled"
            } else {
                "disabled"
            }
        ));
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

    /// The host `SSH_AUTH_SOCK`, exposed only when this session holds the SSH capability.
    pub fn ssh_agent_socket(&self) -> Option<PathBuf> {
        if !self.ssh_agent_access {
            return None;
        }
        // `SSH_AUTH_SOCK` is the only way macOS and Linux name the agent socket.
        let socket = std::env::var_os("SSH_AUTH_SOCK")?;
        absolute(Path::new(&socket))
    }

    /// The session-private directory the SSH client should use for `ControlPath`.
    ///
    /// Compilation creates nothing: the supervisor creates the directory when it prepares the
    /// session runtime, so a policy object stays free of side effects.
    pub fn ssh_control_path_dir(&self) -> Option<PathBuf> {
        Some(self.session_runtime.join("ssh"))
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
