//! One-shot capability probe: which OS sandbox, if any, can wrap a provider today.
//!
//! Never panics and never blocks: the host calls it once at startup (for the capability bit and the
//! degradation banner) and the command wrapper calls it before wrapping a spawn.

#[cfg(target_os = "linux")]
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Seatbelt,
    Bubblewrap,
    Landlock,
    Degraded,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxCapabilityStatus {
    Active(BackendKind),
    Degraded(String),
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxCapability {
    pub status: SandboxCapabilityStatus,
    pub backend: BackendKind,
}

impl SandboxCapability {
    /// The wrapper backend, when the platform can enforce the policy right now.
    pub(crate) fn active(&self) -> Option<BackendKind> {
        match self.status {
            SandboxCapabilityStatus::Active(backend) => Some(backend),
            SandboxCapabilityStatus::Degraded(_) | SandboxCapabilityStatus::Disabled => None,
        }
    }
}

pub fn probe_sandbox() -> SandboxCapability {
    #[cfg(target_os = "macos")]
    {
        seatbelt_capability()
    }
    #[cfg(target_os = "linux")]
    {
        linux_capability()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        SandboxCapability {
            status: SandboxCapabilityStatus::Degraded(
                "no OS filesystem sandbox is implemented for this platform; path grants are \
                 advisory only"
                    .to_string(),
            ),
            backend: BackendKind::Degraded,
        }
    }
}

#[cfg(target_os = "macos")]
fn seatbelt_capability() -> SandboxCapability {
    if std::path::Path::new("/usr/bin/sandbox-exec").exists() {
        SandboxCapability {
            status: SandboxCapabilityStatus::Active(BackendKind::Seatbelt),
            backend: BackendKind::Seatbelt,
        }
    } else {
        SandboxCapability {
            status: SandboxCapabilityStatus::Degraded(
                "/usr/bin/sandbox-exec is missing; no OS filesystem isolation is enforced"
                    .to_string(),
            ),
            backend: BackendKind::Seatbelt,
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_capability() -> SandboxCapability {
    if find_in_path("bwrap").is_some() {
        return SandboxCapability {
            status: SandboxCapabilityStatus::Active(BackendKind::Bubblewrap),
            backend: BackendKind::Bubblewrap,
        };
    }
    let version = kernel_version();
    if version.is_some_and(|version| version >= (5, 13)) {
        SandboxCapability {
            status: SandboxCapabilityStatus::Degraded(
                "bubblewrap unavailable; Landlock mount isolation is not implemented".to_string(),
            ),
            backend: BackendKind::Landlock,
        }
    } else {
        SandboxCapability {
            status: SandboxCapabilityStatus::Disabled,
            backend: BackendKind::Disabled,
        }
    }
}

/// First executable `name` on `PATH`, resolved by hand so no shell is involved.
#[cfg(target_os = "linux")]
pub(crate) fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn kernel_version() -> Option<(u32, u32)> {
    let text = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    let mut parts = text.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor: String = parts
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    Some((major, minor.parse().ok()?))
}
