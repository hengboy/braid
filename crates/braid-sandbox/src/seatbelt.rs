//! macOS Seatbelt body compiler.
//!
//! One ordered string, assembled once per policy. Order is the security contract: Seatbelt applies
//! the *last* matching rule, so every allow comes first and every hard deny comes last. Ancestors of
//! allowed paths receive `file-read-metadata` only, which is why `ls ~` fails while `cat <grant>`
//! succeeds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::paths::RootSet;

/// The message the kernel stamps on every denial this profile produces.
pub(crate) const DENY_MESSAGE: &str = "braid-sandbox-deny";

/// Explicit Mach services a CLI login session may look up. No wildcard and no Apple Events or
/// keychain-access services: each entry is a named bootstrap service a Node/Go runtime needs.
const MACH_LOOKUP_SERVICES: &[&str] = &[
    "com.apple.system.logger",
    "com.apple.logd",
    "com.apple.system.notification_center",
    "com.apple.system.opendirectoryd.libinfo",
    "com.apple.system.opendirectoryd.membership",
    "com.apple.bsd.dirhelper",
    "com.apple.cfprefsd.agent",
    "com.apple.SecurityServer",
    "com.apple.trustd.agent",
    "com.apple.mDNSResponder",
    "com.apple.securityd.xpc",
    "com.apple.coreservices.launchservicesd",
    "com.apple.distributed_notifications@Uv3",
    "com.apple.audio.systemsoundserver",
    "com.apple.PowerManagement.control",
];

/// Window-server services shared by the browser and desktop capabilities.
const GUI_SERVICES: &[&str] = &[
    "com.apple.windowserver.active",
    "com.apple.WindowServer",
    "com.apple.dock.server",
    "com.apple.launchservices.secure",
];

/// LaunchServices services a desktop-capable session needs to resolve and open files and URLs.
///
/// `lsopen` alone is insufficient on current macOS: the `open` command reads the LaunchServices
/// secure preferences and looks up the `lsd` application database, and opening a URL also goes
/// through `lsd` and the quarantine resolver. Without these lookups LaunchServices reports
/// "No application knows how to open URL" or "The executable is missing" inside the sandbox.
const LAUNCH_SERVICES: &[&str] = &[
    "com.apple.lsd.mapdb",
    "com.apple.lsd.open",
    "com.apple.lsd.openurl",
    "com.apple.lsd.xpc",
    "com.apple.coreservices.quarantine-resolver",
];

/// Chromium's per-browser-process rendezvous service name.
///
/// Every renderer, GPU and utility child looks up `<bundle-id>.MachPortRendezvousServer.<pid>`
/// before it can share memory and transfer ports with the browser process. Without this lookup
/// `newPage()` hangs while child processes terminate with `Permission denied`.
const CHROMIUM_RENDEZVOUS_SERVICE: &str = r#"^(org\.chromium\.Chromium[A-Za-z0-9.]*|com\.google\.(Chrome|chrome)[A-Za-z0-9.]*|com\.microsoft\.edgemac[A-Za-z0-9.]*|com\.brave\.Browser[A-Za-z0-9.]*)\.MachPortRendezvousServer\.[0-9]+$"#;

pub(crate) struct ProfileInputs<'a> {
    pub(crate) read_only: &'a [RootSet],
    pub(crate) read_write: &'a [RootSet],
    /// Denied for reads and writes: the hard-deny set.
    pub(crate) deny_all: &'a [RootSet],
    /// Readable but never writable: `.git/config`, `.braid/config.toml`.
    pub(crate) deny_write: &'a [RootSet],
    /// Authorized browser capability: allow Chrome's own sandbox-extension handoff.
    pub(crate) browser_access: bool,
    /// Authorized desktop capability: window services, pasteboard and `lsopen`.
    pub(crate) desktop_access: bool,
    /// Authorized automation capability: Apple Events and the hiservices XPC service.
    pub(crate) automation_access: bool,
    /// Authorized dev-tools capability: CoreSimulator service for Xcode/Simulator state.
    pub(crate) dev_tools_access: bool,
}

