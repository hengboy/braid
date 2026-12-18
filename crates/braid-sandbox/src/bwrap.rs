//! Linux Bubblewrap body compiler.
//!
//! Mount-namespace isolation instead of a rule list: `$HOME` becomes an empty tmpfs, `/tmp` becomes
//! private, and only the paths the policy allows are bound back in. A sibling session, the blob pool
//! and a private key are then not merely unreadable but absent, which turns a denial into `ENOENT`.
//!
//! Bind order matters the same way the Seatbelt deny order does: read-only and read-write binds
//! come first, then a read-only rebind of `.git/hooks` and `.git/config` onto themselves, and the
//! `deny_all` hard-deny masks come last: an empty read-only tmpfs hides a protected directory, and
//! a read-only `/dev/null` bind hides a protected file, so an earlier writable bind cannot leave
//! them readable or writable.
//!
//! Masks are emitted only for protected paths that exist on the host and are covered by an
//! allowed bind subtree. Bubblewrap mount targets must already exist: mounting over a missing path
//! inside a bound workspace would create host-side directories (for example `.git/hooks/`) or fail
//! at startup. A missing protected path therefore gets no Linux mount in the current policy epoch;
//! policies are recompiled every turn, so once it exists it is masked on the next turn. macOS
//! Seatbelt rules still cover missing paths immediately. Everything outside an allowed bind lives
//! under the empty `$HOME` tmpfs (or is absent), so masking an exact ancestor root such as
//! `~/.braid`, `~/.braid/worktrees` or `~/.ssh` would shadow the workspace, runtime and SSH config
//! binds performed above.

use std::path::Path;

use crate::seatbelt::ProfileInputs;

/// Fixed skeleton: private namespaces, a private `/tmp`, read-only system trees and an empty `$HOME`.
const SKELETON: &[&str] = &[
    "--die-with-parent",
    "--unshare-pid",
    "--unshare-ipc",
    "--unshare-uts",
    "--unshare-cgroup",
    "--share-net",
    "--proc",
    "/proc",
    "--dev",
    "/dev",
    "--tmpfs",
    "/tmp",
    "--ro-bind",
    "/usr",
    "/usr",
    "--ro-bind",
    "/lib",
    "/lib",
    "--ro-bind",
    "/lib64",
    "/lib64",
    "--ro-bind",
    "/bin",
    "/bin",
    "--ro-bind",
    "/sbin",
    "/sbin",
    "--ro-bind",
    "/etc",
    "/etc",
];

pub(crate) fn args(inputs: &ProfileInputs<'_>, home: &Path) -> Vec<String> {
    let mut args: Vec<String> = SKELETON.iter().map(|arg| (*arg).to_string()).collect();
    args.push("--tmpfs".to_string());
    args.push(home.to_string_lossy().into_owned());

    for set in inputs.read_only {
        for form in set.all_forms() {
            if form.exists() {
                bind(&mut args, "--ro-bind", form);
            }
        }
    }
    for set in inputs.read_write {
        for form in set.all_forms() {
            if form.exists() {
                bind(&mut args, "--bind", form);
            }
        }
    }
    // Read-only rebinds: only existing paths are valid Bubblewrap mount targets. A missing protected
    // path is skipped rather than creating host-side mount point directories inside the workspace.
    for set in inputs.deny_write {
        for form in set.all_forms() {
            if !form.exists() || !covered(inputs, form) {
                continue;
            }
            bind(&mut args, "--ro-bind", form);
        }
    }
    // Hard-deny masks last so they win over every earlier bind. Only existing, covered paths are
    // masked; a missing path cannot be a mount target without mutating the host workspace, and a
    // path outside every allowed bind is already absent under the empty `$HOME` tmpfs. Masking an
    // exact ancestor root would shadow a child bind. Existing protected directories become an
    // empty read-only tmpfs; existing protected files become a read-only `/dev/null` bind.
    for set in inputs.deny_all {
        for form in set.all_forms() {
            if !form.exists() || !covered(inputs, form) {
                continue;
            }
            let is_dir =
                !set.is_exact() || std::fs::metadata(form).is_ok_and(|metadata| metadata.is_dir());
            if is_dir {
                mask_dir(&mut args, form);
            } else {
                mask_file(&mut args, form);
            }
        }
    }
    args
}

/// True when `form` lies inside a path bound by an earlier read-only or read-write mount.
///
/// Only sets that actually produce a bind are considered, matching the `form.exists()` check in
/// the bind loops above. A Bubblewrap bind is recursive even when the policy set is exact, so an
/// exact allowed directory also covers its descendants for masking purposes (for example a
/// sibling worktree under a writable repository parent).
fn covered(inputs: &ProfileInputs<'_>, form: &Path) -> bool {
    inputs
        .read_only
        .iter()
        .chain(inputs.read_write.iter())
        .any(|set| {
            let forms = set.all_forms();
            if !forms.iter().any(|allowed| allowed.exists()) {
                return false;
            }
            set.matches(form)
                || (set.is_exact()
                    && forms.iter().any(|allowed| {
                        form.starts_with(allowed)
                            && std::fs::metadata(allowed).is_ok_and(|metadata| metadata.is_dir())
                    }))
        })
}

