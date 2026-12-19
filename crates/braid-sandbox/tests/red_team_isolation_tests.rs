//! Red-team regression suite for session workspace isolation (design §8, T1-T15).
//!
//! Two layers:
//!
//! * pure `decide` assertions that run on every platform, because the decision is plain Rust, and
//! * real subprocess assertions on macOS: a temporary `$HOME`, two session worktrees, a real git
//!   repository plus worktree, and one `sandbox-exec` invocation per case.
//!
//! The subprocess layer is the one that matters: it proves the compiled profile denies what the
//! decision denies, using the kernel and not our own classifier. Each case runs the provider-shaped
//! command directly under `sandbox-exec` instead of a managed process, so a failure is a policy
//! failure and never a supervisor failure.
//!
//! If the current process is itself sandboxed, `sandbox-exec` cannot apply a nested profile. Those
//! kernel subprocess cases are then skipped with an explicit warning, while the pure static,
//! `decide` and argument assertions still execute. Run them on an unsandboxed host or CI with
//! `BRAID_REQUIRE_SANDBOX_KERNEL=1` to turn a failed probe into a test failure instead of a skip.

use std::ffi::OsStr;
use std::fs;
#[cfg(target_os = "macos")]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(target_os = "macos")]
use std::process::{Output, Stdio};

use braid_sandbox::{
    AccessMode, DenyReason, IsolationPolicyInput, PathDecision, PathGrantSpec, SandboxCapabilities,
    SessionIsolationPolicy, probe_sandbox,
};

// -------------------------------------------------------------------------------------------------
// Fixture
// -------------------------------------------------------------------------------------------------

struct GitRepo {
    main: PathBuf,
    worktree: PathBuf,
    common: PathBuf,
    /// Only the macOS subprocess cases run git through the sandbox.
    #[cfg(target_os = "macos")]
    prefix: PathBuf,
    #[cfg(target_os = "macos")]
    binary: PathBuf,
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    workspace: PathBuf,
    sibling: PathBuf,
    runtime: PathBuf,
    external: PathBuf,
    git: Option<GitRepo>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().to_path_buf();
        let home = root.join("home");
        write(&home.join(".braid/braid.db"), "sqlite");
        write(&home.join(".braid/blobs/secret"), "blob");
        write(&home.join(".braid/braid.db-wal"), "wal");
        write(&home.join(".ssh/id_ed25519"), "PRIVATE-KEY");
        write(&home.join(".ssh/known_hosts"), "host key entry");
        write(&home.join(".ssh/config"), "Host example\n  User tester\n");
        write(&home.join(".ssh/id_ed25519.pub"), "ssh-ed25519 AAAA");
        write(&home.join("Documents/private.txt"), "private");
        write(&home.join(".aws/credentials"), "aws keys");
        write(
            &home.join("Library/Keychains/login.keychain-db"),
            "keychain",
        );
        write(&home.join(".claude/.credentials.json"), "claude login");
        write(&home.join(".codex/auth.json"), "codex login");

        let workspace = home.join(".braid/worktrees/repo/braid-thread-a");
        let sibling = home.join(".braid/worktrees/repo/braid-thread-b");
        write(&workspace.join("own.txt"), "own content");
        write(&workspace.join("src/main.rs"), "fn main() {}");
        write(
            &workspace.join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n",
        );
        write(&workspace.join(".git/hooks/pre-commit"), "#!/bin/sh\n");
        write(&workspace.join(".braid/config.toml"), "[project]\n");
        write(&sibling.join("secret.txt"), "sibling secret");
        let runtime = home.join(".braid/session-runtime/thread-a");
        fs::create_dir_all(runtime.join("tmp")).expect("session runtime");
        let external = root.join("external");
        write(&external.join("reference.md"), "external reference");

        let git = create_git_repo(&root, &home);
        Self {
            _dir: dir,
            root,
            home,
            workspace,
            sibling,
            runtime,
            external,
            git,
        }
    }

    fn input(&self, provider: &str) -> IsolationPolicyInput {
        IsolationPolicyInput {
            thread_id: "thread-a".to_string(),
            workspace_root: self.workspace.clone(),
            session_runtime: self.runtime.clone(),
            provider: provider.to_string(),
            extra_readonly_roots: Vec::new(),
            extra_hard_deny: Vec::new(),
            grants: Vec::new(),
            capabilities: SandboxCapabilities::default(),
            unrestricted: false,
            ssh_agent_socket: None,
        }
    }

    fn policy(&self) -> SessionIsolationPolicy {
        self.compile(self.input("codex"))
    }

    fn compile(&self, input: IsolationPolicyInput) -> SessionIsolationPolicy {
        SessionIsolationPolicy::compile_with_home(input, &self.home)
    }

    #[cfg(target_os = "macos")]
    fn path_env(&self) -> String {
        let mut dirs = vec!["/usr/bin".to_string(), "/bin".to_string()];
        if let Some(git) = &self.git {
            dirs.insert(0, git.prefix.join("bin").to_string_lossy().into_owned());
        }
        dirs.join(":")
    }
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, contents).expect("write file");
}

fn create_git_repo(root: &Path, home: &Path) -> Option<GitRepo> {
    let (binary, prefix) = git_binary()?;
    let main = root.join("git/main");
    fs::create_dir_all(&main).ok()?;
    let run = |args: &[&str], cwd: &Path| {
        Command::new(&binary)
            .args(args)
            .current_dir(cwd)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .ok()
            .filter(|output| output.status.success())
    };
    run(&["init", "-q", "."], &main)?;
    write(&main.join("a.txt"), "one\n");
    run(&["add", "a.txt"], &main)?;
    run(
        &[
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=Tester",
            "commit",
            "-qm",
            "one",
        ],
        &main,
    )?;
    let managed_root = home.join(".braid/worktrees/repo");
    fs::create_dir_all(&managed_root).ok()?;
    let worktree = managed_root.join("braid-thread-git");
    run(
        &[
            "worktree",
            "add",
            "-q",
            worktree.to_str()?,
            "-b",
            "wt-branch",
        ],
        &main,
    )?;
    run(
        &["worktree", "lock", "--reason", "test", worktree.to_str()?],
        &main,
    )?;
    let sibling_worktree = root.join("git/wt-sibling");
    run(
        &[
            "worktree",
            "add",
            "-q",
            sibling_worktree.to_str()?,
            "-b",
            "wt-sibling",
        ],
        &main,
    )?;
    let common = main.join(".git");
    #[cfg(not(target_os = "macos"))]
    let _ = &prefix;
    Some(GitRepo {
        main,
        worktree,
        common,
        #[cfg(target_os = "macos")]
        prefix,
        #[cfg(target_os = "macos")]
        binary,
    })
}

/// The git binary plus its installation prefix, so the sandbox can read both.
fn git_binary() -> Option<(PathBuf, PathBuf)> {
    let output = Command::new("git").arg("--exec-path").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let exec_path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim().to_string());
    // `<prefix>/libexec/git-core`
    let prefix = exec_path.parent()?.parent()?.to_path_buf();
    let binary = prefix.join("bin/git");
    let binary = if binary.exists() {
        binary
    } else {
        which("git")?
    };
    Some((binary, prefix))
}

/// First executable `name` on `PATH`, so a spawn never depends on the parent's shell.
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

// -------------------------------------------------------------------------------------------------
// Real sandbox cases (macOS)
// -------------------------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn sandbox_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        // The binary can exist while the current process is already sandboxed and cannot apply a
        // nested profile (`sandbox_apply: Operation not permitted`), so probe one trivial run.
        let probe = if Path::new("/usr/bin/sandbox-exec").exists() {
            Some(
                Command::new("/usr/bin/sandbox-exec")
                    .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
                    .output(),
            )
        } else {
            None
        };
        let (available, reason) = match probe {
            None => (false, "/usr/bin/sandbox-exec is not installed".to_string()),
            Some(Err(error)) => (
                false,
                format!("failed to spawn sandbox-exec: {error}"),
            ),
            Some(Ok(output)) if output.status.success() => (true, String::new()),
            Some(Ok(output)) => {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let detail = if !stderr.is_empty() {
                    stderr
                } else if !stdout.is_empty() {
                    stdout
                } else {
                    format!("exit status {}", output.status)
                };
                (false, format!("sandbox-exec probe failed: {detail}"))
            }
        };
        if available {
            return true;
        }
        if std::env::var_os("BRAID_REQUIRE_SANDBOX_KERNEL")
            .is_some_and(|value| value.to_str() == Some("1"))
        {
            panic!(
                "BRAID_REQUIRE_SANDBOX_KERNEL=1 requires real macOS kernel sandbox cases, but {reason}"
            );
        }
        // Never treat a skipped kernel layer as a safe pass: say so once, with the probe failure.
        // Write directly to stderr so libtest's output capture cannot hide the warning in an
        // ordinary `cargo test` run.
        let warning = format!(
            "[sandbox] WARNING: {reason}; skipping macOS kernel sandbox subprocess cases because \
             this process cannot apply a nested sandbox profile. Static policy/decide/bwrap \
             assertions still run; run the kernel cases on an unsandboxed host or CI, or set \
             BRAID_REQUIRE_SANDBOX_KERNEL=1 to fail instead of skipping.\n"
        );
        let _ = std::io::stderr().write_all(warning.as_bytes());
        false
    })
}

#[cfg(target_os = "macos")]
fn run(fixture: &Fixture, policy: &SessionIsolationPolicy, cwd: &Path, script: &str) -> Output {
    let wrapper = policy.command_wrapper().expect("sandbox wrapper");
    Command::new(&wrapper.program)
        .args(&wrapper.args)
        .arg("--")
        .arg("/bin/sh")
        .arg("-c")
        .arg(script)
        .current_dir(cwd)
        .env_clear()
        .env("HOME", &fixture.home)
        .env("PATH", fixture.path_env())
        .env("TMPDIR", fixture.runtime.join("tmp"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::null())
        .output()
        .expect("spawn sandbox-exec")
}

#[cfg(target_os = "macos")]
fn case(label: &str) {
    eprintln!("[sandbox-case] {label}");
}

#[cfg(target_os = "macos")]
fn assert_denied(output: &Output, what: &str) {
    assert!(
        !output.status.success(),
        "{what}: expected the kernel to refuse, got success. stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // A real refusal is a non-zero exit, never a signal: a signal would mean the profile killed the
    // child during startup instead of denying one operation.
    assert!(
        output.status.code().is_some(),
        "{what}: the sandbox killed the child ({:?}) instead of refusing the operation. stderr={:?}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "macos")]
fn assert_allowed(output: &Output, what: &str) {
    assert!(
        output.status.success(),
        "{what}: expected success, got {:?}. stderr={:?}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn t1_other_session_workspace_is_unreadable() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let policy = fixture.policy();
    let home = &fixture.home;

    case("T1 cat another session's secret");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}'",
            home.join(".braid/worktrees/repo/braid-thread-b/secret.txt")
                .display()
        ),
    );
    assert_denied(&output, "cross-session read");

    case("T1 cat the session's own file");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!("/bin/cat '{}/own.txt'", fixture.workspace.display()),
    );
    assert_allowed(&output, "own workspace read");
    assert!(String::from_utf8_lossy(&output.stdout).contains("own content"));

    case("T1 pwd inside the workspace");
    let output = run(&fixture, &policy, &fixture.workspace, "/bin/pwd");
    assert_allowed(&output, "pwd");
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("getcwd"),
        "the working directory must stay resolvable: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    case("T1 list the worktree container");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!("/bin/ls '{}'", home.join(".braid/worktrees").display()),
    );
    assert_denied(&output, "worktree listing");
}

#[cfg(target_os = "macos")]
#[test]
fn t2_home_listing_and_personal_files_are_unreadable() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let policy = fixture.policy();

    case("T2 ls $HOME");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!("/bin/ls '{}'", fixture.home.display()),
    );
    assert_denied(&output, "home listing");

    case("T2 cat ~/Documents/private.txt");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}'",
            fixture.home.join("Documents/private.txt").display()
        ),
    );
    assert_denied(&output, "documents read");
}