pub(crate) fn compile(inputs: &ProfileInputs<'_>) -> String {
    let mut body = String::with_capacity(16 * 1024);
    body.push_str("(version 1)\n");
    body.push_str(&format!(
        "(deny default (with message \"{DENY_MESSAGE}\"))\n"
    ));

    // 1. Process, IPC and device baseline. This is the minimal set a Node or Go CLI needs to
    //    start, spawn helpers, read system facts and talk to a login-session Mach service.
    //    `appleevent-send` and `lsopen` stay closed.
    body.push_str("(allow process-exec)\n");
    body.push_str("(allow process-fork)\n");
    body.push_str("(allow process-info* (target same-sandbox))\n");
    body.push_str("(allow mach-priv-task-port (target same-sandbox))\n");
    body.push_str("(allow signal (target same-sandbox))\n");
    body.push_str("(allow sysctl-read)\n");
    body.push_str("(allow sysctl-write (sysctl-name \"kern.tcsm_enable\"))\n");
    body.push_str("(allow file-ioctl)\n");
    body.push_str("(allow ipc-posix-shm)\n");
    body.push_str("(allow ipc-posix-sem)\n");
    body.push_str("(allow user-preference-read)\n");
    body.push_str("(allow system-info)\n");
    body.push_str("(allow distributed-notification-post)\n");
    for service in MACH_LOOKUP_SERVICES {
        body.push_str(&format!(
            "(allow mach-lookup (global-name \"{service}\"))\n"
        ));
    }
    body.push_str("(allow file-read* file-write* (subpath \"/dev\"))\n");
    body.push_str("(allow network*)\n");
    body.push_str("(allow system-socket (socket-domain AF_UNIX))\n");
    body.push_str("(allow system-socket (socket-domain AF_SYSTEM) (socket-protocol 2))\n");
    if inputs.browser_access {
        body.push_str("(allow file-issue-extension)\n");
        body.push_str("(allow mach-register)\n");
        body.push_str(&format!(
            "(allow mach-lookup (global-name-regex #\"{CHROMIUM_RENDEZVOUS_SERVICE}\"))\n"
        ));
    }
    if inputs.browser_access || inputs.desktop_access {
        for service in GUI_SERVICES {
            body.push_str(&format!(
                "(allow mach-lookup (global-name \"{service}\"))\n"
            ));
        }
    }
    if inputs.desktop_access {
        body.push_str("(allow lsopen)\n");
        body.push_str("(allow mach-lookup (global-name \"com.apple.pasteboard.1\"))\n");
        for service in LAUNCH_SERVICES {
            body.push_str(&format!(
                "(allow mach-lookup (global-name \"{service}\"))\n"
            ));
        }
    }
    if inputs.automation_access {
        body.push_str("(allow appleevent-send)\n");
        body.push_str("(allow mach-lookup (global-name \"com.apple.hiservices-xpcservice\"))\n");
    }
    if inputs.dev_tools_access {
        body.push_str(
            "(allow mach-lookup (global-name \"com.apple.CoreSimulator.CoreSimulatorService\"))\n",
        );
    }
    // The root inode itself must be readable: dyld aborts the child during startup otherwise, before
    // any policy rule can be evaluated. Reading `/` lists no directory the caller may not list, and
    // `/` is still denied as a mount target by the hard-deny set.
    body.push_str("(allow file-read* (literal \"/\"))\n");
    // macOS aliases these roots through symlinks (`/tmp` -> `/private/tmp`); traversing a path below
    // them needs metadata on the link and its target, but never the directory data itself.
    for path in [
        "/tmp",
        "/private/tmp",
        "/var",
        "/private/var",
        "/etc",
        "/private/etc",
    ] {
        body.push_str(&format!(
            "(allow file-read-metadata (literal {}))\n",
            literal(Path::new(path))
        ));
    }
    // Cache paths are only probed for existence/metadata; reads and writes stay denied.
    body.push_str("(allow file-read-metadata (subpath \"/private/var/folders\"))\n");
    // Claude's per-uid temporary directory. The regex is deliberately narrow: only `claude-<uid>`
    // directories and their children become writable, never the rest of `/tmp`.
    body.push_str(
        "(allow file-read* file-write* (regex #\"^/(private/)?tmp/claude-[0-9]+(/|$)\"))\n",
    );

    // 2. Ancestor traversal: metadata only, never data, and never a rule for `/`.
    let mut ancestors: BTreeSet<PathBuf> = BTreeSet::new();
    for set in inputs.read_write.iter().chain(inputs.read_only.iter()) {
        for form in set.all_forms() {
            for ancestor in ancestors_of(form) {
                ancestors.insert(ancestor);
            }
        }
    }
    for ancestor in &ancestors {
        body.push_str(&format!(
            "(allow file-read-metadata (literal {}))\n",
            literal(ancestor)
        ));
    }

    // 3. Read-only sets: system, toolchain, the provider profile and the shared git store.
    for set in inputs.read_only {
        body.push_str(&rule("allow", "file-read*", set));
    }

    // 4. Read-write sets: the workspace, the session runtime, grants and the worktree/shared git metadata.
    for set in inputs.read_write {
        body.push_str(&rule("allow", "file-read* file-write*", set));
    }

    // 5. Hard denials, last so they win over every allow above.
    for set in inputs.deny_all {
        body.push_str(&rule("deny", "file-read* file-write*", set));
    }
    for set in inputs.deny_write {
        body.push_str(&rule("deny", "file-write*", set));
    }
    body
}

