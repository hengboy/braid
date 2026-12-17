//! Linux Bubblewrap body compiler.
//!
//! Mount-namespace isolation instead of a rule list: `$HOME` becomes an empty tmpfs, `/tmp` becomes
//! private, and only the paths the policy allows are bound back in. A sibling session, the blob pool
//! and a private key are then not merely unreadable but absent, which turns a denial into `ENOENT`.
//!
//! Bind order matters the same way the Seatbelt deny order does: a read-write bind of the workspace
//! is followed by a read-only rebind of `.git/hooks` and `.git/config` onto themselves, so the
//! workspace bind cannot leave them writable.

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
    // Read-only rebinds last: a writable workspace bind must not resurrect a protected path.
    for set in inputs.deny_write {
        for form in set.all_forms() {
            if form.exists() {
                bind(&mut args, "--ro-bind", form);
            }
        }
    }
    args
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
}
