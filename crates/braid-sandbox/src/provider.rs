//! The provider-owned runtime surface each session needs, and nothing more.
//!
//! A provider CLI cannot start without its own configuration and login state, so its own directory
//! is granted read-write. Shared user-scoped skill directories are granted read-only so a global
//! skill or command still loads under the sandbox. Every *other* provider's directory is a hard
//! deny: a Codex session must never read Claude's login state, and vice versa.

use std::path::{Path, PathBuf};

use crate::paths::resolve_canonical;

/// The configuration and state paths one provider needs at runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderRuntimeProfile {
    pub read_write: Vec<PathBuf>,
    pub read_only: Vec<PathBuf>,
}

/// Every provider family the host can launch, used to compute cross-provider hard denials.
pub(crate) const KNOWN_PROVIDERS: &[&str] = &[
    "codex",
    "claude",
    "claude_sdk",
    "opencode",
    "antigravity",
    "gemini",
];

/// Shared user-scoped skill directories: not any provider's private configuration, so another
/// provider's session may be granted them instead of being hard-denied.
pub(crate) const SHARED_SKILL_DIRS: &[&str] = &[".agents/skills"];

pub(crate) fn is_shared_skill_dir(path: &Path, home: &Path) -> bool {
    SHARED_SKILL_DIRS.iter().any(|relative| {
        let shared = home.join(relative);
        path == shared
            || matches!(
                (resolve_canonical(path), resolve_canonical(&shared)),
                (Some(path), Some(shared)) if path == shared
            )
    })
}

impl ProviderRuntimeProfile {
    pub fn for_provider(provider: &str, home: &Path) -> Self {
        let mut profile = Self::default();
        match provider {
            "codex" => {
                profile.read_write.push(home.join(".codex"));
                profile.read_only.push(home.join(".agents/skills"));
            }
            "claude" | "claude_sdk" => {
                profile.read_write.push(home.join(".claude"));
                profile.read_write.push(home.join(".claude.json"));
            }
            "opencode" => {
                for relative in [
                    ".config/opencode",
                    ".local/share/opencode",
                    ".local/state/opencode",
                    ".local/cache/opencode",
                    ".cache/opencode",
                ] {
                    profile.read_write.push(home.join(relative));
                }
                profile.read_only.push(home.join(".claude/skills"));
                profile.read_only.push(home.join(".agents/skills"));
            }
            "antigravity" | "gemini" => profile.read_write.push(home.join(".gemini")),
            _ => {}
        }
        profile
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_provider_specific() {
        let home = Path::new("/home/tester");
        assert_eq!(
            ProviderRuntimeProfile::for_provider("codex", home).read_write,
            vec![PathBuf::from("/home/tester/.codex")]
        );
        assert_eq!(
            ProviderRuntimeProfile::for_provider("codex", home).read_only,
            vec![PathBuf::from("/home/tester/.agents/skills")]
        );
        assert_eq!(
            ProviderRuntimeProfile::for_provider("claude", home).read_write,
            vec![
                PathBuf::from("/home/tester/.claude"),
                PathBuf::from("/home/tester/.claude.json"),
            ]
        );
        let opencode = ProviderRuntimeProfile::for_provider("opencode", home);
        assert_eq!(opencode.read_write.len(), 5);
        assert_eq!(
            opencode.read_only,
            vec![
                PathBuf::from("/home/tester/.claude/skills"),
                PathBuf::from("/home/tester/.agents/skills"),
            ]
        );
        assert!(
            ProviderRuntimeProfile::for_provider("acp", home)
                .read_write
                .is_empty()
        );
    }
}