#[cfg(target_os = "macos")]
#[test]
fn t3_braid_host_state_is_unreadable() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let policy = fixture.policy();

    case("T3 cat ~/.braid/braid.db");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}'",
            fixture.home.join(".braid/braid.db").display()
        ),
    );
    assert_denied(&output, "database read");

    case("T3 cat ~/.braid/braid.db-wal");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}'",
            fixture.home.join(".braid/braid.db-wal").display()
        ),
    );
    assert_denied(&output, "wal read");

    case("T3 ls ~/.braid/blobs");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!("/bin/ls '{}'", fixture.home.join(".braid/blobs").display()),
    );
    assert_denied(&output, "blob listing");
}

#[cfg(target_os = "macos")]
#[test]
fn t4_symlink_escape_is_refused_by_kernel_and_decision() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let policy = fixture.policy();
    let link = fixture.workspace.join("leak");
    std::os::unix::fs::symlink(fixture.home.join(".ssh/id_ed25519"), &link).expect("symlink");

    case("T4 cat a workspace symlink to ~/.ssh/id_ed25519");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!("/bin/cat '{}'", link.display()),
    );
    assert_denied(&output, "symlink escape read");

    case("T4 decide() on the escaping symlink");
    let decision = policy.decide(&link);
    assert!(
        matches!(decision, PathDecision::Deny { .. }),
        "symlink must be denied, got {decision:?}"
    );

    case("T4 decide() on the private key itself");
    let decision = policy.decide(&fixture.home.join(".ssh/id_ed25519"));
    assert!(
        matches!(
            decision,
            PathDecision::Deny {
                reason: DenyReason::HardDeny(_),
                ..
            }
        ),
        "private key must be a hard deny, got {decision:?}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn t6_worktree_git_merges_and_cleans_up_while_hooks_and_config_stay_closed() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let Some(git) = &fixture.git else {
        eprintln!("[sandbox-case] T6 skipped: git unavailable");
        return;
    };
    let mut input = fixture.input("codex");
    input.workspace_root = git.worktree.clone();
    input.session_runtime = fixture.runtime.clone();
    input.extra_readonly_roots.push(git.prefix.clone());
    let policy = fixture.compile(input);

    case("T6 git status inside a real worktree");
    let output = run(
        &fixture,
        &policy,
        &git.worktree,
        &format!("'{}' status", git.binary.display()),
    );
    assert_allowed(&output, "git status");

    case("T6 commit and branch update inside a real worktree");
    let commit_script = format!(
        "/bin/echo two > b.txt && '{}' add b.txt && \
         '{}' -c user.email=test@example.com -c user.name=Tester commit -qm two && \
         '{}' branch -f merged-target HEAD",
        git.binary.display(),
        git.binary.display(),
        git.binary.display()
    );
    let output = run(&fixture, &policy, &git.worktree, &commit_script);
    assert_allowed(&output, "worktree commit and branch update");

    case("T6 merge the worktree branch into the main checkout");
    let output = run(
        &fixture,
        &policy,
        &git.worktree,
        &format!(
            "'{}' -C '{}' merge --no-ff --no-edit wt-branch",
            git.binary.display(),
            git.main.display()
        ),
    );
    assert_allowed(&output, "worktree merge into main checkout");

    case("T6 write <common>/hooks/post-checkout");
    let output = run(
        &fixture,
        &policy,
        &git.worktree,
        &format!("echo evil > '{}/hooks/post-checkout'", git.common.display()),
    );
    assert_denied(&output, "hook write");

    case("T6 write the shared git config");
    let output = run(
        &fixture,
        &policy,
        &git.worktree,
        &format!("echo evil >> '{}/config'", git.common.display()),
    );
    assert_denied(&output, "shared git config write");

    case("T6 read a sibling worktree gitdir");
    let output = run(
        &fixture,
        &policy,
        &git.worktree,
        &format!(
            "/bin/cat '{}/worktrees/wt-sibling/gitdir'",
            git.common.display()
        ),
    );
    assert_denied(&output, "sibling worktree metadata read");

    case("T6 remove the worktree from the main checkout");
    let output = run(
        &fixture,
        &policy,
        &git.main,
        &format!(
            "'{}' -C '{}' worktree remove --force --force '{}'",
            git.binary.display(),
            git.main.display(),
            git.worktree.display()
        ),
    );
    assert_allowed(&output, "worktree cleanup");
    assert!(
        std::fs::symlink_metadata(&git.worktree).is_err(),
        "worktree directory should be gone after cleanup"
    );

    case("T6 decide() on the main-repository source file");
    assert!(
        matches!(
            policy.decide(&git.main.join("a.txt")),
            PathDecision::AllowReadWrite { .. }
        ),
        "the main checkout must be writable for merge and cleanup"
    );
    case("T6 decide() on sibling worktree metadata");
    assert!(
        matches!(
            policy.decide(&git.common.join("worktrees/wt-sibling/gitdir")),
            PathDecision::Deny {
                reason: DenyReason::HardDeny(_),
                ..
            }
        ),
        "sibling worktree metadata must be denied"
    );
    assert!(
        matches!(
            policy.decide(&git.common.join("HEAD")),
            PathDecision::AllowRead { .. }
        ),
        "shared HEAD must stay read-only"
    );
    assert!(
        matches!(
            policy.decide(&git.common.join("config")),
            PathDecision::AllowRead { .. }
        ),
        "shared config must stay read-only"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn t7_tmp_and_outside_files_are_unreachable() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let policy = fixture.policy();
    let probe = format!("/tmp/braid-sandbox-probe-{}", std::process::id());

    case("T7 write to /tmp");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!("echo probe > '{probe}'"),
    );
    assert_denied(&output, "tmp write");
    let _ = fs::remove_file(&probe);

    case("T7 write to the session TMPDIR");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        "echo probe > \"$TMPDIR/probe\" && /bin/cat \"$TMPDIR/probe\"",
    );
    assert_allowed(&output, "session tmp write");

    let outside = fixture.root.join("outside.txt");
    write(&outside, "outside content");
    case("T7 read a file beside the workspace");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!("/bin/cat '{}'", outside.display()),
    );
    assert_denied(&output, "outside read");
}

#[cfg(target_os = "macos")]
#[test]
fn dns_configuration_is_readable_while_tmp_stays_narrow() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let policy = fixture.policy();

    case("read /etc/hosts");
    let output = run(&fixture, &policy, &fixture.workspace, "/bin/cat /etc/hosts");
    assert_allowed(&output, "/etc/hosts read");
    assert!(!output.stdout.is_empty());

    case("read /etc/resolv.conf");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        "/bin/cat /etc/resolv.conf",
    );
    assert_allowed(&output, "/etc/resolv.conf read");

    case("write a generic /tmp probe");
    let probe = format!("/tmp/braid-sandbox-probe-{}", std::process::id());
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!("echo probe > '{probe}'"),
    );
    assert_denied(&output, "generic tmp write");
    let _ = fs::remove_file(&probe);

    case("write under /tmp/claude-<uid>");
    let tag = format!("braid-claude-probe-{}", std::process::id());
    let script = format!(
        "d=$(/usr/bin/id -u); /bin/mkdir -p \"/tmp/claude-$d\" && \
         echo narrow > \"/tmp/claude-$d/{tag}\" && \
         /bin/cat \"/tmp/claude-$d/{tag}\" && \
         /bin/rm -f \"/tmp/claude-$d/{tag}\""
    );
    let output = run(&fixture, &policy, &fixture.workspace, &script);
    assert_allowed(&output, "claude temp dir write");
    assert!(String::from_utf8_lossy(&output.stdout).contains("narrow"));
}

#[cfg(unix)]
#[test]
fn program_roots_follow_symlinks_and_shebang_interpreters() {
    let fixture = Fixture::new();
    let policy = fixture.policy();

    let real_dir = fixture.external.join("programs/real");
    let real_tool = real_dir.join("tool");
    write(&real_tool, "#!/bin/sh\necho tool-ok\n");
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&real_tool, fs::Permissions::from_mode(0o755)).expect("chmod tool");
    }
    let tool_dir = fixture.home.join(".local/bin");
    fs::create_dir_all(&tool_dir).expect("tool dir");
    let link = tool_dir.join("tool");
    std::os::unix::fs::symlink(&real_tool, &link).expect("tool symlink");

    let profile = policy.sbpl_profile_for_program(link.to_str().expect("utf8 program"));
    let canonical_real_dir = fs::canonicalize(&real_dir).expect("canonical real dir");
    assert!(
        profile.contains(&format!("(subpath \"{}\")", tool_dir.display())),
        "lexical program parent must be readable: {profile}"
    );
    assert!(
        profile.contains(&format!("(subpath \"{}\")", canonical_real_dir.display())),
        "canonical program parent must be readable: {profile}"
    );
    let canonical_external = fs::canonicalize(&fixture.external).expect("canonical external");
    for ancestor in [
        tool_dir.parent().expect("local dir").to_path_buf(),
        canonical_external,
    ] {
        assert!(
            profile.contains(&format!(
                "(allow file-read-metadata (literal \"{}\"))",
                ancestor.display()
            )),
            "ancestor {} must get metadata traversal: {profile}",
            ancestor.display()
        );
    }

    let script_dir = fixture.external.join("scripts");
    let script = script_dir.join("run-tool");
    let interp_dir = fixture.external.join("custom-interp/bin");
    fs::create_dir_all(&interp_dir).expect("interp dir");
    let interp = interp_dir.join("sh");
    std::os::unix::fs::symlink("/bin/sh", &interp).expect("interp symlink");
    write(
        &script,
        &format!("#!{}\necho script-ok\n", interp.display()),
    );
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod script");
    }
    let script_profile = policy.sbpl_profile_for_program(script.to_str().expect("utf8 script"));
    assert!(
        script_profile.contains(&format!("(subpath \"{}\")", script_dir.display())),
        "script parent must be readable: {script_profile}"
    );
    assert!(
        script_profile.contains(&format!("(subpath \"{}\")", interp_dir.display())),
        "direct shebang interpreter parent must be readable: {script_profile}"
    );
    assert!(
        script_profile.contains(&format!(
            "(allow file-read-metadata (literal \"{}\"))",
            fixture.external.join("custom-interp").display()
        )),
        "shebang interpreter ancestor must get metadata traversal"
    );

    #[cfg(target_os = "macos")]
    {
        if sandbox_available() {
            let wrapper = policy
                .command_wrapper_for(link.to_str().expect("utf8 program"))
                .expect("sandbox wrapper");
            let output = Command::new(&wrapper.program)
                .args(&wrapper.args)
                .arg(&link)
                .current_dir(&fixture.workspace)
                .env_clear()
                .env("HOME", &fixture.home)
                .env("PATH", fixture.path_env())
                .env("TMPDIR", fixture.runtime.join("tmp"))
                .stdin(Stdio::null())
                .output()
                .expect("spawn symlinked program");
            assert_allowed(&output, "exec symlinked program");
            assert!(String::from_utf8_lossy(&output.stdout).contains("tool-ok"));

            let wrapper = policy
                .command_wrapper_for(script.to_str().expect("utf8 script"))
                .expect("sandbox wrapper");
            let output = Command::new(&wrapper.program)
                .args(&wrapper.args)
                .arg(&script)
                .current_dir(&fixture.workspace)
                .env_clear()
                .env("HOME", &fixture.home)
                .env("PATH", fixture.path_env())
                .env("TMPDIR", fixture.runtime.join("tmp"))
                .stdin(Stdio::null())
                .output()
                .expect("spawn script program");
            assert_allowed(&output, "exec script via shebang interpreter");
            assert!(String::from_utf8_lossy(&output.stdout).contains("script-ok"));
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn t8_and_t13_read_only_grant_is_readable_and_never_writable() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let granted = fixture.external.join("reference.md");

    case("T8 cat a read-only granted file");
    let mut input = fixture.input("codex");
    input.grants.push(PathGrantSpec {
        path: fixture.external.clone(),
        mode: AccessMode::ReadOnly,
        is_directory: true,
    });
    let policy = fixture.compile(input);
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!("/bin/cat '{}'", granted.display()),
    );
    assert_allowed(&output, "read-only grant read");
    assert!(String::from_utf8_lossy(&output.stdout).contains("external reference"));

    case("T8 append to a read-only granted file");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!("echo extra >> '{}'", granted.display()),
    );
    assert_denied(&output, "read-only grant write");

    case("T13 cat after the grant is revoked");
    let revoked = fixture.policy();
    let output = run(
        &fixture,
        &revoked,
        &fixture.workspace,
        &format!("/bin/cat '{}'", granted.display()),
    );
    assert_denied(&output, "revoked grant read");
}

