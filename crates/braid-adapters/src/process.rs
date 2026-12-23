//! Child-process lifecycle for the native provider adapters.
//!
//! A provider turn owns one long-lived subprocess. On Unix the child becomes the leader of its own
//! process group so cancellation can signal the whole tree exactly like the CLI's own terminal
//! would. On Windows the child is assigned to a kill-on-close job object, so closing that handle
//! reaps the same tree. Termination is staged: `SIGTERM` to the group, a bounded grace period, then
//! `SIGKILL`, followed by reaping. The same module hosts the per-turn activity monitor used by the
//! staging watchdog.

#[cfg(unix)]
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use braid_core::ports::{AdapterError, NormalizedAgentEvent};
use braid_core::redaction::redact;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::mpsc;

use crate::executable;

/// Time the child gets to exit after `SIGTERM` before the group is killed.
const GRACE_PERIOD: Duration = Duration::from_secs(2);

/// How often the termination loop checks whether the child has exited.
const REAP_POLL: Duration = Duration::from_millis(50);

/// Default idle budget before a completed provider child is reaped.
pub const DEFAULT_IDLE_REAP: Duration = Duration::from_secs(60);

/// Maximum length in bytes of provider-derived text emitted to logs or events.
const PROVIDER_TEXT_LIMIT: usize = 4 * 1024;

/// Marker appended when provider-derived text is truncated to [`PROVIDER_TEXT_LIMIT`].
const TRUNCATION_MARKER: &str = "…";

/// Redacts credentials from provider-derived text and bounds its byte length on a UTF-8 character
/// boundary before it reaches logs, events, UI, or storage.
fn redact_and_bound(text: &str, max_bytes: usize) -> String {
    let redacted = redact(text);
    if redacted.len() <= max_bytes {
        return redacted;
    }
    let marker_len = TRUNCATION_MARKER.len();
    if max_bytes < marker_len {
        return String::new();
    }
    let mut end = max_bytes - marker_len;
    while end > 0 && !redacted.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = String::with_capacity(end + marker_len);
    bounded.push_str(&redacted[..end]);
    bounded.push_str(TRUNCATION_MARKER);
    bounded
}

/// Substring verified against `ps` before an orphaned `opencode serve` process is terminated.
pub const OPENCODE_SERVE_COMMAND_MARKER: &str = "opencode serve --hostname 127.0.0.1 --port 0";

/// Grace period given to a verified orphan before escalating from `SIGTERM` to `SIGKILL`.
#[cfg(unix)]
const ORPHAN_REAP_GRACE: Duration = Duration::from_millis(500);

/// On-disk PID record written for a managed `opencode serve` child so a restarted host can reap
/// orphans left behind after a crash or `SIGKILL`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ManagedServerRecord {
    pub pid: u32,
    pub pgid: u32,
    pub host_pid: u32,
    pub started_at_ms: u64,
    pub command_marker: String,
}

/// Stage-aware silence budgets of the streaming watchdog.
///
/// A turn streams text most of the time, so the shortest budget guards the default stage. Extended
/// reasoning and tool execution legitimately stay silent for longer and therefore get their own
/// budgets; a pending human decision pauses every budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchdogTimeouts {
    pub streaming: Duration,
    pub reasoning: Duration,
    pub tool_running: Duration,
}

impl Default for WatchdogTimeouts {
    fn default() -> Self {
        Self {
            streaming: Duration::from_secs(120),
            reasoning: Duration::from_secs(300),
            tool_running: Duration::from_secs(600),
        }
    }
}

impl WatchdogTimeouts {
    /// Silence budget of `stage`, or `None` while a human decision is pending.
    pub fn for_stage(&self, stage: ActivityStage) -> Option<Duration> {
        match stage {
            ActivityStage::Streaming => Some(self.streaming),
            ActivityStage::Reasoning => Some(self.reasoning),
            ActivityStage::ToolRunning => Some(self.tool_running),
            ActivityStage::WaitingApproval => None,
        }
    }
}

/// What a running turn is doing, which selects the watchdog budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityStage {
    Streaming,
    Reasoning,
    ToolRunning,
    WaitingApproval,
}

impl ActivityStage {
    /// Stable failure code reported when this stage's silence budget expires.
    pub fn timeout_error_code(self) -> &'static str {
        match self {
            ActivityStage::Streaming | ActivityStage::WaitingApproval => "streaming_timeout",
            ActivityStage::Reasoning => "reasoning_timeout",
            ActivityStage::ToolRunning => "tool_timeout",
        }
    }

    fn label(self) -> &'static str {
        match self {
            ActivityStage::Streaming | ActivityStage::WaitingApproval => "streaming",
            ActivityStage::Reasoning => "reasoning",
            ActivityStage::ToolRunning => "tool execution",
        }
    }
}

/// The piped stdio of a freshly spawned child.
pub struct ProcessIo {
    pub stdin: ChildStdin,
    pub stdout: BufReader<ChildStdout>,
    pub stderr: ChildStderr,
}

/// A spawned child that owns its process group and can be terminated as a whole tree.
pub struct ManagedProcess {
    pid: u32,
    child: Mutex<Option<Child>>,
    /// Set once the child has been confirmed exited and reaped. After that the OS may reuse its
    /// PID, so `Drop` must never signal the process group again.
    reaped: AtomicBool,
    /// Set once this child has been subtracted from the process gauge, so it is counted once.
    counted: AtomicBool,
    /// Optional PID registry file removed when this process is terminated or dropped.
    registry_file: Mutex<Option<PathBuf>>,
    /// Opt-in `provider_kill_descendants`: when enabled, `terminate` takes one descendant
    /// snapshot through `ps` on a blocking thread (and signals those descendants too). Defaults to
    /// false so the common path never spawns `ps`.
    provider_kill_descendants: AtomicBool,
    /// Job object whose handle closes with this process, killing the remaining subtree. Windows-only
    /// because Unix uses `setsid` instead.
    #[cfg(windows)]
    job: job::KillOnCloseJob,
}

