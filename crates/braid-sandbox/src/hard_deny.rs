//! The hard-deny set: paths no grant can open.
//!
//! Two consumers share this module. [`HardDeny::check`] is the live classifier `decide` runs, so a
//! path created after compilation is still classified correctly. [`HardDeny::snapshot`] is the list
//! an OS sandbox body emits last, which can only describe what existed at compile time — profiles
//! are recompiled per turn, so the snapshot is refreshed on every policy epoch.

use std::path::{Path, PathBuf};

use crate::paths::{RootSet, children, push_dir, push_unique};
use crate::provider::{KNOWN_PROVIDERS, ProviderRuntimeProfile, is_shared_skill_dir};

/// Dot-files in `$HOME` that only ever hold credentials.
const CREDENTIAL_FILES: &[&str] = &[".netrc", ".npmrc"];

/// Cloud credential directories in `$HOME`: hard-denied unless the cloud capability is authorized.
const CLOUD_CREDENTIAL_DIRS: &[&str] = &[".aws", ".config/gcloud", ".azure", ".kube", ".oci"];

/// Credential directories in `$HOME` that no session may read.
const CREDENTIAL_DIRS: &[&str] = &[".gnupg"];

/// `~/.gnupg` members that always hold signing secrets, even when the signing capability is on.
const GNUPG_SECRET_FILES: &[&str] = &["secring.gpg", "secring.gpg.lock"];

/// macOS browser profiles under `~/Library/Application Support`.
pub(crate) const BROWSER_PROFILES: &[&str] = &[
    "Google/Chrome",
    "Firefox",
    "Microsoft Edge",
    "BraveSoftware",
];

/// `~/.ssh` members that stay readable without the SSH capability.
const SSH_ALWAYS_READABLE: &[&str] = &["known_hosts", "known_hosts.old", "allowed_signers"];

pub(crate) struct HardDenyInputs<'a> {
    pub(crate) home: &'a Path,
    pub(crate) workspace_root: &'a Path,
    pub(crate) workspace: Option<&'a RootSet>,
    pub(crate) session_runtime: &'a Path,
    pub(crate) own_session_runtime: Option<&'a RootSet>,
    pub(crate) provider: &'a str,
    pub(crate) extra: &'a [PathBuf],
    /// Hooks directories parsed out of the worktree git metadata.
    pub(crate) git_hooks: &'a [RootSet],
    /// Sibling worktree gitdirs parsed out of the shared git metadata.
    pub(crate) git_siblings: &'a [RootSet],
    /// Exact parent directory of a managed worktree, writable so the checkout can remove itself.
    pub(crate) workspace_parent: Option<&'a RootSet>,
    pub(crate) signing_access: bool,
    pub(crate) cloud_access: bool,
    pub(crate) browser_access: bool,
    /// The git capability opens the hook directories read-only, so they leave the hard-deny set.
    pub(crate) allow_git_hooks: bool,
}