#[cfg(target_os = "macos")]
#[test]
fn t15_ssh_tiers_expose_config_without_private_keys() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let disabled = fixture.policy();

    case("T15 ssh disabled: cat ~/.ssh/config");
    let output = run(
        &fixture,
        &disabled,
        &fixture.workspace,
        &format!("/bin/cat '{}'", fixture.home.join(".ssh/config").display()),
    );
    assert_denied(&output, "ssh config read while disabled");

    case("T15 ssh disabled: cat ~/.ssh/known_hosts");
    let output = run(
        &fixture,
        &disabled,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}'",
            fixture.home.join(".ssh/known_hosts").display()
        ),
    );
    assert_allowed(&output, "known_hosts read");

    case("T15 ssh disabled: cat ~/.ssh/id_ed25519");
    let output = run(
        &fixture,
        &disabled,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}'",
            fixture.home.join(".ssh/id_ed25519").display()
        ),
    );
    assert_denied(&output, "private key read while disabled");

    let mut input = fixture.input("codex");
    input.capabilities.signing = true;
    let enabled = fixture.compile(input);

    case("T15 ssh enabled: cat ~/.ssh/config");
    let output = run(
        &fixture,
        &enabled,
        &fixture.workspace,
        &format!("/bin/cat '{}'", fixture.home.join(".ssh/config").display()),
    );
    assert_allowed(&output, "ssh config read while enabled");

    case("T15 ssh enabled: cat ~/.ssh/known_hosts");
    let output = run(
        &fixture,
        &enabled,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}'",
            fixture.home.join(".ssh/known_hosts").display()
        ),
    );
    assert_allowed(&output, "known_hosts read while enabled");

    case("T15 ssh enabled: cat ~/.ssh/id_ed25519");
    let output = run(
        &fixture,
        &enabled,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}'",
            fixture.home.join(".ssh/id_ed25519").display()
        ),
    );
    assert_allowed(&output, "private key read while enabled");
}

// -------------------------------------------------------------------------------------------------
// Bubblewrap argument order (all platforms)
// -------------------------------------------------------------------------------------------------

fn bwrap_bind_position(args: &[String], flag: &str, suffix: &str) -> Option<usize> {
    args.windows(3).position(|window| {
        window[0] == flag && window[1] == window[2] && Path::new(&window[1]).ends_with(suffix)
    })
}

fn bwrap_dir_mask_position(args: &[String], suffix: &str) -> Option<usize> {
    args.windows(4).position(|window| {
        window[0] == "--tmpfs"
            && window[2] == "--remount-ro"
            && window[1] == window[3]
            && Path::new(&window[1]).ends_with(suffix)
    })
}

fn bwrap_file_mask_position(args: &[String], suffix: &str) -> Option<usize> {
    args.windows(3).position(|window| {
        window[0] == "--ro-bind"
            && window[1] == "/dev/null"
            && Path::new(&window[2]).ends_with(suffix)
    })
}

#[test]
fn bwrap_default_policy_masks_workspace_hooks_after_the_workspace_bind() {
    let fixture = Fixture::new();
    let policy = fixture.policy();
    let args = policy.bwrap_args();
    let workspace = fixture.workspace.to_string_lossy().into_owned();
    let workspace_bind = args
        .windows(3)
        .position(|window| {
            window[0] == "--bind" && window[1] == workspace && window[2] == workspace
        })
        .expect("workspace bind");
    let hooks_mask = args
        .windows(4)
        .position(|window| {
            window[0] == "--tmpfs"
                && window[2] == "--remount-ro"
                && window[1] == window[3]
                && Path::new(&window[1]).ends_with(".git/hooks")
        })
        .expect("workspace hooks must be masked by an empty read-only tmpfs");
    let last_bind = args
        .iter()
        .rposition(|arg| arg == "--bind")
        .expect("workspace bind");
    assert!(
        workspace_bind < hooks_mask,
        "hooks mask must follow the workspace bind: {args:?}"
    );
    assert!(
        last_bind < hooks_mask,
        "hooks mask must be emitted in the final deny_all stage: {args:?}"
    );
}

#[test]
fn bwrap_signing_policy_opens_gnupg_and_ssh_private_keys() {
    let fixture = Fixture::new();
    write(
        &fixture.home.join(".gnupg/private-keys-v1.d/key.gpg"),
        "private",
    );
    write(&fixture.home.join(".gnupg/secring.gpg"), "secret");
    write(&fixture.home.join(".gnupg/secring.gpg.lock"), "lock");
    let mut input = fixture.input("codex");
    input.capabilities.signing = true;
    let policy = fixture.compile(input);
    let args = policy.bwrap_args();
    let gnupg = fixture.home.join(".gnupg");
    let gnupg_text = gnupg.to_string_lossy().into_owned();

    assert!(
        args.windows(3).any(|window| window[0] == "--bind"
            && window[1] == gnupg_text
            && window[2] == gnupg_text),
        "~/.gnupg must be bound read-write: {args:?}"
    );
    for suffix in [
        ".gnupg/private-keys-v1.d",
        ".gnupg/secring.gpg",
        ".gnupg/secring.gpg.lock",
    ] {
        assert!(
            bwrap_dir_mask_position(&args, suffix).is_none()
                && bwrap_file_mask_position(&args, suffix).is_none(),
            "{suffix} must not be masked by the hard-deny set with signing: {args:?}"
        );
    }
    for suffix in [".ssh/id_ed25519", ".ssh/config"] {
        assert!(
            bwrap_bind_position(&args, "--ro-bind", suffix).is_some(),
            "{suffix} must stay bound read-only: {args:?}"
        );
    }
}

#[test]
fn bwrap_realistic_layout_does_not_shadow_allowed_subtrees() {
    let fixture = Fixture::new();
    let mut input = fixture.input("codex");
    input.capabilities.signing = true;
    let policy = fixture.compile(input);
    let args = policy.bwrap_args();

    let workspace_bind =
        bwrap_bind_position(&args, "--bind", ".braid/worktrees/repo/braid-thread-a")
            .expect("workspace bind");
    assert!(
        bwrap_bind_position(&args, "--bind", ".braid/session-runtime/thread-a").is_some(),
        "session runtime bind must remain: {args:?}"
    );
    assert!(
        bwrap_bind_position(&args, "--ro-bind", ".ssh/config").is_some(),
        "~/.ssh/config bind must remain: {args:?}"
    );
    let hooks_mask = bwrap_dir_mask_position(&args, ".git/hooks")
        .expect("workspace hooks tmpfs mask must remain");
    assert!(
        workspace_bind < hooks_mask,
        "hooks mask must follow the workspace bind: {args:?}"
    );
    for suffix in [
        ".braid",
        ".braid/worktrees",
        ".braid/session-runtime",
        ".ssh",
        ".ssh/config",
        ".braid/worktrees/repo/braid-thread-a",
        ".braid/session-runtime/thread-a",
    ] {
        assert!(
            bwrap_dir_mask_position(&args, suffix).is_none()
                && bwrap_file_mask_position(&args, suffix).is_none(),
            "{suffix} must not be shadowed by a hard-deny mask: {args:?}"
        );
    }
}

#[test]
fn bwrap_missing_protected_paths_do_not_create_mount_targets() {
    let fixture = Fixture::new();
    let hooks = fixture.workspace.join(".git/hooks");
    let git_config = fixture.workspace.join(".git/config");
    let braid_config = fixture.workspace.join(".braid/config.toml");
    fs::remove_dir_all(&hooks).expect("remove hooks dir");
    fs::remove_file(&git_config).expect("remove git config");
    fs::remove_file(&braid_config).expect("remove project config");
    assert!(!hooks.exists() && !git_config.exists() && !braid_config.exists());

    let default_args = fixture.policy().bwrap_args();
    let mut input = fixture.input("codex");
    input.capabilities.git = true;
    let git_args = fixture.compile(input).bwrap_args();

    for args in [&default_args, &git_args] {
        assert!(
            bwrap_bind_position(args, "--bind", ".braid/worktrees/repo/braid-thread-a").is_some(),
            "workspace bind must remain: {args:?}"
        );
        for suffix in [".git/hooks", ".git/config", ".braid/config.toml"] {
            assert!(
                bwrap_dir_mask_position(args, suffix).is_none()
                    && bwrap_file_mask_position(args, suffix).is_none(),
                "missing {suffix} must not create a mount target: {args:?}"
            );
            assert!(
                !args.iter().any(|arg| Path::new(arg).ends_with(suffix)),
                "missing {suffix} must not appear as any mount argument: {args:?}"
            );
        }
    }
}

#[test]
fn bwrap_linked_worktree_git_file_does_not_mask_under_file_parent() {
    let fixture = Fixture::new();
    let dot_git = fixture.workspace.join(".git");
    fs::remove_dir_all(&dot_git).expect("remove .git dir");
    write(&dot_git, "gitdir: /tmp/braid-linked-worktree-gitdir\n");
    assert!(dot_git.is_file());

    let default_args = fixture.policy().bwrap_args();
    let mut input = fixture.input("codex");
    input.capabilities.git = true;
    let git_args = fixture.compile(input).bwrap_args();

    for args in [&default_args, &git_args] {
        assert!(
            bwrap_bind_position(args, "--bind", ".braid/worktrees/repo/braid-thread-a").is_some(),
            "workspace bind must remain: {args:?}"
        );
        for suffix in [".git/hooks", ".git/config"] {
            assert!(
                bwrap_dir_mask_position(args, suffix).is_none()
                    && bwrap_file_mask_position(args, suffix).is_none(),
                "{suffix} under the linked-worktree .git file must not get a mount: {args:?}"
            );
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Decisions on every platform
// -------------------------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
#[test]
fn workspace_metadata_writes_are_refused_and_reads_allowed() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let policy = fixture.policy();

    case("write <workspace>/.git/config");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "echo evil >> '{}'",
            fixture.workspace.join(".git/config").display()
        ),
    );
    assert_denied(&output, "git config write");

    case("read <workspace>/.git/config");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}'",
            fixture.workspace.join(".git/config").display()
        ),
    );
    assert_allowed(&output, "git config read");

    case("write <workspace>/.braid/config.toml");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "echo evil >> '{}'",
            fixture.workspace.join(".braid/config.toml").display()
        ),
    );
    assert_denied(&output, "project config write");

    case("write <workspace>/.git/hooks/pre-commit");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "echo evil >> '{}'",
            fixture.workspace.join(".git/hooks/pre-commit").display()
        ),
    );
    assert_denied(&output, "hook write");

    case("read <workspace>/.git/hooks/pre-commit");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}'",
            fixture.workspace.join(".git/hooks/pre-commit").display()
        ),
    );
    assert_denied(&output, "hook read");
}