/// Windows job object that kills every process still assigned to it when its handle closes.
///
/// Windows has no `setsid`, so a child that starts its own children cannot be signalled as a
/// process group. Assigning the spawned process to a job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
/// makes the OS terminate the whole tree once this handle is closed. Compiled on Windows only.
#[cfg(windows)]
mod job {
    use std::io;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    pub struct KillOnCloseJob(isize);

    impl KillOnCloseJob {
        pub fn create() -> io::Result<Self> {
            // SAFETY: an anonymous job is requested and the returned handle is checked below.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(handle as isize);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: the extended-limit class matches the structure and the size passed with it.
            let configured = unsafe {
                SetInformationJobObject(
                    job.handle(),
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if configured == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        pub fn assign(&self, process: HANDLE) -> io::Result<()> {
            // SAFETY: both handles are open for the duration of the call.
            if unsafe { AssignProcessToJobObject(self.handle(), process) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        fn handle(&self) -> HANDLE {
            self.0 as HANDLE
        }
    }

    impl Drop for KillOnCloseJob {
        fn drop(&mut self) {
            // SAFETY: the handle came from `CreateJobObjectW` and is closed exactly once.
            unsafe {
                CloseHandle(self.handle());
            }
        }
    }
}

impl ManagedProcess {
    /// Spawns `program` with `args` in `cwd`, applying `env` only to the child.
    ///
    /// Every provider child loses `BRAID_AUTH_TOKEN`.
    pub fn spawn(
        program: &str,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
    ) -> Result<(Arc<Self>, ProcessIo), AdapterError> {
        let mut command = tokio::process::Command::new(program);
        command.args(args);
        command
            .current_dir(cwd)
            .env_remove("BRAID_AUTH_TOKEN")
            .envs(
                env.iter()
                    .map(|(key, value)| (key.as_str(), value.as_str())),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        {
            // SAFETY: `pre_exec` runs between `fork` and `exec`, so the closure may only call
            // async-signal-safe functions. `setsid` is async-signal-safe and puts the child in a
            // new session and process group, which is what lets cancellation signal the tree.
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        // A job object must exist before the child it tracks is spawned. Windows-only: Unix
        // relies on the `setsid` process group instead.
        #[cfg(windows)]
        let job = job::KillOnCloseJob::create()
            .map_err(|error| AdapterError::Spawn(format!("{program}: job object: {error}")))?;

        let mut child = command
            .spawn()
            .map_err(|error| AdapterError::Spawn(format!("{program}: {error}")))?;

        #[cfg(windows)]
        {
            let handle = child.raw_handle().ok_or_else(|| {
                AdapterError::Spawn(format!("{program}: child has no process handle"))
            })?;
            if let Err(error) = job.assign(handle) {
                let _ = child.start_kill();
                return Err(AdapterError::Spawn(format!(
                    "{program}: job assignment: {error}"
                )));
            }
        }

        let pid = child
            .id()
            .ok_or_else(|| AdapterError::Spawn(format!("{program}: child has no pid")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AdapterError::Spawn("child stdin was not piped".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AdapterError::Spawn("child stdout was not piped".to_owned()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AdapterError::Spawn("child stderr was not piped".to_owned()))?;

        let process = Arc::new(Self {
            pid,
            child: Mutex::new(Some(child)),
            reaped: AtomicBool::new(false),
            counted: AtomicBool::new(true),
            registry_file: Mutex::new(None),
            provider_kill_descendants: AtomicBool::new(false),
            #[cfg(windows)]
            job,
        });
        braid_core::metrics::global().record_provider_process_spawned();
        Ok((
            process,
            ProcessIo {
                stdin,
                stdout: BufReader::new(stdout),
                stderr,
            },
        ))
    }

    /// Process id of the group leader.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Reports whether the child has exited already, reaping it when it has.
    ///
    /// The watchdog uses this as a liveness probe so a dead child fails the turn immediately
    /// instead of waiting for its stage budget to expire.
    pub fn has_exited(&self) -> bool {
        self.try_reap()
    }

    /// Enables or disables `provider_kill_descendants` (default `false`).
    ///
    /// When enabled, [`Self::terminate`] takes one descendant snapshot (`ps`) via
    /// `spawn_blocking` and signals descendants that left the child's process group. When disabled,
    /// termination only signals the child's own process group and never runs `ps`.
    pub fn set_provider_kill_descendants(&self, enabled: bool) {
        self.provider_kill_descendants
            .store(enabled, Ordering::Release);
    }

    /// Associates a PID registry file that will be removed on [`Self::terminate`],
    /// [`Self::force_kill`], or [`Drop`].
    pub fn set_registry_file(&self, path: PathBuf) {
        *self
            .registry_file
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(path);
    }

    /// Terminates the child: `SIGTERM` to its process group, up to two seconds of grace while
    /// polling `try_wait`, then `SIGKILL` to the group.
    ///
    /// Descendant discovery via `ps` is opt-in through `provider_kill_descendants`; when enabled a
    /// single snapshot is collected on a blocking thread before signalling. The default path never
    /// invokes `ps`.
    pub async fn terminate(&self) {
        #[cfg(unix)]
        let descendants: Vec<u32> = if self.provider_kill_descendants.load(Ordering::Acquire) {
            let pid = self.pid;
            tokio::task::spawn_blocking(move || collect_descendants(pid))
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        #[cfg(unix)]
        {
            signal_group(self.pid, libc::SIGTERM);
            for &descendant in &descendants {
                signal_pid(descendant, libc::SIGTERM);
            }
        }
        #[cfg(not(unix))]
        self.start_kill();

        let deadline = Instant::now() + GRACE_PERIOD;
        let mut settled = false;
        loop {
            let child_reaped = self.try_reap();
            #[cfg(unix)]
            let all_gone = child_reaped
                && descendants
                    .iter()
                    .all(|&descendant| !process_alive(descendant));
            #[cfg(not(unix))]
            let all_gone = child_reaped;
            if all_gone {
                settled = true;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(REAP_POLL).await;
        }

        if !settled {
            #[cfg(unix)]
            {
                if !self.reaped.load(Ordering::Acquire) {
                    signal_group(self.pid, libc::SIGKILL);
                }
                for &descendant in &descendants {
                    signal_pid(descendant, libc::SIGKILL);
                }
            }
            if !self.reaped.load(Ordering::Acquire) {
                self.start_kill();
            }
            for _ in 0..50 {
                let child_reaped = self.try_reap();
                #[cfg(unix)]
                let all_gone = child_reaped
                    && descendants
                        .iter()
                        .all(|&descendant| !process_alive(descendant));
                #[cfg(not(unix))]
                let all_gone = child_reaped;
                if all_gone {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        self.remove_registry_file();
    }

    /// Kills the full process tree immediately without awaiting the child.
    pub fn force_kill(&self) {
        #[cfg(unix)]
        kill_tree_now(self.pid);
        self.start_kill();
        self.remove_registry_file();
    }

    fn remove_registry_file(&self) {
        let path = self
            .registry_file
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(path) = path {
            remove_file_if_exists(&path);
        }
    }

    fn start_kill(&self) {
        let mut guard = self
            .child
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(child) = guard.as_mut() {
            let _ = child.start_kill();
        }
    }

    fn try_reap(&self) -> bool {
        let mut guard = self
            .child
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let reaped = match guard.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(Some(_))),
            None => true,
        };
        if reaped {
            self.reaped.store(true, Ordering::Release);
            self.release_process_gauge();
        }
        reaped
    }

    fn release_process_gauge(&self) {
        if self.counted.swap(false, Ordering::AcqRel) {
            braid_core::metrics::global().record_provider_process_exited();
        }
    }

    /// Releases the process on drop: signals the tree only while the child has not been confirmed
    /// reaped, so a PID the OS already recycled is never signalled. Always removes the registry
    /// file.
    fn release(&self, signal_tree: impl FnOnce(u32)) {
        self.release_process_gauge();
        if !self.reaped.load(Ordering::Acquire) {
            signal_tree(self.pid);
            if let Ok(mut guard) = self.child.lock()
                && let Some(child) = guard.as_mut()
            {
                let _ = child.start_kill();
            }
        }
        self.remove_registry_file();
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        // Drop must never spawn `ps`: only signal the child's own process group, and only while
        // the child has not been confirmed reaped (a reaped PID may already be recycled).
        self.release(kill_group_now);
    }
}

/// Sends `SIGKILL` to `pid`'s own process group without walking descendants through `ps`.
#[cfg(unix)]
fn kill_group_now(pid: u32) {
    signal_group(pid, libc::SIGKILL);
}

/// Non-Unix stub for [`kill_group_now`]; Windows job objects kill the subtree when they close.
#[cfg(not(unix))]
fn kill_group_now(_pid: u32) {}

/// Terminates `pid`, its process group, and every descendant (including detached process groups):
/// `SIGTERM`, bounded grace period, then `SIGKILL`.
#[cfg(unix)]
pub async fn terminate_tree(pid: u32) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    let mut descendants = collect_descendants(pid);
    signal_group(pid, libc::SIGTERM);
    signal_pid(pid, libc::SIGTERM);
    for &descendant in &descendants {
        signal_pid(descendant, libc::SIGTERM);
    }

    let deadline = Instant::now() + GRACE_PERIOD;
    loop {
        let all_gone = !is_running_process(pid)
            && descendants
                .iter()
                .all(|&descendant| !is_running_process(descendant));
        if all_gone || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(REAP_POLL).await;
    }

    merge_descendants(&mut descendants, collect_descendants(pid));
    signal_group(pid, libc::SIGKILL);
    signal_pid(pid, libc::SIGKILL);
    for &descendant in &descendants {
        signal_pid(descendant, libc::SIGKILL);
    }

    for _ in 0..50 {
        let all_gone = !is_running_process(pid)
            && descendants
                .iter()
                .all(|&descendant| !is_running_process(descendant));
        if all_gone {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Non-Unix stub for [`terminate_tree`]; Windows reaps subtrees through job objects.
#[cfg(not(unix))]
pub async fn terminate_tree(_pid: u32) {}

/// Immediately sends `SIGKILL` to `pid`, its process group, and every currently known descendant
/// without waiting or sleeping. Used by [`ManagedProcess::force_kill`]; `Drop` uses the cheaper
/// no-`ps` process-group signal instead.
#[cfg(unix)]
pub fn kill_tree_now(pid: u32) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    let descendants = collect_descendants(pid);
    signal_group(pid, libc::SIGKILL);
    signal_pid(pid, libc::SIGKILL);
    for descendant in descendants {
        signal_pid(descendant, libc::SIGKILL);
    }
}

/// Non-Unix stub for [`kill_tree_now`]; Windows reaps subtrees through job objects.
#[cfg(not(unix))]
pub fn kill_tree_now(_pid: u32) {}

/// Atomically writes `<dir>/serve-<pid>.json` for a newly started managed server.
pub fn register_managed_server(
    dir: &Path,
    pid: u32,
    command_marker: &str,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let started_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let record = ManagedServerRecord {
        pid,
        pgid: process_pgid(pid),
        host_pid: std::process::id(),
        started_at_ms,
        command_marker: command_marker.to_owned(),
    };
    let bytes = serde_json::to_vec(&record)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let path = dir.join(format!("serve-{pid}.json"));
    let temp = dir.join(format!(".serve-{pid}.json.tmp-{}", uuid::Uuid::now_v7()));
    if let Err(error) = std::fs::write(&temp, &bytes) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp, &path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(path)
}

/// Scans `dir` for `serve-*.json` records left behind by dead hosts, terminates verified orphaned
/// `opencode serve` process trees, and removes stale registry files. Unverified candidates are
/// preserved with a warning log rather than deleted.
///
/// Returns the number of verified orphan servers terminated.
#[cfg(unix)]
pub fn reap_registered_orphans(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let current_pid = std::process::id();
    let mut reaped = 0;

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !file_name.starts_with("serve-") || !file_name.ends_with(".json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(record) = serde_json::from_slice::<ManagedServerRecord>(&bytes) else {
            tracing::debug!(
                path = %path.display(),
                "removing unreadable managed server registry file"
            );
            remove_file_if_exists(&path);
            continue;
        };
        // Skip entries owned by another live host process.
        if record.host_pid != current_pid && process_alive(record.host_pid) {
            continue;
        }
        if !is_running_process(record.pid) {
            remove_file_if_exists(&path);
            continue;
        }
        let ppid = process_ppid(record.pid);
        // If our own PID matches and the child is still directly parented by us, leave it alone.
        if record.host_pid == current_pid && ppid == Some(current_pid) {
            continue;
        }
        let command = process_command(record.pid);
        let command_matches = command
            .as_deref()
            .is_some_and(|cmd| cmd.contains(OPENCODE_SERVE_COMMAND_MARKER));
        // A crashed host's child is reparented to init or, inside containers, to a subreaper; do
        // not require `ppid == 1`, only that it is no longer parented by this or the recorded host.
        let reparented = is_reparented_orphan(ppid, record.host_pid, current_pid);
        let process_started_at = process_started_at_ms(record.pid);
        let start_time_matches = process_started_at
            .is_some_and(|started_at| started_at_matches(record.started_at_ms, started_at));
        let verified_orphan = command_matches && reparented && start_time_matches;
        if verified_orphan {
            terminate_orphan_tree_sync(record.pid, record.pgid);
            tracing::info!(
                pid = record.pid,
                pgid = record.pgid,
                host_pid = record.host_pid,
                "reaped orphaned managed opencode server process tree"
            );
            reaped += 1;
            remove_file_if_exists(&path);
        } else {
            tracing::warn!(
                pid = record.pid,
                ppid = ?ppid,
                command = ?command,
                command_matches,
                reparented,
                start_time_matches,
                recorded_started_at_ms = record.started_at_ms,
                process_started_at_ms = ?process_started_at,
                path = %path.display(),
                "preserving registry entry for unverified orphan candidate"
            );
        }
    }

    reaped
}

/// Non-Unix stub for [`reap_registered_orphans`]; Windows job objects terminate subtrees on host
/// exit.
#[cfg(not(unix))]
pub fn reap_registered_orphans(_dir: &Path) -> usize {
    0
}

fn remove_file_if_exists(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::debug!(
                %error,
                path = %path.display(),
                "removing managed process registry file failed"
            );
        }
    }
}

#[cfg(unix)]
fn process_pgid(pid: u32) -> u32 {
    // SAFETY: `getpgid` queries kernel metadata for `pid` without side effects.
    let pgid = unsafe { libc::getpgid(pid as libc::pid_t) };
    if pgid > 0 { pgid as u32 } else { pid }
}

#[cfg(not(unix))]
fn process_pgid(pid: u32) -> u32 {
    pid
}

#[cfg(unix)]
fn terminate_orphan_tree_sync(pid: u32, pgid: u32) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    let group_target = if pgid > 1 && pgid != std::process::id() {
        pgid
    } else {
        pid
    };
    let mut descendants = collect_descendants(pid);
    signal_group(group_target, libc::SIGTERM);
    signal_pid(pid, libc::SIGTERM);
    for &descendant in &descendants {
        signal_pid(descendant, libc::SIGTERM);
    }

    let deadline = Instant::now() + ORPHAN_REAP_GRACE;
    loop {
        let all_gone = !is_running_process(pid)
            && descendants
                .iter()
                .all(|&descendant| !is_running_process(descendant));
        if all_gone || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    merge_descendants(&mut descendants, collect_descendants(pid));
    signal_group(group_target, libc::SIGKILL);
    signal_pid(pid, libc::SIGKILL);
    for &descendant in &descendants {
        signal_pid(descendant, libc::SIGKILL);
    }

    for _ in 0..30 {
        let all_gone = !is_running_process(pid)
            && descendants
                .iter()
                .all(|&descendant| !is_running_process(descendant));
        if all_gone {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
fn collect_descendants(root_pid: u32) -> Vec<u32> {
    let Ok(output) = std::process::Command::new("ps")
        .args(["-Ao", "pid=,ppid="])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let table = String::from_utf8_lossy(&output.stdout);
    let mut children_by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
    for line in table.lines() {
        let mut parts = line.split_whitespace();
        let (Some(pid_str), Some(ppid_str)) = (parts.next(), parts.next()) else {
            continue;
        };
        if let (Ok(pid), Ok(ppid)) = (pid_str.parse::<u32>(), ppid_str.parse::<u32>()) {
            children_by_parent.entry(ppid).or_default().push(pid);
        }
    }
    let self_pid = std::process::id();
    let mut descendants = Vec::new();
    let mut visited = HashSet::new();
    visited.insert(root_pid);
    let mut queue = VecDeque::new();
    queue.push_back(root_pid);
    while let Some(current) = queue.pop_front() {
        if let Some(children) = children_by_parent.get(&current) {
            for &child in children {
                if child <= 1 || child == self_pid || !visited.insert(child) {
                    continue;
                }
                descendants.push(child);
                queue.push_back(child);
            }
        }
    }
    descendants
}

#[cfg(unix)]
fn merge_descendants(existing: &mut Vec<u32>, newly_found: Vec<u32>) {
    let mut seen: HashSet<u32> = existing.iter().copied().collect();
    for pid in newly_found {
        if seen.insert(pid) {
            existing.push(pid);
        }
    }
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` only checks whether the target process exists.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(unix)]
fn is_running_process(pid: u32) -> bool {
    process_alive(pid) && !process_is_zombie(pid)
}

#[cfg(unix)]
fn process_is_zombie(pid: u32) -> bool {
    let Ok(output) = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    String::from_utf8_lossy(&output.stdout)
        .trim_start()
        .starts_with('Z')
}

#[cfg(unix)]
fn process_ppid(pid: u32) -> Option<u32> {
    let output = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "ppid="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// Tolerance when matching a recorded spawn timestamp to the OS-reported process start time.
/// `ps -o etime=` rounds to whole seconds, so allow a small drift.
#[cfg(unix)]
const ORPHAN_START_TIME_TOLERANCE_MS: u64 = 5_000;

/// A process is an orphan candidate when it is no longer parented by this host or the recorded
/// host process. This tolerates container subreapers that reparent orphans to a PID other than 1.
#[cfg(unix)]
fn is_reparented_orphan(ppid: Option<u32>, host_pid: u32, current_pid: u32) -> bool {
    match ppid {
        Some(parent) => parent != current_pid && parent != host_pid,
        None => false,
    }
}

#[cfg(unix)]
fn started_at_matches(recorded_started_at_ms: u64, process_started_at_ms: u64) -> bool {
    recorded_started_at_ms.abs_diff(process_started_at_ms) <= ORPHAN_START_TIME_TOLERANCE_MS
}

/// Parses a `ps -o etime=` value (`[[dd-]hh:]mm:ss`) into elapsed milliseconds.
#[cfg(unix)]
fn parse_elapsed_ms(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let (days, time) = match text.split_once('-') {
        Some((days, rest)) => (days.parse::<u64>().ok()?, rest),
        None => (0, text),
    };
    let parts: Vec<&str> = time.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [seconds] => (0, 0, seconds.parse::<u64>().ok()?),
        [minutes, seconds] => (
            0,
            minutes.parse::<u64>().ok()?,
            seconds.parse::<u64>().ok()?,
        ),
        [hours, minutes, seconds] => (
            hours.parse::<u64>().ok()?,
            minutes.parse::<u64>().ok()?,
            seconds.parse::<u64>().ok()?,
        ),
        _ => return None,
    };
    Some((((days * 24 + hours) * 60 + minutes) * 60 + seconds) * 1_000)
}

#[cfg(unix)]
fn process_started_at_ms(pid: u32) -> Option<u64> {
    let output = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "etime="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let elapsed_ms = parse_elapsed_ms(&String::from_utf8_lossy(&output.stdout))?;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    Some(now_ms.saturating_sub(elapsed_ms))
}

#[cfg(unix)]
fn process_command(pid: u32) -> Option<String> {
    let output = std::process::Command::new("ps")
        .args(["-ww", "-p", &pid.to_string(), "-o", "command="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let command = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!command.is_empty()).then_some(command)
}

#[cfg(unix)]
fn signal_pid(pid: u32, signal: libc::c_int) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    // SAFETY: `kill(2)` is async-signal-safe and targets one recorded descendant pid.
    unsafe {
        libc::kill(pid as libc::pid_t, signal);
    }
}

#[cfg(unix)]
fn signal_group(pid: u32, signal: libc::c_int) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    // SAFETY: `kill(2)` is async-signal-safe and addresses only the child's own process group,
    // whose leader pid the OS has not recycled while the child handle is still alive.
    unsafe {
        libc::kill(-(pid as libc::pid_t), signal);
    }
}

/// Reads one newline-delimited frame from a child's stdout.
pub async fn read_line(reader: &mut BufReader<ChildStdout>) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    let read = reader.read_line(&mut line).await?;
    if read == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim_end().to_owned()))
}

/// Writes one newline-delimited JSON frame to a child's stdin.
pub async fn write_frame(stdin: &mut ChildStdin, frame: &Value) -> Result<(), AdapterError> {
    let mut encoded = serde_json::to_vec(frame)
        .map_err(|error| AdapterError::Protocol(format!("could not encode frame: {error}")))?;
    encoded.push(b'\n');
    stdin
        .write_all(&encoded)
        .await
        .map_err(|error| AdapterError::Io(error.to_string()))?;
    stdin
        .flush()
        .await
        .map_err(|error| AdapterError::Io(error.to_string()))
}

/// Authentication probe attached to a live turn's stderr drain.
pub struct StderrAuthProbe {
    pub tx: mpsc::Sender<NormalizedAgentEvent>,
    pub process: Arc<ManagedProcess>,
    pub monitor: Arc<ActivityMonitor>,
}

/// Drains the child's stderr so a chatty provider cannot block on a full pipe.
///
/// With a probe attached, an authentication failure reported on stderr ends the turn right away:
/// the monitor is finished, `AuthRequired` is published and the process group is terminated, which
/// is far earlier than any watchdog budget.
pub fn spawn_stderr_drain(
    stderr: ChildStderr,
    provider: &'static str,
    probe: Option<StderrAuthProbe>,
) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            // Auth detection runs on the raw line so redaction/truncation cannot hide the marker;
            // every emitted form is redacted and bounded before it reaches logs or events.
            let auth_failure = executable::mentions_auth_failure(&line);
            let line = redact_and_bound(&line, PROVIDER_TEXT_LIMIT);
            tracing::debug!(provider, line = %line, "provider stderr");
            let Some(probe) = probe.as_ref() else {
                continue;
            };
            if !auth_failure {
                continue;
            }
            probe.monitor.finish();
            let message = redact_and_bound(&format!("{provider}: {line}"), PROVIDER_TEXT_LIMIT);
            let _ = probe
                .tx
                .send(NormalizedAgentEvent::AuthRequired { message })
                .await;
            probe.process.terminate().await;
            return;
        }
    });
}

/// A bounded lease that suspends the staged silence budgets while provider-managed background work
/// is live.
///
/// The lease never disables liveness or deadline enforcement: the watchdog still fails a dead
/// provider process immediately and fails the turn once [`WaitLease::deadline`] passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitLease {
    pub deadline: Instant,
}

/// Shared activity state driving the staged streaming watchdog.
pub struct ActivityMonitor {
    last_activity: Mutex<Instant>,
    stage: Mutex<ActivityStage>,
    /// Stage to return to when a pending human decision is answered.
    resume_stage: Mutex<Option<ActivityStage>>,
    finished: AtomicBool,
    finished_at: Mutex<Option<Instant>>,
    cancelled: AtomicBool,
    /// Active wait lease for provider-managed background work, if the provider is waiting.
    wait_lease: Mutex<Option<WaitLease>>,
}

impl Default for ActivityMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl ActivityMonitor {
    pub fn new() -> Self {
        Self {
            last_activity: Mutex::new(Instant::now()),
            stage: Mutex::new(ActivityStage::Streaming),
            resume_stage: Mutex::new(None),
            finished: AtomicBool::new(false),
            finished_at: Mutex::new(None),
            cancelled: AtomicBool::new(false),
            wait_lease: Mutex::new(None),
        }
    }

    /// Records provider output.
    pub fn touch(&self) {
        *self
            .last_activity
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Instant::now();
    }

    /// Selects the stage whose budget guards the next silence window.
    ///
    /// A pending approval keeps the monitor paused until [`Self::resume`] is called, so a provider
    /// frame that arrives while a human is deciding cannot shrink the wait.
    pub fn set_stage(&self, stage: ActivityStage) {
        if stage == ActivityStage::WaitingApproval {
            self.pause();
            return;
        }
        let mut current = self
            .stage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if *current == ActivityStage::WaitingApproval {
            return;
        }
        *current = stage;
        drop(current);
        self.touch();
    }

    pub fn stage(&self) -> ActivityStage {
        *self
            .stage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Stops the timer while a human decision is pending.
    pub fn pause(&self) {
        let mut stage = self
            .stage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if *stage == ActivityStage::WaitingApproval {
            return;
        }
        *self
            .resume_stage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(*stage);
        *stage = ActivityStage::WaitingApproval;
        drop(stage);
        self.touch();
    }

    /// Restarts the timer on the stage that was active before the human decision.
    pub fn resume(&self) {
        let mut stage = self
            .stage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let previous = self
            .resume_stage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
            .unwrap_or(ActivityStage::Streaming);
        *stage = previous;
        drop(stage);
        self.touch();
    }

    /// Stops the watchdog after a terminal event and records when that happened.
    pub fn finish(&self) {
        self.finished.store(true, Ordering::Relaxed);
        self.record_terminal();
    }

    /// Stops the watchdog and tells the reader to drop late frames.
    pub fn cancel(&self) {
        self.finished.store(true, Ordering::Relaxed);
        self.cancelled.store(true, Ordering::Relaxed);
        self.record_terminal();
    }

    fn record_terminal(&self) {
        let mut at = self
            .finished_at
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if at.is_none() {
            *at = Some(Instant::now());
        }
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Reports the active background-work lease, if the turn is waiting.
    pub fn wait_lease(&self) -> Option<WaitLease> {
        *self
            .wait_lease
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Installs or clears the background-work lease.
    ///
    /// A change records activity so the resumed silence timer never expires on stale elapsed time.
    pub fn set_wait_lease(&self, lease: Option<WaitLease>) {
        let mut current = self
            .wait_lease
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if *current != lease {
            *current = lease;
            drop(current);
            self.touch();
        }
    }

    /// Reports whether the turn is suspended waiting for provider-managed background work.
    pub fn is_waiting_background(&self) -> bool {
        self.wait_lease().is_some()
    }

    /// Reports whether an active background wait passed its absolute deadline.
    pub fn wait_deadline_expired(&self) -> bool {
        self.wait_lease()
            .is_some_and(|lease| Instant::now() >= lease.deadline)
    }

    pub fn is_paused(&self) -> bool {
        self.stage() == ActivityStage::WaitingApproval
    }

    /// Time at which the turn reached a terminal state, if it has.
    pub fn finished_at(&self) -> Option<Instant> {
        *self
            .finished_at
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Remaining idle budget of a finished turn; `None` while the turn is still active.
    pub fn idle_wait(&self, idle: Duration) -> Option<Duration> {
        let at = self.finished_at()?;
        Some(idle.saturating_sub(at.elapsed()))
    }

    pub fn idle_for(&self) -> Duration {
        self.last_activity
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .elapsed()
    }
}

/// Spawns the staged streaming watchdog for one turn.
///
/// Each tick reads the current stage and applies that stage's budget. A paused approval wait never
/// expires, tool execution additionally probes whether the child is still alive, and an exhausted
/// budget turns into a stage-specific `TurnFailed` event; when a protocol cancel frame is supplied
/// the watchdog sends it and waits a short bounded grace, then terminates the process group.
pub fn spawn_streaming_watchdog(
    monitor: Arc<ActivityMonitor>,
    process: Arc<ManagedProcess>,
    timeouts: WatchdogTimeouts,
    tx: mpsc::Sender<NormalizedAgentEvent>,
    provider: &'static str,
    cancel: Option<(Value, Arc<tokio::sync::Mutex<ChildStdin>>)>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut cancel = cancel;
        let shortest = timeouts
            .streaming
            .min(timeouts.reasoning)
            .min(timeouts.tool_running);
        let tick = std::cmp::max(shortest / 4, Duration::from_millis(10));
        loop {
            tokio::time::sleep(tick).await;
            if monitor.is_finished() || monitor.is_cancelled() {
                return;
            }
            if let Some(lease) = monitor.wait_lease() {
                // A wait lease suspends the staged silence budgets, never liveness or the absolute
                // deadline: a dead or closed provider fails at once, an expired wait fails with its
                // own error code.
                let exited = process.has_exited();
                let expired = Instant::now() >= lease.deadline;
                if !exited && !expired {
                    continue;
                }
                monitor.finish();
                let (error_code, message) = if exited {
                    (
                        "stream_closed",
                        redact_and_bound(
                            &format!("{provider} exited while waiting for background work"),
                            PROVIDER_TEXT_LIMIT,
                        ),
                    )
                } else {
                    (
                        "background_wait_timeout",
                        redact_and_bound(
                            &format!("{provider} background wait exceeded its deadline"),
                            PROVIDER_TEXT_LIMIT,
                        ),
                    )
                };
                let _ = tx
                    .send(NormalizedAgentEvent::TurnFailed {
                        error_code: error_code.to_owned(),
                        message,
                    })
                    .await;
                process.terminate().await;
                return;
            }
            let stage = monitor.stage();
            let Some(limit) = timeouts.for_stage(stage) else {
                continue;
            };
            // A finished tool run whose provider process is already gone cannot recover, so the
            // liveness probe fails it immediately instead of waiting out the tool budget.
            let exited = stage == ActivityStage::ToolRunning && process.has_exited();
            if !exited && monitor.idle_for() < limit {
                continue;
            }
            monitor.finish();
            let (error_code, message) = if exited {
                (
                    "stream_closed",
                    redact_and_bound(
                        &format!("{provider} exited while a tool was running"),
                        PROVIDER_TEXT_LIMIT,
                    ),
                )
            } else {
                (
                    stage.timeout_error_code(),
                    redact_and_bound(
                        &format!(
                            "{provider} produced no output for {} ms during {}",
                            limit.as_millis(),
                            stage.label()
                        ),
                        PROVIDER_TEXT_LIMIT,
                    ),
                )
            };
            let _ = tx
                .send(NormalizedAgentEvent::TurnFailed {
                    error_code: error_code.to_owned(),
                    message,
                })
                .await;
            if let Some((frame, stdin)) = cancel.take() {
                let write = async {
                    let mut stdin = stdin.lock().await;
                    write_frame(&mut stdin, &frame).await
                };
                let _ = tokio::time::timeout(Duration::from_millis(200), write).await;
                let deadline = Instant::now() + Duration::from_millis(600);
                while !process.has_exited() && Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            process.terminate().await;
            return;
        }
    })
}

/// Fails the turn when the child closed stdout before reaching a terminal event.
///
/// A provider that dies mid-turn must surface a stable failure instead of a silently hung turn, so
/// the reader calls this after its loop ends and the monitor reports neither completion nor
/// cancellation.
pub async fn fail_on_closed_stream(
    monitor: &ActivityMonitor,
    process: &ManagedProcess,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
    provider: &'static str,
) {
    if monitor.is_finished() || monitor.is_cancelled() {
        return;
    }
    monitor.finish();
    let message = redact_and_bound(
        &format!("{provider} closed stdout before the turn completed"),
        PROVIDER_TEXT_LIMIT,
    );
    let _ = tx
        .send(NormalizedAgentEvent::TurnFailed {
            error_code: "stream_closed".to_owned(),
            message,
        })
        .await;
    process.terminate().await;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropping_an_already_reaped_process_sends_no_signal() {
        let (process, _io) = ManagedProcess::spawn(
            "/bin/sh",
            &["-c".to_owned(), "exit 0".to_owned()],
            &std::env::temp_dir(),
            &[],
        )
        .expect("spawn short-lived process");

        let deadline = Instant::now() + Duration::from_secs(5);
        while !process.try_reap() {
            assert!(Instant::now() < deadline, "child did not exit in time");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(process.reaped.load(Ordering::Acquire));

        // Keep the real `Drop` from running and substitute a spy for the tree kill: the release
        // path must not signal once the child is confirmed reaped, so a recycled PID is safe.
        let process = std::mem::ManuallyDrop::new(process);
        let mut signalled = false;
        process.release(|_pid| signalled = true);
        assert!(!signalled, "reaped process drop must not signal its pid");
    }

    #[test]
    fn parse_elapsed_ms_handles_ps_etime_formats() {
        assert_eq!(parse_elapsed_ms("00:00"), Some(0));
        assert_eq!(parse_elapsed_ms("05"), Some(5_000));
        assert_eq!(parse_elapsed_ms("02:03"), Some(123_000));
        assert_eq!(parse_elapsed_ms("01:02:03"), Some(3_723_000));
        assert_eq!(parse_elapsed_ms("2-01:02:03"), Some(176_523_000));
        assert_eq!(parse_elapsed_ms(""), None);
        assert_eq!(parse_elapsed_ms("not-a-duration"), None);
    }

    #[test]
    fn orphan_parent_check_accepts_init_and_container_subreaper() {
        assert!(is_reparented_orphan(Some(1), 42, 99));
        // Container subreaper reparents orphans to a PID other than 1.
        assert!(is_reparented_orphan(Some(1234), 42, 99));
        assert!(!is_reparented_orphan(Some(42), 42, 99));
        assert!(!is_reparented_orphan(Some(99), 42, 99));
        assert!(!is_reparented_orphan(None, 42, 99));
    }

    #[test]
    fn started_at_tolerance_rejects_recycled_pid() {
        assert!(started_at_matches(10_000, 12_000));
        assert!(started_at_matches(10_000, 6_000));
        assert!(!started_at_matches(1, 10_000_000));
    }

    #[test]
    fn redact_and_bound_masks_credentials_and_bounds_length() {
        let line = "Authorization: Bearer sk-secret-token-12345 api_key=super-secret-value";
        let bounded = redact_and_bound(line, PROVIDER_TEXT_LIMIT);
        assert!(!bounded.contains("sk-secret-token-12345"), "{bounded}");
        assert!(!bounded.contains("super-secret-value"), "{bounded}");
        assert!(bounded.contains("[redacted]"), "{bounded}");

        // A credential past the truncation point is redacted before truncation, so no partial
        // secret survives the cut.
        let long_token = "a".repeat(PROVIDER_TEXT_LIMIT * 2);
        let bounded = redact_and_bound(
            &format!("Authorization: Bearer {long_token}"),
            PROVIDER_TEXT_LIMIT,
        );
        assert!(!bounded.contains(&"a".repeat(64)), "{bounded}");
        assert!(bounded.contains("[redacted]"), "{bounded}");
        assert!(bounded.len() <= PROVIDER_TEXT_LIMIT);

        // Truncation respects UTF-8 character boundaries and stays within the byte budget.
        let wide = "密钥".repeat(100);
        let bounded = redact_and_bound(&wide, 32);
        assert!(bounded.len() <= 32);
        assert!(bounded.ends_with(TRUNCATION_MARKER));
        assert!(std::str::from_utf8(bounded.as_bytes()).is_ok());
    }

    fn backdate_activity(monitor: &ActivityMonitor, age: Duration) {
        *monitor
            .last_activity
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Instant::now()
            .checked_sub(age)
            .expect("clock has enough history");
    }

    #[test]
    fn wait_lease_install_and_clear_touch_activity() {
        let monitor = ActivityMonitor::new();
        assert!(monitor.wait_lease().is_none());
        assert!(!monitor.is_waiting_background());
        assert!(!monitor.wait_deadline_expired());

        backdate_activity(&monitor, Duration::from_secs(5));
        let lease = WaitLease {
            deadline: Instant::now() + Duration::from_secs(60),
        };
        monitor.set_wait_lease(Some(lease));
        assert_eq!(monitor.wait_lease(), Some(lease));
        assert!(monitor.is_waiting_background());
        assert!(!monitor.wait_deadline_expired());
        assert!(
            monitor.idle_for() < Duration::from_secs(1),
            "installing a lease must record activity"
        );

        // Re-installing the same lease is not a change and must not touch activity.
        backdate_activity(&monitor, Duration::from_secs(5));
        monitor.set_wait_lease(Some(lease));
        assert!(monitor.idle_for() >= Duration::from_secs(4));

        monitor.set_wait_lease(None);
        assert!(monitor.wait_lease().is_none());
        assert!(!monitor.is_waiting_background());
        assert!(
            monitor.idle_for() < Duration::from_secs(1),
            "clearing a lease must record activity"
        );
    }

    #[test]
    fn wait_lease_deadline_expires() {
        let monitor = ActivityMonitor::new();
        let lease = WaitLease {
            deadline: Instant::now() - Duration::from_millis(1),
        };
        monitor.set_wait_lease(Some(lease));
        assert!(monitor.is_waiting_background());
        assert!(monitor.wait_deadline_expired());

        monitor.set_wait_lease(None);
        assert!(!monitor.wait_deadline_expired());
    }

    #[tokio::test]
    async fn streaming_watchdog_fails_an_expired_wait_lease() {
        let (process, _io) = ManagedProcess::spawn(
            "/bin/sh",
            &["-c".to_owned(), "sleep 30".to_owned()],
            &std::env::temp_dir(),
            &[],
        )
        .expect("spawn long-lived process");
        let monitor = Arc::new(ActivityMonitor::new());
        monitor.set_wait_lease(Some(WaitLease {
            deadline: Instant::now() + Duration::from_millis(80),
        }));
        let (tx, mut rx) = mpsc::channel(8);
        let timeouts = WatchdogTimeouts {
            streaming: Duration::from_millis(40),
            reasoning: Duration::from_millis(40),
            tool_running: Duration::from_millis(40),
        };
        spawn_streaming_watchdog(
            Arc::clone(&monitor),
            Arc::clone(&process),
            timeouts,
            tx,
            "fake-provider",
            None,
        );
        let event = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("watchdog should fail an expired wait")
            .expect("watchdog channel carries the failure");
        match event {
            NormalizedAgentEvent::TurnFailed {
                error_code,
                message,
            } => {
                assert_eq!(error_code, "background_wait_timeout");
                assert!(message.contains("fake-provider"), "{message}");
            }
            other => panic!("expected background_wait_timeout, got {other:?}"),
        }
        assert!(monitor.is_finished());
        process.terminate().await;
    }

    #[tokio::test]
    async fn streaming_watchdog_fails_stream_closed_when_process_exits_during_wait() {
        let (process, _io) = ManagedProcess::spawn(
            "/bin/sh",
            &["-c".to_owned(), "exit 0".to_owned()],
            &std::env::temp_dir(),
            &[],
        )
        .expect("spawn exiting process");
        let monitor = Arc::new(ActivityMonitor::new());
        monitor.set_wait_lease(Some(WaitLease {
            deadline: Instant::now() + Duration::from_secs(60),
        }));
        let (tx, mut rx) = mpsc::channel(8);
        let timeouts = WatchdogTimeouts {
            streaming: Duration::from_millis(40),
            reasoning: Duration::from_millis(40),
            tool_running: Duration::from_millis(40),
        };
        spawn_streaming_watchdog(
            Arc::clone(&monitor),
            Arc::clone(&process),
            timeouts,
            tx,
            "fake-provider",
            None,
        );
        let event = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("watchdog should fail a dead provider during a wait")
            .expect("watchdog channel carries the failure");
        match event {
            NormalizedAgentEvent::TurnFailed {
                error_code,
                message,
            } => {
                assert_eq!(error_code, "stream_closed");
                assert!(message.contains("waiting for background work"), "{message}");
            }
            other => panic!("expected stream_closed, got {other:?}"),
        }
        assert!(monitor.is_finished());
        process.terminate().await;
    }
}