#[derive(Debug)]
pub(crate) struct HardDeny {
    rules: Vec<(RootSet, &'static str)>,
    /// Own provider roots that carve an exception out of another provider's directory.
    provider_exemptions: Vec<RootSet>,
    workspace: Option<RootSet>,
    workspace_parent: Option<RootSet>,
    worktrees_root: Option<RootSet>,
    loose_root: Option<RootSet>,
    session_runtime_root: Option<RootSet>,
    own_session_runtime: Option<RootSet>,
    ssh: SshDeny,
    snapshot: Vec<RootSet>,
}

impl HardDeny {
    pub(crate) fn build(input: HardDenyInputs<'_>) -> Self {
        let home = input.home;
        let braid = home.join(".braid");
        let mut rules: Vec<(RootSet, &'static str)> = Vec::new();

        // Host state: the data directory root itself, the database, the blob pool and the host
        // configuration. The root is denied exact so no grant can cover the whole store.
        record(&mut rules, &braid, true, "braid host state");
        for name in ["braid.db", "braid.db-wal", "braid.db-shm"] {
            record(&mut rules, &braid.join(name), true, "braid host state");
        }
        record(&mut rules, &braid.join("blobs"), false, "braid host state");
        record(
            &mut rules,
            &braid.join("trusted_actions.json"),
            true,
            "braid host state",
        );
        record(
            &mut rules,
            &braid.join("config.toml"),
            true,
            "braid host state",
        );
        record(
            &mut rules,
            &braid.join("hooks.toml"),
            true,
            "braid host state",
        );

        // Coarse roots: never mountable as a whole, so a grant cannot widen to an entire tree.
        for root in ["/", "/Users", "/home", "/Volumes"] {
            record(&mut rules, Path::new(root), true, "coarse root");
        }
        record(&mut rules, home, true, "coarse root");

        // Credentials.
        for dir in CREDENTIAL_DIRS {
            if *dir == ".gnupg" && input.signing_access {
                continue;
            }
            record(&mut rules, &home.join(dir), false, "credential store");
        }
        for dir in CLOUD_CREDENTIAL_DIRS {
            if input.cloud_access {
                continue;
            }
            record(&mut rules, &home.join(dir), false, "credential store");
        }
        if input.signing_access {
            // The signing capability opens `~/.gnupg` for key material, never the private key store.
            record(
                &mut rules,
                &home.join(".gnupg/private-keys-v1.d"),
                false,
                "credential store",
            );
            for name in GNUPG_SECRET_FILES {
                record(
                    &mut rules,
                    &home.join(".gnupg").join(name),
                    true,
                    "credential store",
                );
            }
        }
        for file in CREDENTIAL_FILES {
            record(&mut rules, &home.join(file), true, "credential store");
        }
        if !input.browser_access {
            for profile in BROWSER_PROFILES {
                record(
                    &mut rules,
                    &home.join("Library/Application Support").join(profile),
                    false,
                    "credential store",
                );
            }
        }
        record(
            &mut rules,
            &home.join("Library/Keychains"),
            false,
            "credential store",
        );

        // Cross-provider configuration: every other provider's runtime profile.
        let own = ProviderRuntimeProfile::for_provider(input.provider, home);
        let provider_exemptions: Vec<RootSet> = own
            .read_write
            .iter()
            .chain(own.read_only.iter())
            .filter_map(|path| RootSet::any(path))
            .collect();
        for provider in KNOWN_PROVIDERS {
            if *provider == input.provider {
                continue;
            }
            let other = ProviderRuntimeProfile::for_provider(provider, home);
            for path in other.read_write.iter().chain(other.read_only.iter()) {
                if own.read_write.contains(path) || own.read_only.contains(path) {
                    continue;
                }
                if is_shared_skill_dir(path, home) {
                    continue;
                }
                if let Some(set) = RootSet::any(path) {
                    rules.push((set, "another provider's configuration"));
                }
            }
        }
        for path in input.extra {
            if let Some(set) = RootSet::any(path) {
                rules.push((set, "user-configured hard deny"));
            }
        }

        let ssh = SshDeny::build(home, input.signing_access);
        let worktrees_root = RootSet::dir(&braid.join("worktrees"));
        let loose_root = RootSet::dir(&braid.join("loose"));
        let session_runtime_root = RootSet::dir(&braid.join("session-runtime"));

        // The snapshot describes what a sandbox body can express: static rules, one literal per
        // container directory (so the container cannot be listed) and one denial per sibling
        // session directory that exists right now.
        //
        // Coarse roots stay out of the body on purpose. `decide` needs them so a grant on `/`,
        // `$HOME` or `/Users` is refused, but the body already refuses them by default deny, and a
        // `(deny file-read* (literal "/"))` rule would break the child during startup: dyld reads
        // the root inode before any provider code runs, so the process aborts instead of running
        // under the sandbox.
        let mut snapshot: Vec<RootSet> = Vec::new();
        for (set, reason) in &rules {
            if *reason == "coarse root" {
                continue;
            }
            if *reason == "another provider's configuration"
                && provider_exemptions.iter().any(|allowed| {
                    allowed.display() != set.display()
                        && allowed.display().starts_with(set.display())
                })
            {
                push_denies_except(&mut snapshot, set.display(), &provider_exemptions);
                continue;
            }
            push_unique(&mut snapshot, set.clone());
        }
        for root in ["worktrees", "loose"] {
            let container = braid.join(root);
            if let Some(set) = RootSet::exact(&container) {
                push_unique(&mut snapshot, set);
            }
            for repo in children(&container) {
                if !overlaps(&repo, input.workspace_root)
                    && let Some(set) = RootSet::dir(&repo)
                {
                    push_unique(&mut snapshot, set);
                }
                for thread in children(&repo) {
                    if !overlaps(&thread, input.workspace_root)
                        && let Some(set) = RootSet::dir(&thread)
                    {
                        push_unique(&mut snapshot, set);
                    }
                }
            }
        }
        if let Some(set) = RootSet::exact(&braid.join("session-runtime")) {
            push_unique(&mut snapshot, set);
        }
        for thread in children(&braid.join("session-runtime")) {
            if !overlaps(&thread, input.session_runtime)
                && let Some(set) = RootSet::dir(&thread)
            {
                push_unique(&mut snapshot, set);
            }
        }
        for set in ssh.snapshot() {
            push_unique(&mut snapshot, set);
        }
        // Hooks directories are hard-denied by default: a write there would become code execution
        // at the next git command. With the git capability the policy opens them read-only and
        // write-protected instead, so they stay out of the hard-deny rules and snapshot.
        if !input.allow_git_hooks {
            for set in input
                .git_hooks
                .iter()
                .chain(RootSet::dir(&input.workspace_root.join(".git/hooks")).as_ref())
            {
                rules.push((set.clone(), "git hooks"));
                push_unique(&mut snapshot, set.clone());
            }
        }
        for set in input.git_siblings {
            rules.push((set.clone(), "another session's workspace"));
            push_unique(&mut snapshot, set.clone());
        }

        Self {
            rules,
            provider_exemptions,
            workspace: input.workspace.cloned(),
            workspace_parent: input.workspace_parent.cloned(),
            worktrees_root,
            loose_root,
            session_runtime_root,
            own_session_runtime: input.own_session_runtime.cloned(),
            ssh,
            snapshot,
        }
    }

    /// `Some(reason)` when no grant can open `path`.
    pub(crate) fn check(&self, path: &Path) -> Option<&'static str> {
        for (set, reason) in &self.rules {
            if !set.matches(path) {
                continue;
            }
            if *reason == "another provider's configuration"
                && self
                    .provider_exemptions
                    .iter()
                    .any(|allowed| allowed.matches(path))
            {
                continue;
            }
            return Some(reason);
        }
        let in_workspace = self.workspace.as_ref().is_some_and(|set| set.matches(path));
        let managed_parent = self
            .workspace_parent
            .as_ref()
            .is_some_and(|set| set.matches(path));
        for root in [&self.worktrees_root, &self.loose_root]
            .into_iter()
            .flatten()
        {
            if root.matches(path) && !in_workspace && !managed_parent {
                return Some("another session's workspace");
            }
        }
        if let Some(root) = &self.session_runtime_root {
            let own = self
                .own_session_runtime
                .as_ref()
                .is_some_and(|set| set.matches(path));
            if root.matches(path) && !own {
                return Some("another session's runtime directory");
            }
        }
        self.ssh.check(path)
    }