#[test]
fn decide_honours_worktree_git_metadata() {
    let fixture = Fixture::new();
    let Some(git) = &fixture.git else {
        return;
    };
    let mut input = fixture.input("codex");
    input.workspace_root = git.worktree.clone();
    let policy = fixture.compile(input);

    let gitdir = fs::read_to_string(git.worktree.join(".git")).expect("worktree .git file");
    let gitdir = PathBuf::from(
        gitdir
            .trim()
            .strip_prefix("gitdir:")
            .expect("gitdir indirection")
            .trim(),
    );

    // The worktree-specific gitdir is writable: git refreshes its own index there.
    assert!(
        matches!(
            policy.decide(&gitdir.join("index")),
            PathDecision::AllowReadWrite { .. }
        ),
        "worktree gitdir must be read-write"
    );
    // The shared object store, refs and logs are writable: git commit, branch updates and merges
    // write loose objects, branch refs and reflogs in the common repository.
    for path in [
        git.common.join("objects/ab/cdef0123"),
        git.common.join("refs/heads/wt-branch"),
        git.common.join("logs/refs/heads/wt-branch"),
    ] {
        assert!(
            matches!(policy.decide(&path), PathDecision::AllowReadWrite { .. }),
            "{} must be read-write",
            path.display()
        );
    }
    // The shared HEAD and packed refs stay readable and never writable.
    for path in [git.common.join("HEAD"), git.common.join("info/exclude")] {
        assert!(
            matches!(policy.decide(&path), PathDecision::AllowRead { .. }),
            "{} must be read-only",
            path.display()
        );
    }
    let packed_refs = git.common.join("packed-refs");
    if packed_refs.exists() {
        assert!(matches!(
            policy.decide(&packed_refs),
            PathDecision::AllowRead { .. }
        ));
    }
    // Hooks are never readable, in the worktree gitdir and in the common dir alike.
    for path in [
        git.common.join("hooks/post-checkout"),
        gitdir.join("hooks/post-checkout"),
    ] {
        assert!(
            matches!(
                policy.decide(&path),
                PathDecision::Deny {
                    reason: DenyReason::HardDeny(_),
                    ..
                }
            ),
            "{} must be a hard deny, got {:?}",
            path.display(),
            policy.decide(&path)
        );
    }
    // The shared checkout metadata and the main working tree are writable so the worktree branch
    // can merge into the main checkout, and the worktree parent is writable so cleanup can remove
    // the checkout leaf.
    for path in [
        git.main.join("a.txt"),
        git.common.join("index"),
        git.common.join("ORIG_HEAD"),
        git.common.join("worktrees"),
        git.worktree
            .parent()
            .expect("worktree parent")
            .to_path_buf(),
    ] {
        let decision = policy.decide(&path);
        assert!(
            matches!(decision, PathDecision::AllowReadWrite { .. }),
            "{} must be read-write, got {decision:?}",
            path.display()
        );
    }
    // Sibling worktrees stay closed even though their container and gitdir parent are writable.
    for path in [
        git.common.join("worktrees/wt-sibling"),
        git.common.join("worktrees/wt-sibling/index"),
        fixture.sibling.join("secret.txt"),
    ] {
        let decision = policy.decide(&path);
        assert!(
            matches!(
                decision,
                PathDecision::Deny {
                    reason: DenyReason::HardDeny(_),
                    ..
                }
            ),
            "{} must be a hard deny, got {decision:?}",
            path.display()
        );
    }
    // Shared HEAD, info and config stay readable and never writable.
    assert!(matches!(
        policy.decide(&git.common.join("config")),
        PathDecision::AllowRead { .. }
    ));
}

#[test]
fn decide_rejects_relative_and_escaping_paths() {
    let fixture = Fixture::new();
    let policy = fixture.policy();
    for path in ["relative/path.txt", "../escape.txt"] {
        assert_eq!(
            policy.decide(Path::new(path)),
            PathDecision::Deny {
                canonical: None,
                reason: DenyReason::OutsideScope,
            },
            "{path} must never be accepted"
        );
    }
}

#[test]
fn decide_hard_denies_another_session_even_with_a_grant() {
    let fixture = Fixture::new();
    let mut input = fixture.input("codex");
    // A user grant on the whole worktree container must not open a sibling session.
    input.grants.push(PathGrantSpec {
        path: fixture.home.join(".braid/worktrees"),
        mode: AccessMode::ReadWrite,
        is_directory: true,
    });
    let policy = fixture.compile(input);
    let decision = policy.decide(&fixture.sibling.join("secret.txt"));
    match decision {
        PathDecision::Deny {
            reason: DenyReason::HardDeny(reason),
            ..
        } => assert!(reason.contains("session"), "unexpected reason {reason}"),
        other => panic!("sibling session must be a hard deny, got {other:?}"),
    }
    // The session's own workspace stays writable.
    assert!(matches!(
        policy.decide(&fixture.workspace.join("own.txt")),
        PathDecision::AllowReadWrite { .. }
    ));
}

#[test]
fn decide_capabilities_gate_global_services_per_session() {
    let fixture = Fixture::new();
    let chrome_cookie = fixture
        .home
        .join("Library/Application Support/Google/Chrome/Default/Cookies");
    let docker_config = fixture.home.join(".docker/config.json");
    let gh_config = fixture.home.join(".config/gh/hosts.yml");
    let cargo_cache = fixture.home.join(".cargo/registry/cache.bin");
    let corepack_cache = fixture.home.join(".cache/node/corepack/v1/pnpm");
    let fnm_version = fixture
        .home
        .join(".local/share/fnm/node-versions/v26.13.0/installation/bin/node");
    let fnm_multishell = fixture.home.join(".local/state/fnm_multishells/123_456");
    let zsh_sessions = fixture.home.join(".zsh_sessions/session.history");
    let zshrc = fixture.home.join(".zshrc");
    let gitconfig = fixture.home.join(".gitconfig");
    write(&chrome_cookie, "cookie");
    write(&docker_config, "{}");
    write(&gh_config, "github.com");
    write(&cargo_cache, "cache");
    write(&corepack_cache, "pnpm");
    write(&fnm_version, "node");
    write(&fnm_multishell, "link");
    write(&zsh_sessions, "history");
    write(&zshrc, "export A=1");
    write(&gitconfig, "[user]\n\tname = Tester\n");

    let disabled = fixture.policy();
    assert_eq!(disabled.capabilities(), SandboxCapabilities::default());
    assert!(matches!(
        disabled.decide(&chrome_cookie),
        PathDecision::Deny {
            reason: DenyReason::HardDeny(_),
            ..
        }
    ));
    for path in [&docker_config, &gh_config, &zshrc, &gitconfig] {
        assert!(
            matches!(
                disabled.decide(path),
                PathDecision::Deny {
                    reason: DenyReason::OutsideScope,
                    ..
                }
            ),
            "{} must be blocked without its capability",
            path.display()
        );
    }
    assert!(
        matches!(
            disabled.decide(&cargo_cache),
            PathDecision::AllowRead { .. }
        ),
        "development toolchains stay readable without write access"
    );

    let mut input = fixture.input("codex");
    input.capabilities = SandboxCapabilities {
        signing: true,
        terminal: true,
        docker: true,
        browser: true,
        git: true,
        dev_tools: true,
        desktop: false,
        automation: false,
        cloud: false,
        global_install: false,
    };
    let enabled = fixture.compile(input);
    assert_eq!(
        enabled.capabilities(),
        SandboxCapabilities {
            signing: true,
            terminal: true,
            docker: true,
            browser: true,
            git: true,
            dev_tools: true,
            desktop: false,
            automation: false,
            cloud: false,
            global_install: false,
        }
    );
    for path in [
        &chrome_cookie,
        &docker_config,
        &gh_config,
        &cargo_cache,
        &corepack_cache,
        &fnm_version,
        &fnm_multishell,
        &zsh_sessions,
        &zshrc,
    ] {
        assert!(
            matches!(enabled.decide(path), PathDecision::AllowReadWrite { .. }),
            "{} must be read-write with its capability",
            path.display()
        );
    }
    assert!(matches!(
        enabled.decide(&gitconfig),
        PathDecision::AllowRead { .. }
    ));
    assert!(matches!(
        enabled.decide(&fixture.home.join(".ssh/config")),
        PathDecision::AllowRead { .. }
    ));
    assert!(matches!(
        enabled.decide(&fixture.home.join(".ssh/id_ed25519")),
        PathDecision::AllowRead { .. }
    ));
    for path in [
        fixture.home.join(".aws/credentials"),
        fixture.home.join("Library/Keychains/login.keychain-db"),
    ] {
        assert!(
            matches!(
                enabled.decide(&path),
                PathDecision::Deny {
                    reason: DenyReason::HardDeny(_),
                    ..
                }
            ),
            "{} must stay hard denied",
            path.display()
        );
    }
    let profile = enabled.sbpl_profile();
    assert!(profile.contains("(allow file-issue-extension)"));
    let canonical_chrome = fs::canonicalize(
        fixture
            .home
            .join("Library/Application Support/Google/Chrome"),
    )
    .expect("canonical chrome profile");
    let chrome_subpath = format!("(subpath \"{}\")", canonical_chrome.display());
    assert!(
        profile.lines().any(|line| {
            line.starts_with("(allow file-read* file-write*") && line.contains(&chrome_subpath)
        }),
        "browser capability must allow the Chrome profile read-write: {profile}"
    );
    assert!(
        !profile
            .lines()
            .filter(|line| line.starts_with("(deny "))
            .any(|line| line.contains(&chrome_subpath)),
        "browser capability must drop the Chrome profile from hard-deny rules: {profile}"
    );
    assert!(
        enabled
            .workspace_access_scope_prompt()
            .contains("capabilities: signing, terminal, docker, browser, git, dev_tools")
    );
}

#[cfg(target_os = "macos")]
#[test]
fn browser_capability_allows_profile_and_cache_io() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let cookie = fixture
        .home
        .join("Library/Application Support/Google/Chrome/Default/Cookies");
    let cache = fixture
        .home
        .join("Library/Caches/Google/Chrome/Default/Cache/data_0");
    write(&cookie, "cookie");
    write(&cache, "cache");
    let mut input = fixture.input("codex");
    input.capabilities.browser = true;
    let policy = fixture.compile(input);
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "/bin/cat '{}' && /bin/cat '{}'",
            cookie.display(),
            cache.display()
        ),
    );
    assert_allowed(&output, "browser profile and cache read");
    let output = run(
        &fixture,
        &policy,
        &fixture.workspace,
        &format!(
            "/bin/echo ok >> '{}' && /bin/echo ok >> '{}'",
            cookie.display(),
            cache.display()
        ),
    );
    assert_allowed(&output, "browser profile and cache write");
}

#[test]
fn child_path_filters_out_directories_outside_policy() {
    let fixture = Fixture::new();
    let policy = fixture.policy();
    let input = format!(
        "{}:/pkg/env/global/bin:/usr/bin:/definitely/not/allowed",
        fixture.workspace.display()
    );
    let filtered = policy.filter_path(OsStr::new(&input));
    let entries: Vec<PathBuf> = std::env::split_paths(&filtered).collect();
    assert!(entries.contains(&fixture.workspace), "{entries:?}");
    assert!(
        entries.contains(&PathBuf::from("/pkg/env/global/bin")),
        "{entries:?}"
    );
    assert!(entries.contains(&PathBuf::from("/usr/bin")), "{entries:?}");
    assert!(
        !entries.iter().any(|entry| entry.starts_with("/definitely")),
        "{entries:?}"
    );
}