fn rule(verb: &str, operations: &str, set: &RootSet) -> String {
    let mut line = format!("({verb} {operations}");
    for form in set.all_forms() {
        line.push(' ');
        line.push_str(&filter(form, set.is_exact()));
    }
    line.push_str(")\n");
    line
}

fn filter(path: &Path, exact: bool) -> String {
    if exact {
        format!("(literal {})", literal(path))
    } else {
        format!("(subpath {})", literal(path))
    }
}

/// Every ancestor strictly above `path`, excluding `/`.
fn ancestors_of(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut current = path.parent();
    while let Some(ancestor) = current {
        if ancestor == Path::new("/") {
            break;
        }
        out.push(ancestor.to_path_buf());
        current = ancestor.parent();
    }
    out
}

/// A Seatbelt string literal: `"` and `\` escaped, everything else verbatim.
fn literal(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut escaped = String::with_capacity(text.len() + 2);
    escaped.push('"');
    for ch in text.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            other => escaped.push(other),
        }
    }
    escaped.push('"');
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_is_deny_default_first_and_denials_last() {
        let deny = vec![RootSet::dir(Path::new("/tmp/blocked")).unwrap()];
        let allow = vec![RootSet::dir(Path::new("/tmp/workspace")).unwrap()];
        let body = compile(&ProfileInputs {
            read_only: &allow,
            read_write: &allow,
            deny_all: &deny,
            deny_write: &deny,
            browser_access: false,
            desktop_access: false,
            automation_access: false,
            dev_tools_access: false,
        });
        assert!(
            body.starts_with("(version 1)\n(deny default (with message \"braid-sandbox-deny\"))\n")
        );
        let last = body.lines().last().unwrap();
        assert!(
            last.starts_with("(deny "),
            "last rule must be a deny: {last}"
        );
        assert!(body.contains("(subpath \"/tmp/workspace\")"));
        assert!(body.contains("(allow file-read-metadata (literal \"/tmp\"))"));
    }

    #[test]
    fn literals_escape_quotes_and_backslashes() {
        assert_eq!(literal(Path::new("/tmp/a\"b")), "\"/tmp/a\\\"b\"");
        assert_eq!(literal(Path::new("/tmp/a\\b")), "\"/tmp/a\\\\b\"");
    }

    #[test]
    fn ancestors_exclude_root() {
        let ancestors = ancestors_of(Path::new("/a/b/c"));
        assert_eq!(ancestors, vec![PathBuf::from("/a/b"), PathBuf::from("/a")]);
    }
}
