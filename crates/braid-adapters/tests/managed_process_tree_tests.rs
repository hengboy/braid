//! Deterministic tests for full process-tree termination and startup orphan PID reconciliation.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use axum::routing::get;
use axum::{Json, Router};
use braid_adapters::opencode::{OpenCodeAdapter, reap_registered_orphans};
use braid_adapters::process::{
    ManagedProcess, ManagedServerRecord, OPENCODE_SERVE_COMMAND_MARKER, kill_tree_now,
    register_managed_server, terminate_tree,
};
use braid_core::ports::ProviderAdapter;
use serde_json::json;

/// Ensures any test helper process is killed even if an assertion panics.
struct PidGuard(Vec<u32>);

impl PidGuard {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn track(&mut self, pid: u32) {
        if pid > 1 && pid != std::process::id() {
            self.0.push(pid);
        }
    }
}

impl Drop for PidGuard {
    fn drop(&mut self) {
        for &pid in &self.0 {
            kill_tree_now(pid);
        }
    }
}

fn pid_is_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` probes liveness without delivering a signal.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM) {
        return false;
    }
    let Ok(output) = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
    else {
        return true;
    };
    if !output.status.success() {
        return false;
    }
    !String::from_utf8_lossy(&output.stdout)
        .trim_start()
        .starts_with('Z')
}

fn read_pgid(pid: u32) -> Option<u32> {
    // SAFETY: `getpgid` queries kernel metadata only.
    let pgid = unsafe { libc::getpgid(pid as libc::pid_t) };
    (pgid > 0).then_some(pgid as u32)
}

fn read_ppid(pid: u32) -> Option<u32> {
    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "ppid="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

fn wait_for_pid_file(path: &Path, timeout: Duration) -> u32 {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "timed out waiting for pid file {} to be written",
        path.display()
    );
}

fn wait_until(timeout: Duration, predicate: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    predicate()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock is after the epoch")
        .as_millis() as u64
}

fn write_executable(path: &Path, contents: &str) {
    std::fs::write(path, contents).expect("write executable script");
    let mut perms = std::fs::metadata(path)
        .expect("stat executable script")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("chmod executable script");
}

fn dead_pid() -> u32 {
    let mut child = Command::new("true")
        .spawn()
        .expect("spawn short-lived true");
    let pid = child.id();
    let _ = child.wait();
    assert!(
        wait_until(Duration::from_secs(2), || !pid_is_running(pid)),
        "reaped short-lived pid {pid} should not be running"
    );
    pid
}

/// Spawns a parent script (as a new session leader) that spawns:
/// 1. A same-pgid child (`sleep 60`), recording its pid to `same_group.pid`.
/// 2. A detached-pgid child via `python3` (`os.setsid()`) which stays parented under the parent
///    (mirroring how `opencode serve` spawns MCP servers with `setpgid`/`setsid`), plus a
///    grandchild under it, recording the detached child pid to `detached.pid`.
fn write_tree_spawner_script(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let same_group_file = dir.join("same_group.pid");
    let detached_file = dir.join("detached.pid");
    let script = dir.join("tree_spawner.sh");
    let body = format!(
        r#"#!/bin/sh
sleep 60 &
echo $! > "{same}"
python3 -c '
import os, sys, time
os.setsid()
with open(sys.argv[1], "w") as f:
    f.write(str(os.getpid()))
time.sleep(60)
' "{detached}" &
sleep 60
"#,
        same = same_group_file.display(),
        detached = detached_file.display(),
    );
    write_executable(&script, &body);
    (script, same_group_file, detached_file)
}

#[tokio::test]
async fn terminate_tree_kills_parent_group_and_detached_pgid_grandchild() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (script, same_group_file, detached_file) = write_tree_spawner_script(dir.path());
    let mut guard = PidGuard::new();

    let (process, _io) = ManagedProcess::spawn(
        script.to_str().expect("utf-8 script path"),
        &[],
        dir.path(),
        &[],
    )
    .expect("spawn tree spawner");
    let parent_pid = process.pid();
    guard.track(parent_pid);

    let same_group_pid = wait_for_pid_file(&same_group_file, Duration::from_secs(5));
    let detached_pid = wait_for_pid_file(&detached_file, Duration::from_secs(5));
    guard.track(same_group_pid);
    guard.track(detached_pid);

    assert!(pid_is_running(parent_pid), "parent should be running");
    assert!(
        pid_is_running(same_group_pid),
        "same-group child should be running"
    );
    assert!(
        pid_is_running(detached_pid),
        "detached grandchild should be running"
    );
    assert_eq!(
        read_pgid(same_group_pid),
        Some(parent_pid),
        "same-group child should share parent's pgid"
    );
    assert_eq!(
        read_pgid(detached_pid),
        Some(detached_pid),
        "detached grandchild must have its own pgid != parent pgid"
    );
    assert_ne!(detached_pid, parent_pid);

    // Exercise the standalone `terminate_tree` helper directly.
    terminate_tree(parent_pid).await;

    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(parent_pid)),
        "parent process {parent_pid} should be dead after terminate_tree"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(same_group_pid)),
        "same-group child {same_group_pid} should be dead after terminate_tree"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(detached_pid)),
        "detached-pgid grandchild {detached_pid} should be dead after terminate_tree"
    );

    // Reap the direct child handle cleanly.
    process.terminate().await;
}

#[tokio::test]
async fn managed_process_drop_kills_process_group_without_ps_and_removes_registry_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry_dir = dir.path().join("managed");
    let (script, same_group_file, detached_file) = write_tree_spawner_script(dir.path());
    let mut guard = PidGuard::new();

    let (process, io) = ManagedProcess::spawn(
        script.to_str().expect("utf-8 script path"),
        &[],
        dir.path(),
        &[],
    )
    .expect("spawn tree spawner");
    let parent_pid = process.pid();
    guard.track(parent_pid);

    let registry_path =
        register_managed_server(&registry_dir, parent_pid, OPENCODE_SERVE_COMMAND_MARKER)
            .expect("write PID registry file");
    process.set_registry_file(registry_path.clone());
    assert!(registry_path.is_file(), "registry file should exist");

    let same_group_pid = wait_for_pid_file(&same_group_file, Duration::from_secs(5));
    let detached_pid = wait_for_pid_file(&detached_file, Duration::from_secs(5));
    guard.track(same_group_pid);
    guard.track(detached_pid);
    assert_eq!(read_pgid(detached_pid), Some(detached_pid));

    // Drop the ManagedProcess without awaiting terminate(); Drop must SIGKILL the child's process
    // group (parent + same-group child) without spawning `ps` to walk detached descendants, and
    // delete the registry file immediately.
    drop(io);
    drop(process);

    assert!(
        !registry_path.exists(),
        "registry file should be removed on Drop"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(parent_pid)),
        "parent should be killed on Drop"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(same_group_pid)),
        "same-group child should be killed on Drop"
    );
    assert!(
        pid_is_running(detached_pid),
        "Drop must not run `ps` to discover and kill detached-pgid descendants"
    );
}

#[tokio::test]
async fn terminate_default_only_signals_process_group_while_opt_in_snapshots_descendants() {
    let mut guard = PidGuard::new();

    // Default (`provider_kill_descendants = false`): only the child's process group is signalled,
    // so a detached-pgid grandchild is left alone.
    let default_dir = tempfile::tempdir().expect("tempdir");
    let (default_script, default_same, default_detached) =
        write_tree_spawner_script(default_dir.path());
    let (default_process, _default_io) = ManagedProcess::spawn(
        default_script.to_str().expect("utf-8 script path"),
        &[],
        default_dir.path(),
        &[],
    )
    .expect("spawn default policy tree");
    let default_parent = default_process.pid();
    guard.track(default_parent);
    let default_same_pid = wait_for_pid_file(&default_same, Duration::from_secs(5));
    let default_detached_pid = wait_for_pid_file(&default_detached, Duration::from_secs(5));
    guard.track(default_same_pid);
    guard.track(default_detached_pid);

    default_process.terminate().await;
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(default_parent)),
        "default terminate should kill the group leader"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(default_same_pid)),
        "default terminate should kill the same-group child"
    );
    assert!(
        pid_is_running(default_detached_pid),
        "default terminate must not snapshot and kill detached-pgid descendants"
    );

    // Opt-in (`provider_kill_descendants = true`): one snapshot on a blocking thread finds and
    // signals the detached-pgid grandchild too.
    let opt_in_dir = tempfile::tempdir().expect("tempdir");
    let (opt_in_script, opt_in_same, opt_in_detached) =
        write_tree_spawner_script(opt_in_dir.path());
    let (opt_in_process, _opt_in_io) = ManagedProcess::spawn(
        opt_in_script.to_str().expect("utf-8 script path"),
        &[],
        opt_in_dir.path(),
        &[],
    )
    .expect("spawn opt-in policy tree");
    let opt_in_parent = opt_in_process.pid();
    guard.track(opt_in_parent);
    let opt_in_same_pid = wait_for_pid_file(&opt_in_same, Duration::from_secs(5));
    let opt_in_detached_pid = wait_for_pid_file(&opt_in_detached, Duration::from_secs(5));
    guard.track(opt_in_same_pid);
    guard.track(opt_in_detached_pid);

    opt_in_process.set_provider_kill_descendants(true);
    opt_in_process.terminate().await;
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(opt_in_parent)),
        "opt-in terminate should kill the group leader"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(opt_in_same_pid)),
        "opt-in terminate should kill the same-group child"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(
            opt_in_detached_pid
        )),
        "opt-in terminate should discover and kill detached-pgid descendants"
    );
}

#[tokio::test]
async fn opencode_adapter_registry_file_created_on_spawn_and_removed_on_terminate_and_drop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry_dir = dir.path().join("managed");
    let mut guard = PidGuard::new();

    // Minimal loopback HTTP server so `list_models` settles quickly without waiting for timeout.
    let app = Router::new().route(
        "/api/model",
        get(|| async {
            Json(json!({
                "data": [{
                    "id": "demo-model",
                    "name": "Demo Model",
                    "providerID": "demo"
                }]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let fake_opencode = dir.path().join("opencode");
    write_executable(
        &fake_opencode,
        &format!(
            r#"#!/bin/sh
echo "server listening on http://{addr}"
echo "server password test-secret"
sleep 60
"#
        ),
    );

    // 1. Spawn via OpenCodeAdapter and verify registry file is written, then removed on terminate.
    let adapter = OpenCodeAdapter::new()
        .with_executable(&fake_opencode)
        .with_managed_registry_dir(&registry_dir)
        .with_idle_reap_secs(Duration::from_millis(50));
    // Discovery never starts a child any more, so the fork path is what forces the lazy spawn; its
    // 404 answer is irrelevant, the announced child is alive and registered.
    let _ = adapter
        .fork_session("probe", std::path::Path::new("."))
        .await;

    let files: Vec<PathBuf> = std::fs::read_dir(&registry_dir)
        .expect("read registry dir")
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert_eq!(files.len(), 1, "expected one PID registry file: {files:?}");
    let record: ManagedServerRecord =
        serde_json::from_slice(&std::fs::read(&files[0]).expect("read record"))
            .expect("parse ManagedServerRecord");
    guard.track(record.pid);
    assert_eq!(record.pgid, record.pid);
    assert_eq!(record.host_pid, std::process::id());
    assert!(record.started_at_ms > 0);
    assert_eq!(record.command_marker, OPENCODE_SERVE_COMMAND_MARKER);
    assert!(pid_is_running(record.pid));

    // Closing a session no longer stops the shared child, so the idle reaper owns it.
    adapter
        .close_session("any-session")
        .await
        .expect("close_session releases the session state");
    assert!(
        pid_is_running(record.pid),
        "close_session must keep the shared managed server alive"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    assert!(
        !files[0].exists(),
        "PID registry file must be removed on terminate"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(record.pid)),
        "the idle reaper should stop the unused managed server"
    );

    // 2. Spawn again and verify Drop removes the registry file and kills the process.
    let adapter2 = OpenCodeAdapter::new()
        .with_executable(&fake_opencode)
        .with_managed_registry_dir(&registry_dir);
    let _ = adapter2
        .fork_session("probe", std::path::Path::new("."))
        .await;
    let files2: Vec<PathBuf> = std::fs::read_dir(&registry_dir)
        .expect("read registry dir 2")
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert_eq!(files2.len(), 1, "expected one PID registry file on respawn");
    let record2: ManagedServerRecord =
        serde_json::from_slice(&std::fs::read(&files2[0]).expect("read record 2"))
            .expect("parse ManagedServerRecord 2");
    guard.track(record2.pid);
    assert!(pid_is_running(record2.pid));

    drop(adapter2);
    assert!(
        !files2[0].exists(),
        "PID registry file must be removed on Drop"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(record2.pid)),
        "managed server should exit on Drop"
    );

    server_task.abort();
}

/// Launches a true `ppid == 1` orphan process via a short-lived double-fork wrapper and returns
/// the orphan PID once `ppid == 1` is observed.
fn spawn_true_orphan(argv: &[&str], env: &[(&str, &str)], pid_file: &Path) -> u32 {
    let mut cmd = Command::new("python3");
    cmd.arg("-c")
        .arg(
            r#"
import os, subprocess, sys
pid_file = sys.argv[1]
target_argv = sys.argv[2:]
child = subprocess.Popen(
    target_argv,
    stdin=subprocess.DEVNULL,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
    start_new_session=True,
)
with open(pid_file, "w") as f:
    f.write(str(child.pid))
"#,
        )
        .arg(pid_file)
        .args(argv)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let status = cmd.status().expect("run orphan launcher");
    assert!(status.success(), "orphan launcher failed");
    let orphan_pid = wait_for_pid_file(pid_file, Duration::from_secs(5));
    assert!(
        wait_until(Duration::from_secs(3), || read_ppid(orphan_pid) == Some(1)),
        "expected orphan {orphan_pid} to be reparented to pid 1, got {:?}",
        read_ppid(orphan_pid)
    );
    orphan_pid
}

fn write_record_file(dir: &Path, record: &ManagedServerRecord) -> PathBuf {
    std::fs::create_dir_all(dir).expect("create registry dir");
    let path = dir.join(format!("serve-{}.json", record.pid));
    std::fs::write(
        &path,
        serde_json::to_vec(record).expect("serialize ManagedServerRecord"),
    )
    .expect("write record file");
    path
}

#[test]
fn reap_registered_orphans_enforces_host_liveness_command_guard_and_reaps_verified_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry_dir = dir.path().join("managed");
    let mut guard = PidGuard::new();

    let dead_host = dead_pid();

    // 1. Live host_pid entry must be skipped and its registry file preserved.
    let mut live_host = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn live host");
    let live_host_pid = live_host.id();
    guard.track(live_host_pid);

    let fake_opencode = dir.path().join("opencode");
    let orphan_grandchild_file = dir.path().join("orphan_grandchild.pid");
    write_executable(
        &fake_opencode,
        r#"#!/bin/sh
if [ -n "$GRANDCHILD_PID_FILE" ]; then
    python3 -c '
import os, sys, time
os.setsid()
with open(sys.argv[1], "w") as f:
    f.write(str(os.getpid()))
time.sleep(60)
' "$GRANDCHILD_PID_FILE" &
fi
sleep 60
"#,
    );

    let live_host_serve_pid = spawn_true_orphan(
        &[
            fake_opencode.to_str().expect("utf-8 path"),
            "serve",
            "--hostname",
            "127.0.0.1",
            "--port",
            "0",
        ],
        &[],
        &dir.path().join("live_host_serve.pid"),
    );
    guard.track(live_host_serve_pid);
    let live_host_entry = write_record_file(
        &registry_dir,
        &ManagedServerRecord {
            pid: live_host_serve_pid,
            pgid: live_host_serve_pid,
            host_pid: live_host_pid,
            started_at_ms: 1,
            command_marker: OPENCODE_SERVE_COMMAND_MARKER.to_owned(),
        },
    );

    // 2. Stale entry for an already-exited serve process must be cleaned up without counting as reaped.
    let exited_serve_pid = dead_pid();
    let stale_entry = write_record_file(
        &registry_dir,
        &ManagedServerRecord {
            pid: exited_serve_pid,
            pgid: exited_serve_pid,
            host_pid: dead_host,
            started_at_ms: 1,
            command_marker: OPENCODE_SERVE_COMMAND_MARKER.to_owned(),
        },
    );

    // 3. Dead host_pid with live reparented process whose command does NOT match must NOT be
    //    killed, and its registry file must be preserved with a warning.
    let unrelated_started = now_ms();
    let unrelated_pid = spawn_true_orphan(&["sleep", "60"], &[], &dir.path().join("unrelated.pid"));
    guard.track(unrelated_pid);
    let mismatched_entry = write_record_file(
        &registry_dir,
        &ManagedServerRecord {
            pid: unrelated_pid,
            pgid: unrelated_pid,
            host_pid: dead_host,
            started_at_ms: unrelated_started,
            command_marker: OPENCODE_SERVE_COMMAND_MARKER.to_owned(),
        },
    );

    // 4. Verified orphan: dead host_pid, reparented away from host, matching command and start
    //    time, plus detached-pgid grandchild.
    let verified_started = now_ms();
    let verified_orphan_pid = spawn_true_orphan(
        &[
            fake_opencode.to_str().expect("utf-8 path"),
            "serve",
            "--hostname",
            "127.0.0.1",
            "--port",
            "0",
        ],
        &[(
            "GRANDCHILD_PID_FILE",
            orphan_grandchild_file.to_str().expect("utf-8 path"),
        )],
        &dir.path().join("verified_orphan.pid"),
    );
    guard.track(verified_orphan_pid);
    let grandchild_pid = wait_for_pid_file(&orphan_grandchild_file, Duration::from_secs(5));
    guard.track(grandchild_pid);
    assert_eq!(read_ppid(grandchild_pid), Some(verified_orphan_pid));
    assert_eq!(read_pgid(grandchild_pid), Some(grandchild_pid));
    assert_ne!(grandchild_pid, verified_orphan_pid);

    let verified_entry = write_record_file(
        &registry_dir,
        &ManagedServerRecord {
            pid: verified_orphan_pid,
            pgid: verified_orphan_pid,
            host_pid: dead_host,
            started_at_ms: verified_started,
            command_marker: OPENCODE_SERVE_COMMAND_MARKER.to_owned(),
        },
    );

    // 5. Matching command but stale start time (PID reused): must NOT be killed, entry preserved.
    let recycled_started = now_ms();
    let recycled_pid = spawn_true_orphan(
        &[
            fake_opencode.to_str().expect("utf-8 path"),
            "serve",
            "--hostname",
            "127.0.0.1",
            "--port",
            "0",
        ],
        &[],
        &dir.path().join("recycled.pid"),
    );
    guard.track(recycled_pid);
    let recycled_entry = write_record_file(
        &registry_dir,
        &ManagedServerRecord {
            pid: recycled_pid,
            pgid: recycled_pid,
            host_pid: dead_host,
            started_at_ms: recycled_started.saturating_sub(60_000),
            command_marker: OPENCODE_SERVE_COMMAND_MARKER.to_owned(),
        },
    );

    let reaped = reap_registered_orphans(&registry_dir);
    assert_eq!(reaped, 1, "exactly one verified orphan should be reaped");

    // Verify Case 1: live host entry untouched and process still alive.
    assert!(
        live_host_entry.exists(),
        "entry with live host_pid must be preserved"
    );
    assert!(
        pid_is_running(live_host_serve_pid),
        "process owned by live host_pid must remain running"
    );

    // Verify Case 2: stale exited entry cleaned up.
    assert!(
        !stale_entry.exists(),
        "stale registry entry for exited process must be removed"
    );

    // Verify Case 3: non-matching command process untouched and entry preserved.
    assert!(
        mismatched_entry.exists(),
        "unverified registry entry must be preserved instead of silently deleted"
    );
    assert!(
        pid_is_running(unrelated_pid),
        "process whose command does not match opencode serve must NOT be killed"
    );

    // Verify Case 4: verified orphan AND its detached-pgid grandchild are dead, file removed.
    assert!(
        !verified_entry.exists(),
        "verified orphan registry file must be removed after reaping"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(
            verified_orphan_pid
        )),
        "verified orphan {verified_orphan_pid} must be killed"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !pid_is_running(grandchild_pid)),
        "detached-pgid grandchild {grandchild_pid} of verified orphan must be killed"
    );

    // Verify Case 5: start-time mismatch process untouched and entry preserved.
    assert!(
        recycled_entry.exists(),
        "start-time mismatch entry must be preserved instead of silently deleted"
    );
    assert!(
        pid_is_running(recycled_pid),
        "process whose recorded start time does not match must NOT be killed"
    );

    let _ = live_host.kill();
    let _ = live_host.wait();
}