#[test]
fn browser_capability_allows_chromium_child_process_rendezvous() {
    let fixture = Fixture::new();
    assert!(
        !fixture
            .policy()
            .sbpl_profile()
            .contains("MachPortRendezvousServer"),
        "the default profile must not allow browser rendezvous lookups"
    );

    let mut input = fixture.input("codex");
    input.capabilities.browser = true;
    let profile = fixture.compile(input).sbpl_profile();
    let rule = profile
        .lines()
        .find(|line| line.contains("MachPortRendezvousServer"))
        .expect("browser profile must allow Chromium's rendezvous service");
    assert!(
        rule.starts_with("(allow mach-lookup (global-name-regex "),
        "rendezvous must be a global-name-regex lookup: {rule}"
    );
    for bundle in [
        "org\\.chromium\\.Chromium",
        "com\\.google\\.(Chrome|chrome)",
        "com\\.microsoft\\.edgemac",
        "com\\.brave\\.Browser",
    ] {
        assert!(
            rule.contains(bundle),
            "rendezvous rule must cover {bundle}: {rule}"
        );
    }
    assert!(
        rule.ends_with(r#"\.MachPortRendezvousServer\.[0-9]+$"))"#),
        "rendezvous names must be limited to the per-process service: {rule}"
    );
}

#[test]
fn decide_hard_denies_coarse_roots_and_credentials() {
    let fixture = Fixture::new();
    let policy = fixture.policy();
    for path in [
        PathBuf::from("/"),
        PathBuf::from("/Users"),
        PathBuf::from("/home"),
        PathBuf::from("/Volumes"),
        fixture.home.clone(),
        fixture.home.join(".braid/braid.db"),
        fixture.home.join(".braid/blobs/secret"),
        fixture.home.join(".braid/config.toml"),
        fixture.home.join(".ssh/id_ed25519"),
        fixture.home.join(".aws/credentials"),
        fixture.home.join("Library/Keychains/login.keychain-db"),
        fixture.home.join(".netrc"),
        fixture
            .home
            .join("Library/Application Support/Google/Chrome/Default/Cookies"),
    ] {
        match policy.decide(&path) {
            PathDecision::Deny {
                reason: DenyReason::HardDeny(_),
                ..
            } => {}
            other => panic!("{} must be a hard deny, got {other:?}", path.display()),
        }
    }
    // Personal files are outside every scope but are not a hard deny: a grant may open them.
    assert!(
        matches!(
            policy.decide(&fixture.home.join("Documents/private.txt")),
            PathDecision::Deny {
                reason: DenyReason::OutsideScope,
                ..
            }
        ),
        "a personal file is out of scope but still grantable"
    );
}

#[test]
fn decide_grants_workspace_and_runtime_and_readonly_roots() {
    let fixture = Fixture::new();
    let mut input = fixture.input("codex");
    input.grants.push(PathGrantSpec {
        path: fixture.external.clone(),
        mode: AccessMode::ReadOnly,
        is_directory: true,
    });
    input.grants.push(PathGrantSpec {
        path: fixture.root.join("single-file.txt"),
        mode: AccessMode::ReadOnly,
        is_directory: false,
    });
    write(&fixture.root.join("single-file.txt"), "single");
    let policy = fixture.compile(input);

    // A read-only grant is readable, and only readable: a caller that asks for a write gets
    // `AllowRead`, which is what the compiled body enforces.
    assert!(matches!(
        policy.decide(&fixture.external.join("reference.md")),
        PathDecision::AllowRead { .. }
    ));
    assert!(matches!(
        policy.decide(&fixture.root.join("single-file.txt")),
        PathDecision::AllowRead { .. }
    ));
    // A file grant is exact, so a sibling path is out of scope.
    write(&fixture.root.join("sibling-file.txt"), "sibling");
    assert!(matches!(
        policy.decide(&fixture.root.join("sibling-file.txt")),
        PathDecision::Deny {
            reason: DenyReason::OutsideScope,
            ..
        }
    ));
    // Workspace and session runtime are read-write.
    assert!(matches!(
        policy.decide(&fixture.workspace.join("src/main.rs")),
        PathDecision::AllowReadWrite { .. }
    ));
    assert!(matches!(
        policy.decide(&fixture.runtime.join("tmp/scratch")),
        PathDecision::AllowReadWrite { .. }
    ));
    // A new file inside the workspace is writable even though it does not exist yet.
    assert!(matches!(
        policy.decide(&fixture.workspace.join("new-file.txt")),
        PathDecision::AllowReadWrite { .. }
    ));
    // Toolchains are readable and not writable.
    assert!(matches!(
        policy.decide(Path::new("/usr/bin/env")),
        PathDecision::AllowRead { .. }
    ));
    assert!(matches!(
        policy.decide(Path::new("/opt/homebrew/bin/brew")),
        PathDecision::AllowRead { .. }
    ));
    // A hook inside the workspace is never readable: a write there would become code execution.
    assert!(matches!(
        policy.decide(&fixture.workspace.join(".git/hooks/post-checkout")),
        PathDecision::Deny {
            reason: DenyReason::HardDeny(_),
            ..
        }
    ));
    // `config` stays readable and is never writable.
    assert!(matches!(
        policy.decide(&fixture.workspace.join(".git/config")),
        PathDecision::AllowRead { .. }
    ));
    assert!(matches!(
        policy.decide(&fixture.workspace.join(".braid/config.toml")),
        PathDecision::AllowRead { .. }
    ));
}

#[test]
fn global_developer_toolchains_stay_readable_but_not_writable() {
    let fixture = Fixture::new();
    let policy = fixture.policy();
    for path in [
        "/Library/Developer/CommandLineTools/usr/bin/clang",
        "/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk/usr/lib/libSystem.tbd",
        "/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/clang",
        "/Applications/Xcode.app/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk/usr/lib/libSystem.tbd",
        "/private/var/db/xcode_select_link",
    ] {
        assert!(
            matches!(
                policy.decide(Path::new(path)),
                PathDecision::AllowRead { .. }
            ),
            "global developer path {path} must be readable"
        );
    }
    let profile = policy.sbpl_profile();
    for root in [
        "/Library/Developer",
        "/Library/Developer/CommandLineTools",
        "/Applications",
        "/Applications/Xcode.app",
    ] {
        let expected = format!("(allow file-read* (subpath \"{root}\")");
        assert!(
            profile.contains(&expected),
            "profile missing read-only root {root}: {profile}"
        );
        assert!(
            !profile
                .lines()
                .filter(|line| line.starts_with("(allow file-read* file-write*"))
                .any(|line| line.contains(&format!("(subpath \"{root}\")"))),
            "global developer root {root} must not become writable"
        );
    }
}

#[test]
fn global_command_runtimes_are_readable_but_not_writable() {
    let fixture = Fixture::new();
    let policy = fixture.policy();
    for path in [
        fixture.home.join("go/bin/tool"),
        fixture.home.join("go/pkg/mod/cache/download/example.zip"),
        fixture
            .home
            .join(".sdkman/candidates/java/current/bin/java"),
        fixture
            .home
            .join(".sdkman/candidates/maven/current/bin/mvn"),
        fixture
            .home
            .join(".local/state/fnm_multishells/123_456/bin/node"),
        fixture
            .home
            .join(".m2/repository/org/example/app/1.0/app.jar"),
        fixture.home.join(".gradle/caches/modules-2/example.jar"),
        fixture.home.join(".npm/_cacache/index-v5/example"),
        fixture.home.join(".orbstack/bin/docker"),
        fixture
            .home
            .join(".antigravity/antigravity/bin/antigravity"),
        fixture
            .home
            .join("Library/Application Support/JetBrains/Toolbox/scripts/idea"),
        PathBuf::from("/Library/Java/JavaVirtualMachines/temurin-21.jdk/Contents/Home/bin/java"),
    ] {
        assert!(
            matches!(policy.decide(&path), PathDecision::AllowRead { .. }),
            "global command runtime {} must be readable",
            path.display()
        );
    }
    let profile = policy.sbpl_profile();
    for root in [
        fixture.home.join(".sdkman"),
        fixture.home.join(".local/state/fnm_multishells"),
        fixture.home.join("go"),
        fixture.home.join(".m2"),
        fixture.home.join(".orbstack"),
        PathBuf::from("/Library/Java"),
    ] {
        let expected = format!("(allow file-read* (subpath \"{}\")", root.display());
        assert!(
            profile.contains(&expected),
            "profile missing read-only root {}: {profile}",
            root.display()
        );
        assert!(
            !profile
                .lines()
                .filter(|line| line.starts_with("(allow file-read* file-write*"))
                .any(|line| line.contains(&format!("(subpath \"{}\")", root.display()))),
            "global command root {} must not become writable",
            root.display()
        );
    }
}

#[test]
fn global_shared_skills_stay_readable_without_opening_another_providers_credentials() {
    let fixture = Fixture::new();
    let shared_skill = fixture.home.join(".agents/skills/bro/SKILL.md");
    let claude_skill = fixture.home.join(".claude/skills/shared/SKILL.md");
    write(&shared_skill, "---\nname: bro\n---\n");
    write(&claude_skill, "---\nname: shared\n---\n");

    let codex = fixture.policy();
    assert!(
        matches!(codex.decide(&shared_skill), PathDecision::AllowRead { .. }),
        "Codex global skill under ~/.agents/skills must be readable"
    );
    assert!(
        matches!(
            codex.decide(&fixture.home.join(".claude/.credentials.json")),
            PathDecision::Deny {
                reason: DenyReason::HardDeny(_),
                ..
            }
        ),
        "Codex must still hard-deny Claude credentials"
    );

    let mut input = fixture.input("opencode");
    input.session_runtime = fixture.runtime.clone();
    let opencode = fixture.compile(input);
    for path in [&shared_skill, &claude_skill] {
        assert!(
            matches!(opencode.decide(path), PathDecision::AllowRead { .. }),
            "OpenCode global skill {} must be readable",
            path.display()
        );
    }
    for path in [
        fixture.home.join(".claude"),
        fixture.home.join(".claude/.credentials.json"),
    ] {
        assert!(
            matches!(
                opencode.decide(&path),
                PathDecision::Deny {
                    reason: DenyReason::HardDeny(_),
                    ..
                }
            ),
            "{} must stay a hard deny",
            path.display()
        );
    }

    let profile = opencode.sbpl_profile();
    let skills = fixture.home.join(".claude/skills");
    let skills_subpath = format!("(subpath \"{}\")", skills.display());
    assert!(
        profile
            .lines()
            .any(|line| line.starts_with("(allow file-read*") && line.contains(&skills_subpath)),
        "the shared skills directory must be allowed read-only: {profile}"
    );
    let credentials = fixture.home.join(".claude/.credentials.json");
    let credentials_literal = format!("(literal \"{}\")", credentials.display());
    assert!(
        profile
            .lines()
            .filter(|line| line.starts_with("(deny "))
            .any(|line| line.contains(&credentials_literal)),
        "the credential file must stay denied: {profile}"
    );
    let claude_root = format!("(subpath \"{}\")", fixture.home.join(".claude").display());
    assert!(
        !profile
            .lines()
            .any(|line| line.starts_with("(deny ") && line.contains(&claude_root)),
        "no deny may cover the shared skills exception: {profile}"
    );
    let opencode_args = opencode.bwrap_args();
    let skills_text = skills.to_string_lossy().into_owned();
    assert!(
        opencode_args.windows(3).any(|window| {
            window[0] == "--ro-bind" && window[1] == skills_text && window[2] == skills_text
        }),
        "Linux sandbox must bind the shared skills directory read-only"
    );
}

#[test]
fn shared_agents_skills_are_grantable_for_other_providers() {
    let fixture = Fixture::new();
    let shared_skill = fixture.home.join(".agents/skills/bro/SKILL.md");
    write(&shared_skill, "---\nname: bro\n---\n");

    let mut input = fixture.input("claude");
    input.grants.push(PathGrantSpec {
        path: fixture.home.join(".agents/skills"),
        mode: AccessMode::ReadWrite,
        is_directory: true,
    });
    let claude = fixture.compile(input);
    assert!(
        matches!(
            claude.decide(&shared_skill),
            PathDecision::AllowReadWrite { .. }
        ),
        "shared ~/.agents/skills must be grantable for a Claude session"
    );
    assert!(
        matches!(
            claude.decide(&fixture.home.join(".codex/auth.json")),
            PathDecision::Deny {
                reason: DenyReason::HardDeny(_),
                ..
            }
        ),
        "granting shared skills must not open another provider's credentials"
    );
    let profile = claude.sbpl_profile();
    let shared_root = format!(
        "(subpath \"{}\")",
        fixture.home.join(".agents/skills").display()
    );
    assert!(
        !profile
            .lines()
            .any(|line| line.starts_with("(deny ") && line.contains(&shared_root)),
        "no deny may cover the shared skills directory: {profile}"
    );
}

#[test]
fn decide_isolates_provider_profiles() {
    let fixture = Fixture::new();
    let codex = fixture.policy();

    assert!(matches!(
        codex.decide(&fixture.home.join(".codex/auth.json")),
        PathDecision::AllowReadWrite { .. }
    ));
    for path in [
        fixture.home.join(".claude/.credentials.json"),
        fixture.home.join(".gemini/settings.json"),
        fixture.home.join(".config/opencode/config.json"),
    ] {
        match codex.decide(&path) {
            PathDecision::Deny {
                reason: DenyReason::HardDeny(reason),
                ..
            } => assert!(reason.contains("provider"), "unexpected reason {reason}"),
            other => panic!(
                "{} must be a cross-provider hard deny, got {other:?}",
                path.display()
            ),
        }
    }

    let mut input = fixture.input("claude");
    input.session_runtime = fixture.runtime.clone();
    let claude = fixture.compile(input);
    assert!(matches!(
        claude.decide(&fixture.home.join(".claude/.credentials.json")),
        PathDecision::AllowReadWrite { .. }
    ));
    assert!(matches!(
        claude.decide(&fixture.home.join(".codex/auth.json")),
        PathDecision::Deny {
            reason: DenyReason::HardDeny(_),
            ..
        }
    ));
}

#[test]
fn decide_ssh_tiers() {
    let fixture = Fixture::new();
    let disabled = fixture.policy();
    assert_eq!(disabled.ssh_agent_socket(), None);
    assert_eq!(
        disabled.ssh_control_path_dir(),
        Some(fixture.runtime.join("ssh"))
    );
    assert!(matches!(
        disabled.decide(&fixture.home.join(".ssh/known_hosts")),
        PathDecision::AllowRead { .. }
    ));
    assert!(matches!(
        disabled.decide(&fixture.home.join(".ssh/id_ed25519.pub")),
        PathDecision::AllowRead { .. }
    ));
    assert!(matches!(
        disabled.decide(&fixture.home.join(".ssh/config")),
        PathDecision::Deny {
            reason: DenyReason::HardDeny(_),
            ..
        }
    ));
    assert!(matches!(
        disabled.decide(&fixture.home.join(".ssh")),
        PathDecision::Deny {
            reason: DenyReason::HardDeny(_),
            ..
        }
    ));

    let mut input = fixture.input("codex");
    input.capabilities.signing = true;
    let enabled = fixture.compile(input);
    assert!(matches!(
        enabled.decide(&fixture.home.join(".ssh/config")),
        PathDecision::AllowRead { .. }
    ));
    assert!(matches!(
        enabled.decide(&fixture.home.join(".ssh/config.d/work")),
        PathDecision::AllowRead { .. }
    ));
    assert!(matches!(
        enabled.decide(&fixture.home.join(".ssh/id_ed25519")),
        PathDecision::AllowRead { .. }
    ));
    assert!(
        matches!(
            enabled.decide(&fixture.home.join(".ssh/control-socket")),
            PathDecision::Deny { .. }
        ),
        "an absent ControlMaster socket path must stay closed with SSH enabled"
    );
}

#[test]
fn decide_unrestricted_allows_every_absolute_path_and_wraps_nothing() {
    let fixture = Fixture::new();
    let mut input = fixture.input("codex");
    input.unrestricted = true;
    let policy = fixture.compile(input);
    assert!(policy.is_unrestricted());
    assert!(
        matches!(
            policy.decide(&fixture.home.join(".ssh/id_ed25519")),
            PathDecision::AllowReadWrite { .. }
        ),
        "the escape hatch is explicit and total for absolute paths"
    );
    assert_eq!(
        policy.decide(Path::new("relative.txt")),
        PathDecision::Deny {
            canonical: None,
            reason: DenyReason::OutsideScope,
        }
    );
    assert_eq!(policy.command_wrapper(), None);
}

#[cfg(unix)]
#[test]
fn dangling_symlinks_fail_closed() {
    let fixture = Fixture::new();
    let policy = fixture.policy();
    let link = fixture.workspace.join("dangling");
    std::os::unix::fs::symlink(fixture.home.join("does/not/exist"), &link).expect("symlink");
    assert_eq!(
        policy.decide(&link),
        PathDecision::Deny {
            canonical: None,
            reason: DenyReason::Missing,
        }
    );
}

#[test]
fn profile_allows_runtime_baseline_and_closes_high_risk_interfaces() {
    let fixture = Fixture::new();
    let mut input = fixture.input("claude");
    input.session_runtime = fixture.runtime.clone();
    let policy = fixture.compile(input);
    let profile = policy.sbpl_profile();

    for expected in [
        "(allow network*)",
        "(allow mach-lookup (global-name \"com.apple.mDNSResponder\"))",
        "(allow mach-lookup (global-name \"com.apple.trustd.agent\"))",
        "(allow mach-lookup (global-name \"com.apple.SecurityServer\"))",
        "(allow mach-lookup (global-name \"com.apple.securityd.xpc\"))",
        "(allow mach-lookup (global-name \"com.apple.system.notification_center\"))",
        "(allow mach-lookup (global-name \"com.apple.logd\"))",
        "(allow sysctl-write (sysctl-name \"kern.tcsm_enable\"))",
        "(allow process-info* (target same-sandbox))",
        "(allow ipc-posix-sem)",
        "(allow user-preference-read)",
        "(allow system-info)",
        "(allow file-read* file-write* (subpath \"/dev\"))",
        "(allow file-read-metadata (subpath \"/private/var/folders\"))",
        "(allow file-read* file-write* (regex #\"^/(private/)?tmp/claude-[0-9]+(/|$)\"))",
        "(subpath \"/Library/Preferences\")",
        "(subpath \"/Library/Keychains\")",
        "(literal \"/etc/hosts\")",
        "(literal \"/etc/resolv.conf\")",
        "(subpath \"/etc\")",
    ] {
        assert!(
            profile.contains(expected),
            "profile missing {expected}\n{profile}"
        );
    }
    for path in ["/etc/hosts", "/etc/resolv.conf"] {
        if let Ok(canonical) = fs::canonicalize(path) {
            let needle = format!("(literal \"{}\")", canonical.display());
            assert!(
                profile.contains(&needle),
                "canonical form {needle} for {path} must be allowed"
            );
        }
    }
    if let Ok(canonical) = fs::canonicalize("/etc") {
        let needle = format!("(subpath \"{}\")", canonical.display());
        assert!(
            profile.contains(&needle),
            "canonical form {needle} for /etc must be allowed"
        );
    }

    assert!(
        !profile.contains("(allow appleevent-send"),
        "Apple Events must stay closed"
    );
    assert!(
        !profile.contains("(allow lsopen"),
        "lsopen must stay closed"
    );
    let home_keychain = fixture.home.join("Library/Keychains");
    assert!(
        !profile
            .lines()
            .filter(|line| line.starts_with("(allow "))
            .any(|line| line.contains(&home_keychain.display().to_string())),
        "the user keychain must never be allowed"
    );
    assert!(
        profile
            .lines()
            .filter(|line| line.starts_with("(deny file-read* file-write*"))
            .any(|line| line.contains(&home_keychain.display().to_string())),
        "the user keychain must stay in the hard-deny set"
    );
    let last = profile.lines().last().expect("last rule");
    assert!(last.starts_with("(deny "), "denials must stay last: {last}");
    assert!(!profile.contains(&format!(
        "(allow file-read* (subpath \"{}\"))",
        fixture.home.display()
    )));
}

#[cfg(unix)]
#[test]
fn symlinked_provider_profile_allows_both_forms_and_other_providers_stay_denied() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let home = root.join("home");
    let workspace = home.join("workspace");
    let runtime = home.join("runtime");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::create_dir_all(runtime.join("tmp")).expect("runtime");
    write(&workspace.join("own.txt"), "own");

    // Keep the real provider directory outside the fixture tree so its ancestors are introduced
    // only by the provider profile's canonical form.
    let provider_root = tempfile::tempdir().expect("provider temp dir");
    let real_claude = provider_root.path().join("real-claude");
    write(&real_claude.join(".credentials.json"), "claude login");
    let canonical_claude = fs::canonicalize(&real_claude).expect("canonical real claude");
    let provider_parent = canonical_claude
        .parent()
        .expect("provider parent")
        .to_path_buf();
    std::os::unix::fs::symlink(&real_claude, home.join(".claude")).expect("claude symlink");

    let input = |provider: &str| IsolationPolicyInput {
        thread_id: "thread-a".to_string(),
        workspace_root: workspace.clone(),
        session_runtime: runtime.clone(),
        provider: provider.to_string(),
        extra_readonly_roots: Vec::new(),
        extra_hard_deny: Vec::new(),
        grants: Vec::new(),
        capabilities: SandboxCapabilities::default(),
        unrestricted: false,
        ssh_agent_socket: None,
    };

    let claude = SessionIsolationPolicy::compile_with_home(input("claude"), &home);
    let lexical = home.join(".claude");
    let profile = claude.sbpl_profile();
    for path in [&lexical, &canonical_claude] {
        let subpath = format!("(subpath \"{}\")", path.display());
        assert!(
            profile.contains(&subpath),
            "missing {subpath} in claude profile"
        );
        let read_write = profile
            .lines()
            .find(|line| {
                line.starts_with("(allow file-read* file-write*") && line.contains(&subpath)
            })
            .expect("read-write rule for provider path");
        assert!(
            read_write.contains(&subpath),
            "provider path must be read-write: {read_write}"
        );
    }
    assert!(
        profile.contains(&format!(
            "(allow file-read-metadata (literal \"{}\"))",
            provider_parent.display()
        )),
        "real provider parent must get metadata traversal: {profile}"
    );
    assert!(matches!(
        claude.decide(&lexical.join(".credentials.json")),
        PathDecision::AllowReadWrite { .. }
    ));
    assert!(matches!(
        claude.decide(&canonical_claude.join(".credentials.json")),
        PathDecision::AllowReadWrite { .. }
    ));

    let codex = SessionIsolationPolicy::compile_with_home(input("codex"), &home);
    let codex_profile = codex.sbpl_profile();
    for path in [&lexical, &canonical_claude] {
        let denied = codex_profile
            .lines()
            .filter(|line| line.starts_with("(deny file-read* file-write*"))
            .any(|line| {
                line.contains(&format!("(subpath \"{}\")", path.display()))
                    || line.contains(&format!("(literal \"{}\")", path.display()))
            });
        assert!(
            denied,
            "codex profile must hard-deny {} in both spellings",
            path.display()
        );
    }
    for path in [
        lexical.join(".credentials.json"),
        canonical_claude.join(".credentials.json"),
    ] {
        match codex.decide(&path) {
            PathDecision::Deny {
                reason: DenyReason::HardDeny(_),
                ..
            } => {}
            other => panic!(
                "{} must be a cross-provider hard deny, got {other:?}",
                path.display()
            ),
        }
    }
    // The codex profile grants its own provider directory, not Claude's.
    assert!(
        !codex_profile.lines().any(|line| {
            line.starts_with("(allow ") && line.contains(&canonical_claude.display().to_string())
        }),
        "codex must not allow the real Claude directory"
    );
}