fn mask_dir(args: &mut Vec<String>, path: &Path) {
    let path = path.to_string_lossy().into_owned();
    args.push("--tmpfs".to_string());
    args.push(path.clone());
    args.push("--remount-ro".to_string());
    args.push(path);
}

fn mask_file(args: &mut Vec<String>, path: &Path) {
    let path = path.to_string_lossy().into_owned();
    args.push("--ro-bind".to_string());
    args.push("/dev/null".to_string());
    args.push(path);
}

fn bind(args: &mut Vec<String>, flag: &str, path: &Path) {
    let path = path.to_string_lossy().into_owned();
    args.push(flag.to_string());
    args.push(path.clone());
    args.push(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::RootSet;

    #[test]
    fn skeleton_comes_first_and_protected_paths_are_rebound_last() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(workspace.join(".git/hooks")).unwrap();
        let allow = vec![RootSet::dir(&workspace).unwrap()];
        let protected = vec![RootSet::dir(&workspace.join(".git/hooks")).unwrap()];
        let args = args(
            &ProfileInputs {
                read_only: &allow,
                read_write: &allow,
                deny_all: &[],
                deny_write: &protected,
                browser_access: false,
                desktop_access: false,
                automation_access: false,
                dev_tools_access: false,
            },
            &home,
        );
        assert!(
            args.iter()
                .take(SKELETON.len())
                .map(String::as_str)
                .eq(SKELETON.iter().copied())
        );
        assert!(args.contains(&"--tmpfs".to_string()));
        let tail = &args[args.len() - 3..];
        assert_eq!(tail[0], "--ro-bind");
        assert_eq!(tail[1], tail[2]);
        assert!(tail[1].ends_with(".git/hooks"));
    }

    fn has_bind(args: &[String], flag: &str, suffix: &str) -> bool {
        bind_position(args, flag, suffix).is_some()
    }

    fn bind_position(args: &[String], flag: &str, suffix: &str) -> Option<usize> {
        args.windows(3).position(|window| {
            window[0] == flag && window[1] == window[2] && Path::new(&window[1]).ends_with(suffix)
        })
    }

    fn dir_mask_position(args: &[String], suffix: &str) -> Option<usize> {
        args.windows(4).position(|window| {
            window[0] == "--tmpfs"
                && window[2] == "--remount-ro"
                && window[1] == window[3]
                && Path::new(&window[1]).ends_with(suffix)
        })
    }

    fn file_mask_position(args: &[String], suffix: &str) -> Option<usize> {
        args.windows(3).position(|window| {
            window[0] == "--ro-bind"
                && window[1] == "/dev/null"
                && Path::new(&window[2]).ends_with(suffix)
        })
    }

    #[test]
    fn deny_all_masks_only_covered_paths_after_every_bind() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workspace = dir.path().join("workspace");
        let hooks = workspace.join(".git/hooks");
        let secret_dir = workspace.join("secrets");
        let secret_file = workspace.join("secret.key");
        let missing = workspace.join("does-not-exist");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::create_dir_all(&secret_dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(&secret_file, "secret").unwrap();
        let allow = vec![RootSet::dir(&workspace).unwrap()];
        let protected = vec![RootSet::dir(&workspace.join(".git/config")).unwrap()];
        let deny = vec![
            RootSet::dir(&secret_dir).unwrap(),
            RootSet::exact(&secret_file).unwrap(),
            RootSet::exact(&missing).unwrap(),
            RootSet::dir(&outside).unwrap(),
        ];
        let args = args(
            &ProfileInputs {
                read_only: &allow,
                read_write: &allow,
                deny_all: &deny,
                deny_write: &protected,
                browser_access: false,
                desktop_access: false,
                automation_access: false,
                dev_tools_access: false,
            },
            &home,
        );
        let workspace_bind = bind_position(&args, "--bind", "workspace").expect("workspace bind");
        let last_bind = args
            .iter()
            .rposition(|arg| arg == "--bind")
            .expect("bind present");
        let dir_mask = dir_mask_position(&args, "secrets").expect("directory hard-deny tmpfs mask");
        let file_mask =
            file_mask_position(&args, "secret.key").expect("file hard-deny /dev/null mask");
        assert!(workspace_bind < dir_mask);
        assert!(workspace_bind < file_mask);
        assert!(last_bind < dir_mask);
        assert!(last_bind < file_mask);
        assert!(
            dir_mask_position(&args, "does-not-exist").is_none()
                && file_mask_position(&args, "does-not-exist").is_none(),
            "missing hard-deny path must not create a mount target"
        );
        assert!(
            dir_mask_position(&args, "outside").is_none()
                && file_mask_position(&args, "outside").is_none(),
            "uncovered hard-deny path must not be masked"
        );
    }

    #[test]
    fn missing_write_protected_and_deny_all_paths_do_not_create_mount_targets() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workspace = dir.path().join("workspace");
        let missing_hooks = workspace.join(".git/hooks");
        let missing_config = workspace.join(".git/config");
        let missing_braid_config = workspace.join(".braid/config.toml");
        let missing_exact = workspace.join("missing.key");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        let allow = vec![RootSet::dir(&workspace).unwrap()];
        let protected = vec![
            RootSet::dir(&missing_hooks).unwrap(),
            RootSet::dir(&missing_config).unwrap(),
            RootSet::dir(&missing_braid_config).unwrap(),
            RootSet::exact(&missing_exact).unwrap(),
        ];
        let deny_all = vec![
            RootSet::dir(&missing_hooks).unwrap(),
            RootSet::exact(&missing_exact).unwrap(),
        ];
        let args = args(
            &ProfileInputs {
                read_only: &allow,
                read_write: &allow,
                deny_all: &deny_all,
                deny_write: &protected,
                browser_access: false,
                desktop_access: false,
                automation_access: false,
                dev_tools_access: false,
            },
            &home,
        );
        assert!(has_bind(&args, "--bind", "workspace"));
        for suffix in [
            ".git/hooks",
            ".git/config",
            ".braid/config.toml",
            "missing.key",
        ] {
            assert!(
                dir_mask_position(&args, suffix).is_none()
                    && file_mask_position(&args, suffix).is_none(),
                "missing path {suffix} must not create a mount target: {args:?}"
            );
        }
        assert!(
            !args.iter().any(|arg| arg == "--remount-ro"),
            "no missing directory may add a remount-ro mount: {args:?}"
        );
    }

    #[test]
    fn realistic_layout_keeps_allowed_binds_and_skips_ancestor_hard_denies() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workspace = home.join(".braid/worktrees/repo/thread-a");
        let runtime = home.join(".braid/session-runtime/thread-a");
        let ssh = home.join(".ssh");
        let ssh_config = ssh.join("config");
        let ssh_key = ssh.join("id_ed25519");
        let hooks = workspace.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(&ssh_config, "Host example\n").unwrap();
        std::fs::write(&ssh_key, "PRIVATE").unwrap();
        let read_only = vec![RootSet::exact(&ssh_config).unwrap()];
        let read_write = vec![
            RootSet::dir(&workspace).unwrap(),
            RootSet::dir(&runtime).unwrap(),
        ];
        let deny_all = vec![
            RootSet::exact(&home.join(".braid")).unwrap(),
            RootSet::exact(&home.join(".braid/worktrees")).unwrap(),
            RootSet::exact(&home.join(".braid/session-runtime")).unwrap(),
            RootSet::exact(&ssh).unwrap(),
            RootSet::exact(&ssh_key).unwrap(),
            RootSet::dir(&hooks).unwrap(),
        ];
        let args = args(
            &ProfileInputs {
                read_only: &read_only,
                read_write: &read_write,
                deny_all: &deny_all,
                deny_write: &[],
                browser_access: false,
                desktop_access: false,
                automation_access: false,
                dev_tools_access: false,
            },
            &home,
        );
        let workspace_bind = bind_position(&args, "--bind", ".braid/worktrees/repo/thread-a")
            .expect("workspace bind");
        assert!(
            has_bind(&args, "--bind", ".braid/session-runtime/thread-a"),
            "runtime bind must remain: {args:?}"
        );
        assert!(
            has_bind(&args, "--ro-bind", ".ssh/config"),
            "ssh config bind must remain: {args:?}"
        );
        let hooks_mask =
            dir_mask_position(&args, ".git/hooks").expect("hooks tmpfs mask must exist");
        assert!(workspace_bind < hooks_mask);
        for suffix in [
            ".braid",
            ".braid/worktrees",
            ".braid/session-runtime",
            ".ssh",
            ".ssh/id_ed25519",
            ".ssh/config",
            ".braid/worktrees/repo/thread-a",
            ".braid/session-runtime/thread-a",
        ] {
            assert!(
                dir_mask_position(&args, suffix).is_none()
                    && file_mask_position(&args, suffix).is_none(),
                "{suffix} must not be masked: {args:?}"
            );
        }
    }

    #[test]
    fn missing_masks_under_a_file_parent_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workspace = dir.path().join("workspace");
        let dot_git = workspace.join(".git");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(&dot_git, "gitdir: /tmp/linked-worktree\n").unwrap();
        let allow = vec![RootSet::dir(&workspace).unwrap()];
        let missing_hooks = RootSet::dir(&dot_git.join("hooks")).unwrap();
        let missing_config = RootSet::exact(&dot_git.join("config")).unwrap();
        let deny_write = vec![missing_hooks.clone()];
        let deny_all = vec![missing_hooks, missing_config];
        let args = args(
            &ProfileInputs {
                read_only: &[],
                read_write: &allow,
                deny_all: &deny_all,
                deny_write: &deny_write,
                browser_access: false,
                desktop_access: false,
                automation_access: false,
                dev_tools_access: false,
            },
            &home,
        );
        assert!(has_bind(&args, "--bind", "workspace"));
        for suffix in [".git/hooks", ".git/config"] {
            assert!(
                dir_mask_position(&args, suffix).is_none()
                    && file_mask_position(&args, suffix).is_none(),
                "{suffix} under a file parent must not get a mount: {args:?}"
            );
        }
    }
}
