//! Child-process lifecycle for the native provider adapters.
//!
//! A provider turn owns one long-lived subprocess. On Unix the child becomes the leader of its own
//! process group so cancellation can signal the whole tree exactly like the CLI's own terminal
//! would. Termination is staged: `SIGTERM` to the group, a bounded grace period, then `SIGKILL`,
//! followed by reaping. The same module hosts the per-turn activity monitor used by the staging
//! watchdog.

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

/// Time the child gets to exit after `SIGTERM` before the group is killed.
const GRACE_PERIOD: Duration = Duration::from_secs(2);

/// How often the termination loop checks whether the child has exited.
const REAP_POLL: Duration = Duration::from_millis(50);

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

        let mut child = command
            .spawn()
            .map_err(|error| AdapterError::Spawn(format!("{program}: {error}")))?;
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

/// Drains the child's stderr so a chatty provider cannot block on a full pipe.
pub fn spawn_stderr_drain(stderr: ChildStderr, provider: &'static str) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::debug!(provider, line = %line, "provider stderr");
        }
    });
}

/// Shared activity state driving the staged streaming watchdog.
pub struct ActivityMonitor {
    last_activity: Mutex<Instant>,
    paused: AtomicBool,
    finished: AtomicBool,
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
            paused: AtomicBool::new(false),
            finished: AtomicBool::new(false),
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

    /// Stops the timer while a human decision is pending.
    pub fn pause(&self) {
        self.paused.store(true, Ordering::Relaxed);
        self.touch();
    }

    /// Restarts the timer once the human decision was written back.
    pub fn resume(&self) {
        self.paused.store(false, Ordering::Relaxed);
        self.touch();
    }

    /// Stops the watchdog after a terminal event.
    pub fn finish(&self) {
        self.finished.store(true, Ordering::Relaxed);
    }

    /// Stops the watchdog and tells the reader to drop late frames.
    pub fn cancel(&self) {
        self.finished.store(true, Ordering::Relaxed);
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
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
/// The watchdog never fires while approval waits pause it; otherwise a silent provider turns into
/// a `TurnFailed` event and a terminated process group.
pub fn spawn_streaming_watchdog(
    monitor: Arc<ActivityMonitor>,
    process: Arc<ManagedProcess>,
    timeout: Duration,
    tx: mpsc::Sender<NormalizedAgentEvent>,
    provider: &'static str,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let tick = std::cmp::max(timeout / 4, Duration::from_millis(10));
        loop {
            tokio::time::sleep(tick).await;
            if monitor.is_finished() || monitor.is_cancelled() {
                return;
            }
            if monitor.is_paused() || monitor.idle_for() < timeout {
                continue;
            }
            monitor.finish();
            let _ = tx
                .send(NormalizedAgentEvent::TurnFailed {
                    error_code: "streaming_timeout".to_owned(),
                    message: format!(
                        "{provider} produced no output for {} ms",
                        timeout.as_millis()
                    ),
                })
                .await;
            process.terminate().await;
            return;
        }
    })
}