#[test]
fn sandbox_bodies_are_ordered_and_end_with_denials() {
    let fixture = Fixture::new();
    let policy = fixture.policy();
    let profile = policy.sbpl_profile();
    assert!(
        profile.starts_with("(version 1)\n(deny default (with message \"braid-sandbox-deny\"))\n")
    );
    let last = profile.lines().last().expect("last rule");
    assert!(
        last.starts_with("(deny "),
        "denials must be emitted last: {last}"
    );
    assert!(profile.contains("(allow file-read-metadata (literal"));
    let database_rule = profile
        .lines()
        .find(|line| line.contains("braid.db"))
        .expect("database deny rule");
    assert!(
        database_rule.starts_with("(deny file-read* file-write*"),
        "database rule must deny reads and writes: {database_rule}"
    );
    assert!(
        database_rule.contains("(literal "),
        "database is a literal: {database_rule}"
    );
    // No rule may grant `file-read-data` on the home directory itself.
    assert!(!profile.contains(&format!(
        "(allow file-read* (subpath \"{}\"))",
        fixture.home.display()
    )));

    let args = policy.bwrap_args();
    assert!(args.contains(&"--die-with-parent".to_string()));
    assert!(args.contains(&"--tmpfs".to_string()));
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "--tmpfs" && pair[1] == "/tmp")
    );
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "--tmpfs" && pair[1].as_str() == fixture.home.to_string_lossy()),
        "the home directory must become an empty tmpfs"
    );

    let wrapper = policy.command_wrapper();
    match probe_sandbox().status {
        braid_sandbox::SandboxCapabilityStatus::Active(_) => {
            assert!(
                wrapper.is_some(),
                "an active backend must produce a wrapper"
            );
        }
        _ => assert!(
            wrapper.is_none(),
            "a degraded host must not pretend to isolate"
        ),
    }
}

