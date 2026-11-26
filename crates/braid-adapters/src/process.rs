//! Child-process lifecycle for the native provider adapters.
//!
//! A provider turn owns one long-lived subprocess. On Unix the child becomes the leader of its own
//! process group so cancellation can signal the whole tree exactly like the CLI's own terminal
//! would. On Windows the child is assigned to a kill-on-close job object, so closing that handle
//! reaps the same tree. Termination is staged: `SIGTERM` to the group, a bounded grace period, then
//! `SIGKILL`, followed by reaping. The same module hosts the per-turn activity monitor used by the
//! staging watchdog.

use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use braid_core::ports::{AdapterError, NormalizedAgentEvent};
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
pub const DEFAULT_IDLE_REAP: Duration = Duration::from_secs(300);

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
    pub fn spawn(
        program: &str,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
    ) -> Result<(Arc<Self>, ProcessIo), AdapterError> {
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .current_dir(cwd)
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
            #[cfg(windows)]
            job,
        });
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

    /// Terminates the process group: `SIGTERM`, up to two seconds of grace, then `SIGKILL`.
    pub async fn terminate(&self) {
        #[cfg(unix)]
        signal_group(self.pid, libc::SIGTERM);
        #[cfg(not(unix))]
        self.start_kill();

        let deadline = Instant::now() + GRACE_PERIOD;
        while !self.try_reap() {
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(REAP_POLL).await;
        }

        #[cfg(unix)]
        signal_group(self.pid, libc::SIGKILL);
        self.start_kill();
        for _ in 0..50 {
            if self.try_reap() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Kills the process group immediately without awaiting the child.
    pub fn force_kill(&self) {
        #[cfg(unix)]
        signal_group(self.pid, libc::SIGKILL);
        self.start_kill();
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
        match guard.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(Some(_))),
            None => true,
        }
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        #[cfg(unix)]
        signal_group(self.pid, libc::SIGKILL);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(child) = guard.as_mut() {
                let _ = child.start_kill();
            }
        }
    }
}

#[cfg(unix)]
fn signal_group(pid: u32, signal: libc::c_int) {
    // SAFETY: `kill(2)` is async-signal-safe and addresses only the child's own process group,
    // whose leader pid the OS has not recycled while the child handle is still alive.
    unsafe {
        libc::kill(-(pid as libc::pid_t), signal);
    }
}

#[cfg(not(unix))]
fn signal_group(_pid: u32, _signal: i32) {}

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
            tracing::debug!(provider, line = %line, "provider stderr");
            let Some(probe) = probe.as_ref() else {
                continue;
            };
            if !executable::mentions_auth_failure(&line) {
                continue;
            }
            probe.monitor.finish();
            let _ = probe
                .tx
                .send(NormalizedAgentEvent::AuthRequired {
                    message: format!("{provider}: {line}"),
                })
                .await;
            probe.process.terminate().await;
            return;
        }
    });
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
/// budget turns into a stage-specific `TurnFailed` event plus a terminated process group.
pub fn spawn_streaming_watchdog(
    monitor: Arc<ActivityMonitor>,
    process: Arc<ManagedProcess>,
    timeouts: WatchdogTimeouts,
    tx: mpsc::Sender<NormalizedAgentEvent>,
    provider: &'static str,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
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
                    format!("{provider} exited while a tool was running"),
                )
            } else {
                (
                    stage.timeout_error_code(),
                    format!(
                        "{provider} produced no output for {} ms during {}",
                        limit.as_millis(),
                        stage.label()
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
    let _ = tx
        .send(NormalizedAgentEvent::TurnFailed {
            error_code: "stream_closed".to_owned(),
            message: format!("{provider} closed stdout before the turn completed"),
        })
        .await;
    process.terminate().await;
}