    /// `Some(reason)` when `path` equals or encloses a protected target, so a grant on it would
    /// widen the session to host state, credentials or another session it must never cover.
    pub(crate) fn encloses_protected(&self, path: &Path) -> Option<&'static str> {
        for (set, reason) in &self.rules {
            if set.all_forms().iter().any(|form| form.starts_with(path)) {
                return Some(reason);
            }
        }
        for root in [
            self.worktrees_root.as_ref(),
            self.loose_root.as_ref(),
            self.session_runtime_root.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if root.all_forms().iter().any(|form| form.starts_with(path)) {
                return Some("braid host state");
            }
        }
        None
    }

    /// Read-and-write denials an OS sandbox body emits last.
    pub(crate) fn snapshot(&self) -> &[RootSet] {
        &self.snapshot
    }

    /// The `~/.ssh` members this policy lets through, as read-only sets.
    pub(crate) fn ssh_readable(&self) -> Vec<RootSet> {
        self.ssh.readable()
    }

    /// How many distinct protected paths the policy holds, for the sandbox-awareness prompt.
    pub(crate) fn len(&self) -> usize {
        let mut seen: Vec<&Path> = Vec::new();
        for set in self
            .snapshot
            .iter()
            .chain(self.rules.iter().map(|(set, _)| set))
        {
            if !seen.contains(&set.display()) {
                seen.push(set.display());
            }
        }
        seen.len()
    }
}