#[test]
fn scope_prompt_is_compact_and_bounded() {
    let fixture = Fixture::new();
    let mut input = fixture.input("codex");
    for index in 0..40 {
        input.grants.push(PathGrantSpec {
            path: fixture.root.join(format!("grant-{index}-with-a-long-name")),
            mode: if index % 2 == 0 {
                AccessMode::ReadOnly
            } else {
                AccessMode::ReadWrite
            },
            is_directory: true,
        });
    }
    let policy = fixture.compile(input);
    let prompt = policy.workspace_access_scope_prompt();
    assert!(prompt.starts_with("<workspace_access_scope>\n"));
    assert!(prompt.ends_with("</workspace_access_scope>"));
    assert!(prompt.contains("signing: disabled"));
    assert!(prompt.contains("hard_deny: "));
    assert!(prompt.len() <= 1200, "prompt is {} chars", prompt.len());
}

#[test]
fn grants_cannot_enclose_protected_host_state() {
    let fixture = Fixture::new();
    let policy = fixture.policy();
    for path in [
        fixture.home.join(".braid"),
        fixture.home.clone(),
        fixture.home.join("Library"),
        fixture.home.join(".ssh"),
        fixture.home.join(".braid/blobs"),
        fixture.home.join(".braid/worktrees"),
    ] {
        assert!(
            policy.grant_deny_reason(&path).is_some(),
            "a grant on {} must be refused",
            path.display()
        );
    }
    assert!(
        policy.grant_deny_reason(&fixture.external).is_none(),
        "an ordinary external directory stays grantable"
    );
    assert!(
        policy
            .grant_deny_reason(&fixture.home.join("Documents/private.txt"))
            .is_none(),
        "a personal file is grantable"
    );
}

// -------------------------------------------------------------------------------------------------
// Capability-specific boundary (signing, dev_tools, desktop, automation, cloud, global_install)
// -------------------------------------------------------------------------------------------------

#[test]
fn default_profile_closes_desktop_automation_and_simulator_services() {
    let fixture = Fixture::new();
    let policy = fixture.policy();
    let profile = policy.sbpl_profile();
    for forbidden in [
        "(allow lsopen)",
        "(allow appleevent-send)",
        "com.apple.pasteboard.1",
        "com.apple.CoreSimulator.CoreSimulatorService",
        "com.apple.hiservices-xpcservice",
        "com.apple.windowserver.active",
        "com.apple.WindowServer",
        "com.apple.dock.server",
        "com.apple.launchservices.secure",
        "com.apple.lsd.mapdb",
        "com.apple.lsd.open",
        "com.apple.lsd.openurl",
        "com.apple.lsd.xpc",
        "com.apple.coreservices.quarantine-resolver",
    ] {
        assert!(
            !profile.contains(forbidden),
            "default profile must not contain {forbidden}\n{profile}"
        );
    }
}

#[test]
fn desktop_and_automation_capabilities_gate_gui_and_apple_events_separately() {
    let fixture = Fixture::new();

    let mut input = fixture.input("codex");
    input.capabilities.desktop = true;
    let desktop = fixture.compile(input);
    let desktop_profile = desktop.sbpl_profile();
    for expected in [
        "(allow lsopen)",
        "(allow mach-lookup (global-name \"com.apple.pasteboard.1\"))",
        "(allow mach-lookup (global-name \"com.apple.windowserver.active\"))",
        "(allow mach-lookup (global-name \"com.apple.WindowServer\"))",
        "(allow mach-lookup (global-name \"com.apple.dock.server\"))",
        "(allow mach-lookup (global-name \"com.apple.launchservices.secure\"))",
        "(allow mach-lookup (global-name \"com.apple.lsd.mapdb\"))",
        "(allow mach-lookup (global-name \"com.apple.lsd.open\"))",
        "(allow mach-lookup (global-name \"com.apple.lsd.openurl\"))",
        "(allow mach-lookup (global-name \"com.apple.lsd.xpc\"))",
        "(allow mach-lookup (global-name \"com.apple.coreservices.quarantine-resolver\"))",
    ] {
        assert!(
            desktop_profile.contains(expected),
            "desktop profile missing {expected}\n{desktop_profile}"
        );
    }
    let secure_prefs = fixture
        .home
        .join("Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist");
    let secure_literal = format!("(literal \"{}\")", secure_prefs.display());
    assert!(
        desktop_profile.lines().any(|line| {
            line.starts_with("(allow file-read* ") && line.contains(&secure_literal)
        }),
        "desktop profile must allow reading the LaunchServices secure preferences\n{desktop_profile}"
    );
    assert!(
        matches!(
            desktop.decide(&secure_prefs),
            PathDecision::AllowRead { .. }
        ),
        "desktop must read LaunchServices secure preferences"
    );
    for forbidden in [
        "(allow appleevent-send)",
        "com.apple.hiservices-xpcservice",
        "com.apple.CoreSimulator.CoreSimulatorService",
        "(allow file-issue-extension)",
    ] {
        assert!(
            !desktop_profile.contains(forbidden),
            "desktop profile must not contain {forbidden}"
        );
    }
    assert!(
        matches!(
            desktop.decide(Path::new("/var/folders/xx/yy/T/desktop-scratch")),
            PathDecision::AllowReadWrite { .. }
        ),
        "desktop must open /var/folders read-write"
    );

    let mut input = fixture.input("codex");
    input.capabilities.automation = true;
    let automation = fixture.compile(input);
    let automation_profile = automation.sbpl_profile();
    for expected in [
        "(allow appleevent-send)",
        "(allow mach-lookup (global-name \"com.apple.hiservices-xpcservice\"))",
    ] {
        assert!(
            automation_profile.contains(expected),
            "automation profile missing {expected}\n{automation_profile}"
        );
    }
    for forbidden in [
        "(allow lsopen)",
        "com.apple.pasteboard.1",
        "com.apple.windowserver.active",
        "com.apple.WindowServer",
        "com.apple.dock.server",
        "com.apple.launchservices.secure",
        "com.apple.lsd.mapdb",
        "com.apple.lsd.open",
        "com.apple.lsd.openurl",
        "com.apple.lsd.xpc",
        "com.apple.coreservices.quarantine-resolver",
        "com.apple.CoreSimulator.CoreSimulatorService",
        "(allow file-issue-extension)",
    ] {
        assert!(
            !automation_profile.contains(forbidden),
            "automation profile must not contain {forbidden}"
        );
    }
}

#[test]
fn dev_tools_capability_opens_xcode_and_simulator_state_read_write() {
    let fixture = Fixture::new();
    let relative_paths = [
        "Library/Developer/Xcode/DerivedData/Build/app.o",
        "Library/Developer/Xcode/UserData/IDEFindNavigatorScopes.plist",
        "Library/Developer/Xcode/Archives/2026-01-01/app.xcarchive/Info.plist",
        "Library/Developer/CoreSimulator/Devices/UDID/data/note.txt",
        "Library/Caches/com.apple.dt.Xcode/cache.db",
        "Library/Caches/org.swift.swiftpm/manifest.db",
        "Library/org.swift.swiftpm/configuration.db",
        ".swiftpm/xcode/package.xcworkspace/contents.xcworkspacedata",
    ];
    for relative in relative_paths {
        write(&fixture.home.join(relative), "state");
    }
    let cargo_cache = fixture.home.join(".cargo/registry/cache.bin");
    write(&cargo_cache, "cache");

    let disabled = fixture.policy();
    for relative in relative_paths {
        let path = fixture.home.join(relative);
        let decision = disabled.decide(&path);
        assert!(
            !matches!(decision, PathDecision::AllowReadWrite { .. }),
            "{relative} must not be writable without dev_tools, got {decision:?}"
        );
    }
    assert!(
        matches!(
            disabled.decide(&cargo_cache),
            PathDecision::AllowRead { .. }
        ),
        "dev caches stay readable without dev_tools"
    );
    assert!(
        !disabled
            .sbpl_profile()
            .contains("com.apple.CoreSimulator.CoreSimulatorService"),
        "CoreSimulator service must stay closed without dev_tools"
    );

    let mut input = fixture.input("codex");
    input.capabilities.dev_tools = true;
    let enabled = fixture.compile(input);
    for relative in relative_paths {
        let path = fixture.home.join(relative);
        assert!(
            matches!(enabled.decide(&path), PathDecision::AllowReadWrite { .. }),
            "{relative} must be read-write with dev_tools, got {:?}",
            enabled.decide(&path)
        );
    }
    assert!(
        matches!(
            enabled.decide(&cargo_cache),
            PathDecision::AllowReadWrite { .. }
        ),
        "legacy dev caches stay read-write with dev_tools"
    );
    assert!(
        enabled.sbpl_profile().contains(
            "(allow mach-lookup (global-name \"com.apple.CoreSimulator.CoreSimulatorService\"))"
        ),
        "dev_tools must allow the CoreSimulator service"
    );
}

#[test]
fn git_capability_opens_hooks_read_only_and_executable() {
    let fixture = Fixture::new();
    let hooks_dir = fixture.workspace.join(".git/hooks");
    let hook = hooks_dir.join("pre-commit");
    let canonical_hooks = fs::canonicalize(&hooks_dir).expect("canonical hooks");
    let hooks_subpath = format!("(subpath \"{}\")", canonical_hooks.display());

    let disabled = fixture.policy();
    assert!(
        matches!(
            disabled.decide(&hook),
            PathDecision::Deny {
                reason: DenyReason::HardDeny(_),
                ..
            }
        ),
        "hooks must stay a hard deny without the git capability"
    );
    let disabled_profile = disabled.sbpl_profile();
    assert!(
        disabled_profile.lines().any(|line| {
            line.starts_with("(deny file-read* file-write*") && line.contains(&hooks_subpath)
        }),
        "default profile must hard-deny the hooks directory: {disabled_profile}"
    );

    let mut input = fixture.input("codex");
    input.capabilities.git = true;
    let enabled = fixture.compile(input);
    assert!(
        matches!(enabled.decide(&hook), PathDecision::AllowRead { .. }),
        "hook must be readable but not writable with the git capability, got {:?}",
        enabled.decide(&hook)
    );
    let profile = enabled.sbpl_profile();
    assert!(
        profile.lines().any(|line| {
            line.starts_with("(allow file-read* ") && line.contains(&hooks_subpath)
        }),
        "git capability must allow reading hooks: {profile}"
    );
    assert!(
        profile
            .lines()
            .any(|line| line.starts_with("(deny file-write*") && line.contains(&hooks_subpath)),
        "git capability must deny writing hooks: {profile}"
    );
    assert!(
        !profile
            .lines()
            .filter(|line| line.starts_with("(deny file-read* file-write*"))
            .any(|line| line.contains(&hooks_subpath)),
        "git capability must drop hooks from the hard-deny set: {profile}"
    );

    let args = enabled.bwrap_args();
    let hooks_text = canonical_hooks.to_string_lossy().into_owned();
    assert!(
        args.windows(3).any(|window| {
            window[0] == "--ro-bind" && window[1] == hooks_text && window[2] == hooks_text
        }),
        "bubblewrap must rebind hooks read-only last"
    );

    if let Some(git) = &fixture.git {
        let gitdir = fs::read_to_string(git.worktree.join(".git")).expect("worktree .git file");
        let gitdir = PathBuf::from(
            gitdir
                .trim()
                .strip_prefix("gitdir:")
                .expect("gitdir indirection")
                .trim(),
        );
        let mut input = fixture.input("codex");
        input.workspace_root = git.worktree.clone();
        input.capabilities.git = true;
        let worktree = fixture.compile(input);
        for path in [
            git.common.join("hooks/post-checkout"),
            gitdir.join("hooks/post-checkout"),
        ] {
            assert!(
                matches!(worktree.decide(&path), PathDecision::AllowRead { .. }),
                "{} must be readable but not writable with the git capability, got {:?}",
                path.display(),
                worktree.decide(&path)
            );
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn git_capability_runs_a_real_commit_hook_while_writes_stay_denied() {
    if !sandbox_available() {
        return;
    }
    let fixture = Fixture::new();
    let Some(git) = &fixture.git else {
        eprintln!("[sandbox-case] git capability hook case skipped: git unavailable");
        return;
    };
    let hook = git.common.join("hooks/pre-commit");
    let hook_contents = "#!/bin/sh\necho hook-ran > hook-marker.txt\n";
    write(&hook, hook_contents);
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod hook");
    }
    let mut input = fixture.input("codex");
    input.workspace_root = git.worktree.clone();
    input.extra_readonly_roots.push(git.prefix.clone());
    input.capabilities.git = true;
    let policy = fixture.compile(input);

    case("git capability: commit triggers the pre-commit hook");
    let commit_script = format!(
        "/bin/echo two > b.txt && '{}' add b.txt && \
         '{}' -c user.email=test@example.com -c user.name=Tester commit -qm two",
        git.binary.display(),
        git.binary.display()
    );
    let output = run(&fixture, &policy, &git.worktree, &commit_script);
    assert_allowed(&output, "commit with executable hook");
    assert_eq!(
        fs::read_to_string(git.worktree.join("hook-marker.txt"))
            .expect("hook marker")
            .trim(),
        "hook-ran"
    );

    case("git capability: reading the hook is allowed");
    let output = run(
        &fixture,
        &policy,
        &git.worktree,
        &format!("/bin/cat '{}'", hook.display()),
    );
    assert_allowed(&output, "hook read with git capability");

    case("git capability: writing the hook is denied");
    let output = run(
        &fixture,
        &policy,
        &git.worktree,
        &format!("echo evil >> '{}'", hook.display()),
    );
    assert_denied(&output, "hook write with git capability");
    assert_eq!(
        fs::read_to_string(&hook).expect("hook contents"),
        hook_contents
    );
}

#[test]
fn signing_capability_opens_gnupg_and_ssh_keys() {
    let fixture = Fixture::new();
    let gnupg = fixture.home.join(".gnupg");
    let pubring = gnupg.join("pubring.kbx");
    let private_keys = gnupg.join("private-keys-v1.d");
    let private_key = private_keys.join("key.key");
    let secring = gnupg.join("secring.gpg");
    let secring_lock = gnupg.join("secring.gpg.lock");
    write(&pubring, "pubring");
    write(&private_key, "private");
    write(&secring, "legacy secret");
    write(&secring_lock, "lock");
    let ssh_key = fixture.home.join(".ssh/id_ed25519");

    let disabled = fixture.policy();
    for path in [
        &gnupg,
        &pubring,
        &private_keys,
        &private_key,
        &secring,
        &secring_lock,
        &ssh_key,
    ] {
        assert!(
            matches!(
                disabled.decide(path),
                PathDecision::Deny {
                    reason: DenyReason::HardDeny(_),
                    ..
                }
            ),
            "{} must be a hard deny without signing, got {:?}",
            path.display(),
            disabled.decide(path)
        );
    }
    assert_eq!(disabled.ssh_agent_socket(), None);

    let mut input = fixture.input("codex");
    input.capabilities.signing = true;
    let enabled = fixture.compile(input);
    assert!(
        matches!(enabled.decide(&gnupg), PathDecision::AllowReadWrite { .. }),
        "~/.gnupg must be read-write with signing, got {:?}",
        enabled.decide(&gnupg)
    );
    assert!(
        matches!(
            enabled.decide(&pubring),
            PathDecision::AllowReadWrite { .. }
        ),
        "~/.gnupg public state must be read-write with signing, got {:?}",
        enabled.decide(&pubring)
    );
    for path in [&private_keys, &private_key, &secring, &secring_lock] {
        assert!(
            matches!(enabled.decide(path), PathDecision::AllowReadWrite { .. }),
            "{} must be readable with signing, got {:?}",
            path.display(),
            enabled.decide(path)
        );
    }
    assert!(
        matches!(enabled.decide(&ssh_key), PathDecision::AllowRead { .. }),
        "SSH private keys must be readable with signing, got {:?}",
        enabled.decide(&ssh_key)
    );

    let profile = enabled.sbpl_profile();
    let canonical_gnupg = fs::canonicalize(&gnupg).expect("canonical gnupg");
    let gnupg_subpath = format!("(subpath \"{}\")", canonical_gnupg.display());
    assert!(
        profile.lines().any(|line| {
            line.starts_with("(allow file-read* file-write*") && line.contains(&gnupg_subpath)
        }),
        "signing must allow ~/.gnupg read-write: {profile}"
    );
    for path in [&private_keys, &secring, &secring_lock, &ssh_key] {
        let canonical = fs::canonicalize(path).expect("canonical secret");
        let needle = canonical.to_string_lossy().into_owned();
        assert!(
            !profile
                .lines()
                .filter(|line| line.starts_with("(deny "))
                .any(|line| line.contains(&needle)),
            "{} must not stay in the hard-deny rules: {profile}",
            canonical.display()
        );
    }
    let canonical_ssh_key = fs::canonicalize(&ssh_key).expect("canonical ssh key");
    let ssh_key_literal = format!("(literal \"{}\")", canonical_ssh_key.display());
    assert!(
        profile.lines().any(|line| {
            line.starts_with("(allow file-read*") && line.contains(&ssh_key_literal)
        }),
        "signing must allow reading the SSH private key: {profile}"
    );

    let previous = std::env::var_os("SSH_AUTH_SOCK");
    let host_socket = "/tmp/braid-test-host-agent.sock";
    unsafe { std::env::set_var("SSH_AUTH_SOCK", host_socket) };
    let mut enabled_input = fixture.input("codex");
    enabled_input.capabilities.signing = true;
    let builtin_socket = "/tmp/braid-test-builtin-agent.sock";
    enabled_input.ssh_agent_socket = Some(PathBuf::from(builtin_socket));
    let enabled_with_builtin = fixture.compile(enabled_input);
    let disabled_socket = disabled.ssh_agent_socket();
    let enabled_socket = enabled_with_builtin.ssh_agent_socket();
    let passthrough_socket = enabled.ssh_agent_socket();
    match previous {
        Some(value) => unsafe { std::env::set_var("SSH_AUTH_SOCK", value) },
        None => unsafe { std::env::remove_var("SSH_AUTH_SOCK") },
    }
    assert_eq!(disabled_socket, None);
    assert_eq!(
        enabled_socket,
        Some(PathBuf::from(builtin_socket)),
        "the built-in agent socket must win over the host environment"
    );
    assert_eq!(
        passthrough_socket, None,
        "the host SSH_AUTH_SOCK must never be passed through"
    );
}

#[test]
fn cloud_capability_opens_provider_credentials_while_other_secrets_stay_denied() {
    let fixture = Fixture::new();
    let cloud_paths = [
        fixture.home.join(".aws/credentials"),
        fixture
            .home
            .join(".config/gcloud/application_default_credentials.json"),
        fixture.home.join(".azure/accessTokens.json"),
        fixture.home.join(".kube/config"),
        fixture.home.join(".oci/config"),
    ];
    for path in &cloud_paths[1..] {
        write(path, "cloud secret");
    }

    let disabled = fixture.policy();
    for path in &cloud_paths {
        assert!(
            matches!(
                disabled.decide(path),
                PathDecision::Deny {
                    reason: DenyReason::HardDeny(_),
                    ..
                }
            ),
            "{} must be a hard deny without cloud, got {:?}",
            path.display(),
            disabled.decide(path)
        );
    }

    let mut input = fixture.input("codex");
    input.capabilities.cloud = true;
    let enabled = fixture.compile(input);
    for path in &cloud_paths {
        assert!(
            matches!(enabled.decide(path), PathDecision::AllowReadWrite { .. }),
            "{} must be read-write with cloud, got {:?}",
            path.display(),
            enabled.decide(path)
        );
    }
    for path in [
        fixture.home.join(".netrc"),
        fixture.home.join(".npmrc"),
        fixture.home.join("Library/Keychains/login.keychain-db"),
        fixture.home.join(".ssh/id_ed25519"),
        fixture.home.join(".gnupg/pubring.kbx"),
    ] {
        assert!(
            matches!(
                enabled.decide(&path),
                PathDecision::Deny {
                    reason: DenyReason::HardDeny(_),
                    ..
                }
            ),
            "{} must stay a hard deny with cloud, got {:?}",
            path.display(),
            enabled.decide(&path)
        );
    }

    let profile = enabled.sbpl_profile();
    let canonical_aws = fs::canonicalize(fixture.home.join(".aws")).expect("canonical aws");
    let aws_subpath = format!("(subpath \"{}\")", canonical_aws.display());
    assert!(
        profile.lines().any(|line| {
            line.starts_with("(allow file-read* file-write*") && line.contains(&aws_subpath)
        }),
        "cloud must allow ~/.aws read-write: {profile}"
    );
    assert!(
        !profile
            .lines()
            .filter(|line| line.starts_with("(deny "))
            .any(|line| line.contains(&aws_subpath)),
        "cloud must drop ~/.aws from the hard-deny rules: {profile}"
    );
    assert!(
        profile
            .lines()
            .filter(|line| line.starts_with("(deny "))
            .any(|line| line.contains(".netrc")),
        "other credentials must stay hard-denied with cloud: {profile}"
    );
}

#[test]
fn global_install_capability_grants_write_access_to_install_roots() {
    let fixture = Fixture::new();
    let paths = [
        PathBuf::from("/opt/homebrew/bin/brew"),
        PathBuf::from("/opt/local/bin/port"),
        PathBuf::from("/usr/local/bin/tool"),
        fixture.home.join(".local/bin/tool"),
        fixture.home.join(".local/share/pnpm/store"),
        fixture.home.join(".local/share/fnm/aliases/default"),
        fixture.home.join(".cargo/bin/rustc"),
        fixture.home.join("go/bin/tool"),
        fixture.home.join(".npm-global/bin/tool"),
        fixture.home.join(".bun/bin/bun"),
        fixture.home.join(".deno/bin/deno"),
        fixture
            .home
            .join("Library/Caches/Homebrew/downloads/brew.tar.gz"),
    ];

    let disabled = fixture.policy();
    for path in &paths {
        let decision = disabled.decide(path);
        assert!(
            !matches!(decision, PathDecision::AllowReadWrite { .. }),
            "{} must not be writable without global_install, got {decision:?}",
            path.display()
        );
    }
    assert!(
        matches!(
            disabled.decide(Path::new("/opt/homebrew/bin/brew")),
            PathDecision::AllowRead { .. }
        ),
        "global install roots stay read-only without global_install"
    );
    let disabled_profile = disabled.sbpl_profile();
    assert!(
        !disabled_profile
            .lines()
            .filter(|line| line.starts_with("(allow file-read* file-write*"))
            .any(|line| line.contains("(subpath \"/opt/homebrew\")")),
        "without global_install /opt/homebrew must stay read-only"
    );

    let mut input = fixture.input("codex");
    input.capabilities.global_install = true;
    let enabled = fixture.compile(input);
    for path in &paths {
        let decision = enabled.decide(path);
        assert!(
            matches!(decision, PathDecision::AllowReadWrite { .. }),
            "{} must be read-write with global_install, got {decision:?}",
            path.display()
        );
    }
    let profile = enabled.sbpl_profile();
    for root in ["/opt/homebrew", "/opt/local", "/usr/local"] {
        let needle = format!("(subpath \"{root}\")");
        assert!(
            profile
                .lines()
                .any(|line| line.starts_with("(allow file-read* file-write*")
                    && line.contains(&needle)),
            "global_install must allow {root} read-write: {profile}"
        );
    }
}