/// Deny every existing child of `dir` except paths covered by an exemption, descending into an
/// ancestor of an exemption without denying the exemption itself.
fn push_denies_except(snapshot: &mut Vec<RootSet>, dir: &Path, exemptions: &[RootSet]) {
    for child in children(dir) {
        if exemptions.iter().any(|allowed| allowed.matches(&child)) {
            continue;
        }
        let contains_exemption = exemptions.iter().any(|allowed| {
            allowed
                .all_forms()
                .iter()
                .any(|form| form.starts_with(&child))
        });
        if contains_exemption && child.is_dir() {
            push_denies_except(snapshot, &child, exemptions);
        } else if let Some(set) = RootSet::any(&child) {
            push_unique(snapshot, set);
        }
    }
}

fn record(
    rules: &mut Vec<(RootSet, &'static str)>,
    path: &Path,
    exact: bool,
    reason: &'static str,
) {
    let set = if exact {
        RootSet::exact(path)
    } else {
        RootSet::dir(path)
    };
    if let Some(set) = set {
        rules.push((set, reason));
    }
}

/// True when one path is the other or one contains the other.
///
/// A deny rule that covers an allowed path would refuse the session's own workspace, and a deny on
/// an ancestor of the working directory breaks `getcwd`, so both directions are checked.
fn overlaps(first: &Path, second: &Path) -> bool {
    first == second || first.starts_with(second) || second.starts_with(first)
}

#[derive(Debug)]
struct SshDeny {
    root: Option<RootSet>,
    dir: PathBuf,
    allowed_names: Vec<String>,
    allowed_paths: Vec<RootSet>,
}

impl SshDeny {
    fn build(home: &Path, signing_access: bool) -> Self {
        let dir = home.join(".ssh");
        let mut allowed_paths = Vec::new();
        let mut allowed_names: Vec<String> = SSH_ALWAYS_READABLE
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        if signing_access {
            allowed_names.push("config".to_string());
            push_dir(&mut allowed_paths, &dir.join("config.d"));
        }
        Self {
            root: RootSet::dir(&dir),
            dir,
            allowed_names,
            allowed_paths,
        }
    }

    fn check(&self, path: &Path) -> Option<&'static str> {
        let root = self.root.as_ref()?;
        if !root.matches(path) {
            return None;
        }
        if path == self.dir {
            return Some("ssh directory");
        }
        if is_socket(path) {
            return Some("ssh socket");
        }
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            if self.allowed_names.iter().any(|allowed| allowed == name) {
                return None;
            }
            // Public keys carry no secret and are needed to verify a host.
            if name.ends_with(".pub") {
                return None;
            }
        }
        if self.allowed_paths.iter().any(|set| set.matches(path)) {
            return None;
        }
        Some("ssh credential")
    }

    /// Every `~/.ssh` entry that stays readable, as read-only sets for the sandbox body.
    pub(crate) fn readable(&self) -> Vec<RootSet> {
        let mut sets = self.allowed_paths.clone();
        for (_, set, allowed) in self.entries() {
            if allowed {
                sets.push(set);
            }
        }
        sets
    }

    /// Every `~/.ssh` entry that stays denied, as a read-and-write denial for the sandbox body.
    fn snapshot(&self) -> Vec<RootSet> {
        let mut sets = Vec::new();
        if let Some(set) = RootSet::exact(&self.dir) {
            sets.push(set);
        }
        for (_, set, allowed) in self.entries() {
            if !allowed {
                sets.push(set);
            }
        }
        sets
    }

    /// `(path, set, allowed)` for every current `~/.ssh` member.
    fn entries(&self) -> Vec<(PathBuf, RootSet, bool)> {
        let mut entries = Vec::new();
        for entry in children(&self.dir) {
            let allowed = self.check(&entry).is_none();
            let exact = std::fs::metadata(&entry).is_ok_and(|metadata| metadata.is_file());
            let set = if exact {
                RootSet::exact(&entry)
            } else {
                RootSet::dir(&entry)
            };
            if let Some(set) = set {
                entries.push((entry, set, allowed));
            }
        }
        entries
    }
}

fn is_socket(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}
